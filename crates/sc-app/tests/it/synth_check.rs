//! `synth.check`: the netlist against the frozen Word IR, through the whole flow with the fake
//! slang worker (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    reason = "test code"
)]

use craft_api::command::CommandKind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crate::common::StreamLog;

use craft_api::diag::Diagnostic;
use craft_api::fact::{Fact, SYNTH_CONTRACTS};
use craft_api::knob::{KnobValue, KnobValues};
use craft_cmd_base::BuildId;
use craft_core::id::{InstId, NetId};
use craft_core::names::NameLookup;
use craft_db::{Db, LibSet, LoadedLib};
use craft_kernel::Ctx;
use sc_app::Registry;
use sc_libbuild::{LibInputs, SourceFile, build};
use serde_json::{Value, json};

const SLANG: &str = env!("CARGO_BIN_EXE_sc-app-fake-slang");
fn frontend_tests() -> String {
    format!("{}/../craft-frontend/tests", crate::manifest_dir())
}
fn rtl() -> String {
    format!("{}/../craft-frontend/tests/rtl", crate::manifest_dir())
}

pub(crate) fn registry() -> Arc<Registry> {
    let build = BuildId::from_parts("0.0.0", Some("0123456789abcdef"), false);
    Arc::new(Registry::standard(&build).unwrap())
}

fn file(path: &Path) -> SourceFile {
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

/// The fake slang, pinned in a workers file.
pub(crate) struct Rig {
    _dir: tempfile::TempDir,
    workers: craft_worker::Workers,
    scratch: PathBuf,
    root: PathBuf,
}

impl Rig {
    /// Gives `c` the workers of the rig.
    pub(crate) fn attach(&self, c: &mut Ctx) {
        c.env.provided.put(Arc::new(self.workers.clone()));
        c.env.scratch = Some(self.scratch.clone());
    }
}

pub(crate) fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let pin = |bin: &Path| {
        let digest = blake3::hash(&std::fs::read(bin).unwrap())
            .to_hex()
            .to_string();
        json!({"path": bin.display().to_string(), "version": "fake", "blake3": digest})
    };
    let manifest = dir.path().join("workers.json");
    let text = json!({
        "format": 1,
        "workers": {"slang": pin(Path::new(SLANG))}
    });
    std::fs::write(&manifest, text.to_string()).unwrap();
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    let root = dir.path().to_path_buf();
    Rig {
        workers: craft_worker::Workers::from_manifest(&manifest).unwrap(),
        _dir: dir,
        scratch,
        root,
    }
}

pub(crate) fn ctx(reg: &Registry, rig: Option<&Rig>, libs: bool) -> Ctx {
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
    // Timing-driven placement is on by default. Tests that read constraints and place expect the
    // unweighted placement.
    knobs.insert("place.timing.enabled".to_owned(), KnobValue::Bool(false));
    c.env.knobs = knobs;
    if let Some(r) = rig {
        c.env.provided.put(Arc::new(r.workers.clone()));
        c.env.scratch = Some(r.scratch.clone());
    }
    if libs {
        let mut t = c.db.begin();
        t.set_libs(sky130().clone()).unwrap();
        let _ = t.commit("libs");
    }
    c
}

pub(crate) fn call(
    reg: &Registry,
    c: &mut Ctx,
    id: &str,
    params: Value,
) -> Result<Value, Diagnostic> {
    match id {
        "buffer_trees" => pass_phase(reg, c, "trees", "trees_select", "select", &params),
        "remove_buffers" => pass_phase(reg, c, "unbuffer", "unbuffer_scope", "scope", &params),
        // The stages `buffer` and `logical_trees` of `synthesize`, each as a window of its own.
        "buffer" => stage(reg, c, "buffer", params),
        "logical_trees" => stage(reg, c, "logical_trees", json!({"buffering": "logical"})),
        _ => reg.command(id).unwrap().run_json(c, params),
    }
}

/// Runs the pass of the phase `phase` of `optimize` (`buffer_trees` is `trees`,
/// `remove_buffers` is `unbuffer`) alone: its option `option` is the parameter `param` of
/// `optimize`. The result is what the pass reports.
fn pass_phase(
    reg: &Registry,
    c: &mut Ctx,
    phase: &str,
    param: &str,
    option: &str,
    options: &Value,
) -> Result<Value, Diagnostic> {
    let mut p = serde_json::json!({ "phases": [phase] });
    if let Some(v) = options.get(option) {
        p[param] = v.clone();
    }
    let mut out = reg.command("optimize").unwrap().run_json(c, p)?;
    Ok(out["phases"][0][phase].take())
}

/// Runs the stage `name` of `synthesize` (`lower`, `dce`, `logic_opt`, `clock_gating`,
/// `datapath`, `map`, `uniquify`, `scan`, `ties`) as a window of that stage alone, with the
/// other parameters of `synthesize` in `params` (`scan`, `scan_ports`), and returns the output
/// of the stage. The stages are not commands: a window of `synthesize` is how a test runs one.
#[allow(
    clippy::needless_pass_by_value,
    reason = "the params of a test call are a `json!` literal at every call site"
)]
pub(crate) fn stage(
    reg: &Registry,
    c: &mut Ctx,
    name: &str,
    params: Value,
) -> Result<Value, Diagnostic> {
    // The pass runner reads the knobs of the passes: a context that has none gets the defaults.
    for k in reg.knobs() {
        if c.env.knobs.get(&k.name).is_none() {
            c.env.knobs.insert(k.name.clone(), k.default.clone());
        }
    }
    let mut window = json!({"from": name, "to": name});
    if let Some(extra) = params.as_object() {
        window.as_object_mut().unwrap().extend(extra.clone());
    }
    let out = reg.command("synthesize").unwrap().run_json(c, window)?;
    Ok(out[name].clone())
}

/// Gives the instances `names` the keep flag (`(* keep *)` in the RTL): the one mark that every
/// step reads like `set_dont_touch`. Used by the honour-the-mark tests.
pub(crate) fn keep(c: &mut Ctx, names: &[&str]) {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let mut t = c.db.begin();
    for n in names {
        let i = (0..d.insts.len())
            .map(InstId::new)
            .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == *n)
            .unwrap_or_else(|| panic!("no instance {n}"));
        t.set_inst_keep(i, true).unwrap();
    }
    let _ = t.commit("keep");
}

pub(crate) fn emitted(c: &mut Ctx) -> Vec<Diagnostic> {
    c.env
        .events
        .take_sorted()
        .0
        .into_iter()
        .map(|(_, _, d)| d)
        .collect()
}

/// Reads the register `ff_async_reset` through the fake slang, elaborates, lowers, optimises
/// and maps it.
pub(crate) fn flow(reg: &Registry, rig: &Rig) -> Ctx {
    flow_live(reg, rig, None)
}

/// `flow` of the module `top`, read from `<top>.sv` with its recorded exchange.
pub(crate) fn flow_of(reg: &Registry, rig: &Rig, top: &str) -> Ctx {
    flow_top(reg, rig, top, None)
}

/// `flow` with the live events of the last four steps going to `listener`.
#[allow(
    clippy::needless_pass_by_value,
    reason = "test helper; callers hand over the listener"
)]
fn flow_live(reg: &Registry, rig: &Rig, listener: Option<Arc<StreamLog>>) -> Ctx {
    flow_top(reg, rig, "ff_async_reset", listener)
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "test helper; callers hand over the listener"
)]
fn flow_top(reg: &Registry, rig: &Rig, top: &str, listener: Option<Arc<StreamLog>>) -> Ctx {
    flow_with(
        reg,
        rig,
        top,
        &["lower", "dce", "logic_opt", "map"],
        &[],
        listener,
    )
}

/// The flow of `flow_top` with the given steps and the knobs `set` (name and value) from the
/// start.
#[allow(
    clippy::needless_pass_by_value,
    reason = "test helper; callers hand over the listener"
)]
pub(crate) fn flow_with(
    reg: &Registry,
    rig: &Rig,
    top: &str,
    steps: &[&str],
    set: &[(&str, KnobValue)],
    listener: Option<Arc<StreamLog>>,
) -> Ctx {
    let mut c = ctx(reg, Some(rig), true);
    for (name, v) in set {
        c.env.knobs.insert((*name).to_owned(), v.clone());
    }
    let sv = format!("{}/{top}.sv", rtl());
    let recorded = std::fs::read(format!("{}/exchange/{top}.json", frontend_tests())).unwrap();
    std::fs::create_dir_all(rig.root.join("fake")).unwrap();
    let ex = rig.root.join("fake/exchange.json");
    std::fs::write(&ex, recorded).unwrap();
    let read = json!({
        "sources": [sv],
        "headers": [ex],
        "roots": [
            format!("sc-fake={}", rig.root.join("fake").display()),
            format!("src={}", rtl()),
        ],
        "compilation_unit": "single",
    });
    call(reg, &mut c, "read", read).unwrap();
    call(
        reg,
        &mut c,
        "elaborate",
        json!({"top": [top], "parameters": []}),
    )
    .unwrap();
    for id in steps.iter().copied() {
        if let Some(l) = &listener {
            c.env.live = crate::common::live_to(reg, id, "synthesize", l);
            c.env.events.set_live(c.env.live.clone());
            id.clone_into(&mut c.env.step);
        }
        stage(reg, &mut c, id, json!({})).unwrap();
    }
    let _ = emitted(&mut c);
    c
}

#[test]
fn contract_and_knobs() {
    let reg = registry();
    let m = reg.command("synth.check").unwrap().meta();
    let row = SYNTH_CONTRACTS
        .iter()
        .find(|r| r.command == "synth.check")
        .unwrap();
    assert_eq!(m.requires, row.requires);
    assert_eq!(m.requires, [Fact::Rtl, Fact::Netlist]);
    assert!(m.provides.is_empty());
    assert_eq!(
        m.knobs,
        [
            "synth",
            "run.self_check",
            "datapath",
            "check",
            "sat",
            "equiv.resets",
            "equiv.clock",
            "equiv.reset_steps"
        ]
    );
    assert_eq!(m.kind, CommandKind::Query);
    assert!(
        m.description.contains("cargo xtask bench sec")
            && m.description.contains("not the sign-off verdict"),
        "{}",
        m.description
    );
}

#[test]
fn check_passes_after_flow() {
    let reg = registry();
    let r = rig();
    let mut c = flow(&reg, &r);
    let before = c.db.snapshot().epoch;
    let out = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(out["modules"], 1, "{out}");
    assert_eq!(out["registers"], 16, "{out}");
    assert_eq!(out["unread_registers"], 0, "{out}");
    assert_eq!(out["outputs"], 64, "{out}");
    assert_eq!(c.db.snapshot().epoch, before, "a query changes nothing");
    assert!(emitted(&mut c).is_empty());
}

#[test]
fn check_fails_on_edited_netlist() {
    let reg = registry();
    let r = rig();
    let mut c = flow(&reg, &r);
    // The data pin of the flop `q_reg[0]` moves to another net.
    let mut t = c.db.begin();
    let d = t.design();
    let (pin, net) = (0..d.insts.len())
        .filter(|&i| *d.insts.alive.get(i))
        .filter(|&i| d.inst_name(i) == "q_reg[0]")
        .flat_map(|i| d.pins_of(InstId::new(i)))
        .find(|p| d.name(*d.pins.port.get(p.raw())) == "D")
        .map(|p| (p, d.pins.net.get(p.raw()).unwrap()))
        .expect("flop q_reg[0] with a D pin");
    let other = (0..d.nets.len())
        .map(NetId::new)
        .find(|n| *d.nets.alive.get(n.raw()) && *n != net && d.nets.constant_of(*n).is_none())
        .unwrap();
    t.connect(pin, Some(other)).unwrap();
    let _ = t.commit("edit");
    let epoch = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "CHK0001", "{e:?}");
    assert!(
        e.message
            .starts_with("synth.check: module ff_async_reset: output `"),
        "{}",
        e.message
    );
    assert_eq!(e.payload["pass"], "synth.check");
    assert_eq!(e.payload["module"], "ff_async_reset");
    assert_eq!(c.db.snapshot().epoch, epoch);
}

#[test]
fn missing_golden_is_error() {
    let reg = registry();
    let mut c = ctx(&reg, None, true);
    let e = call(&reg, &mut c, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0532");
    assert_eq!(
        e.message,
        "the design holds no frozen Word IR: run `elaborate` first"
    );
}

#[test]
fn a_design_without_libraries_is_syn0110() {
    let reg = registry();
    let r = rig();
    let c = flow(&reg, &r);
    // A design with a golden and without libraries: a new database with the Word IR only.
    let golden =
        c.db.snapshot()
            .design
            .ext::<craft_word::WordIr>(&craft_word::WORD_GOLDEN)
            .unwrap()
            .clone();
    let mut bare = ctx(&reg, None, false);
    let mut t = bare.db.begin();
    t.set_extension(Arc::new(golden)).unwrap();
    let _ = t.commit("golden");
    let e = call(&reg, &mut bare, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0110", "{e:?}");
}

/// Removes the literal table that the stage `map` stored, as for a netlist that was read: the
/// check then has no hints.
fn without_table(c: &mut Ctx) {
    let mut t = c.db.begin();
    t.remove_extension(&sc_synth::LIT_NETS);
    let _ = t.commit("drop the table");
}

#[test]
fn an_undecided_output_is_a_warning_and_a_count_and_the_query_ends_ok() {
    // Multiplexers mapped to cells: structural hashing does not reach every output, and a
    // budget of 0 without escalation leaves the rest open.
    let reg = registry();
    let r = rig();
    let mut c = flow_of(&reg, &r, "comb_if_case");
    c.env
        .knobs
        .insert("sat.inproc_conflicts".into(), KnobValue::Int(0));
    c.env
        .knobs
        .insert("check.escalation_conflicts".into(), KnobValue::Int(0));
    c.env
        .knobs
        .insert("check.local_match".into(), KnobValue::Bool(false));
    without_table(&mut c);
    let out = call(&reg, &mut c, "synth.check", json!({})).unwrap();
    let unproved = out["outputs_unproved"].as_u64().unwrap();
    assert!(unproved > 0, "{out}");
    assert_eq!(out["outputs_different"], 0);
    assert_eq!(
        out["outputs_proved"].as_u64().unwrap() + unproved,
        out["outputs"].as_u64().unwrap(),
        "{out}"
    );
    let warnings = emitted(&mut c);
    let open = warnings
        .iter()
        .filter(|d| d.code().as_str() == "CHK0002")
        .count();
    assert_eq!(open as u64, unproved);
    assert!(warnings.iter().any(|d| d.code().as_str() == "SYN0543"));
}

#[test]
fn the_stored_table_decides_what_the_budget_leaves_open() {
    // The budget of `an_undecided_output_fails_the_query`, with the literal table that
    // The stage `map` stored: each cell output is asked first against the node it was written for
    // and proved by its truth table, so the query passes without escalation.
    let reg = registry();
    let r = rig();
    let mut c = flow(&reg, &r);
    for (k, v) in [
        ("sat.inproc_conflicts", KnobValue::Int(0)),
        ("check.escalation_conflicts", KnobValue::Int(0)),
        ("check.local_match", KnobValue::Bool(false)),
    ] {
        c.env.knobs.insert(k.into(), v);
    }
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert!(
        emitted(&mut c)
            .iter()
            .all(|d| d.code().as_str() != "CHK0002")
    );
}

#[test]
fn the_escalation_decides_what_the_first_budget_leaves_open() {
    // The same budget as above decides nothing, and the rounds of doubled budgets decide
    // every output, so the query passes (local matching off and no hints, so only SAT
    // decides).
    let reg = registry();
    let r = rig();
    let mut c = flow(&reg, &r);
    without_table(&mut c);
    c.env
        .knobs
        .insert("sat.inproc_conflicts".into(), KnobValue::Int(0));
    c.env
        .knobs
        .insert("check.local_match".into(), KnobValue::Bool(false));
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert!(
        emitted(&mut c)
            .iter()
            .all(|d| d.code().as_str() != "CHK0002")
    );
}

#[test]
fn local_matching_decides_without_sat() {
    // The same budget and no escalation: local matching (on by default) proves every
    // output by the functions of the netlist cells over merged points.
    let reg = registry();
    let r = rig();
    let mut c = flow(&reg, &r);
    c.env
        .knobs
        .insert("sat.inproc_conflicts".into(), KnobValue::Int(0));
    c.env
        .knobs
        .insert("check.escalation_conflicts".into(), KnobValue::Int(0));
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert!(
        emitted(&mut c)
            .iter()
            .all(|d| d.code().as_str() != "CHK0002")
    );
}

#[test]
fn a_golden_that_fails_the_verifier_is_syn0006() {
    use craft_word::{OpKind, OpSpec, ValueId, WordIr};
    let reg = registry();
    // A combinational loop: an `and` that reads its own result.
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = ir
        .add_op(
            m,
            OpSpec::Input {
                name: "a",
                width: 1,
            },
            None,
            None,
        )
        .unwrap();
    let a = ValueId::new(ir.op_results(a).start);
    let and = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::And,
                args: &[a, a],
            },
            None,
            None,
        )
        .unwrap();
    let v = ValueId::new(ir.op_results(and).start);
    ir.set_arg(and, 1, v).unwrap();
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: v,
        },
        None,
        None,
    )
    .unwrap();
    let mut c = ctx(&reg, None, true);
    let mut t = c.db.begin();
    t.set_extension(Arc::new(ir.golden())).unwrap();
    let _ = t.commit("golden");
    let epoch = c.db.snapshot().epoch;
    let e = call(&reg, &mut c, "synth.check", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0006", "{e:?}");
    assert_eq!(
        e.message,
        "the frozen Word IR of synth.check fails the verifier with 1 errors"
    );
    let diags = emitted(&mut c);
    assert_eq!(diags.len(), 1, "{diags:?}");
    assert!(diags[0].code().as_str().starts_with("WRD"), "{diags:?}");
    assert_eq!(c.db.snapshot().epoch, epoch);
}

/// The phases of the pass `late_cofactor` among `phases`, directly inside the phase `stage` of
/// the stage that runs it.
fn late_phases<'a>(phases: &'a [String], stage: &str) -> Vec<&'a str> {
    let head = format!("{stage}/late_cofactor");
    phases
        .iter()
        .map(String::as_str)
        .filter(|p| p.starts_with(&head) && p.matches('/').count() == 1)
        .collect()
}

#[test]
fn synth_steps_send_their_summaries_and_phases() {
    let reg = registry();
    let r = rig();
    let live = Arc::new(StreamLog::default());
    let mut c = flow_live(&reg, &r, Some(live.clone()));
    c.env.live = crate::common::live_to(&reg, "synth.check", "synth.check", &live);
    c.env.events.set_live(c.env.live.clone());
    c.env.step = "synth.check".to_owned();
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
    let events = live.events();
    for (id, meta_id) in [
        ("lower", "synth.lower"),
        ("dce", "synth.remove_unread"),
        ("logic_opt", "synth.logic_opt"),
        ("map", "synth.map"),
        ("synth.check", "synth.check"),
    ] {
        let names = sc_cmd_synth::stage_meta(meta_id)
            .or_else(|| {
                reg.command(meta_id)
                    .map(craft_api::command::ErasedCommand::meta)
            })
            .unwrap()
            .summary_metrics;
        assert!(!names.is_empty(), "{id} lists no summary");
        for name in names {
            assert!(
                events
                    .iter()
                    .any(|e| matches!(e, sc_app::stream::StreamEvent::Metric(m)
                    if m.step == id && m.name == *name)),
                "{id} sent no live metric `{name}`"
            );
        }
    }
    let phases = |id: &str| live.phases(id);
    // One phase for each pass of the pipeline, in order (the self-check of a pass nests its own).
    let want: Vec<String> = [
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
    ]
    .map(|p| format!("stage_logic_opt/{p}"))
    .to_vec();
    // The passes `late_cofactor` and `relax_area` run last, both on by default, and open the
    // phases of their trial maps; they are no passes of the script. The design has no root that
    // misses, so `late_cofactor` ends after its trial.
    let all = phases("logic_opt");
    // The stage opens its own phase first, and every phase of a pass is inside it.
    assert_eq!(all.first().map(String::as_str), Some("stage_logic_opt"));
    assert_eq!(
        late_phases(&all, "stage_logic_opt"),
        ["stage_logic_opt/late_cofactor_trial"]
    );
    let got: Vec<String> = all
        .into_iter()
        .skip(1)
        .filter(|p| {
            p != "stage_logic_opt/rewrite_check"
                && !p.starts_with("stage_logic_opt/relax_area")
                && !p.starts_with("stage_logic_opt/late_cofactor")
        })
        .collect();
    assert_eq!(got, want);
    // The sub-phases of one module's map are nested in `map`; the order is the order of the passes.
    assert_eq!(phases("map"), MAP_PHASES);
}

/// The phases of the stage `map` on one module, in the order they open: the phase of the stage,
/// the phase of the pass inside it with its sub-phases, then the check and the commit of the stage.
const MAP_PHASES: [&str; 16] = [
    "stage_map",
    "stage_map/map",
    "stage_map/map/flops",
    "stage_map/map/flops/flop_price",
    "stage_map/map/demands",
    "stage_map/map/cuts",
    "stage_map/map/pairs",
    "stage_map/map/candidates",
    "stage_map/map/flow",
    "stage_map/map/references",
    "stage_map/map/exact_1",
    "stage_map/map/exact_2",
    "stage_map/map/emit",
    "stage_map/map/write",
    "stage_map/check",
    "stage_map/commit",
];

/// The output of a successful `synth.check` that is used as the oracle of an equivalence: no
/// output is left open, so the pass is a proof and not only an absence of a difference.
pub(crate) fn proved(out: Value) -> Value {
    assert_eq!(out["outputs_unproved"], 0, "{out}");
    assert_eq!(out["outputs_different"], 0, "{out}");
    out
}

/// [`proved`] for the result of a command call.
pub(crate) fn proved_result(r: Result<Value, Diagnostic>) -> Result<Value, Diagnostic> {
    r.map(proved)
}

#[test]
fn check_names_the_modules_it_compares() {
    let reg = registry();
    let r = rig();
    let live = Arc::new(StreamLog::default());
    let mut c = flow_live(&reg, &r, Some(live.clone()));
    c.env.live = crate::common::live_to(&reg, "synth.check", "synth.check", &live);
    c.env.step = "synth.check".to_owned();
    call(&reg, &mut c, "synth.check", json!({})).unwrap();
    let checked: Vec<String> = live
        .units()
        .into_iter()
        .filter(|(phase, _)| phase == "check")
        .map(|(_, key)| key)
        .collect();
    assert!(!checked.is_empty(), "no unit under the check phase");
    assert!(checked.iter().all(|k| k == "ff_async_reset"), "{checked:?}");
}

/// The stage `logic_opt` gives a netlist that `synth.check` proves.
#[test]
fn check_passes_after_a_flow() {
    let reg = registry();
    let r = rig();
    let mut c = flow_with(
        &reg,
        &r,
        "ff_async_reset",
        &["lower", "dce", "logic_opt", "map"],
        &[],
        None,
    );
    let out = proved(call(&reg, &mut c, "synth.check", json!({})).unwrap());
    assert_eq!(out["outputs"], 64, "{out}");
}
