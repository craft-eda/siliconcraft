//! The stage `clock_gating`: the contract, what the command commits, its notes and how it fails, and
//! the flow with the stage `lower`, the stage `map` and `synth.check` (needs `SC_SKY130_HD`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; literals read best as a, b, e"
)]

use std::sync::Arc;

use craft_api::diag::Diagnostic;

use craft_api::knob::{KnobValue, KnobValues};
use craft_bit::{BIT, BitIr, DffSpec, Lit, SeqId};
use craft_db::Db;
use craft_kernel::Ctx;
use sc_app::Registry;
use serde_json::{Value, json};

use crate::synth_check::{call as call_any, emitted, flow_with, rig, stage};
use crate::synth_map::{registry, sky130};

fn ctx(reg: &Registry, libs: bool, bit: Option<BitIr>, on: bool) -> Ctx {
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
    knobs.insert("synth.clock_gating.enable".into(), KnobValue::Bool(on));
    knobs.insert("synth.clock_gating.min_width".into(), KnobValue::Int(3));
    knobs.insert(
        "synth.clock_gating.implication".into(),
        KnobValue::Bool(true),
    );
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

fn step(reg: &Registry, c: &mut Ctx, name: &str) -> Result<Value, Diagnostic> {
    stage(reg, c, name, json!({}))
}

fn gate(reg: &Registry, c: &mut Ctx) -> Result<Value, Diagnostic> {
    step(reg, c, "clock_gating")
}

fn bit_of(c: &Ctx) -> BitIr {
    c.db.snapshot().design.ext::<BitIr>(&BIT).cloned().unwrap()
}

/// Four flops `a[0..4]` and one `b[0]`, all on clock `clk` with enable `e`.
fn design() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let e = ir.add_input(m, "e", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let names = ["a[0]", "a[1]", "a[2]", "a[3]", "b[0]"];
    for (i, name) in names.into_iter().enumerate() {
        let spec = DffSpec {
            clk,
            d,
            en: Some(e),
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (_, q) = ir.dff(m, spec, name, None).unwrap();
        ir.add_output(m, "q", u32::try_from(i).unwrap(), q).unwrap();
    }
    ir
}

/// `design` with a latch in clock-gate form whose output is also an output port, so the take
/// refuses it (`SYN0419`), and three flops behind its AND.
fn refused_gate() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let f = ir.add_input(m, "f", 0).unwrap();
    let e = ir.add_input(m, "e", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let (_, q) = ir.latch(m, clk.not(), f, "cg_lat", None).unwrap();
    let g = ir.and(m, clk, q, None).unwrap();
    ir.add_output(m, "lq", 0, q).unwrap();
    for i in 0..3 {
        let spec = DffSpec {
            clk: g,
            d,
            en: Some(e),
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (_, r) = ir.dff(m, spec, &format!("r[{i}]"), None).unwrap();
        ir.add_output(m, "r", i, r).unwrap();
    }
    ir
}

fn codes(d: &[Diagnostic], code: &str) -> Vec<String> {
    d.iter()
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message.clone())
        .collect()
}

#[test]
fn the_step_gates_registers_and_commits() {
    let reg = registry();
    let ir = design();
    let mut c = ctx(&reg, true, Some(ir.clone()), true);
    let before = c.db.snapshot().epoch;
    let out = gate(&reg, &mut c).unwrap();
    assert_eq!(out["enabled"], true, "{out}");
    assert_eq!(out["gates"], 1, "{out}");
    assert_eq!(out["gated_bits"], 5, "{out}");
    assert_eq!(out["classes"]["grouped"], 5, "{out}");
    assert_eq!(out["reproof_undecided"], 0, "{out}");
    assert_ne!(c.db.snapshot().epoch, before);
    let (diags, metrics) = c.env.events.take_sorted();
    let diags: Vec<Diagnostic> = diags.into_iter().map(|(_, _, d)| d).collect();
    assert_eq!(
        codes(&diags, "SYN1201"),
        [
            "module top: 5 register bits share 1 new clock gates by their enable (a[0], a[1], a[2], a[3], b[0])"
        ]
    );
    let gates = metrics
        .iter()
        .find(|m| m.name == "synth.clock_gating.gates")
        .unwrap();
    assert!((gates.value - 1.0).abs() < f64::EPSILON);
    assert!(
        metrics
            .iter()
            .any(|m| m.name == "synth.clock_gating.bits_grouped")
    );
    assert!(!bit_of(&c).content_eq(&ir));
    c.db.undo().unwrap();
    assert!(bit_of(&c).content_eq(&ir));
}

/// The plan of a step that names `clock_gate` with these options.
fn plan(options: &[(&str, KnobValue)]) -> Arc<craft_api::pipeline::PipelinePlan> {
    Arc::new(craft_api::pipeline::PipelinePlan {
        passes: vec![craft_api::pipeline::PassPlan {
            name: "clock_gating".to_owned(),
            options: options
                .iter()
                .map(|(k, v)| ((*k).to_owned(), v.clone()))
                .collect(),
            defaults: Vec::new(),
        }],
    })
}

#[test]
fn a_pass_option_wins_over_the_knob_of_the_step_for_that_pass() {
    let reg = registry();
    // The step knob `min_width = 3` gates the group of five bits (the test above).
    let mut c = ctx(&reg, true, Some(design()), true);
    c.env.pipeline = Some(plan(&[("synth.clock_gating.min_width", KnobValue::Int(6))]));
    let out = gate(&reg, &mut c).unwrap();
    assert_eq!(
        out["gates"], 0,
        "a group of five bits is below the width 6: {out}"
    );
    assert_eq!(c.env.unread_option(), None, "the pass read its option");
    // An option below the step knob gates as the knob does.
    let mut c = ctx(&reg, true, Some(design()), true);
    c.env.pipeline = Some(plan(&[("synth.clock_gating.min_width", KnobValue::Int(2))]));
    assert_eq!(gate(&reg, &mut c).unwrap()["gates"], 1);
    // The knob of the step is untouched: a step without a pipeline reads it.
    let mut c = ctx(&reg, true, Some(design()), true);
    assert_eq!(gate(&reg, &mut c).unwrap()["gates"], 1);
}

#[test]
fn an_option_on_a_knob_the_pass_does_not_read_is_reported_after_the_step() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()), true);
    c.env.pipeline = Some(plan(&[("sat.inproc_conflicts", KnobValue::Int(5))]));
    gate(&reg, &mut c).unwrap();
    assert_eq!(
        c.env.unread_option(),
        Some(("clock_gating".to_owned(), "sat.inproc_conflicts".to_owned()))
    );
}

#[test]
fn with_the_knob_off_the_step_changes_nothing_with_syn1215() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()), false);
    let before = c.db.snapshot().epoch;
    let out = gate(&reg, &mut c).unwrap();
    assert_eq!(out["enabled"], false, "{out}");
    assert_eq!(out["gates"], 0);
    assert_eq!(out["classes"]["grouped"], 0);
    assert_eq!(c.db.snapshot().epoch, before);
    assert_eq!(
        codes(&emitted(&mut c), "SYN1215"),
        ["synth.clock_gating.enable is off, so the step changed nothing"]
    );
}

#[test]
fn without_a_bit_ir_the_step_fails_with_syn1213() {
    let reg = registry();
    let mut c = ctx(&reg, true, None, true);
    let before = c.db.snapshot().epoch;
    let e = gate(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1213");
    assert_eq!(
        e.message,
        "the design holds no Bit IR: run the stage `lower` of `synthesize` first"
    );
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn without_a_library_the_step_fails_with_syn1214() {
    let reg = registry();
    let mut c = ctx(&reg, false, Some(design()), true);
    let before = c.db.snapshot().epoch;
    let e = gate(&reg, &mut c).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1214");
    assert_eq!(
        e.message,
        "the design holds no library set: run `lib.load` first"
    );
    assert_eq!(c.db.snapshot().epoch, before);
}

#[test]
fn a_second_run_adds_no_gate() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()), true);
    assert_eq!(gate(&reg, &mut c).unwrap()["gates"], 1);
    let after_first = bit_of(&c);
    let epoch = c.db.snapshot().epoch;
    let second = gate(&reg, &mut c).unwrap();
    assert_eq!(second["gates"], 0, "{second}");
    // The five gated flops have a gate output as their clock and no enable. The hold search
    // runs by default and finds no condition for them, so they are counted as "no hold".
    assert_eq!(second["classes"]["no_hold"], 5, "{second}");
    assert_eq!(second["classes"]["no_enable"], 0, "{second}");
    assert!(bit_of(&c).content_eq(&after_first));
    // The record of the classes is new; a third run with the same classes commits nothing.
    assert_ne!(c.db.snapshot().epoch, epoch);
    let epoch = c.db.snapshot().epoch;
    gate(&reg, &mut c).unwrap();
    assert_eq!(c.db.snapshot().epoch, epoch);
}

/// The step raises no take note; its latch class names the latch it leaves.
#[test]
fn the_step_raises_no_take_note_and_counts_the_refused_latch() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(refused_gate()), true);
    let before = bit_of(&c);
    gate(&reg, &mut c).unwrap();
    let diags = emitted(&mut c);
    assert_eq!(codes(&diags, "SYN0419"), Vec::<String>::new());
    assert_eq!(
        codes(&diags, "SYN1209"),
        ["module top: 1 latch bits are not gated: the pass gates flops only (cg_lat)"]
    );
    // Nothing was gated or taken, so the Bit IR is as it was.
    assert!(bit_of(&c).content_eq(&before));
}

/// With the knob on and nothing gated the Bit IR stays; a run that records the same classes again
/// keeps the epoch.
#[test]
fn a_run_that_gates_nothing_leaves_the_bit_ir() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()), true);
    c.env
        .knobs
        .insert("synth.clock_gating.min_width".into(), KnobValue::Int(100));
    let before = bit_of(&c);
    let out = gate(&reg, &mut c).unwrap();
    assert_eq!(out["gates"], 0, "{out}");
    assert_eq!(out["classes"]["below_width"], 5, "{out}");
    assert!(bit_of(&c).content_eq(&before));
    let epoch = c.db.snapshot().epoch;
    gate(&reg, &mut c).unwrap();
    assert_eq!(c.db.snapshot().epoch, epoch);
}

/// The map raises the note of the refused gate, and the step before it does not.
#[test]
fn a_refused_gate_gives_one_syn0419_over_the_step_and_the_map() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(refused_gate()), true);
    gate(&reg, &mut c).unwrap();
    step(&reg, &mut c, "map").unwrap();
    assert_eq!(codes(&emitted(&mut c), "SYN0419").len(), 1);
    // Without the step the map reports it, as before.
    let mut c = ctx(&reg, true, Some(refused_gate()), true);
    step(&reg, &mut c, "map").unwrap();
    assert_eq!(codes(&emitted(&mut c), "SYN0419").len(), 1);
}

fn report(reg: &Registry, c: &mut Ctx) -> Value {
    call_any(reg, c, "synth.report_clock_gating", json!({})).unwrap()
}

/// The report after the real stage and the map: the gate and its bits come from the netlist, and
/// the reasons from the record of the stage, not from a hand-built one.
#[test]
fn the_report_after_the_stage_counts_the_gate_and_the_reasons_of_the_stage() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()), true);
    gate(&reg, &mut c).unwrap();
    step(&reg, &mut c, "map").unwrap();
    let out = report(&reg, &mut c);
    assert_eq!(out["flop_bits"], 5, "{out}");
    assert_eq!(out["gated_bits"], 5, "{out}");
    assert_eq!(out["gates"], 1, "{out}");
    assert_eq!(out["levels"], json!({"1": 5}), "{out}");
    assert_eq!(out["reasons_recorded"], true, "{out}");
    assert_eq!(out["ungated_reasons"], json!([]), "{out}");
    // A width the group does not reach: no gate, and the stage says why.
    let mut c = ctx(&reg, true, Some(design()), true);
    c.env
        .knobs
        .insert("synth.clock_gating.min_width".into(), KnobValue::Int(100));
    gate(&reg, &mut c).unwrap();
    step(&reg, &mut c, "map").unwrap();
    let out = report(&reg, &mut c);
    assert_eq!(out["gated_bits"], 0, "{out}");
    assert_eq!(
        out["ungated_reasons"],
        json!([{"name": "below_width", "bits": 5}]),
        "{out}"
    );
}

/// A run with the knob off takes the record of the run before it away.
#[test]
fn a_run_with_the_knob_off_takes_the_record_away() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(design()), true);
    gate(&reg, &mut c).unwrap();
    step(&reg, &mut c, "map").unwrap();
    assert_eq!(report(&reg, &mut c)["reasons_recorded"], true);
    c.env
        .knobs
        .insert("synth.clock_gating.enable".into(), KnobValue::Bool(false));
    gate(&reg, &mut c).unwrap();
    assert_eq!(report(&reg, &mut c)["reasons_recorded"], false);
}

fn enables(ir: &BitIr, base: &str) -> Vec<bool> {
    (0..ir.seq_count())
        .map(SeqId::new)
        .filter(|&s| ir.seq_live(s).is_some() && ir.str(ir.seq_name(s)).starts_with(base))
        .map(|s| ir.seq_info(s).en.is_some())
        .collect()
}

#[test]
fn the_legalization_keeps_the_enable_with_gating_on() {
    let reg = registry();
    let r = rig();
    let flow = |on: bool| {
        let c = flow_with(
            &reg,
            &r,
            "ff_async_reset",
            &["lower", "dce"],
            &[("synth.clock_gating.enable", KnobValue::Bool(on))],
            None,
        );
        bit_of(&c)
    };
    // The register `q` has an asynchronous reset and an enable, and no sky130 flop has both.
    let on = enables(&flow(true), "q[");
    assert_eq!(on.len(), 8);
    assert!(on.iter().all(|&e| e), "{on:?}");
    let off = enables(&flow(false), "q[");
    assert_eq!(off.len(), 8);
    assert!(off.iter().all(|&e| !e), "{off:?}");
}

/// Eight flops `q[0..8]` on clock `clk` with enable `e`: the low four hold while `s`, the high
/// four hold while `!s`. All are read, none has a reset, and each data input is an output too,
/// so no gate goes when the holds are taken.
fn written_by_halves() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let e = ir.add_input(m, "e", 0).unwrap();
    let s = ir.add_input(m, "s", 0).unwrap();
    for i in 0..8u32 {
        let x = ir.add_input(m, "x", i).unwrap();
        let spec = DffSpec {
            clk,
            d: x,
            en: Some(e),
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (seq, q) = ir.dff(m, spec, &format!("q[{i}]"), None).unwrap();
        let hold = if i < 4 { s } else { s.not() };
        let t = ir.and(m, hold, q, None).unwrap();
        let f = ir.and(m, hold.not(), x, None).unwrap();
        let d = ir.and(m, t.not(), f.not(), None).unwrap().not();
        ir.set_seq_data(seq, d).unwrap();
        ir.add_output(m, "q", i, q).unwrap();
        ir.add_output(m, "d", i, d).unwrap();
    }
    ir
}

/// The stage `dce` stores a Bit IR in which the holds of the data are the only change: each
/// half then has its own enable.
#[test]
fn a_run_of_dce_that_only_takes_holds_is_stored() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(written_by_halves()), true);
    c.env
        .knobs
        .insert("synth.scorr".into(), KnobValue::Bool(false));
    step(&reg, &mut c, "dce").unwrap();
    let ir = bit_of(&c);
    let ens: Vec<Option<Lit>> = (0..ir.seq_count())
        .map(SeqId::new)
        .filter(|&s| ir.seq_live(s).is_some())
        .map(|s| ir.seq_info(s).en)
        .collect();
    assert_eq!(ens.len(), 8);
    assert!(ens[..4].iter().all(|e| *e == ens[0]), "{ens:?}");
    assert!(ens[4..].iter().all(|e| *e == ens[4]), "{ens:?}");
    assert_ne!(ens[0], ens[4], "each half has its own enable: {ens:?}");
}

/// An ungated register that keeps its enable runs through the flow and proves.
#[test]
fn an_ungated_register_keeps_its_enable_as_a_mux_in_front_of_d() {
    let reg = registry();
    let r = rig();
    let mut c = flow_with(
        &reg,
        &r,
        "ff_async_reset",
        &[],
        &[
            ("synth.clock_gating.enable", KnobValue::Bool(true)),
            // `q` has 8 bits: below the width, so no gate takes it.
            ("synth.clock_gating.min_width", KnobValue::Int(9)),
        ],
        None,
    );
    stage(&reg, &mut c, "lower", json!({})).unwrap();
    // The lowering keeps every enable and names none.
    assert_eq!(codes(&emitted(&mut c), "SYN0130").len(), 0);
    stage(&reg, &mut c, "dce", json!({})).unwrap();
    // The stage `dce` names the enables that it keeps on flops for the gating.
    let kept = codes(&emitted(&mut c), "SYN0130");
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(
        kept[0].starts_with("module ff_async_reset: 8 register bits keep their enable on the flop for clock gating, and no library flop carries it")
            && kept[0].ends_with("(q[0], q[1], q[2], q[3], q[4], ...)"),
        "{}",
        kept[0]
    );
    let out = stage(&reg, &mut c, "clock_gating", json!({})).unwrap();
    assert_eq!(out["gates"], 0, "{out}");
    assert_eq!(out["classes"]["below_width"], 8, "{out}");
    let mapped = stage(&reg, &mut c, "map", json!({})).unwrap();
    let cells = mapped["by_cell"].as_object().unwrap();
    assert!(
        cells.keys().all(|k| !k.contains("lclkp")),
        "no clock gate: {cells:?}"
    );
    assert_eq!(cells["sky130_fd_sc_hd__dfrtp_1"], 8, "{cells:?}");
    assert_eq!(cells["sky130_fd_sc_hd__mux2_1"], 8, "{cells:?}");
    let checked = call_any(&reg, &mut c, "synth.check", json!({})).unwrap();
    assert_eq!(checked["registers"], 16, "{checked}");
}

/// The low `n` bits of `x * y` as shifted rows added one after the other.
fn product(ir: &mut BitIr, m: craft_bit::BModuleId, x: &[Lit], y: &[Lit]) -> Vec<Lit> {
    let n = x.len();
    let mut acc = vec![Lit::FALSE; n];
    for (j, &yj) in y.iter().enumerate() {
        let mut carry = Lit::FALSE;
        for i in j..n {
            let bit = ir.and(m, x[i - j], yj, None).unwrap();
            let p = ir.xor(m, acc[i], bit, None).unwrap();
            let sum = ir.xor(m, p, carry, None).unwrap();
            let g = ir.and(m, acc[i], bit, None).unwrap();
            let t = ir.and(m, carry, p, None).unwrap();
            carry = ir.and(m, g.not(), t.not(), None).unwrap().not();
            acc[i] = sum;
        }
    }
    acc
}

/// Three flops on `en & (a * b == b * a)` and one on `en & f`: the small group joins the gate
/// of the first by implication, which holds only because multiplication commutes.
fn implied_by_a_product() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let f = ir.add_input(m, "f", 0).unwrap();
    let en = ir.add_input(m, "en", 0).unwrap();
    let a: Vec<Lit> = (0..6).map(|i| ir.add_input(m, "pa", i).unwrap()).collect();
    let b: Vec<Lit> = (0..6).map(|i| ir.add_input(m, "pb", i).unwrap()).collect();
    let p = product(&mut ir, m, &a, &b);
    let q = product(&mut ir, m, &b, &a);
    let mut eq = Lit::TRUE;
    for (x, y) in p.into_iter().zip(q) {
        let same = ir.xor(m, x, y, None).unwrap().not();
        eq = ir.and(m, eq, same, None).unwrap();
    }
    let e2 = ir.and(m, en, eq, None).unwrap();
    let e1 = ir.and(m, en, f, None).unwrap();
    let mut flop = |name: &str, en: Lit, i: u32| {
        let spec = DffSpec {
            clk,
            d,
            en: Some(en),
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (_, q) = ir.dff(m, spec, name, None).unwrap();
        ir.add_output(m, "q", i, q).unwrap();
    };
    for i in 0..3 {
        flop(&format!("g[{i}]"), e2, i);
    }
    flop("c[0]", e1, 3);
    ir
}

/// The pass proves the implication within `implication_conflicts`; the re-proof of the self-check
/// has `sat.inproc_conflicts`, which is too few: the step keeps the result and warns.
#[test]
fn a_relation_the_reproof_leaves_open_is_syn1212_on_the_step() {
    let reg = registry();
    let mut c = ctx(&reg, true, Some(implied_by_a_product()), true);
    c.env.knobs.insert(
        "synth.clock_gating.implication_conflicts".into(),
        KnobValue::Int(200_000),
    );
    c.env
        .knobs
        .insert("sat.inproc_conflicts".into(), KnobValue::Int(1));
    let out = gate(&reg, &mut c).unwrap();
    assert_eq!(out["gates"], 1, "{out}");
    assert_eq!(out["gated_bits"], 4, "{out}");
    assert_eq!(out["classes"]["implied"], 1, "{out}");
    assert_eq!(out["reproof_undecided"], 1, "{out}");
    let open = codes(&emitted(&mut c), "SYN1212");
    assert_eq!(open.len(), 1, "{open:?}");
    assert!(
        open[0].starts_with(
            "module top: 1 relations the pass applied were not proved again within 1 conflicts ("
        ),
        "{}",
        open[0]
    );
}

/// The flow the stage `lower`, the stage `clock_gating`, the stage `map`, `synth.check` on a recorded design,
/// with gating on and the least gate width `min_width`: the output of the gate step, of the map
/// and of the check.
fn gated_flow(top: &str, min_width: i64) -> (Value, Value, Value) {
    let reg = registry();
    let r = rig();
    let mut c = flow_with(
        &reg,
        &r,
        top,
        &[],
        &[
            ("synth.clock_gating.enable", KnobValue::Bool(true)),
            ("synth.clock_gating.min_width", KnobValue::Int(min_width)),
            ("synth.clock_gating.implication", KnobValue::Bool(true)),
        ],
        None,
    );
    stage(&reg, &mut c, "lower", json!({})).unwrap();
    let gated = stage(&reg, &mut c, "clock_gating", json!({})).unwrap();
    let mapped = stage(&reg, &mut c, "map", json!({})).unwrap();
    let checked = call_any(&reg, &mut c, "synth.check", json!({})).unwrap();
    (gated, mapped, checked)
}

fn assert_gate_cells(mapped: &Value, gates: u64) {
    let cells = mapped["by_cell"].as_object().unwrap();
    let n: u64 = cells
        .iter()
        .filter(|(k, _)| k.contains("lclkp"))
        .map(|(_, v)| v.as_u64().unwrap())
        .sum();
    assert_eq!(n, gates, "{cells:?}");
}

fn assert_proved(checked: &Value, gated_registers: u64) {
    assert_eq!(checked["gated_registers"], gated_registers, "{checked}");
    assert_eq!(checked["outputs_unproved"], 0, "{checked}");
    assert_eq!(checked["outputs_different"], 0, "{checked}");
    assert_eq!(checked["outputs_proved"], checked["outputs"], "{checked}");
}

/// Four flops with an enable and an asynchronous reset share one gate; the check reads it as the
/// enable of the four flops and proves the netlist.
#[test]
fn check_proves_four_gated_registers_with_an_async_reset() {
    let (gated, mapped, checked) = gated_flow("cg_async", 1);
    assert_eq!(gated["gates"], 1, "{gated}");
    assert_eq!(gated["gated_bits"], 4, "{gated}");
    assert_gate_cells(&mapped, 1);
    assert_eq!(checked["registers"], 4, "{checked}");
    assert_proved(&checked, 4);
}

/// A synchronous reset wins over the enable: the gate opens for the reset too, and the check
/// proves the netlist.
#[test]
fn check_proves_gated_registers_whose_sync_reset_wins_over_the_enable() {
    let (gated, mapped, checked) = gated_flow("cg_sync", 1);
    assert_eq!(gated["gates"], 1, "{gated}");
    assert_eq!(gated["gated_bits"], 4, "{gated}");
    assert_gate_cells(&mapped, 1);
    assert_eq!(checked["registers"], 4, "{checked}");
    assert_proved(&checked, 4);
}

/// A register below the least width joins the gate of the wider one whose enable it implies
/// (S2): one gate, five gated registers, and the check proves the netlist.
#[test]
fn check_proves_a_register_that_joined_a_gate_by_implication() {
    let (gated, mapped, checked) = gated_flow("cg_join", 3);
    assert_eq!(gated["gates"], 1, "{gated}");
    assert_eq!(gated["gated_bits"], 5, "{gated}");
    assert_eq!(gated["classes"]["implied"], 1, "{gated}");
    assert_gate_cells(&mapped, 1);
    assert_eq!(checked["registers"], 5, "{checked}");
    assert_proved(&checked, 5);
}

/// Three flops `b[0..3]` with enable `e` clocked from the `SUM` output of the black box `u_bb` (a
/// half adder cell, which passes no clock) that reads `clk`.
fn black_box_clock() -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let e = ir.add_input(m, "e", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let libs = sky130();
    let ha = libs.cell("sky130_fd_sc_hd__ha_1").unwrap();
    let pin = |name: &str| {
        u16::try_from(
            libs.master(ha)
                .pins
                .iter()
                .position(|p| p.name == name)
                .unwrap(),
        )
        .unwrap()
    };
    let (_, outs) = ir
        .fixed_cell(
            m,
            ha,
            "u_bb",
            &[(pin("A"), clk), (pin("B"), d)],
            &[pin("SUM")],
            None,
        )
        .unwrap();
    for i in 0..3 {
        let spec = DffSpec {
            clk: outs[0],
            d,
            en: Some(e),
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (_, q) = ir.dff(m, spec, &format!("b[{i}]"), None).unwrap();
        ir.add_output(m, "q", i, q).unwrap();
    }
    ir
}

fn with_sdc(c: &mut Ctx, text: &str) {
    let (cmds, _) = sc_io::sdc::read(text.as_bytes(), "roots.sdc").unwrap();
    let mut t = c.db.begin();
    t.add_constraints("roots.sdc", "default", cmds).unwrap();
    let _ = t.commit("sdc");
}

#[test]
fn a_clock_source_of_the_constraints_ends_the_trace_with_the_knob_on() {
    let reg = registry();
    let sdc =
        "set_units -time ps -capacitance fF\ncreate_clock -name c -period 10 [get_pins u_bb/SUM]\n";
    for on in [true, false] {
        let mut c = ctx(&reg, true, Some(black_box_clock()), true);
        c.env.knobs.insert(
            "synth.clock_gating.constraint_roots".into(),
            KnobValue::Bool(on),
        );
        with_sdc(&mut c, sdc);
        let out = gate(&reg, &mut c).unwrap();
        let (diags, _) = c.env.events.take_sorted();
        let diags: Vec<Diagnostic> = diags.into_iter().map(|(_, _, d)| d).collect();
        if on {
            assert_eq!(out["roots"], 1, "{out}");
            assert_eq!(out["gates"], 1, "{out}");
            assert_eq!(out["gated_bits"], 3, "{out}");
            assert_eq!(out["classes"]["clock_not_traced"], 0, "{out}");
            assert!(codes(&diags, "SYN1208").is_empty(), "{diags:?}");
        } else {
            assert_eq!(out["roots"], 0, "{out}");
            assert_eq!(out["gates"], 0, "{out}");
            assert_eq!(out["classes"]["clock_not_traced"], 3, "{out}");
            assert_eq!(codes(&diags, "SYN1208").len(), 1, "{diags:?}");
        }
    }
}
