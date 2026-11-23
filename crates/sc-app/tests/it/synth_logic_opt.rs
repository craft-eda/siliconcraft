//! `synth.logic_opt`: the contract, the knobs, what the command commits and how it fails (needs
//! `SC_SKY130_HD`). The worker is the fake `sc-fake-abc`.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use sc_api::command::CommandKind;
use sc_api::diag::{Diagnostic, Severity};
use sc_api::fact::{Fact, SYNTH_CONTRACTS};
use sc_api::knob::{KnobValue, KnobValues};
use sc_app::{BuildId, Registry};
use sc_bit::{BIT, BModuleId, BitIr, NodeKind};
use sc_db::{Db, LibSet, LoadedLib};
use sc_kernel::Ctx;
use sc_libbuild::{LibInputs, SourceFile, build};
use serde_json::{Value, json};

const FAKE: &str = env!("CARGO_BIN_EXE_sc-app-fake-abc");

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
        let dir = sc_testdata::sky130_hd();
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

/// A copy of the fake worker in a folder of its own with the mode file next to it, pinned as
/// `abc`.
struct Rig {
    _dir: tempfile::TempDir,
    workers: sc_worker::Workers,
    scratch: PathBuf,
}

fn rig(mode: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let bin = dir.path().join("abc");
    std::fs::copy(FAKE, &bin).unwrap();
    std::fs::write(dir.path().join("abc.mode"), mode).unwrap();
    let digest = blake3::hash(&std::fs::read(&bin).unwrap())
        .to_hex()
        .to_string();
    let manifest = dir.path().join("workers.json");
    let text = json!({
        "format": 1,
        "workers": {"abc": {"path": bin.display().to_string(), "version": "fake", "blake3": digest}}
    });
    std::fs::write(&manifest, text.to_string()).unwrap();
    let scratch = dir.path().join("scratch");
    std::fs::create_dir(&scratch).unwrap();
    Rig {
        workers: sc_worker::Workers::from_manifest(&manifest).unwrap(),
        _dir: dir,
        scratch,
    }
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

/// Three modules, each as `duplicated`: three jobs.
fn three_modules() -> BitIr {
    let mut ir = BitIr::new();
    for name in ["alu", "fetch", "lsu"] {
        let m = ir.add_module(name);
        let a = ir.add_input(m, "a", 0).unwrap();
        let b = ir.add_input(m, "b", 0).unwrap();
        let c = ir.add_input(m, "c", 0).unwrap();
        let x1 = ir.and(m, a, b, None).unwrap();
        let x2 = ir.and(m, a, b, None).unwrap();
        let y1 = ir.and(m, x1, c, None).unwrap();
        let y2 = ir.and(m, x2, c, None).unwrap();
        ir.add_output(m, "o0", 0, y1).unwrap();
        ir.add_output(m, "o1", 0, y2).unwrap();
    }
    ir
}

fn gates(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .into_iter()
        .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
        .count()
}

/// A context with default knobs, the library set if `libs`, the Bit IR if given, and the worker
/// rig if given.
fn ctx(reg: &Registry, libs: bool, bit: Option<BitIr>, rig: Option<&Rig>) -> Ctx {
    let mut c = Ctx::new(Db::new());
    let mut knobs = KnobValues::new();
    for k in reg.knobs() {
        knobs.insert(k.name.clone(), k.default.clone());
    }
    // These tests run the command on a hand-built module: per module, no inlined body.
    knobs.insert("hier.mode".into(), KnobValue::Str("shared".into()));
    c.env.knobs = knobs;
    if let Some(r) = rig {
        c.env.workers = Some(Arc::new(r.workers.clone()));
        c.env.scratch = Some(r.scratch.clone());
    }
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
    reg.command("synth.logic_opt")
        .unwrap()
        .run_json(ctx, json!({}))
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
fn contract_and_knobs() {
    let reg = registry();
    let m = reg.command("synth.logic_opt").unwrap().meta();
    let row = SYNTH_CONTRACTS
        .iter()
        .find(|r| r.command == "synth.logic_opt")
        .unwrap();
    assert_eq!(m.requires, row.requires);
    assert_eq!(m.requires, [Fact::Bit]);
    assert_eq!(m.invalidates, [Fact::Netlist]);
    assert_eq!(m.kind, CommandKind::Mutation);
    assert!(m.undoable);
    assert!(m.cancellable);
    assert_eq!(
        m.knobs,
        ["logic_opt", "check", "worker", "synth.dont_use", "hier"]
    );
    let knob = |n: &str| reg.knob(n).unwrap().default.clone();
    assert_eq!(knob("logic_opt.recipes"), KnobValue::Int(2));
    assert_eq!(knob("logic_opt.accept_gain"), KnobValue::Float(0.001));
    assert_eq!(knob("logic_opt.region_cuts"), KnobValue::Bool(true));
    assert_eq!(knob("logic_opt.conflicts"), KnobValue::Int(3000));
    assert_eq!(knob("sat.inproc_conflicts"), KnobValue::Int(1000));
    assert_eq!(knob("worker.hang_guard"), KnobValue::Int(3600));
    // `worker.cmd_conflicts` has no use: recipe A has no SAT-based command.
    assert!(reg.knob("worker.cmd_conflicts").is_none());
}

#[test]
fn commits_the_smaller_bit_ir() {
    let reg = registry();
    let r = rig("strash");
    let mut c = ctx(&reg, true, Some(duplicated()), Some(&r));
    let before = c.db.snapshot().epoch;
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["jobs"], 1);
    assert_eq!(out["accepted"], 1);
    assert_eq!(out["below_gain"], 0);
    assert_eq!(out["refused"], 0);
    assert_eq!(out["answers_refused"], 0);
    assert_eq!(out["fell_back"], 0);
    assert_eq!(out["first_won"], 0);
    assert_eq!(out["ands_kept"], 0);
    assert_eq!(out["ands_lost"], 0);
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
    // A job directory is removed when the job succeeds.
    assert!(std::fs::read_dir(&r.scratch).unwrap().next().is_none());
    // One undo brings the first Bit IR back.
    c.db.undo().unwrap();
    let back = bit_of(&c).unwrap();
    assert_eq!(gates(&back, back.modules()[0]), 4);
}

#[test]
fn the_identity_answer_is_a_note_and_changes_nothing() {
    let reg = registry();
    let r = rig("");
    let ir = duplicated();
    let mut c = ctx(&reg, true, Some(ir.clone()), Some(&r));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["below_gain"], 1);
    assert_eq!(out["accepted"], 0);
    assert_eq!(out["aig_ands_before"], out["aig_ands_after"]);
    let notes = emitted(&mut c);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].code().as_str(), "SYN0202");
    assert!(
        notes[0].message.contains("`top/rest`"),
        "{}",
        notes[0].message
    );
    assert!(bit_of(&c).unwrap().content_eq(&ir));
}

#[test]
fn a_refused_answer_is_a_warning_and_the_run_succeeds() {
    let reg = registry();
    let r = rig("extra_input");
    let ir = duplicated();
    let mut c = ctx(&reg, true, Some(ir.clone()), Some(&r));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["refused"], 1);
    assert_eq!(out["answers_refused"], 1);
    assert_eq!(out["fell_back"], 0);
    assert_eq!(out["first_won"], 0);
    assert_eq!(out["ands_kept"], 4);
    assert_eq!(out["ands_lost"], 0);
    let notes = emitted(&mut c);
    // The answer of the whole script, then the result of the current script alone, which the
    // fake worker spoils the same way.
    assert_eq!(notes.len(), 2, "{notes:?}");
    assert_eq!(notes[1].code().as_str(), "SYN0212");
    assert_eq!(notes[0].code().as_str(), "SYN0203");
    assert_eq!(notes[0].severity(), Severity::Warning);
    assert!(
        notes[0]
            .message
            .contains("the job has 3 inputs and 2 outputs, the answer has 4 and 2"),
        "{}",
        notes[0].message
    );
    assert!(bit_of(&c).unwrap().content_eq(&ir));
}

#[test]
fn accept_gain_steers_the_command() {
    let reg = registry();
    let r = rig("strash");
    let mut c = ctx(&reg, true, Some(duplicated()), Some(&r));
    c.env
        .knobs
        .insert("logic_opt.accept_gain".to_owned(), KnobValue::Float(0.9));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["below_gain"], 1);
    assert_eq!(out["accepted"], 0);
    let notes = emitted(&mut c);
    assert_eq!(notes[0].code().as_str(), "SYN0202");
    assert!(
        notes[0].message.contains("threshold 0.9000"),
        "{}",
        notes[0].message
    );
}

#[test]
fn recipes_zero_runs_nothing() {
    let reg = registry();
    let r = rig("strash");
    let ir = duplicated();
    let mut c = ctx(&reg, true, Some(ir.clone()), Some(&r));
    c.env
        .knobs
        .insert("logic_opt.recipes".to_owned(), KnobValue::Int(0));
    let out = call(&reg, &mut c).unwrap();
    assert_eq!(out["jobs"], 0);
    assert!(bit_of(&c).unwrap().content_eq(&ir));
}

#[test]
fn missing_inputs_are_syn0206_and_syn0207() {
    let reg = registry();
    let r = rig("");
    let mut c = ctx(&reg, true, None, Some(&r));
    let e = call(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0206");
    assert!(e.message.contains("synth.lower"), "{}", e.message);
    let mut c = ctx(&reg, false, Some(duplicated()), Some(&r));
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
    // The worker fails.
    let r = rig("fail");
    let mut c = ctx(&reg, true, Some(ir.clone()), Some(&r));
    let before = c.db.snapshot().epoch;
    let e = call(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0201");
    assert!(e.message.contains("job `top/rest`"), "{}", e.message);
    assert!(e.message.contains("exited with code 3"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, before);
    assert!(bit_of(&c).unwrap().content_eq(&ir));
    // No worker is pinned.
    let mut c = ctx(&reg, true, Some(ir.clone()), None);
    let e = call(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "WRK0001");
    // The library has no usable XOR cell.
    let r = rig("strash");
    let mut c = ctx(&reg, true, Some(ir), Some(&r));
    c.env.knobs.insert(
        "synth.dont_use".to_owned(),
        KnobValue::List(vec!["*xor*".to_owned(), "*xnor*".to_owned()]),
    );
    let before = c.db.snapshot().epoch;
    let e = call(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0301");
    assert!(e.message.contains("XOR"), "{}", e.message);
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn a_spent_budget_leaves_the_design_as_it_was() {
    let reg = registry();
    let r = rig("strash");
    let mut c = ctx(&reg, true, Some(duplicated()), Some(&r));
    c.env.job = sc_kernel::Job::new(Some(1));
    let before = c.db.snapshot().epoch;
    let e = call(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0002");
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn params_reject_unknown_fields() {
    let reg = registry();
    let r = rig("");
    let mut c = ctx(&reg, true, Some(duplicated()), Some(&r));
    let e = reg
        .command("synth.logic_opt")
        .unwrap()
        .run_json(&mut c, json!({"recipe": "A"}))
        .unwrap_err();
    assert_eq!(e.code().as_str(), "API0001");
    assert!(
        e.message.contains("unknown field `recipe`"),
        "{}",
        e.message
    );
}

#[test]
fn logic_opt_running_jobs_are_named() {
    use sc_app::stream::{SpanKind, StreamEvent};
    let reg = registry();
    let r = rig("strash");
    let mut c = ctx(&reg, true, Some(three_modules()), Some(&r));
    let log = Arc::new(crate::common::StreamLog::default());
    c.env.live = crate::common::live_to(&reg, "opt", "synth.logic_opt", &log);
    assert_eq!(call(&reg, &mut c).unwrap()["jobs"], 3);
    let events = log.events();
    let optimise = events
        .iter()
        .find_map(|e| match e {
            StreamEvent::Open {
                id,
                span: SpanKind::Phase { name, .. },
                ..
            } if name == "optimise" => Some(*id),
            _ => None,
        })
        .unwrap();
    let mut opened: Vec<(u64, String)> = Vec::new();
    for e in &events {
        if let StreamEvent::Open {
            id,
            parent,
            span: SpanKind::Unit { key },
            ..
        } = e
        {
            assert_eq!(*parent, Some(optimise), "unit {key}");
            opened.push((*id, key.clone()));
        }
    }
    let mut keys: Vec<&str> = opened.iter().map(|(_, k)| k.as_str()).collect();
    keys.sort_unstable();
    // The name of a job, as its diagnostics give it: the module and the part.
    assert_eq!(keys, ["alu/rest", "fetch/rest", "lsu/rest"]);
    // Every unit closes.
    for (id, key) in &opened {
        assert!(
            events
                .iter()
                .any(|e| matches!(e, StreamEvent::Close { id: i, .. } if i == id)),
            "unit {key} did not close"
        );
    }
}
#[test]
fn the_window_planner_follows_the_hierarchy_mode() {
    // `hier.mode` is `flat` by default: the planner runs although `logic_opt.windows` is off.
    // With `shared` and the knob off it does not (no planner metrics).
    let reg = registry();
    let planner_metrics = |mode: &str| {
        let r = rig("strash");
        let mut c = ctx(&reg, true, Some(duplicated()), Some(&r));
        assert_eq!(
            c.env.knobs.get("logic_opt.windows"),
            Some(&KnobValue::Bool(false))
        );
        c.env
            .knobs
            .insert("hier.mode".into(), KnobValue::Str(mode.into()));
        call(&reg, &mut c).unwrap();
        c.env
            .events
            .take_sorted()
            .1
            .iter()
            .any(|m| m.name == "synth.logic_opt.rounds")
    };
    assert!(planner_metrics("flat"));
    assert!(!planner_metrics("shared"));
}
