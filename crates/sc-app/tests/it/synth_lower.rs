//! The stage `lower`: the contract, the knobs, what the command commits and how it fails (needs
//! `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::sync::{Arc, OnceLock};

use craft_api::diag::Diagnostic;

use craft_api::knob::{KnobValue, KnobValues};
use craft_bit::{BIT, BitIr, NodeKind};
use craft_cmd_base::BuildId;
use craft_db::{Db, LibSet, LoadedLib};
use craft_kernel::{Ctx, Job};
use craft_word::{OpKind, OpSpec, ValueId, WModuleId, WordIr};
use sc_app::Registry;
use sc_libbuild::{LibInputs, SourceFile, build};
use serde_json::{Value, json};

fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

fn file(path: &std::path::Path) -> SourceFile {
    SourceFile {
        bytes: std::fs::read(path).unwrap(),
        path: path.display().to_string(),
    }
}

pub(crate) fn sky130() -> &'static LibSet {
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

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    ValueId::new(ir.op_results(op).start)
}

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap();
    ValueId::new(ir.op_results(op).start)
}

fn output(ir: &mut WordIr, m: WModuleId, name: &str, value: ValueId) {
    ir.add_op(m, OpSpec::Output { name, value }, None, None)
        .unwrap();
}

/// `q <= sel ? a & b : (undef ^ b)`, with a clock; one flop per bit of two bits.
fn word_design(with_add: bool) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let sel = input(&mut ir, m, "sel", 1);
    let a = input(&mut ir, m, "a", 2);
    let b = input(&mut ir, m, "b", 2);
    let dc = ir
        .add_op(m, OpSpec::Undef { width: 2 }, None, None)
        .unwrap();
    ir.set_op_anchor(dc, Some(craft_word::Anchor::source(0)))
        .unwrap();
    let dc = ValueId::new(ir.op_results(dc).start);
    let and = nary(&mut ir, m, OpKind::And, &[a, b]);
    let xor = nary(&mut ir, m, OpKind::Xor, &[dc, b]);
    let mx = ir
        .add_op(
            m,
            OpSpec::Mux {
                sel,
                t: and,
                f: xor,
            },
            None,
            None,
        )
        .unwrap();
    let d = ValueId::new(ir.op_results(mx).start);
    let q = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "q[1:0]",
                clk,
                d,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    let qv = ValueId::new(ir.op_results(q).start);
    output(&mut ir, m, "q", qv);
    if with_add {
        // A tri-state driver that feeds logic has no lowering.
        let en = ir
            .add_op(m, OpSpec::Tristate { en: sel, data: a }, None, None)
            .unwrap();
        let en = ValueId::new(ir.op_results(en).start);
        let s = nary(&mut ir, m, OpKind::Not, &[en]);
        output(&mut ir, m, "s", s);
    }
    ir
}

/// The record of the elaboration for a hand-built Word IR: its last module is the top, as
/// The stage `lower` needs one (the inlining).
pub(crate) fn tops_of(w: &WordIr) -> sc_synth::Tops {
    let top = w
        .modules()
        .into_iter()
        .rfind(|&m| !w.is_library(m))
        .map(WModuleId::raw);
    sc_synth::Tops::new(&top.into_iter().collect::<Vec<_>>())
}

/// A context with default knobs, the library set if `libs`, and the Word IR if given.
fn ctx(reg: &Registry, libs: bool, word: Option<WordIr>) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // The tests run the self-checks (`run.self_check` is off by default).
    knobs.insert(
        "run.self_check".into(),
        craft_api::knob::KnobValue::Bool(true),
    );
    c.env.knobs = knobs;
    let mut t = c.db.begin();
    if libs {
        t.set_libs(sky130().clone()).unwrap();
    }
    if let Some(w) = word {
        link_sets(&mut t, &w, SETS);
        t.set_extension(Arc::new(tops_of(&w))).unwrap();
        t.set_extension(Arc::new(w)).unwrap();
    }
    let _ = t.commit("setup");
    c
}

/// The parameter-set links that the frontend stores for the Word IR that the tests build by hand:
/// `(module, definition)`. The tests name a second parameter set `<definition>_<k>`, and the link
/// is stated here, never read back from the spelling.
pub const SETS: &[(&str, &str)] = &[
    ("leaf_1", "leaf"),
    ("leaf_2", "leaf"),
    ("rleaf_1", "rleaf"),
    ("mid_1", "mid"),
];

/// Stores the links of `sets` whose two modules are in `word`, as `elaborate` does.
pub fn link_sets(t: &mut craft_db::Txn, word: &WordIr, sets: &[(&str, &str)]) {
    let names: std::collections::BTreeSet<&str> = word
        .modules()
        .into_iter()
        .map(|m| word.module_name(m))
        .collect();
    let links: Vec<(String, String)> = sets
        .iter()
        .filter(|(m, d)| names.contains(m) && names.contains(d))
        .map(|(m, d)| ((*m).to_owned(), (*d).to_owned()))
        .collect();
    if !links.is_empty() {
        let rec = t
            .design()
            .ext::<craft_db::HierRecord>(&craft_db::HIER)
            .cloned()
            .unwrap_or_default()
            .with_parameter_sets(&links);
        t.set_extension(Arc::new(rec)).unwrap();
    }
}

fn call(reg: &Registry, ctx: &mut Ctx, params: Value) -> Result<Value, Diagnostic> {
    crate::synth_check::stage(reg, ctx, "lower", params)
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

#[test]
fn knob_defaults() {
    let reg = registry();
    // The knobs the command reads are registered, with the defaults of the spec.
    let knob = |n: &str| reg.knob(n).unwrap().default.clone();
    assert_eq!(knob("check.sim_words"), KnobValue::Int(16));
    assert_eq!(knob("run.self_check"), KnobValue::Bool(false));
}

#[test]
fn lower_commits_the_bit_ir() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(word_design(false)));
    let before = c.db.snapshot().epoch;
    let out = call(&reg, &mut c, json!({})).unwrap();
    assert_eq!(out["modules"], 1);
    assert_eq!(out["flops"], 2);
    assert_eq!(out["latches"], 0);
    assert_eq!(out["cells"], 0);
    let bit = bit_of(&c).unwrap();
    let top = bit.modules()[0];
    assert_eq!(bit.module_name(top), "top");
    let flops = bit
        .nodes_of(top)
        .into_iter()
        .filter(|n| bit.node_kind(*n) == NodeKind::Dff)
        .count();
    assert_eq!(flops, 2);
    assert_ne!(c.db.snapshot().epoch, before);
    // The free value is refined by `refine_undef` and recorded, and the metrics are recorded.
    let rows: Vec<String> =
        c.db.snapshot()
            .design
            .ext::<craft_word::UndefRecords>(&craft_word::UNDEF_RECORDS)
            .unwrap()
            .rows()
            .iter()
            .map(ToString::to_string)
            .collect();
    assert_eq!(rows, ["// undef: top anchor 0 = const 0x0 : i2"]);
    // One undo removes the Bit IR.
    c.db.undo().unwrap();
    assert!(bit_of(&c).is_none());
}

/// Pins today's behaviour: no producer on the RTL path makes a datapath region, so a lowered
/// design has none (the frontend passes `None` to every `add_op`). The datapath work changes
/// this on purpose.
#[test]
fn the_rtl_path_creates_no_datapath_region() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(word_design(false)));
    call(&reg, &mut c, json!({})).unwrap();
    let snap = c.db.snapshot();
    assert_eq!(snap.design.dp_regions.len(), 0);
    let bit = bit_of(&c).unwrap();
    for m in bit.modules() {
        for n in bit.nodes_of(m) {
            assert_eq!(bit.node_dp_region(n), None);
        }
    }
}

#[test]
fn missing_inputs_are_syn0109_and_syn0110() {
    let reg = registry();
    let mut c = ctx(&reg, true, None);
    let e = call(&reg, &mut c, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0109");
    assert!(e.message.contains("elaborate"), "{}", e.message);
    let mut c = ctx(&reg, false, Some(word_design(false)));
    let before = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0110");
    assert!(e.message.contains("lib.load"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn an_error_leaves_the_design_as_it_was() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(word_design(true)));
    let before = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0105");
    assert!(
        e.message.contains("module top")
            && e.message.contains("the tri-state driver")
            && e.message.contains("feeds word.not"),
        "{}",
        e.message
    );
    assert_eq!(c.db.snapshot().epoch, before);
    assert!(bit_of(&c).is_none());
}

#[test]
fn self_check_off_is_syn0005() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(word_design(false)));
    c.env
        .knobs
        .insert("run.self_check".to_owned(), KnobValue::Bool(false));
    call(&reg, &mut c, json!({})).unwrap();
    let notes = emitted(&mut c);
    let off: Vec<_> = notes
        .iter()
        .filter(|d| d.code().as_str() == "SYN0005")
        .collect();
    // One note for each pass that ran: `retype_array_reg` and `flatten_array_reg` (the design has a register), the second `width_reduce`, `gvn` and `canonicalize`,
    // `refine_undef` (the design has a free value), `lower`, `port_constants` and `inline`. The second `ff_extract` takes only the registers that
    // `sroa` made, and the design has none.
    assert_eq!(off.len(), 9, "{notes:?}");
    assert!(
        off[0].message.contains("pass retype_array_reg "),
        "{}",
        off[0].message
    );
    assert!(
        off[1].message.contains("pass flatten_array_reg "),
        "{}",
        off[1].message
    );
    for (at, pass) in [(2, "width_reduce"), (3, "gvn"), (4, "canonicalize")] {
        assert!(
            off[at].message.contains(&format!("pass {pass} ")),
            "{}",
            off[at].message
        );
    }
    assert!(
        off[5].message.contains("pass refine_undef "),
        "{}",
        off[5].message
    );
    assert!(off[6].message.contains("pass lower "), "{}", off[6].message);
}

#[test]
fn sim_words_set_the_work_of_the_self_check() {
    let reg = registry();
    // The budget fits one word of patterns and not 65536 words.
    let run = |words: i64| {
        let mut c = ctx(&reg, true, Some(word_design(false)));
        c.env.job = Job::new(Some(100_000));
        c.env
            .knobs
            .insert("check.sim_words".to_owned(), KnobValue::Int(words));
        let before = c.db.snapshot().epoch;
        let r = call(&reg, &mut c, json!({}));
        (r, c.db.snapshot().epoch == before)
    };
    let (ok, unchanged) = run(1);
    ok.unwrap();
    assert!(!unchanged);
    let (err, unchanged) = run(65_536);
    assert_eq!(err.unwrap_err().code().as_str(), "KRN0002");
    assert!(unchanged);
}

#[test]
fn params_reject_unknown_fields() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(word_design(false)));
    assert!(call(&reg, &mut c, json!({"top": "x"})).is_err());
}

/// `word_design` and a second module `aux` that inverts its input.
fn two_modules() -> WordIr {
    let mut ir = word_design(false);
    let m = ir.add_module("aux").unwrap();
    let a = input(&mut ir, m, "a", 2);
    let n = nary(&mut ir, m, OpKind::Not, &[a]);
    output(&mut ir, m, "n", n);
    ir
}

/// Runs the command on `word` with the self-check on or off; gives the stream of the step.
fn live_events(word: WordIr, self_check: bool) -> Arc<crate::common::StreamLog> {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(word));
    c.env
        .knobs
        .insert("run.self_check".to_owned(), KnobValue::Bool(self_check));
    let log = Arc::new(crate::common::StreamLog::default());
    c.env.live = crate::common::live_to(&reg, "lower", "synthesize", &log);
    call(&reg, &mut c, json!({})).unwrap();
    log
}

#[test]
fn the_step_reports_its_phases_and_progress() {
    let events = live_events(two_modules(), true);
    // The phases open in order inside the phase of the stage, each closed before the next opens.
    assert_eq!(
        events.marks("lower"),
        [
            "+stage_lower",
            "+stage_lower/lower",
            "-stage_lower/lower",
            "+stage_lower/self_check",
            "-stage_lower/self_check",
            "+stage_lower/inline_plan",
            "-stage_lower/inline_plan",
            "+stage_lower/inline_build",
            "-stage_lower/inline_build",
            "+stage_lower/inline_check_sides",
            "-stage_lower/inline_check_sides",
            "+stage_lower/inline_check_hash",
            "-stage_lower/inline_check_hash",
            "+stage_lower/inline_check_cones",
            "-stage_lower/inline_check_cones",
            "+stage_lower/commit",
            "-stage_lower/commit",
            "-stage_lower",
        ]
    );
    // The counts by the phase that is open; the last one of `lower` and of `self_check` counts
    // all the modules.
    let mut open: Vec<(u64, String)> = Vec::new();
    let mut by_phase: Vec<(String, u64, u64)> = Vec::new();
    for e in events.events() {
        match e {
            sc_app::stream::StreamEvent::Open {
                id,
                span: sc_app::stream::SpanKind::Phase { name, .. },
                ..
            } => open.push((id, name)),
            sc_app::stream::StreamEvent::Close { id, .. } => open.retain(|(i, _)| *i != id),
            sc_app::stream::StreamEvent::Count { done, total, .. } => {
                let phase = open.last().map(|(_, n)| n.clone()).unwrap_or_default();
                by_phase.push((phase, done, total));
            }
            _ => {}
        }
    }
    assert!(events.counts().iter().all(|(unit, _, _)| unit == "modules"));
    for phase in ["lower", "self_check"] {
        let last = by_phase.iter().rfind(|(p, _, _)| p == phase);
        assert_eq!(
            last,
            Some(&(phase.to_owned(), 2, 2)),
            "{phase}: {by_phase:?}"
        );
    }
}

#[test]
fn without_the_self_check_the_phase_does_not_open() {
    let events = live_events(two_modules(), false);
    assert_eq!(
        events.marks("lower"),
        [
            "+stage_lower",
            "+stage_lower/lower",
            "-stage_lower/lower",
            "+stage_lower/inline_plan",
            "-stage_lower/inline_plan",
            "+stage_lower/inline_build",
            "-stage_lower/inline_build",
            "+stage_lower/commit",
            "-stage_lower/commit",
            "-stage_lower",
        ]
    );
}

#[test]
fn lower_and_self_check_name_the_module_they_work_on() {
    let events = live_events(two_modules(), true);
    let mut units = events.units();
    units.sort();
    let of = |phase: &str, key: &str| (phase.to_owned(), key.to_owned());
    assert_eq!(
        units,
        [
            of("lower", "aux"),
            of("lower", "top"),
            of("self_check", "aux"),
            of("self_check", "top"),
        ]
    );
}

/// `design.block` on a definition with two parameter sets (`leaf` and `leaf_1`): one
/// The stage `lower` applies both, and `tops.applied` lists them.
#[test]
fn a_block_over_two_parameter_sets_is_applied_by_one_lower() {
    let reg = registry();
    let mut ir = WordIr::new();
    let mut ids = Vec::new();
    for name in ["leaf", "leaf_1", "other"] {
        let m = ir.add_module(name).unwrap();
        let a = input(&mut ir, m, "a", 2);
        let n = nary(&mut ir, m, OpKind::Not, &[a]);
        output(&mut ir, m, "n", n);
        ids.push(m.raw());
    }
    let mut c = ctx(&reg, true, Some(ir));
    crate::synth_check::call(&reg, &mut c, "design.block", json!({"module": "leaf"})).unwrap();
    call(&reg, &mut c, json!({})).unwrap();
    let snap = c.db.snapshot();
    let tops = snap.design.ext::<sc_synth::Tops>(&sc_synth::TOPS).unwrap();
    assert_eq!(tops.applied(), [ids[0], ids[1]]);
}

/// A four-step priority chain `c[k] = g[k] | (p[k] & c[k-1])` and `-x` over four bits.
fn chain_design() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let g = input(&mut ir, m, "g", 4);
    let p = input(&mut ir, m, "p", 4);
    let cin = input(&mut ir, m, "cin", 1);
    let bit = |ir: &mut WordIr, v: ValueId, low: u32| {
        let op = ir
            .add_op(
                m,
                OpSpec::Extract {
                    a: v,
                    low,
                    width: 1,
                },
                None,
                None,
            )
            .unwrap();
        ValueId::new(ir.op_results(op).start)
    };
    let mut prev = cin;
    let mut cs = Vec::new();
    for k in 0..4 {
        let (gk, pk) = (bit(&mut ir, g, k), bit(&mut ir, p, k));
        let a = nary(&mut ir, m, OpKind::And, &[pk, prev]);
        prev = nary(&mut ir, m, OpKind::Or, &[gk, a]);
        cs.push(prev);
    }
    cs.reverse();
    let all = nary(&mut ir, m, OpKind::Concat, &cs);
    output(&mut ir, m, "c", all);
    let neg = nary(&mut ir, m, OpKind::Neg, &[g]);
    output(&mut ir, m, "n", neg);
    ir
}

#[test]
fn the_step_counts_the_chains_and_patterns_and_maps_their_area() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(chain_design()));
    for knob in ["synth.word.count_scans", "synth.word.scan_area"] {
        c.env.knobs.insert(knob.to_owned(), KnobValue::Bool(true));
    }
    let out = call(&reg, &mut c, json!({})).unwrap();
    let s = &out["scans"];
    assert_eq!(s["groups"], 1, "{s}");
    assert_eq!(s["general"], 1, "{s}");
    assert_eq!(s["steps"], 4, "{s}");
    assert_eq!(s["steps_4_7"], 1, "{s}");
    assert_eq!(s["neg"], 1, "{s}");
    assert_eq!(s["pattern_bits"], 4, "{s}");
    assert!(s["chain_area_um2"].as_f64().unwrap() > 0.0, "{s}");
    assert!(s["pattern_area_um2"].as_f64().unwrap() > 0.0, "{s}");
}

#[test]
fn the_count_is_off_by_default() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(chain_design()));
    let out = call(&reg, &mut c, json!({})).unwrap();
    assert!(out.get("scans").is_none(), "{out}");
}

#[test]
fn a_synthesize_window_with_no_stage_is_app1461() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(word_design(false)));
    // `buffer` runs only with `buffering` full.
    let e = crate::synth_check::call(
        &reg,
        &mut c,
        "synthesize",
        json!({"from": "buffer", "to": "buffer", "buffering": "off"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "APP1461", "{e:?}");
    assert!(e.message.contains("Buffer"), "{}", e.message);
}

#[test]
fn def_out_without_a_buffer_stage_is_app1464() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(word_design(false)));
    let e = crate::synth_check::call(
        &reg,
        &mut c,
        "synthesize",
        json!({"to": "map", "def_out": "trial.def"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "APP1464", "{e:?}");
    assert!(e.message.contains("def_out"), "{}", e.message);
    assert!(bit_of(&c).is_none(), "nothing ran: {e:?}");
}

#[test]
fn a_failed_later_stage_of_synthesize_restores_the_design() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(word_design(false)));
    // The design has no frozen Word IR, so `dce` fails after `lower` committed the Bit IR.
    let e = crate::synth_check::call(
        &reg,
        &mut c,
        "synthesize",
        json!({"from": "lower", "to": "map"}),
    )
    .unwrap_err();
    assert!(
        bit_of(&c).is_none(),
        "the Bit IR of the first stage stayed: {e:?}"
    );
    assert_eq!(e.code().as_str(), "SYN1116", "{e:?}");
}

fn master_pin(
    name: &str,
    dir: craft_db::library::PinDirection,
    function: Option<craft_db::library::Function>,
) -> craft_db::library::MasterPin {
    craft_db::library::MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.into(),
        direction: dir,
        use_: craft_db::library::PinUse::Signal,
        cap_ff: 1.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function,
        three_state: None,
        thresholds: craft_db::library::PinThresholds::default(),
        shapes: Vec::new(),
        pad: None,
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
    }
}

fn tt_fn(vars: &[u16], bits: u64) -> craft_db::library::Function {
    craft_db::library::Function::TruthTable {
        vars: vars
            .iter()
            .map(|&v| craft_db::library::FnVar::Pin(v))
            .collect(),
        bits,
    }
}

fn timing_arc(
    from: u16,
    to: u16,
    kind: craft_db::library::ArcKind,
) -> craft_db::library::TimingArc {
    craft_db::library::TimingArc {
        from,
        to,
        kind,
        sense: craft_db::library::Sense::Positive,
        when: None,
        tables: Arc::default(),
        fit: None,
        sdf: None,
    }
}

/// The library `extra` with two masters, each a footprint of its own, on the layers and sites of
/// `first`.
fn two_master_library(
    first: &craft_db::library::Library,
    masters: Vec<craft_db::library::Master>,
) -> craft_db::library::Library {
    use craft_db::library::{DelayKind, Footprint, Library};

    Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: craft_db::library::RouteRules::default(),
        name: "extra".into(),
        dbu_per_micron: first.dbu_per_micron,
        manufacturing_grid: first.manufacturing_grid,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: craft_db::library::Thresholds::default(),
        design_rules: craft_db::library::DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: first.layers.clone(),
        sites: first.sites.clone(),
        masters,
        families: Vec::new(),
        footprints: vec![
            Footprint {
                members: vec![craft_core::id::LibCellId::new(0)],
            },
            Footprint {
                members: vec![craft_core::id::LibCellId::new(1)],
            },
        ],
    }
}

/// `sky130` plus `PADBUS` (input bus, constant `1`/`0` ties, `inout PAD`) and `NOARCS` (a
/// black box with Liberty data but no `function` and no timing arcs).
fn sky130_with_pad_and_no_arcs() -> LibSet {
    use craft_db::library::{ArcKind, Master, MasterBus, MasterClass, PinDirection, Symmetry};

    let base = sky130();
    let first = &*base.libs[0].library;
    // `Library::validate` requires pins of each master to stay sorted by name.
    let mut pad_pin = master_pin("PAD", PinDirection::Inout, Some(tt_fn(&[6], 0b10)));
    pad_pin.three_state = Some(tt_fn(&[5], 0b10));
    let pins_pad = vec![
        master_pin("DM[0]", PinDirection::Input, None),    // 0
        master_pin("DM[1]", PinDirection::Input, None),    // 1
        master_pin("ENABLE_H", PinDirection::Input, None), // 2
        master_pin("IN", PinDirection::Output, Some(tt_fn(&[7, 4], 0b0010))), // 3
        master_pin("INP_DIS", PinDirection::Input, None),  // 4
        master_pin("OE_N", PinDirection::Input, None),     // 5
        master_pin("OUT", PinDirection::Input, None),      // 6
        pad_pin,                                           // 7
        master_pin("TIE_HI", PinDirection::Output, Some(tt_fn(&[], 1))), // 8
    ];
    let mut pad_master = Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: "PADBUS".into(),
        class: MasterClass::Block,
        size: craft_core::geom::Point { x: 1, y: 1 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(10.0),
        dont_use: true,
        special: Vec::new(),
        has_liberty: true,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: vec![MasterBus {
            name: "DM".into(),
            pins: vec![1, 0],
        }],
        pins: pins_pad,
        obstructions: Vec::new(),
        seq: None,
        arcs: vec![
            timing_arc(4, 3, ArcKind::Combinational),
            timing_arc(7, 3, ArcKind::Combinational),
            timing_arc(6, 7, ArcKind::Combinational),
            timing_arc(5, 7, ArcKind::ThreeStateEnable),
        ],
        family: None,
        footprint: craft_core::id::FootprintId::new(1),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
    };
    let no_arcs_master = Master {
        name: "NOARCS".into(),
        pins: vec![
            master_pin("A", PinDirection::Input, None),
            master_pin("Y", PinDirection::Output, None),
        ],
        buses: Vec::new(),
        arcs: Vec::new(),
        footprint: craft_core::id::FootprintId::new(0),
        ..pad_master.clone()
    };
    pad_master.footprint = craft_core::id::FootprintId::new(1);
    let extra = two_master_library(first, vec![no_arcs_master, pad_master]);
    let extra_loaded = LoadedLib {
        path: "extra".to_owned(),
        digest: [1; 32],
        library: Arc::new(extra),
    };
    LibSet::from_libraries("tt", vec![base.libs[0].clone(), extra_loaded]).unwrap()
}

fn frontend_word(
    libs: &LibSet,
    black_boxes: &[craft_frontend::lower::BlackBox],
    build_fn: impl FnOnce(&mut craft_frontend::exchange::build::ExBuilder) -> u32,
) -> WordIr {
    let mut b = craft_frontend::exchange::build::ExBuilder::new();
    let top = build_fn(&mut b);
    let ex = b.finish(&[top]);
    let opts = craft_frontend::lower::LowerOptions {
        array_warn_bits: 4096,
        unroll_limit: 65536,
    };
    let l =
        craft_frontend::lower::lower_black_boxes(&ex, &opts, Some(libs), black_boxes, &|| Ok(()))
            .unwrap_or_else(|d| panic!("{d:#?}"));
    l.ir
}

#[test]
fn a_pad_cell_with_input_bus_constant_ties_and_bidir_pad_lowers_cleanly() {
    use craft_frontend::exchange::model::{BinOp, VarKind};

    let libs = sky130_with_pad_and_no_arcs();
    let bbs = [craft_frontend::lower::BlackBox {
        module: "PADBUS".to_owned(),
        parameters: Vec::new(),
        ignore: Vec::new(),
        cell: "PADBUS".to_owned(),
    }];
    let word = frontend_word(&libs, &bbs, |b| {
        let t1 = b.bits(1, false, false);
        let t2 = b.bits(2, false, false);
        let mut pad = b.module("PADBUS");
        pad.input("DM", t2);
        pad.input("ENABLE_H", t1);
        pad.input("INP_DIS", t1);
        pad.input("OE_N", t1);
        pad.input("OUT", t1);
        pad.output("IN", t1);
        pad.output("TIE_HI", t1);
        pad.inout("PAD", t1);
        let pad_mod = pad.done();

        let mut m = b.module("top");
        let dm = m.input("dm", t2);
        let dis = m.input("dis", t1);
        let io = m.inout("io", t1);
        let rx = m.output("rx", t1);

        let tie = m.var("tie", VarKind::Wire, t1);
        let pin_in = m.var("pin_in", VarKind::Wire, t1);
        let data_fb = m.var("data_fb", VarKind::Wire, t1);
        let enable_fb = m.var("enable_fb", VarKind::Wire, t1);

        let (rt, rd) = (m.refv(tie), m.refv(dis));
        let en_expr = m.binary(BinOp::And, rt, rd);
        let w_data = m.refv(data_fb);
        let r_in = m.refv(pin_in);
        let dis_expr = m.refv(dis);
        let o_expr = m.binary(BinOp::And, r_in, dis_expr);
        m.assign(w_data, o_expr);
        let w_en = m.refv(enable_fb);
        let r_in2 = m.refv(pin_in);
        m.assign(w_en, r_in2);

        let dm_pin = m.refv(dm);
        let dis_pin = m.refv(dis);
        let en_pin = m.refv(enable_fb);
        let data_pin = m.refv(data_fb);
        let pad_pin = m.refv(io);
        let in_pin = m.refv(pin_in);
        let tie_pin = m.refv(tie);
        m.inst(
            "u_pad",
            pad_mod,
            &[
                Some(dm_pin),
                Some(en_expr),
                Some(dis_pin),
                Some(en_pin),
                Some(data_pin),
                Some(in_pin),
                Some(tie_pin),
                Some(pad_pin),
            ],
        );
        let lrx = m.refv(rx);
        let rpin_in2 = m.refv(pin_in);
        m.assign(lrx, rpin_in2);
        m.done()
    });

    let reg = registry();
    let mut c = ctx(&reg, false, None);
    let mut t = c.db.begin();
    t.set_libs(libs).unwrap();
    t.set_extension(Arc::new(tops_of(&word))).unwrap();
    t.set_extension(Arc::new(word)).unwrap();
    let _ = t.commit("setup");

    let out = call(&reg, &mut c, json!({})).unwrap();
    assert_eq!(out["modules"], 1);
    let diags = emitted(&mut c);
    assert!(
        diags
            .iter()
            .all(|d| d.severity() != craft_api::diag::Severity::Error),
        "{diags:?}"
    );
    assert!(
        diags
            .iter()
            .all(|d| !matches!(d.code().as_str(), "BIT0103" | "BIT0128" | "SYN1012")),
        "{diags:?}"
    );
}

#[test]
fn a_cycle_through_an_un_arced_black_box_emits_bit0128_even_with_self_check_off() {
    use craft_frontend::exchange::model::{BinOp, VarKind};

    let libs = sky130_with_pad_and_no_arcs();
    let word = frontend_word(&libs, &[], |b| {
        let mut m = b.module("top");
        let t1 = m.bits(1, false, false);
        let x = m.input("x", t1);
        let out = m.output("out", t1);
        let yw = m.var("yw", VarKind::Wire, t1);
        let aw = m.var("aw", VarKind::Wire, t1);

        let rx = m.refv(x);
        let ry = m.refv(yw);
        let gate = m.binary(BinOp::And, rx, ry);
        let la = m.refv(aw);
        m.assign(la, gate);

        let ra = m.refv(aw);
        let ry2 = m.refv(yw);
        m.inst_library("u_na", "NOARCS", &[("A", Some(ra)), ("Y", Some(ry2))]);

        let lo = m.refv(out);
        let ry3 = m.refv(yw);
        m.assign(lo, ry3);
        m.done()
    });

    let reg = registry();
    let mut c = ctx(&reg, false, None);
    c.env
        .knobs
        .insert("run.self_check".to_owned(), KnobValue::Bool(false));
    let mut t = c.db.begin();
    t.set_libs(libs).unwrap();
    t.set_extension(Arc::new(tops_of(&word))).unwrap();
    t.set_extension(Arc::new(word)).unwrap();
    let _ = t.commit("setup");

    call(&reg, &mut c, json!({})).unwrap();
    let diags = emitted(&mut c);
    let syn1012: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "SYN1012")
        .collect();
    let bit0128: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "BIT0128")
        .collect();
    assert_eq!(syn1012.len(), 1, "{diags:?}");
    assert!(
        syn1012[0].message.contains("`NOARCS`"),
        "{}",
        syn1012[0].message
    );
    assert_eq!(bit0128.len(), 1, "{diags:?}");
    assert!(
        bit0128[0].message.contains("u_na output 0"),
        "{}",
        bit0128[0].message
    );
}

/// What the stage recorded as copied after a run with the pipeline `names` (`None`: the default).
fn copied_after(names: Option<&[&str]>) -> bool {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(word_design(false)));
    if let Some(names) = names {
        c.env.pipeline = Some(Arc::new(craft_api::pipeline::PipelinePlan {
            passes: names
                .iter()
                .map(|n| craft_api::pipeline::PassPlan {
                    name: (*n).to_owned(),
                    options: Vec::new(),
                    defaults: Vec::new(),
                })
                .collect(),
        }));
    }
    call(&reg, &mut c, json!({})).unwrap();
    c.db.snapshot()
        .design
        .ext::<sc_synth::Tops>(&sc_synth::TOPS)
        .is_some_and(sc_synth::Tops::copied)
}

#[test]
fn a_pipeline_without_inline_records_no_copy() {
    // The default plan runs the copy and records it.
    assert!(copied_after(None));
    // The choice is a pass: leaving `inline` out copies nothing, so nothing is recorded as
    // copied (the golden side of `synth.check` then makes no copy either).
    assert!(!copied_after(Some(&[
        "refine_undef",
        "lower",
        "port_constants"
    ])));
    assert!(copied_after(Some(&["refine_undef", "lower", "inline"])));
}

/// A repeatable pass named twice in the pipeline of the stage records its counts under names
/// with its occurrence (`lower.gvn.merged`, `lower.gvn.1.merged`), so the two entries never
/// record one name.
#[test]
fn a_pass_named_twice_records_its_counts_by_occurrence() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(word_design(false)));
    c.env.pipeline = Some(Arc::new(craft_api::pipeline::PipelinePlan {
        passes: ["width_reduce", "gvn", "gvn", "refine_undef", "lower"]
            .iter()
            .map(|n| craft_api::pipeline::PassPlan {
                name: (*n).to_owned(),
                options: Vec::new(),
                defaults: Vec::new(),
            })
            .collect(),
    }));
    call(&reg, &mut c, json!({})).unwrap();
    let names: Vec<String> = c
        .env
        .events
        .take_sorted()
        .1
        .into_iter()
        .map(|m| m.name)
        .collect();
    for want in [
        "lower.width_reduce.visited",
        "lower.gvn.merged",
        "lower.gvn.1.merged",
    ] {
        assert!(names.iter().any(|n| n == want), "{want}: {names:?}");
    }
    let count = |n: &str| names.iter().filter(|m| m.as_str() == n).count();
    assert_eq!(count("lower.gvn.merged"), 1, "{names:?}");
}
