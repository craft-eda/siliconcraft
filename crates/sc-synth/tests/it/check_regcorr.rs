//! `synth.check` and the register correspondence: the registers that the netlist lacks because
//! the pass made them constants or merged them are proved again on the golden side.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, r"
)]

use sc_api::diag::Diagnostic;
use sc_bit::BitIr;
use sc_db::{Db, DpRegionTable};
use sc_kernel::Job;
use sc_synth::map::units::UNIT_COST;
use sc_synth::{
    BitRefinement, BitSubject, Checked, DatapathKnobs, HoldInputs, LowerOpts, MapOpts,
    RegisterCorrespondence, RemoveUnread, SynthKnobs, check_golden_hooked, lower, map_design,
    propagate_port_constants, run_pass,
};
use sc_word::{Bits, OpId, OpKind, OpSpec, ValueId, WordIr};

use crate::check::opts;
use crate::common::fixture::{libs, match_lib, new_db};

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// `top(clk, x)`: `a <= x`, `b <= !x`, `r <= a ^ b`, all without a reset; outputs `a`, `b`, `r`.
/// `b` is `!a` from the first cycle on, and then `r` is 1 from the second cycle on: `r` is a
/// constant only given the merge of `b`.
fn two_stage_ir() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let mut input = |name: &str| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
            .unwrap();
        value(&ir, op)
    };
    let (clk, x) = (input("clk"), input("x"));
    let one = {
        let bits = Bits::from_u64(1, 1).unwrap();
        let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
        value(&ir, op)
    };
    let gate = |ir: &mut WordIr, a, b| {
        let op = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Xor,
                    args: &[a, b],
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    };
    let nx = gate(&mut ir, x, one);
    let reg = |ir: &mut WordIr, name: &str, d| {
        let op = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name,
                    clk,
                    d,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    };
    let a = reg(&mut ir, "a", x);
    let b = reg(&mut ir, "b", nx);
    let d = gate(&mut ir, a, b);
    let r = reg(&mut ir, "r", d);
    for (name, v) in [("oa", a), ("ob", b), ("or", r)] {
        ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    ir
}

fn map_bit(bit: &BitIr) -> Db {
    let mut db = new_db();
    let mut t = db.begin();
    map_design(bit, match_lib(), libs(), &MapOpts::default(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    db
}

/// The netlist after `stages` runs of the register correspondence and the removal (`sweep` and
/// `sweep_flat` are two runs).
fn mapped(ir: &WordIr, stages: usize) -> (Db, u32) {
    let mut l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    propagate_port_constants(&mut l.bit, &[], &[]).unwrap();
    let mut s = BitSubject {
        ir: l.bit,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    };
    let mut env = sc_kernel::Env::default();
    for d in <SynthKnobs as sc_api::knob::Knobs>::defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "sweep".into();
    let mut proved = 0;
    for _ in 0..stages {
        let (mut pass, refinement) = RegisterCorrespondence::new(opts(200_000));
        run_pass(&mut env, &mut pass, &mut s, &refinement).unwrap_or_else(|d| panic!("{d:#?}"));
        proved += pass.constants() + pass.merged();
        run_pass(
            &mut env,
            &mut RemoveUnread::default(),
            &mut s,
            &BitRefinement,
        )
        .unwrap_or_else(|d| panic!("{d:#?}"));
    }
    (map_bit(&s.ir), proved)
}

fn check(golden: &WordIr, db: &Db, seq: bool) -> Result<Checked, Vec<Diagnostic>> {
    let snap = db.snapshot();
    let inputs = HoldInputs {
        seq_sweep: seq,
        ..HoldInputs::default()
    };
    check_golden_hooked(
        &golden.golden(),
        &snap.design,
        (libs(), match_lib()),
        DatapathKnobs::default(),
        None,
        (&opts(200_000), UNIT_COST, Some(&inputs), &[]),
        &Job::default(),
        &|_, _| {},
    )
}

#[test]
fn registers_that_two_runs_of_the_pass_removed_are_proved_again() {
    let ir = two_stage_ir();
    // Two runs, as `sweep` and `sweep_flat` are: `b` is merged into `a`, `r` is the constant 1.
    let (db, proved) = mapped(&ir, 2);
    assert_eq!(proved, 2);
    let codes = |e: &[Diagnostic]| {
        e.iter()
            .map(|d| d.code().as_str().to_owned())
            .collect::<Vec<_>>()
    };
    // Without the step of the check the netlist lacks registers that gold has.
    let errs = check(&ir, &db, false).unwrap_err();
    assert!(codes(&errs).iter().all(|c| c == "SYN0530"), "{errs:?}");
    let c = check(&ir, &db, true).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.held, 2);
    assert!(c.notes.iter().any(|n| n.code().as_str() == "SYN1104"));
}

#[test]
fn a_netlist_that_dropped_a_register_that_is_not_redundant_fails() {
    // `r` is not a constant here: the netlist of a golden side whose `b` is `x` (not `!x`).
    let ir = two_stage_ir();
    let (db, _) = mapped(&ir, 2);
    let mut broken = WordIr::new();
    let m = broken.add_module("top").unwrap();
    let mut input = |name: &str| {
        let op = broken
            .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
            .unwrap();
        value(&broken, op)
    };
    let (clk, x) = (input("clk"), input("x"));
    let reg = |ir: &mut WordIr, name: &str, d| {
        let op = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name,
                    clk,
                    d,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    };
    // The golden side: `b <= x`, so `a ^ b` is 0, not 1: the netlist of the two-stage design
    // (r = 1) is not this design.
    let a = reg(&mut broken, "a", x);
    let b = reg(&mut broken, "b", x);
    let op = broken
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::Xor,
                args: &[a, b],
            },
            None,
            None,
        )
        .unwrap();
    let d = value(&broken, op);
    let r = reg(&mut broken, "r", d);
    for (name, v) in [("oa", a), ("ob", b), ("or", r)] {
        broken
            .add_op(m, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    assert!(check(&broken, &db, true).is_err());
}
