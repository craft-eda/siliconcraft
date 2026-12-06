//! The stage `lower`: the contract, the knobs, what the command commits and how it fails (needs
//! `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::sync::{Arc, OnceLock};

use sc_api::diag::Diagnostic;

use sc_api::knob::{KnobValue, KnobValues};
use sc_app::Registry;
use sc_bit::{BIT, BitIr, NodeKind};
use sc_cmd_base::BuildId;
use sc_db::{Db, LibSet, LoadedLib};
use sc_kernel::{Ctx, Job};
use sc_libbuild::{LibInputs, SourceFile, build};
use sc_word::{OpKind, OpSpec, ValueId, WModuleId, WordIr};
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
    knobs.insert("run.self_check".into(), sc_api::knob::KnobValue::Bool(true));
    c.env.knobs = knobs;
    let mut t = c.db.begin();
    if libs {
        t.set_libs(sky130().clone()).unwrap();
    }
    if let Some(w) = word {
        t.set_extension(Arc::new(tops_of(&w))).unwrap();
        t.set_extension(Arc::new(w)).unwrap();
    }
    let _ = t.commit("setup");
    c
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
    // The note about the `undef` is emitted once, and the metrics are recorded.
    let notes = emitted(&mut c);
    let dc: Vec<_> = notes
        .iter()
        .filter(|d| d.code().as_str() == "SYN0102")
        .collect();
    assert_eq!(dc.len(), 1, "{notes:?}");
    assert!(dc[0].message.contains("2 bits"), "{}", dc[0].message);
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
    // One note for each pass that ran: `retype_array_reg` (the design has a register) and
    // `lower`. The second `ff_extract` takes only the registers that `sroa` made, and the design
    // has none.
    assert_eq!(off.len(), 2, "{notes:?}");
    assert!(
        off[0].message.contains("pass retype_array_reg "),
        "{}",
        off[0].message
    );
    assert!(off[1].message.contains("pass lower "), "{}", off[1].message);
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
    // The phases open in order, each closed before the next opens.
    assert_eq!(
        events.marks("lower"),
        [
            "+lower",
            "-lower",
            "+self_check",
            "-self_check",
            "+commit",
            "+commit/inline_plan",
            "-commit/inline_plan",
            "+commit/inline_build",
            "-commit/inline_build",
            "+commit/inline_verify",
            "-commit/inline_verify",
            "-commit",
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
            "+lower",
            "-lower",
            "+commit",
            "+commit/inline_plan",
            "-commit/inline_plan",
            "+commit/inline_build",
            "-commit/inline_build",
            "+commit/inline_verify",
            "-commit/inline_verify",
            "-commit",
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

/// `design.block` on a definition with two parameter sets (`leaf` and `leaf__1`): one
/// The stage `lower` applies both, and `tops.applied` lists them.
#[test]
fn a_block_over_two_parameter_sets_is_applied_by_one_lower() {
    let reg = registry();
    let mut ir = WordIr::new();
    let mut ids = Vec::new();
    for name in ["leaf", "leaf__1", "other"] {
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
