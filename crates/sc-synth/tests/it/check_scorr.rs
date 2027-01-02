//! `synth.check` and the register correspondence: the registers that the netlist lacks because
//! the pass made them constants or merged them are proved again on the golden side.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, r"
)]

use craft_api::diag::Diagnostic;
use craft_bit::BitIr;
use craft_db::{Db, DpRegionTable};
use craft_kernel::Job;
use craft_pass::run_pass;
use sc_synth::map::units::UNIT_COST;
use std::sync::Arc;

use craft_word::{Bits, OpId, OpKind, OpSpec, ValueId, WordIr};
use sc_synth::{
    BitRefinement, BitSubject, Checked, Dce, GoldBase, HoldInputs, LowerOpts, MapOpts,
    RelationKind, RelationRow, Scorr, SeqRelations, check_golden_hooked, lower, map_design,
    propagate_port_constants,
};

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

fn inputs(steps: u32) -> HoldInputs {
    HoldInputs {
        scorr: true,
        reset_steps: steps,
        ..HoldInputs::default()
    }
}

/// The netlist after `stages` runs of the register correspondence and the removal (each stage is one
/// run of the stage `dce`), the relations proved and the record of the runs.
fn mapped(ir: &WordIr, stages: usize, steps: u32) -> (Db, u32, SeqRelations) {
    mapped_with(ir, stages, &inputs(steps))
}

fn mapped_with(ir: &WordIr, stages: usize, inputs: &HoldInputs) -> (Db, u32, SeqRelations) {
    let mut l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    propagate_port_constants(&mut l.bit, sc_synth::Fixed::tops(&[])).unwrap();
    // The golden side as lowered, before any run of the pass.
    let gold = Arc::new(GoldBase::new(l.bit.clone(), inputs, &[], None).unwrap());
    let mut s = BitSubject {
        ir: l.bit,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    };
    let mut env = craft_kernel::Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "sweep".into();
    let mut proved = 0;
    let mut record = SeqRelations::default();
    for _ in 0..stages {
        let (mut pass, refinement) = Scorr::new(opts(200_000), gold.clone(), false);
        run_pass(&mut env, &mut pass, &mut s, &refinement).unwrap_or_else(|d| panic!("{d:#?}"));
        proved += pass.constants() + pass.merged();
        record = record.appended(&pass.rows(record.next_run(), false));
        run_pass(&mut env, &mut Dce::default(), &mut s, &BitRefinement)
            .unwrap_or_else(|d| panic!("{d:#?}"));
    }
    (map_bit(&s.ir), proved, record)
}

/// `db` with `record` as its relations, in place.
fn recorded(db: &mut Db, record: SeqRelations) -> &Db {
    let mut t = db.begin();
    t.set_extension(Arc::new(record)).unwrap();
    let _ = t.commit("record");
    db
}

/// `db` with `record` as its relations.
fn with_record(mut db: Db, record: SeqRelations) -> Db {
    let mut t = db.begin();
    t.set_extension(Arc::new(record)).unwrap();
    let _ = t.commit("record");
    db
}

fn row(run: u32, reg: &str, kind: RelationKind, rep: &str) -> RelationRow {
    RelationRow {
        run,
        flat: false,
        module: "top".to_owned(),
        register: reg.to_owned(),
        kind,
        rep: rep.to_owned(),
    }
}

/// The record of the given rows, one run at a time in the order of their run numbers.
fn record_of(rows: &[RelationRow]) -> SeqRelations {
    let mut r = SeqRelations::default();
    for run in 0..=rows.iter().map(|x| x.run).max().unwrap_or(0) {
        let one: Vec<RelationRow> = rows.iter().filter(|x| x.run == run).cloned().collect();
        r = r.appended(&one);
    }
    r
}

fn check(golden: &WordIr, db: &Db, steps: u32) -> Result<Checked, Vec<Diagnostic>> {
    check_with(golden, db, &inputs(steps))
}

fn check_with(golden: &WordIr, db: &Db, inputs: &HoldInputs) -> Result<Checked, Vec<Diagnostic>> {
    let snap = db.snapshot();
    check_golden_hooked(
        &golden.golden(),
        &snap.design,
        (libs(), match_lib()),
        &LowerOpts::for_golden(sc_synth::lower::prove::TreeProof::default()),
        None,
        (&opts(200_000), UNIT_COST, Some(inputs), &[]),
        &Job::default(),
        &|_, _| {},
    )
}

fn codes(e: &[Diagnostic]) -> Vec<String> {
    e.iter()
        .map(|d| d.code().as_str().to_owned())
        .collect::<Vec<_>>()
}

#[test]
fn registers_that_two_runs_of_the_pass_removed_are_proved_again() {
    let ir = two_stage_ir();
    // Two runs of the pass, one after the other: `b` is merged into `a`, `r` is the constant 1.
    // `r` is 1 only from the second step on, so the reset phase has two steps.
    let (db, proved, record) = mapped(&ir, 2, 2);
    assert_eq!(proved, 2);
    // Without the record the netlist lacks registers that gold has.
    let errs = check(&ir, &db, 2).unwrap_err();
    assert!(codes(&errs).iter().all(|c| c == "SYN0530"), "{errs:?}");
    let db = with_record(db, record);
    let c = check(&ir, &db, 2).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.held, 2);
    assert!(c.notes.iter().any(|n| n.code().as_str() == "SYN1104"));
}

#[test]
fn the_reference_point_follows_the_steps_of_the_reset_phase() {
    // `b` is `!a` from the first step on and `r = a ^ b` is 1 from the second step on: with
    // one step only the complement is applied, with none nothing, with two both.
    let ir = two_stage_ir();
    for (steps, want) in [(0, 0), (1, 1), (2, 2)] {
        let (_, proved, _) = mapped(&ir, 1, steps);
        assert_eq!(proved, want, "steps {steps}");
    }
}

#[test]
fn a_crafted_relation_that_fails_the_base_is_refuted_with_its_name() {
    // The netlist of the unreduced design; the record says that `b` is the constant 1, true in
    // no state. With no step of the reset phase every relation fails its base as well.
    let ir = two_stage_ir();
    let (db, _, _) = mapped(&ir, 0, 2);
    let mut db = db;
    for (steps, rows) in [
        (2, vec![row(0, "b", RelationKind::One, "")]),
        (0, vec![row(0, "b", RelationKind::Complement, "a")]),
    ] {
        let errs = check(&ir, recorded(&mut db, record_of(&rows)), steps).unwrap_err();
        let hit: Vec<_> = errs
            .iter()
            .filter(|d| d.code().as_str() == "SYN1110")
            .collect();
        assert_eq!(hit.len(), 1, "steps {steps}: {errs:?}");
        assert!(hit[0].message.contains("top.b"), "{}", hit[0].message);
    }
}

#[test]
fn a_flipped_relation_is_refuted_and_a_right_one_passes() {
    let ir = two_stage_ir();
    let (db, _, record) = mapped(&ir, 2, 2);
    // The recorded complement of `b` flipped to an equal one.
    let flipped: Vec<RelationRow> = record
        .rows()
        .into_iter()
        .map(|mut r| {
            if r.kind == RelationKind::Complement {
                r.kind = RelationKind::Equal;
            }
            r
        })
        .collect();
    assert!(flipped.iter().any(|r| r.kind == RelationKind::Equal));
    let mut db = db;
    let errs = check(&ir, recorded(&mut db, record_of(&flipped)), 2).unwrap_err();
    assert!(codes(&errs).contains(&"SYN1110".to_owned()), "{errs:?}");
    assert!(check(&ir, recorded(&mut db, record), 2).is_ok());
}

/// `top(clk, clk2, x)`: `a <= x` on `clk`, `b <= x` on `clk2`, outputs `oa`, `ob`.
fn two_clock_ir() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let input = |ir: &mut WordIr, name: &str| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
            .unwrap();
        value(ir, op)
    };
    let (clk, clk2, x) = (
        input(&mut ir, "clk"),
        input(&mut ir, "clk2"),
        input(&mut ir, "x"),
    );
    let mut outs = Vec::new();
    for (name, c) in [("a", clk), ("b", clk2)] {
        let op = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name,
                    clk: c,
                    d: x,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        outs.push((format!("o{name}"), value(&ir, op)));
    }
    for (name, v) in &outs {
        ir.add_op(m, OpSpec::Output { name, value: *v }, None, None)
            .unwrap();
    }
    ir
}

#[test]
fn a_row_that_joins_flops_of_another_clock_is_refused() {
    let ir = two_clock_ir();
    let (db, _, _) = mapped(&ir, 0, 1);
    let db = with_record(db, record_of(&[row(0, "b", RelationKind::Equal, "a")]));
    let errs = check(&ir, &db, 1).unwrap_err();
    assert_eq!(codes(&errs), ["SYN1107"], "{errs:?}");
    assert!(errs[0].message.contains("top.b"), "{}", errs[0].message);
}

/// `top(clk, x)`: `a`, `b`, `c` all load `x`; outputs `oa`, `ob`, `oc`.
fn three_equal_ir() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let input = |ir: &mut WordIr, name: &str| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
            .unwrap();
        value(ir, op)
    };
    let (clk, x) = (input(&mut ir, "clk"), input(&mut ir, "x"));
    let mut outs = Vec::new();
    for name in ["a", "b", "c"] {
        let op = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name,
                    clk,
                    d: x,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        outs.push((format!("o{name}"), value(&ir, op)));
    }
    for (name, v) in &outs {
        ir.add_op(m, OpSpec::Output { name, value: *v }, None, None)
            .unwrap();
    }
    ir
}

/// The golden side of three equal registers and the netlist with only `a` kept: the pass
/// applied to it.
fn only_a() -> (WordIr, Db) {
    let ir = three_equal_ir();
    let (db, proved, _) = mapped(&ir, 1, 1);
    assert_eq!(proved, 2);
    (ir, db)
}

#[test]
fn a_chain_across_two_runs_is_followed_to_its_root() {
    let (ir, db) = only_a();
    // `c` to `b` in the first run, `b` to `a` in the second.
    let rows = [
        row(0, "c", RelationKind::Equal, "b"),
        row(1, "b", RelationKind::Equal, "a"),
    ];
    let db = with_record(db, record_of(&rows));
    let c = check(&ir, &db, 1).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.held, 2);
}

#[test]
fn a_cycle_across_two_runs_and_a_duplicate_are_refused_without_a_panic() {
    let (ir, mut db) = only_a();
    let cycle = [
        row(0, "b", RelationKind::Equal, "c"),
        row(1, "c", RelationKind::Equal, "b"),
    ];
    let errs = check(&ir, recorded(&mut db, record_of(&cycle)), 1).unwrap_err();
    assert!(codes(&errs).contains(&"SYN1108".to_owned()), "{errs:?}");
    let dup = [
        row(0, "b", RelationKind::Equal, "a"),
        row(1, "b", RelationKind::Equal, "a"),
    ];
    let errs = check(&ir, recorded(&mut db, record_of(&dup)), 1).unwrap_err();
    assert!(codes(&errs).contains(&"SYN1109".to_owned()), "{errs:?}");
}

#[test]
fn a_row_that_names_no_live_flop_is_unresolved() {
    let (ir, mut db) = only_a();
    for (reg, rep) in [("nosuch", "a"), ("b", "nosuch")] {
        let rows = [row(0, reg, RelationKind::Equal, rep)];
        let errs = check(&ir, recorded(&mut db, record_of(&rows)), 1).unwrap_err();
        assert!(
            codes(&errs).contains(&"SYN1106".to_owned()),
            "{reg}: {errs:?}"
        );
    }
    // A row for a module that the golden side lacks.
    let mut r = row(0, "b", RelationKind::Equal, "a");
    r.module = "elsewhere".to_owned();
    let errs = check(&ir, recorded(&mut db, record_of(&[r])), 1).unwrap_err();
    assert!(codes(&errs).contains(&"SYN1113".to_owned()), "{errs:?}");
}

/// `top(clk, en, x)`: a latch `l` and a register `a` that load `x`.
fn latch_ir() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let input = |ir: &mut WordIr, name: &str| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
            .unwrap();
        value(ir, op)
    };
    let (clk, en, x) = (
        input(&mut ir, "clk"),
        input(&mut ir, "en"),
        input(&mut ir, "x"),
    );
    let l = {
        let op = ir
            .add_op(
                m,
                OpSpec::Latch {
                    name: "l",
                    en,
                    d: x,
                },
                None,
                None,
            )
            .unwrap();
        value(&ir, op)
    };
    let a = {
        let op = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name: "a",
                    clk,
                    d: x,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        value(&ir, op)
    };
    for (name, v) in [("ol", l), ("oa", a)] {
        ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    ir
}

#[test]
fn a_row_that_names_a_latch_is_unresolved() {
    let ir = latch_ir();
    let (db, _, _) = mapped(&ir, 0, 1);
    let db = with_record(db, record_of(&[row(0, "l", RelationKind::Equal, "a")]));
    let errs = check(&ir, &db, 1).unwrap_err();
    assert!(codes(&errs).contains(&"SYN1106".to_owned()), "{errs:?}");
}

#[test]
fn without_a_record_the_lacking_registers_stay_unpaired() {
    let (ir, db) = only_a();
    let errs = check(&ir, &db, 1).unwrap_err();
    assert!(codes(&errs).iter().all(|c| c == "SYN0530"), "{errs:?}");
}

/// A design of registers that reset to 0 asynchronously (`rst`, active high): `z` loads `p`
/// and `w` loads `q`, `x` loads `z` and `y` loads `w`. Outputs `ox` and `oy`. With `merged`
/// the design is the netlist's: `zw` loads `p` and `xy` loads `zw`, both outputs read `xy`.
/// `x == y` holds from the first step of the reset phase on given `z == w`, which holds at the
/// end of the reset phase and is not closed under the step.
fn dependent_ir(merged: bool) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let input = |ir: &mut WordIr, name: &str| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
            .unwrap();
        value(ir, op)
    };
    let (clk, rst, p, q) = (
        input(&mut ir, "clk"),
        input(&mut ir, "rst"),
        input(&mut ir, "p"),
        input(&mut ir, "q"),
    );
    let zero = {
        let bits = Bits::from_u64(1, 0).unwrap();
        let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
        value(&ir, op)
    };
    let reg = |ir: &mut WordIr, name: &str, d| {
        let op = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name,
                    clk,
                    d,
                    en: None,
                    reset: Some(craft_word::Reset {
                        kind: craft_word::ResetKind::Async,
                        signal: rst,
                        value: zero,
                    }),
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    };
    let (ox, oy) = if merged {
        let z = reg(&mut ir, "z", p);
        let x = reg(&mut ir, "x", z);
        (x, x)
    } else {
        let z = reg(&mut ir, "z", p);
        let w = reg(&mut ir, "w", q);
        (reg(&mut ir, "x", z), reg(&mut ir, "y", w))
    };
    for (name, v) in [("ox", ox), ("oy", oy)] {
        ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    ir
}

fn dependent_inputs() -> HoldInputs {
    HoldInputs {
        resets: vec![("rst".to_owned(), true)],
        scorr: true,
        reset_steps: 1,
        skip_hold: true,
        ..HoldInputs::default()
    }
}

#[test]
fn a_dependent_is_dropped_and_the_relation_that_needed_it_is_proved_again() {
    // The netlist has merged both pairs. The record says `y == x` and `w == z`; the second is
    // false (`p` and `q` differ), the first holds only given the second. With the hold step
    // not complete (the second may have been dropped for another reason) the failure of
    // `w == z` is a dependent and `y == x` is asked again without it, fails, and is dropped:
    // nothing is substituted, so `y` and `w` have no partner (`SYN0530`, and `w` is not
    // removed as unread by a substitution of `y == x` from the first round).
    let golden = dependent_ir(false);
    let net = dependent_ir(true);
    let (db, _, _) = mapped_with(&net, 0, &dependent_inputs());
    let rows = [
        row(0, "w", RelationKind::Equal, "z"),
        row(0, "y", RelationKind::Equal, "x"),
    ];
    let db = with_record(db, record_of(&rows));
    let mut inputs = dependent_inputs();
    inputs.incomplete_hold = true;
    let errs = check_with(&golden, &db, &inputs).unwrap_err();
    // `y` and `w` were not substituted, so the netlist lacks a register that gold has.
    assert!(codes(&errs).contains(&"SYN0530".to_owned()), "{errs:?}");
    assert!(!codes(&errs).contains(&"SYN1111".to_owned()), "{errs:?}");
    let note = errs
        .iter()
        .find(|d| d.code().as_str() == "SYN1104")
        .unwrap();
    assert_eq!(note.payload["dependents"], 2, "{note:?}");
    assert_eq!(note.payload["proved"], 0, "{note:?}");
    // With every claim of the hold step proved the same relation is the hard error.
    let errs = check_with(&golden, &db, &dependent_inputs()).unwrap_err();
    assert!(codes(&errs).contains(&"SYN1111".to_owned()), "{errs:?}");
}

#[test]
fn a_later_run_does_not_apply_what_only_the_reduced_circuit_has() {
    // Two runs at one step of the reset phase. Run 0 merges `b` into `!a`; run 1 sees
    // `r <= a ^ !a`, which is 1 in every step of the reduced circuit. In gold `r` at step 1 is
    // `a0 ^ b0`, which is free, so the relation does not hold from step 1 on whatever the start
    // was and the pass must not apply it.
    let ir = two_stage_ir();
    let (_, proved, record) = mapped(&ir, 2, 1);
    assert_eq!(proved, 1, "{:?}", record.rows());
    assert!(record.rows().iter().all(|r| r.register != "r"));
}

/// `top(clk, x)`: `a <= x`, `b <= !x`, `c <= x`; outputs `oa`, `ob`, `oc`.
fn mixed_chain_ir() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let input = |ir: &mut WordIr, name: &str| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
            .unwrap();
        value(ir, op)
    };
    let (clk, x) = (input(&mut ir, "clk"), input(&mut ir, "x"));
    let one = {
        let bits = Bits::from_u64(1, 1).unwrap();
        let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
        value(&ir, op)
    };
    let nx = {
        let op = ir
            .add_op(
                m,
                OpSpec::Nary {
                    kind: OpKind::Xor,
                    args: &[x, one],
                },
                None,
                None,
            )
            .unwrap();
        value(&ir, op)
    };
    let mut outs = Vec::new();
    for (name, d) in [("a", x), ("b", nx), ("c", x)] {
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
        outs.push((format!("o{name}"), value(&ir, op)));
    }
    for (name, v) in &outs {
        ir.add_op(m, OpSpec::Output { name, value: *v }, None, None)
            .unwrap();
    }
    ir
}

#[test]
fn a_chain_of_complements_across_two_runs_keeps_its_parity() {
    // `c` is `!b` in the first run and `b` is `!a` in the second: `c` is `a`, not `!a`. The
    // netlist keeps `a` only (the pass applied `b = !a` and `c = a`).
    let ir = mixed_chain_ir();
    let (db, proved, _) = mapped(&ir, 1, 1);
    assert_eq!(proved, 2);
    let rows = [
        row(0, "c", RelationKind::Complement, "b"),
        row(1, "b", RelationKind::Complement, "a"),
    ];
    let mut db = db;
    let c = check(&ir, recorded(&mut db, record_of(&rows)), 1).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.held, 2);
}

/// `top(clk, x)`: `p <= x`, `q <= p`, `r <= 0`; outputs `oq`, `or`.
fn undecided_row_ir() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let input = |ir: &mut WordIr, name: &str| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
            .unwrap();
        value(ir, op)
    };
    let (clk, x) = (input(&mut ir, "clk"), input(&mut ir, "x"));
    let zero = {
        let bits = Bits::from_u64(1, 0).unwrap();
        let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
        value(&ir, op)
    };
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
    let p = reg(&mut ir, "p", x);
    let q = reg(&mut ir, "q", p);
    let r = reg(&mut ir, "r", zero);
    for (name, v) in [("oq", q), ("or", r)] {
        ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    ir
}

#[test]
fn a_row_that_is_not_proved_is_never_assumed_for_another() {
    // `p` is not 0 (it loads `x`), and `q == r` holds in gold only if `p` is 0 at the step
    // before. A set that put `p := 0` in before it asked the base of `q == r` would accept it.
    // Neither row holds on the golden side as it is, so both are refused.
    let ir = undecided_row_ir();
    let (db, _, _) = mapped(&ir, 0, 1);
    let rows = [
        row(0, "p", RelationKind::Zero, ""),
        row(1, "q", RelationKind::Equal, "r"),
    ];
    let mut db = db;
    let errs = check(&ir, recorded(&mut db, record_of(&rows)), 1).unwrap_err();
    let bad: Vec<&str> = errs
        .iter()
        .filter(|d| d.code().as_str() == "SYN1110")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(bad.len(), 2, "{errs:?}");
    assert!(bad.iter().any(|m| m.contains("top.p")), "{bad:?}");
    assert!(bad.iter().any(|m| m.contains("top.q")), "{bad:?}");
}

/// `top(clk, rst, x0..x13)`: `a`, `b` and `c` load the same parity of the inputs, summed in a
/// chain, in a tree and in a reversed chain (an asynchronous reset to 0 with `reset`). Only the
/// first `kept` of them exist, the others are the register `a`.
fn parity_ir(kept: usize, reset: bool) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let input = |ir: &mut WordIr, name: &str| {
        let op = ir
            .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
            .unwrap();
        value(ir, op)
    };
    let clk = input(&mut ir, "clk");
    let rst = input(&mut ir, "rst");
    let xs: Vec<ValueId> = (0..14).map(|i| input(&mut ir, &format!("x{i}"))).collect();
    let xor = |ir: &mut WordIr, a, b| {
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
    let chain = |ir: &mut WordIr, order: Vec<ValueId>| {
        let mut acc = order[0];
        for &x in &order[1..] {
            acc = xor(ir, acc, x);
        }
        acc
    };
    let d_chain = chain(&mut ir, xs.clone());
    let d_rev = chain(&mut ir, xs.iter().rev().copied().collect());
    let mut level = xs.clone();
    while level.len() > 1 {
        let mut next = Vec::new();
        for c in level.chunks(2) {
            next.push(if let [a, b] = c {
                xor(&mut ir, *a, *b)
            } else {
                c[0]
            });
        }
        level = next;
    }
    let zero = {
        let bits = Bits::from_u64(1, 0).unwrap();
        let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
        value(&ir, op)
    };
    let reg = |ir: &mut WordIr, name: &str, d| {
        let reset = reset.then_some(craft_word::Reset {
            kind: craft_word::ResetKind::Async,
            signal: rst,
            value: zero,
        });
        let op = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name,
                    clk,
                    d,
                    en: None,
                    reset,
                },
                None,
                None,
            )
            .unwrap();
        value(ir, op)
    };
    let a = reg(&mut ir, "a", d_chain);
    let b = if kept > 1 {
        reg(&mut ir, "b", level[0])
    } else {
        a
    };
    let c = if kept > 2 {
        reg(&mut ir, "c", d_rev)
    } else {
        a
    };
    for (name, v) in [("oa", a), ("ob", b), ("oc", c)] {
        ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
            .unwrap();
    }
    ir
}

fn check_budget(
    golden: &WordIr,
    db: &Db,
    inputs: &HoldInputs,
    (budget, escalation): (u64, u64),
) -> Result<Checked, Vec<Diagnostic>> {
    let snap = db.snapshot();
    let mut o = opts(budget);
    o.escalation = escalation;
    check_golden_hooked(
        &golden.golden(),
        &snap.design,
        (libs(), match_lib()),
        &LowerOpts::for_golden(sc_synth::lower::prove::TreeProof::default()),
        None,
        (&o, UNIT_COST, Some(inputs), &[]),
        &Job::default(),
        &|_, _| {},
    )
}

/// No reset: the base is a parity question; with a reset the base is easy and the step hard.
fn parity_inputs(reset: bool) -> HoldInputs {
    HoldInputs {
        resets: if reset {
            vec![("rst".to_owned(), true)]
        } else {
            Vec::new()
        },
        scorr: true,
        reset_steps: 1,
        skip_hold: true,
        ..HoldInputs::default()
    }
}

/// The netlist of `parity_ir(1, reset)` with the rows `b == a` and, when `chain`, `c == b`.
fn parity_db(reset: bool, chain: bool) -> Db {
    let (db, _, _) = mapped_with(&parity_ir(1, reset), 0, &parity_inputs(reset));
    let mut rows = vec![row(0, "b", RelationKind::Equal, "a")];
    if chain {
        rows.push(row(0, "c", RelationKind::Equal, "b"));
    }
    with_record(db, record_of(&rows))
}

fn codes_of(notes: &[Diagnostic]) -> Vec<&str> {
    notes.iter().map(|d| d.code().as_str()).collect()
}

#[test]
fn a_base_the_budget_leaves_open_is_asked_again_with_more() {
    let golden = parity_ir(2, false);
    let db = parity_db(false, false);
    let inputs = parity_inputs(false);
    let checked = check_budget(&golden, &db, &inputs, (8, 1_000_000)).unwrap();
    assert_eq!(
        (checked.unproved, checked.assumed),
        (0, 0),
        "{:?}",
        checked.notes
    );
    let note = checked
        .notes
        .iter()
        .find(|d| d.code().as_str() == "SYN1104")
        .unwrap();
    assert_eq!(note.payload["proved"], 1, "{note:?}");
}

#[test]
fn a_base_that_stays_open_is_assumed_and_never_syn0530() {
    let golden = parity_ir(2, false);
    let db = parity_db(false, false);
    let checked = check_budget(&golden, &db, &parity_inputs(false), (8, 0)).unwrap();
    assert_eq!(
        (checked.unproved, checked.assumed),
        (0, 1),
        "{:?}",
        checked.notes
    );
    let codes = codes_of(&checked.notes);
    assert!(codes.contains(&"SYN1112"), "{codes:?}");
    assert!(!codes.contains(&"SYN0530"), "{codes:?}");
}

#[test]
fn a_step_that_stays_open_is_assumed_and_never_syn0530() {
    // The reset makes the base easy: both registers are 0 after the reset phase. The step is
    // the parity question.
    let golden = parity_ir(2, true);
    let db = parity_db(true, false);
    let inputs = parity_inputs(true);
    let checked = check_budget(&golden, &db, &inputs, (8, 0)).unwrap();
    assert_eq!(
        (checked.unproved, checked.assumed),
        (0, 1),
        "{:?}",
        checked.notes
    );
    let codes = codes_of(&checked.notes);
    assert!(codes.contains(&"SYN1122"), "{codes:?}");
    assert!(
        !codes.contains(&"SYN1112") && !codes.contains(&"SYN0530"),
        "{codes:?}"
    );
    // With the escalation the step is decided.
    let checked = check_budget(&golden, &db, &inputs, (8, 1_000_000)).unwrap();
    assert_eq!(
        (checked.unproved, checked.assumed),
        (0, 0),
        "{:?}",
        checked.notes
    );
}

#[test]
fn an_open_row_in_a_chain_is_followed_to_its_root_and_assumed() {
    // `c == b` and `b == a` with `b` open at the base: the chain is resolved, so `c` and `b`
    // are both replaced by `a` (no register is replaced and used as a replacement).
    let golden = parity_ir(3, false);
    let db = parity_db(false, true);
    let checked = check_budget(&golden, &db, &parity_inputs(false), (8, 0)).unwrap();
    assert_eq!(
        (checked.unproved, checked.assumed),
        (0, 2),
        "{:?}",
        checked.notes
    );
    let codes = codes_of(&checked.notes);
    assert!(!codes.contains(&"SYN0530"), "{codes:?}");
}
