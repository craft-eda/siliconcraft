//! The stage `logic_opt`: the contract, the knobs, the pipeline it runs, what the command commits
//! and how it fails (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::verbose_bit_mask,
    reason = "test code: the fixtures name their values by one letter and a seeded generator picks by a bit mask"
)]

use std::path::Path;
use std::sync::{Arc, OnceLock};

use craft_api::diag::Diagnostic;
use craft_api::knob::{KnobValue, KnobValues};
use craft_api::pipeline::{PassPlan, PipelinePlan};
use craft_bit::{BIT, BModuleId, BitIr, NodeKind};
use craft_cmd_base::BuildId;
use craft_db::{Db, LibSet, LoadedLib};
use craft_kernel::Ctx;
use sc_app::Registry;
use sc_libbuild::{LibInputs, SourceFile, build};
use serde_json::{Value, json};

fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

fn file(path: &Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

fn sky130() -> &'static LibSet {
    static S: OnceLock<LibSet> = OnceLock::new();
    S.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let built = build(&inputs, "test").unwrap();
        let lib = LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(built.library),
        };
        LibSet::from_libraries("tt", vec![lib]).unwrap()
    })
}

/// `o0` and `o1` are `(a & b) & c`, built twice; a flop is not needed.
fn duplicated() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x1 = ir.and(m, a, b, None).unwrap();
    let x2 = ir.and(m, a, b, None).unwrap();
    let y1 = ir.and(m, x1, c, None).unwrap();
    let y2 = ir.and(m, x2, c, None).unwrap();
    ir.add_output(m, "o0", 0, y1).unwrap();
    ir.add_output(m, "o1", 0, y2).unwrap();
    ir
}

fn gates(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .into_iter()
        .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
        .count()
}

/// A context with default knobs, the library set if `libs` and the Bit IR if given.
fn ctx(reg: &Registry, libs: bool, bit: Option<BitIr>) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert("run.self_check".into(), KnobValue::Bool(true));
    c.env.knobs = knobs;
    let mut t = c.db.begin();
    if libs {
        t.set_libs(sky130().clone()).unwrap();
    }
    if let Some(b) = bit {
        t.set_extension(Arc::new(b)).unwrap();
    }
    let _ = t.commit("setup");
    c
}

fn call(reg: &Registry, ctx: &mut Ctx) -> Result<Value, Diagnostic> {
    crate::synth_check::stage(reg, ctx, "logic_opt", json!({}))
}

fn emitted(ctx: &mut Ctx) -> Vec<Diagnostic> {
    ctx.env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect()
}

fn bit_of(ctx: &Ctx) -> Option<BitIr> {
    ctx.db.snapshot().design.ext::<BitIr>(&BIT).cloned()
}

/// A pipeline of entries with these passes and no options.
fn commands(names: &[&str]) -> Arc<PipelinePlan> {
    Arc::new(PipelinePlan {
        passes: names
            .iter()
            .map(|n| PassPlan {
                name: (*n).to_owned(),
                options: Vec::new(),
                defaults: Vec::new(),
            })
            .collect(),
    })
}

#[test]
fn knob_defaults() {
    let reg = registry();
    let knob = |n: &str| reg.knob(n).unwrap().default.clone();
    assert_eq!(knob("logic_opt.conflicts"), KnobValue::Int(3000));
    assert_eq!(knob("logic_opt.keep_mux"), KnobValue::Bool(false));
    assert_eq!(knob("logic_opt.relax_area"), KnobValue::Bool(true));
    assert_eq!(knob("logic_opt.relax_area_margin"), KnobValue::Float(0.10));
    assert_eq!(knob("logic_opt.relax_area_regions"), KnobValue::Bool(true));
    assert_eq!(
        knob("logic_opt.relax_area_regions_margin"),
        KnobValue::Float(0.02)
    );
    assert_eq!(knob("sat.inproc_conflicts"), KnobValue::Int(1000));
}

/// The knobs of the job path are gone: each is an unknown knob (`APP0201`) in `--set`, not
/// ignored.
#[test]
fn a_removed_knob_is_an_unknown_knob() {
    let reg = registry();
    for name in [
        "windows",
        "window_cost",
        "rounds",
        "round_gain",
        "reuse",
        "accept_gain",
        "region_cuts",
        "recipes",
        "engine",
    ] {
        let full = format!("logic_opt.{name}");
        assert!(reg.knob(&full).is_none(), "{full} is registered");
        let e =
            sc_app::resolve::check_set(&reg, &[(full.clone(), KnobValue::Bool(true))]).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0201", "{full}");
        assert!(
            e.message.contains(&format!("unknown knob `{full}`")),
            "{}",
            e.message
        );
    }
}

#[test]
fn commits_the_smaller_bit_ir() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(duplicated()));
    // The script alone: `late_cofactor` and `relax_area` have their own tests, and a trial map
    // gives notes.
    c.env
        .knobs
        .insert("logic_opt.late_cofactor".into(), KnobValue::Bool(false));
    c.env
        .knobs
        .insert("logic_opt.relax_area".into(), KnobValue::Bool(false));
    let before = c.db.snapshot().epoch;
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["passes"], 29);
    assert_eq!(out["adders_dissolved"], 0);
    assert_eq!(out["aig_ands_before"], 4);
    assert_eq!(out["aig_ands_after"], 2);
    assert_eq!(out["and_before"], 4);
    assert_eq!(out["and_after"], 2);
    assert_eq!(out["xor_before"], 0);
    assert!(out["area_after_um2"].as_f64().unwrap() < out["area_before_um2"].as_f64().unwrap());
    let bit = bit_of(&c).unwrap();
    assert_eq!(gates(&bit, bit.modules()[0]), 2);
    assert_ne!(c.db.snapshot().epoch, before);
    assert_eq!(emitted(&mut c).len(), 0);
    // One undo brings the first Bit IR back.
    c.db.undo().unwrap();
    let back = bit_of(&c).unwrap();
    assert_eq!(gates(&back, back.modules()[0]), 4);
}

/// `a + 0 + c` on two bits as an adder region `r0` with its record and roles: the operand `B` is
/// all constant.
fn adder_with_a_constant_operand() -> (BitIr, craft_db::ArithRecord) {
    use craft_core::id::DpRegionId;
    use craft_db::Role;
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a0 = ir.add_input(m, "a", 0).unwrap();
    let a1 = ir.add_input(m, "a", 1).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let r = Some(DpRegionId::new(0));
    let s0 = ir.xor(m, a0, c, r).unwrap();
    let k = ir.and(m, a0, c, r).unwrap();
    let s1 = ir.xor(m, a1, k, r).unwrap();
    ir.add_output(m, "y", 0, s0).unwrap();
    ir.add_output(m, "y", 1, s1).unwrap();
    let f = craft_bit::Lit::FALSE;
    ir.set_arith_ports(
        m,
        DpRegionId::new(0),
        vec![
            (Role::A(0), a0),
            (Role::A(1), a1),
            (Role::B(0), f),
            (Role::B(1), f),
            (Role::Cin, c),
            (Role::Sum(0), s0),
            (Role::Sum(1), s1),
        ],
    );
    let rec = craft_db::ArithRecord {
        kind: craft_db::ArithKind::Add,
        width: 2,
        parent: None,
        arch: 0,
    };
    (ir, rec)
}

/// The constraints of a virtual clock of a long period on the ports of `adder_with_a_constant_operand`:
/// every endpoint has slack to give away.
fn loose_constraints(c: &mut Ctx) {
    period_constraints(c, 100_000.0);
}

/// The constraints of `loose_constraints` with a virtual clock of `period` (the unit of the SDC file).
fn period_constraints(c: &mut Ctx, period: f64) {
    let text = format!(
        "create_clock -name v -period {period}\n\
         set_input_delay 0 -clock v [get_ports {{a* c*}}]\n\
         set_output_delay 0 -clock v [get_ports {{y*}}]\n"
    );
    let (cmds, _) = sc_io::sdc::read(text.as_bytes(), "loose.sdc").unwrap();
    let mut t = c.db.begin();
    t.add_constraints("loose.sdc", "default", cmds).unwrap();
    let _ = t.commit("constraints");
}

/// An adder whose operand `B` is all constant ends in the stage when the trial map shows slack: it
/// is counted in `adders_dissolved`, its record is dissolved with the note `DB0016`, the pass
/// notes what it applied (`SYN0935`) and no gate of the Bit IR keeps its tag. With
/// `logic_opt.relax_area` off, or with no constraints (`SYN0938`, no clock), it stays.
#[test]
fn an_adder_with_a_constant_operand_ends_in_the_stage_where_the_trial_shows_slack() {
    use craft_core::id::DpRegionId;
    let reg = registry();
    for (on, constrained, ends, note) in [
        (true, true, true, "SYN0935"),
        (false, true, false, ""),
        (true, false, false, "SYN0938"),
    ] {
        let (ir, rec) = adder_with_a_constant_operand();
        let mut c = ctx(&reg, true, None);
        let mut t = c.db.begin();
        let r = t.add_dp_region_with("top.add0", rec);
        assert_eq!(r, DpRegionId::new(0));
        t.set_extension(Arc::new(ir)).unwrap();
        let _ = t.commit("regions");
        if constrained {
            loose_constraints(&mut c);
        }
        c.env
            .knobs
            .insert("logic_opt.relax_area".into(), KnobValue::Bool(on));
        let out = call(&reg, &mut c).unwrap();
        let why = format!("on {on}, constrained {constrained}");
        assert_eq!(out["adders_dissolved"], u32::from(ends), "{why}");
        let notes: Vec<String> = emitted(&mut c)
            .into_iter()
            .map(|d| d.code().as_str().to_owned())
            .collect();
        assert_eq!(
            notes.contains(&"DB0016".to_owned()),
            ends,
            "{why}: {notes:?}"
        );
        if !note.is_empty() {
            assert!(notes.contains(&note.to_owned()), "{why}: {notes:?}");
        }
        let snap = c.db.snapshot();
        assert_eq!(snap.design.dp_regions.is_alive(r), !ends, "{why}");
        let bit = bit_of(&c).unwrap();
        let m = bit.modules()[0];
        let tagged = bit
            .nodes_of(m)
            .into_iter()
            .filter(|&n| bit.is_alive(n) && bit.node_dp_region(n) == Some(r))
            .count();
        assert_eq!(tagged == 0, ends, "{why}: {tagged} gates keep the tag");
    }
}

/// With `logic_opt.late_cofactor` on and a design that misses its period, `relax_area` refuses
/// (`SYN0934`) and the result is that of `late_cofactor` alone: the adder stays and the Bit IR is
/// the one of the run with `relax_area` off. The pass `late_cofactor` is not in the script of the
/// second run, so no second trial map is made.
#[test]
fn relax_area_after_late_cofactor_refuses_on_a_design_that_misses() {
    use craft_core::id::DpRegionId;
    let reg = registry();
    let mut results = Vec::new();
    for relax in [true, false] {
        let (ir, rec) = adder_with_a_constant_operand();
        let mut c = ctx(&reg, true, None);
        let mut t = c.db.begin();
        let r = t.add_dp_region_with("top.add0", rec);
        assert_eq!(r, DpRegionId::new(0));
        t.set_extension(Arc::new(ir)).unwrap();
        let _ = t.commit("regions");
        period_constraints(&mut c, 0.001);
        c.env
            .knobs
            .insert("logic_opt.late_cofactor".into(), KnobValue::Bool(true));
        c.env
            .knobs
            .insert("logic_opt.relax_area".into(), KnobValue::Bool(relax));
        let out = call(&reg, &mut c).unwrap();
        assert_eq!(out["adders_dissolved"], 0, "relax {relax}");
        let notes: Vec<String> = emitted(&mut c)
            .into_iter()
            .map(|d| d.code().as_str().to_owned())
            .collect();
        assert_eq!(notes.contains(&"SYN0934".to_owned()), relax, "{notes:?}");
        assert!(!notes.contains(&"SYN0935".to_owned()), "{notes:?}");
        assert!(c.db.snapshot().design.dp_regions.is_alive(r));
        let text = craft_bit::text::print(&bit_of(&c).unwrap(), &c.db.snapshot().design);
        results.push((text, out["passes"].clone()));
    }
    let (on, off) = (&results[0], &results[1]);
    assert_eq!(on.0, off.0);
    assert_eq!(on.1.as_u64().unwrap(), off.1.as_u64().unwrap() + 1);
}

/// `relax_area` runs the entries before it once more and numbers them on after the first run, so
/// an entry after it is refused (`SYN0940`) with the design as it was, also with the pass off.
#[test]
fn relax_area_before_the_last_entry_is_refused() {
    let reg = registry();
    for (names, on) in [
        (vec!["balance", "relax_area", "balance"], true),
        (vec!["relax_area", "balance"], true),
        (vec!["balance", "relax_area", "balance"], false),
    ] {
        let mut c = ctx(&reg, true, Some(duplicated()));
        c.env.pipeline = Some(commands(&names));
        c.env
            .knobs
            .insert("logic_opt.relax_area".into(), KnobValue::Bool(on));
        let before = c.db.snapshot().epoch;
        let e = call(&reg, &mut c).unwrap_err();
        assert_eq!(e.code().as_str(), "SYN0940", "{names:?} {on}");
        assert!(
            e.message.contains("must be the last entry"),
            "{}",
            e.message
        );
        assert!(
            e.message.contains(&format!(
                "at entry {} of {}",
                names.iter().position(|n| *n == "relax_area").unwrap() + 1,
                names.len()
            )),
            "{}",
            e.message
        );
        assert_eq!(c.db.snapshot().epoch, before, "{names:?} {on}");
    }
    // As the last entry it runs.
    let mut c = ctx(&reg, true, Some(duplicated()));
    c.env.pipeline = Some(commands(&["balance", "relax_area"]));
    call(&reg, &mut c).unwrap();
}

#[test]
fn a_design_with_nothing_to_gain_keeps_its_gates() {
    let reg = registry();
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, x).unwrap();
    let mut c = ctx(&reg, true, Some(ir));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["aig_ands_before"], 1);
    assert_eq!(out["aig_ands_after"], 1);
    let bit = bit_of(&c).unwrap();
    assert_eq!(gates(&bit, bit.modules()[0]), 1);
}

#[test]
fn an_empty_pipeline_runs_nothing() {
    let reg = registry();
    let ir = duplicated();
    let mut c = ctx(&reg, true, Some(ir.clone()));
    c.env.pipeline = Some(Arc::new(PipelinePlan::default()));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["passes"], 0);
    assert!(bit_of(&c).unwrap().content_eq(&ir));
}

#[test]
fn missing_inputs_are_syn0206_and_syn0207() {
    let reg = registry();
    let mut c = ctx(&reg, true, None);
    let e = call(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0206");
    assert!(e.message.contains("stage `lower`"), "{}", e.message);
    let mut c = ctx(&reg, false, Some(duplicated()));
    let before = c.db.snapshot().epoch;
    let e = call(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0207");
    assert!(e.message.contains("lib.load"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn an_error_leaves_the_design_as_it_was() {
    let reg = registry();
    let ir = duplicated();
    // The library has no usable XOR cell.
    let mut c = ctx(&reg, true, Some(ir.clone()));
    c.env.knobs.insert(
        "synth.dont_use".to_owned(),
        KnobValue::List(vec!["*xor*".to_owned(), "*xnor*".to_owned()]),
    );
    let before = c.db.snapshot().epoch;
    let e = call(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0301");
    assert!(e.message.contains("XOR"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, before);
    assert!(bit_of(&c).unwrap().content_eq(&ir));
}

#[test]
fn a_spent_budget_leaves_the_design_as_it_was() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(duplicated()));
    c.env.job = craft_kernel::Job::new(Some(1));
    let before = c.db.snapshot().epoch;
    let e = call(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0002");
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn params_reject_unknown_fields() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(duplicated()));
    let e =
        crate::synth_check::call(&reg, &mut c, "synthesize", json!({"recipe": "A"})).unwrap_err();
    assert_eq!(e.code().as_str(), "API0001");
    assert!(
        e.message.contains("unknown field `recipe`"),
        "{}",
        e.message
    );
}

/// The names of the phases that no other phase holds, in the order they open, without the
/// phase of the self-check of a pass (`rewrite_check`). For a script run on its own, which has
/// no stage around it.
fn script_phases(log: &crate::common::StreamLog) -> Vec<String> {
    use sc_app::stream::{SpanKind, StreamEvent};
    let events = log.events();
    let ids: std::collections::BTreeSet<u64> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Open {
                id,
                span: SpanKind::Phase { .. },
                ..
            } => Some(*id),
            _ => None,
        })
        .collect();
    events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Open {
                parent,
                span: SpanKind::Phase { name, .. },
                ..
            } if !parent.is_some_and(|p| ids.contains(&p)) && name != "rewrite_check" => {
                Some(name.clone())
            }
            _ => None,
        })
        .collect()
}

/// The names of the phases directly inside the phase `stage_logic_opt` of the stage, in the
/// order they open, without the phase of the self-check of a pass (`rewrite_check`). The stage
/// opens that phase once, at the top of the step, and a phase that opens outside it is not
/// listed.
fn top_phases(log: &crate::common::StreamLog) -> Vec<String> {
    use sc_app::stream::{SpanKind, StreamEvent};
    let events = log.events();
    let stage: Vec<u64> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Open {
                id,
                parent: None,
                span: SpanKind::Phase { name, .. },
                ..
            } if name == "stage_logic_opt" => Some(*id),
            _ => None,
        })
        .collect();
    assert_eq!(stage.len(), 1, "the stage opens its phase once: {stage:?}");
    events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::Open {
                parent,
                span: SpanKind::Phase { name, .. },
                ..
            } if *parent == Some(stage[0]) && name != "rewrite_check" => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// The default pipeline runs the passes in the order of the script, one phase for each pass,
/// numbered by the place of the pass among the entries of its name, and each pass records its
/// own metrics under the same number.
#[test]
fn the_pipeline_runs_in_order_with_one_phase_and_one_metric_set_per_pass() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(duplicated()));
    let log = Arc::new(crate::common::StreamLog::default());
    c.env.live = crate::common::live_to(&reg, "opt", "synthesize", &log);
    call(&reg, &mut c).unwrap();
    let phases: Vec<String> = top_phases(&log);
    let want: Vec<&str> = vec![
        "expand_xor",
        "balance",
        "rewrite",
        "refactor",
        "balance.1",
        "rewrite.1",
        "rewrite.2",
        "balance.2",
        "refactor.1",
        "rewrite.3",
        "balance.3",
        "resub",
        "fraig",
        "dc2",
        "fx",
        "balance.4",
        "rewrite.4",
        "refactor.2",
        "balance.5",
        "rewrite.5",
        "rewrite.6",
        "balance.6",
        "refactor.3",
        "rewrite.7",
        "balance.7",
        "resub.1",
        "fraig.1",
        "dc2.1",
        "balance.8",
    ];
    let phases: Vec<&str> = phases
        .iter()
        .map(String::as_str)
        .filter(|n| want.contains(n))
        .collect();
    assert_eq!(phases, want);
    let metrics = c.env.events.take_sorted().1;
    let has = |key: &str| metrics.iter().any(|m| m.name == key);
    assert!(has("synth.expand_xor.nodes_before"));
    for key in [
        "balance",
        "balance.1",
        "balance.2",
        "balance.3",
        "rewrite",
        "rewrite.1",
        "rewrite.2",
        "rewrite.3",
        "refactor",
        "refactor.1",
        "resub",
        "fraig",
        "dc2",
        "fx",
        "balance.4",
        "rewrite.4",
        "refactor.2",
        "balance.5",
        "rewrite.5",
        "rewrite.6",
        "balance.6",
        "refactor.3",
        "rewrite.7",
        "balance.7",
        "resub.1",
        "fraig.1",
        "dc2.1",
        "balance.8",
    ] {
        assert!(has(&format!("synth.{key}.nodes_after")), "pass {key}");
    }
    assert!(!has("synth.balance.9.nodes_after"));
    assert!(!has("synth.rewrite.8.nodes_after"));
    assert!(!has("synth.fx.1.nodes_after"));
}

/// A pipeline of the step chooses the passes: here two, in the order given.
#[test]
fn a_pipeline_of_the_step_chooses_the_passes() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(duplicated()));
    c.env.pipeline = Some(commands(&["rewrite", "dc2"]));
    let log = Arc::new(crate::common::StreamLog::default());
    c.env.live = crate::common::live_to(&reg, "opt", "synthesize", &log);
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["passes"], 2);
    let phases: Vec<String> = top_phases(&log);
    assert_eq!(phases, ["rewrite", "dc2"]);
}

/// The options of an entry reach its pass and bind to that entry only.
#[test]
fn the_options_of_an_entry_reach_its_pass() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(duplicated()));
    let opt = |name: &str, k: &str, v: KnobValue| PassPlan {
        name: name.to_owned(),
        options: vec![(k.to_owned(), v)],
        defaults: Vec::new(),
    };
    c.env.pipeline = Some(Arc::new(PipelinePlan {
        passes: vec![
            opt("rewrite", "logic_opt.zeros", KnobValue::Bool(true)),
            opt("resub", "logic_opt.resub_cut", KnobValue::Int(4)),
            opt("fraig", "logic_opt.conflicts", KnobValue::Int(10)),
        ],
    }));
    assert_eq!(call(&reg, &mut c).unwrap()["passes"], 3);
    assert_eq!(c.env.unread_option(), None);
    // `zeros` on `balance` is read by nothing.
    let mut c = ctx(&reg, true, Some(duplicated()));
    c.env.pipeline = Some(Arc::new(PipelinePlan {
        passes: vec![opt("balance", "logic_opt.zeros", KnobValue::Bool(true))],
    }));
    call(&reg, &mut c).unwrap();
    assert_eq!(
        c.env.unread_option(),
        Some(("balance".to_owned(), "logic_opt.zeros".to_owned()))
    );
}

/// A seeded module of `inputs` inputs and `gates` gates (one XOR in five) with equal gates and
/// shared cones, so that every command has something to change.
fn random_module(seed: u64, inputs: u32, gates: u32) -> BitIr {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut pool: Vec<craft_bit::Lit> = (0..inputs)
        .map(|i| ir.add_input(m, &format!("i{i}"), 0).unwrap())
        .collect();
    for _ in 0..gates {
        let pick = |n: u64, pool: &[craft_bit::Lit]| pool[(n % pool.len() as u64) as usize];
        let (mut a, mut b) = (pick(next(), &pool), pick(next(), &pool));
        if next() & 1 == 1 {
            a = a.not();
        }
        if next() & 3 == 0 {
            b = b.not();
        }
        if a.node() == b.node() {
            continue;
        }
        let g = if next() % 5 == 0 {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        pool.push(g);
    }
    for o in 0..8 {
        let l = pool[pool.len() - 1 - o];
        ir.add_output(m, &format!("o{o}"), 0, l).unwrap();
    }
    ir
}

/// The module `top` of `ir` as an AIG in the order of its stored rows.
fn aig_of(ir: &BitIr) -> craft_aiger::Aig {
    let m = ir.modules()[0];
    craft_bit::aiger::module_to_aig(ir, m).unwrap()
}

/// The default plan runs the commands of the script of ABC with their options (`rewrite -z` on
/// the entries 6, 8 and 9, `resub -K 6 -N 2` on the entry 11), then `fx`, the script once more
/// and a last `balance`: the stage gives the Bit IR that `expand_xor` and that list of commands
/// give, one pass after the other. The same entries with no option give another Bit IR on the
/// module, so the options are what the comparison reads. The list without the last `balance`
/// gives another Bit IR too, so the comparison reads that entry.
#[test]
fn the_default_plan_runs_the_script_with_its_options() {
    use sc_synth::{BitSubject, ExpandXor, ScriptCommand, StepFaults, run_script};
    let reg = registry();
    let names = [
        "balance", "rewrite", "refactor", "balance", "rewrite", "rewrite", "balance", "refactor",
        "rewrite", "balance", "resub", "fraig", "dc2",
    ];
    let mut differs = 0;
    let mut unbalanced = 0;
    for seed in 1..=4u64 {
        let ir = random_module(seed, 12, 600);
        // the stage, with the default plan
        let mut c = ctx(&reg, true, Some(ir.clone()));
        call(&reg, &mut c).unwrap();
        let staged = aig_of(&bit_of(&c).unwrap());
        // the same entries with no option: the defaults of the knobs
        let mut bare = ctx(&reg, true, Some(ir.clone()));
        let mut plan = vec!["expand_xor"];
        plan.extend(names);
        plan.push("fx");
        plan.extend(names);
        plan.push("balance");
        bare.env.pipeline = Some(commands(&plan));
        call(&reg, &mut bare).unwrap();
        differs += usize::from(aig_of(&bit_of(&bare).unwrap()) != staged);
        // the script
        let mut env = sc_synth::host::host_env("opt");
        let mut s = BitSubject {
            ir,
            regions: Db::new().snapshot().design.dp_regions.clone(),
            libs: None,
            tops: Vec::new(),
            kept: Vec::new(),
        };
        let mut x = ExpandXor::default();
        craft_pass::run_pass(
            &mut env,
            &mut x,
            &mut s,
            &sc_synth::rewrite::RewriteRefinement,
        )
        .unwrap();
        // the script, `fx` with the rounds of its knob, and the script once more
        let script = ScriptCommand::script(2, 3000).unwrap();
        let mut all = script.clone();
        all.push(ScriptCommand::Fx {
            rounds: 3,
            dc_conflicts: None,
        });
        all.extend(script);
        // without the last `balance`
        let mut short = BitSubject {
            ir: s.ir.clone(),
            regions: s.regions.clone(),
            libs: None,
            tops: Vec::new(),
            kept: Vec::new(),
        };
        let mut env_short = sc_synth::host::host_env("opt");
        run_script(&mut env_short, &mut short, &all, StepFaults::default()).unwrap();
        unbalanced += usize::from(aig_of(&short.ir) != staged);
        all.push(ScriptCommand::Balance);
        run_script(&mut env, &mut s, &all, StepFaults::default()).unwrap();
        assert!(
            aig_of(&s.ir) == staged,
            "seed {seed}: the stage is not the script"
        );
    }
    assert!(differs > 0, "no module tells the options from the defaults");
    assert!(
        unbalanced > 0,
        "no module tells the last `balance` from the script without it"
    );
}

/// The phases of a script of commands are numbered by the commands of the same pass before them
/// (`rewrite -z` is a `rewrite`), as the stage numbers them.
#[test]
fn a_script_numbers_its_phases_by_pass() {
    use sc_synth::{BitSubject, ScriptCommand, StepFaults, run_script};
    let reg = registry();
    let log = Arc::new(crate::common::StreamLog::default());
    let mut env = sc_synth::host::host_env("opt");
    env.live = crate::common::live_to(&reg, "opt", "synthesize", &log);
    let mut s = BitSubject {
        ir: duplicated(),
        regions: Db::new().snapshot().design.dp_regions.clone(),
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    };
    run_script(
        &mut env,
        &mut s,
        &[
            ScriptCommand::Rewrite,
            ScriptCommand::Balance,
            ScriptCommand::RewriteZ,
            ScriptCommand::Rewrite,
            ScriptCommand::Balance,
        ],
        StepFaults::default(),
    )
    .unwrap();
    assert_eq!(
        script_phases(&log),
        ["rewrite", "balance", "rewrite.1", "rewrite.2", "balance.1"]
    );
}
