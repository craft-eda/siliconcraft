//! Why this file is Rust: a wrapper pass edits the result and the record of the real pass to make each wrong result, which no text can write.
//!
//! The self-check of the clock gate pass: `run_pass` with `ClockGateRefinement`. A wrapper pass
//! edits the result and the record after the real pass, so each test makes one kind of wrong
//! result.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, e, m"
)]

use std::sync::Arc;

use craft_bit::{BModuleId, BitIr, Lit, SetReset};
use craft_kernel::Env;
use craft_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta, PassReport, run_pass};
use sc_synth::{
    BitSubject, ClockGateOpts, ClockGateRefinement, ClockGating, GateOp, GateRecord, RelKind,
    Relation, Why,
};

use super::clock_gating::{Fx, by_name, fx, gates, opts, out, reproof, seq_by_name, subject};
use super::common::fixture::match_lib;

type Edit = Box<dyn Fn(&mut BitSubject, &mut GateRecord)>;

/// A pass that runs the clock gate pass and then edits its result.
struct Corrupt<'a> {
    inner: ClockGating<'a>,
    edit: Edit,
}

impl Pass<BitSubject> for Corrupt<'_> {
    type Evidence = Arc<GateRecord>;

    fn meta(&self) -> PassMeta {
        PassMeta::new("clock_gate", "a test pass", IrKind::Bit).with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "synth.self_check_patterns",
            },
        })
    }

    fn run(
        &mut self,
        subject: &mut BitSubject,
        env: &mut Env,
    ) -> Result<Arc<GateRecord>, craft_api::diag::Diagnostic> {
        let ran = self.inner.run(subject, env)?;
        let mut record: GateRecord = (*ran).clone();
        (self.edit)(subject, &mut record);
        Ok(Arc::new(record))
    }
}

fn knob_env() -> Env {
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env
}

struct Run {
    result: Result<PassReport, craft_api::diag::Diagnostic>,
    before: BitSubject,
    after: BitSubject,
    gate: Corrupt<'static>,
    check: ClockGateRefinement,
}

fn go(ir: BitIr, min_width: u32, conflicts: u64, edit: Edit) -> Run {
    go_with(
        ir,
        ClockGateOpts {
            // The wrapper passes make the implied moves by hand.
            implication: false,
            ..opts(min_width)
        },
        conflicts,
        edit,
    )
}

fn go_with(ir: BitIr, options: ClockGateOpts, conflicts: u64, edit: Edit) -> Run {
    let pass = ClockGating::new(match_lib(), options);
    let check = ClockGateRefinement::new(reproof(conflicts));
    let mut gate = Corrupt { inner: pass, edit };
    let before = subject(ir);
    let mut after = before.clone();
    let result = run_pass(&mut knob_env(), &mut gate, &mut after, &check);
    Run {
        result,
        before,
        after,
        gate,
        check,
    }
}

fn keep() -> Edit {
    Box::new(|_, _| {})
}

impl Run {
    /// The error of a failed run: its code and message; the subject is the input again.
    fn failed(&self) -> (String, String) {
        let e = self.result.as_ref().unwrap_err();
        assert!(
            self.after.ir.content_eq(&self.before.ir),
            "the runner restores the input"
        );
        (e.code().as_str().to_owned(), e.message.clone())
    }
}

fn top() -> BModuleId {
    BModuleId::new(0)
}

/// `a[0..4]` and `b[0]` on the enable `e`, so one gate.
fn shared() -> Fx {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    d.bus("a", 4, clk, Some(e));
    d.bus("b", 1, clk, Some(e));
    d
}

#[test]
fn the_gated_result_passes_its_self_check() {
    let r = go(shared().ir, 3, 1000, keep());
    r.result.as_ref().unwrap();
    assert_eq!(r.gate.inner.report.gates, 1);
    assert_eq!(r.check.undecided(), 0);
    assert_eq!(r.check.notes().len(), 0);
}

#[test]
fn an_unchanged_ir_with_an_empty_record_passes() {
    let mut d = fx();
    let clk = d.clk;
    d.bus("a", 4, clk, None);
    let r = go(d.ir, 3, 1000, keep());
    r.result.as_ref().unwrap();
    assert_eq!(r.gate.inner.report.gates, 0);
}

#[test]
fn a_changed_ir_with_an_empty_record_fails() {
    let r = go(
        shared().ir,
        3,
        1000,
        Box::new(|_, rec| *rec = sc_synth::GateRecord::default()),
    );
    assert_eq!(
        r.failed(),
        (
            "SYN1211".to_owned(),
            "pass clock_gate: the pass recorded nothing and still changed the Bit IR".to_owned()
        )
    );
}

#[test]
fn a_result_that_is_not_the_recorded_edit_fails() {
    let d = shared();
    let x = d.x;
    let r = go(
        d.ir,
        3,
        1000,
        Box::new(move |s, _| {
            let seq = seq_by_name(&s.ir, top(), "a[0]");
            let clk = s.ir.seq_info(seq).clk;
            s.ir.set_dff_controls(&[(seq, clk.unwrap(), Some(x))])
                .unwrap();
        }),
    );
    assert_eq!(
        r.failed(),
        (
            "SYN1211".to_owned(),
            "pass clock_gate: the result is not the input with the recorded edits".to_owned()
        )
    );
}

/// Two groups, `a` on `e` and `b` on `f`.
fn two_groups() -> Fx {
    let mut d = fx();
    let (clk, e, f) = (d.clk, d.e, d.f);
    d.bus("a", 3, clk, Some(e));
    d.bus("b", 3, clk, Some(f));
    d
}

#[test]
fn a_recorded_move_onto_a_gate_of_another_enable_fails() {
    let d = two_groups();
    let e = d.e;
    let r = go(
        d.ir,
        3,
        1000,
        Box::new(move |s, rec| {
            let g = gates(&s.ir, top());
            assert_eq!(g[0].1.en, Some(e), "gate 0 is the one of `e`");
            // `b[0]` is behind gate 1 (enable `f`); move it behind gate 0 in the result and
            // in the record.
            let seq = seq_by_name(&s.ir, top(), "b[0]");
            s.ir.set_dff_controls(&[(seq, out(&g[0].1), None)]).unwrap();
            for op in &mut rec.ops {
                if let GateOp::Move { seq: q, gate, .. } = op
                    && *q == seq
                {
                    *gate = 0;
                }
            }
        }),
    );
    assert_eq!(
        r.failed(),
        (
            "SYN1211".to_owned(),
            "pass clock_gate: register b[0]: the enable along its new clock is not its old enable"
                .to_owned()
        )
    );
}

#[test]
fn a_recorded_take_that_is_not_in_gate_form_fails() {
    let mut d = fx();
    let (clk, clk2, e, f, m) = (d.clk, d.clk2, d.e, d.f, d.m);
    let (_, q) = d.ir.latch(m, clk.not(), f, "cg_lat", None).unwrap();
    let g = d.ir.and(m, clk, q, None).unwrap();
    d.bus("r", 3, g, Some(e));
    let r = go(
        d.ir,
        3,
        1000,
        Box::new(move |_, rec| rec.takes[0].clk = clk2),
    );
    assert_eq!(
        r.failed(),
        (
            "SYN1211".to_owned(),
            "pass clock_gate: take cg_lat: the latch is not in clock-gate form in the input"
                .to_owned()
        )
    );
}

#[test]
fn a_recorded_move_behind_a_gate_of_another_clock_fails() {
    let mut d = fx();
    let (clk, clk2, e) = (d.clk, d.clk2, d.e);
    d.bus("a", 3, clk, Some(e));
    d.bus("b", 3, clk2, Some(e));
    let r = go(
        d.ir,
        3,
        1000,
        Box::new(move |s, rec| {
            let g = gates(&s.ir, top());
            assert_eq!(g[0].1.clk, Some(clk), "gate 0 is on `clk`");
            let seq = seq_by_name(&s.ir, top(), "b[0]");
            s.ir.set_dff_controls(&[(seq, out(&g[0].1), None)]).unwrap();
            for op in &mut rec.ops {
                if let GateOp::Move { seq: q, gate, .. } = op
                    && *q == seq
                {
                    *gate = 0;
                }
            }
        }),
    );
    assert_eq!(
        r.failed(),
        (
            "SYN1211".to_owned(),
            "pass clock_gate: register b[0]: the gate clock is not its old clock".to_owned()
        )
    );
}

/// The edit of an equal-enable move by hand: flop `b[0]` (enable `en0`) behind the gate of `e`
/// with no enable of its own, with the relation `en0 == e`.
fn equal_move(en0: Lit, e: Lit) -> Edit {
    Box::new(move |s, rec| {
        let b0 = seq_by_name(&s.ir, top(), "b[0]");
        let g0 = out(&gates(&s.ir, top())[0].1);
        s.ir.set_dff_controls(&[(b0, g0, None)]).unwrap();
        let r = rec;
        let i = u32::try_from(r.relations.len()).unwrap();
        r.relations.push(Relation {
            m: top(),
            kind: RelKind::Equal,
            a: en0,
            b: e,
        });
        r.ops.push(GateOp::Move {
            seq: b0,
            gate: 0,
            keep_en: false,
            why: Why::Equal(i),
        });
    })
}

#[test]
fn a_recorded_equality_that_holds_passes() {
    let mut d = fx();
    let (clk, e, m) = (d.clk, d.e, d.m);
    let s = d.ir.add_input(m, "s", 0).unwrap();
    let t = d.ir.xor(m, e, s, None).unwrap();
    let same = d.ir.xor(m, t, s, None).unwrap();
    assert_ne!(same, e, "the enable is `e` only by its function");
    d.bus("a", 4, clk, Some(e));
    d.flop("b[0]", clk, Some(same));
    let r = go(d.ir, 3, 1000, equal_move(same, e));
    r.result.as_ref().unwrap();
    assert_eq!(by_name(&r.after.ir, top(), "b[0]").en, None);
}

#[test]
fn a_recorded_equality_that_does_not_hold_fails() {
    let mut d = fx();
    let (clk, e, m) = (d.clk, d.e, d.m);
    let s = d.ir.add_input(m, "s", 0).unwrap();
    let both = d.ir.and(m, e, s, None).unwrap();
    d.bus("a", 4, clk, Some(e));
    d.flop("b[0]", clk, Some(both));
    let r = go(d.ir, 3, 1000, equal_move(both, e));
    let (code, msg) = r.failed();
    assert_eq!(code, "SYN1211");
    assert_eq!(
        msg,
        format!(
            "pass clock_gate: relation {} == {}, used by register b[0] behind clock_gate_0 in module top does not hold: a counterexample over 2 free signals",
            both.node(),
            e.node()
        )
    );
}

/// The edit of an S2 move by hand: flop `b[0]` (enable `en0`) behind the gate of `e`, keeping
/// its own enable, with the relation `en0 -> e`.
fn implied_move(en0: Lit, e: Lit) -> Edit {
    Box::new(move |s, rec| {
        let b0 = seq_by_name(&s.ir, top(), "b[0]");
        let g0 = out(&gates(&s.ir, top())[0].1);
        s.ir.set_dff_controls(&[(b0, g0, Some(en0))]).unwrap();
        let r = rec;
        let i = u32::try_from(r.relations.len()).unwrap();
        r.relations.push(Relation {
            m: top(),
            kind: RelKind::Implies,
            a: en0,
            b: e,
        });
        r.ops.push(GateOp::Move {
            seq: b0,
            gate: 0,
            keep_en: true,
            why: Why::Implied(i),
        });
    })
}

#[test]
fn a_recorded_implication_that_does_not_hold_fails() {
    let mut d = fx();
    let (clk, e, m) = (d.clk, d.e, d.m);
    let s = d.ir.add_input(m, "s", 0).unwrap();
    d.bus("a", 4, clk, Some(e));
    d.flop("b[0]", clk, Some(s));
    let r = go(d.ir, 3, 1000, implied_move(s, e));
    let (code, msg) = r.failed();
    assert_eq!(code, "SYN1211");
    assert_eq!(
        msg,
        format!(
            "pass clock_gate: relation {} -> {}, used by register b[0] behind clock_gate_0 in module top does not hold: a counterexample over 2 free signals",
            s.node(),
            e.node()
        )
    );
}

#[test]
fn a_recorded_implication_that_holds_passes() {
    let mut d = fx();
    let (clk, e, m) = (d.clk, d.e, d.m);
    let s = d.ir.add_input(m, "s", 0).unwrap();
    let both = d.ir.and(m, e, s, None).unwrap();
    d.bus("a", 4, clk, Some(e));
    d.flop("b[0]", clk, Some(both));
    let r = go(d.ir, 3, 1000, implied_move(both, e));
    r.result.as_ref().unwrap();
    assert_eq!(r.check.undecided(), 0);
    let b0 = by_name(&r.after.ir, top(), "b[0]");
    assert_eq!(b0.en, Some(both));
}

/// The low `n` bits of `x * y` as shifted rows added one after the other.
fn product(ir: &mut BitIr, m: BModuleId, x: &[Lit], y: &[Lit]) -> Vec<Lit> {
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

/// `en` and `en & (a * b == b * a)`: the second implies the first, and the converse holds only
/// because multiplication commutes.
pub(crate) fn product_enable(d: &mut Fx, n: u32) -> (Lit, Lit) {
    let m = d.m;
    let a: Vec<Lit> = (0..n)
        .map(|i| d.ir.add_input(m, "pa", i).unwrap())
        .collect();
    let b: Vec<Lit> = (0..n)
        .map(|i| d.ir.add_input(m, "pb", i).unwrap())
        .collect();
    let en = d.ir.add_input(m, "en", 0).unwrap();
    let p = product(&mut d.ir, m, &a, &b);
    let q = product(&mut d.ir, m, &b, &a);
    let mut eq = Lit::TRUE;
    for (x, y) in p.into_iter().zip(q) {
        let same = d.ir.xor(m, x, y, None).unwrap().not();
        eq = d.ir.and(m, eq, same, None).unwrap();
    }
    let e2 = d.ir.and(m, en, eq, None).unwrap();
    (en, e2)
}

fn open_run(conflicts: u64) -> Run {
    open_run_n(6, conflicts)
}

/// `n` is 6: the re-proof of the commutativity of an 8 x 8 product is not decided within 200000
/// conflicts (measured), a 6 x 6 one is decided within 20000 and is open at 1000.
fn open_run_n(n: u32, conflicts: u64) -> Run {
    let mut d = fx();
    let clk = d.clk;
    let (e1, e2) = product_enable(&mut d, n);
    d.bus("g", 3, clk, Some(e2));
    d.flop("c[0]", clk, Some(e1));
    go(
        d.ir,
        3,
        conflicts,
        Box::new(move |s, rec| {
            let c0 = seq_by_name(&s.ir, top(), "c[0]");
            let g0 = out(&gates(&s.ir, top())[0].1);
            s.ir.set_dff_controls(&[(c0, g0, Some(e1))]).unwrap();
            let r = rec;
            r.relations.push(Relation {
                m: top(),
                kind: RelKind::Implies,
                a: e1,
                b: e2,
            });
            r.ops.push(GateOp::Move {
                seq: c0,
                gate: 0,
                keep_en: true,
                why: Why::Implied(0),
            });
        }),
    )
}

#[test]
fn an_implication_the_reproof_does_not_decide_is_a_warning_and_a_count() {
    let r = open_run(1);
    r.result.as_ref().unwrap();
    assert_eq!(r.check.undecided(), 1);
    let notes = r.check.notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code().as_str(), "SYN1212");
    assert!(
        notes[0].message.starts_with(
            "module top: 1 relations the pass applied were not proved again within 1 conflicts ("
        ),
        "{}",
        notes[0].message
    );
    let r = open_run(200_000);
    r.result.as_ref().unwrap();
    assert_eq!(r.check.undecided(), 0);
    assert_eq!(r.check.notes().len(), 0);
}

/// Flops `s[0..3]` with enable `e` and a synchronous reset `ctl(r, e)`.
fn reset_fixture(ctl: impl FnOnce(&mut BitIr, BModuleId, Lit, Lit) -> Lit) -> Run {
    let mut d = fx();
    let (clk, e, r, m) = (d.clk, d.e, d.r, d.m);
    let c = ctl(&mut d.ir, m, r, e);
    for i in 0..3 {
        d.flop_with(&format!("s[{i}]"), clk, Some(e), Some((c, SetReset::Reset)));
    }
    go(d.ir, 3, 1000, keep())
}

#[test]
fn a_reset_that_wins_over_the_enable_passes_its_self_check() {
    // The OR of enable and reset is made by the pass, so the check reads it in the result.
    let r = reset_fixture(|_, _, r, _| r);
    r.result.as_ref().unwrap();
    assert_eq!(r.gate.inner.report.gates, 1);
}

#[test]
fn a_reset_under_the_enable_passes_its_self_check() {
    let r = reset_fixture(|ir, m, r, e| ir.and(m, r, e, None).unwrap());
    r.result.as_ref().unwrap();
    assert_eq!(r.gate.inner.report.gates, 1);
}

#[test]
fn a_record_that_cannot_be_applied_is_syn1211() {
    let r = go(
        shared().ir,
        3,
        1000,
        Box::new(|_, rec| {
            for op in &mut rec.ops {
                if let GateOp::Move { gate, .. } = op {
                    *gate = 7;
                }
            }
        }),
    );
    let (code, msg) = r.failed();
    assert_eq!(code, "SYN1211");
    assert!(
        msg.starts_with("pass clock_gate: the record cannot be applied to the input: "),
        "{msg}"
    );
    assert!(
        msg.ends_with("moves behind gate 7, which is not made"),
        "{msg}"
    );
}

// A loop in the cone of a relation (the `its cone has a loop` reason) cannot be tested: the Bit
// IR makes every gate from existing fanins and the verifier refuses a loop through logic, so no
// verified Bit IR has a cone with a loop to hand to the check.

/// A design with `a[0..4]` gated by `e`, a flop `h` with no enable whose data is `q ^ x`
/// (`x` given), and a flop `k` with the enable `f` and the same data shape.
fn hold_fixture(x: impl FnOnce(&mut BitIr, BModuleId, Lit, Lit) -> Lit) -> (Fx, Lit) {
    let mut d = fx();
    let (clk, e, f, m) = (d.clk, d.e, d.f, d.m);
    d.bus("a", 4, clk, Some(e));
    let xl = x(&mut d.ir, m, e, f);
    for (name, en) in [("h", None), ("k", Some(f))] {
        let seq = d.flop(name, clk, en);
        let q = Lit::new(d.ir.seq_info(seq).node, false);
        let t = d.ir.xor(m, xl, q, None).unwrap();
        d.ir.set_seq_data(seq, t).unwrap();
    }
    (d, xl)
}

/// The edit of a move of flop `name` behind gate 0 by the hold relation `rel`, with `equal`.
fn hold_move(
    name: &'static str,
    rel: impl Fn(&BitIr) -> Relation + 'static,
    equal: Option<Relation>,
) -> Edit {
    Box::new(move |s, rec| {
        let h = seq_by_name(&s.ir, top(), name);
        let g0 = out(&gates(&s.ir, top())[0].1);
        s.ir.set_dff_controls(&[(h, g0, None)]).unwrap();
        let hold = u32::try_from(rec.relations.len()).unwrap();
        rec.relations.push(rel(&s.ir));
        let eq = equal.map(|r| {
            rec.relations.push(r);
            hold + 1
        });
        rec.ops.push(GateOp::Move {
            seq: h,
            gate: 0,
            keep_en: false,
            why: Why::Hold { hold, equal: eq },
        });
    })
}

/// The hold relation of flop `name` for the enable `g`: `(!g & !0) -> d == q`.
fn hold_of(name: &'static str, g: Lit) -> impl Fn(&BitIr) -> Relation {
    move |ir| {
        let info = by_name(ir, top(), name);
        Relation {
            m: top(),
            kind: RelKind::Hold {
                q: Lit::new(info.node, false),
                r: Lit::FALSE,
            },
            a: g,
            b: info.data,
        }
    }
}

#[test]
fn a_recorded_hold_that_holds_passes() {
    let (d, e) = hold_fixture(|_, _, e, _| e);
    let r = go(d.ir, 3, 1000, hold_move("h", hold_of("h", e), None));
    r.result.as_ref().unwrap();
    assert_eq!(by_name(&r.after.ir, top(), "h").en, None);
}

#[test]
fn a_recorded_hold_of_another_flop_fails_check_4() {
    // The relation names the output and data of `k`, but moves `h`.
    let (d, e) = hold_fixture(|_, _, e, _| e);
    let r = go(d.ir, 3, 1000, hold_move("h", hold_of("k", e), None));
    let (code, msg) = r.failed();
    assert_eq!(code, "SYN1211");
    assert_eq!(
        msg,
        "pass clock_gate: register h: the enable along its new clock is not its old enable"
    );
}

#[test]
fn a_recorded_hold_with_other_data_fails_check_4() {
    let (d, e) = hold_fixture(|_, _, e, _| e);
    let wrong = move |ir: &BitIr| Relation {
        b: e,
        ..hold_of("h", e)(ir)
    };
    let r = go(d.ir, 3, 1000, hold_move("h", wrong, None));
    let (code, msg) = r.failed();
    assert_eq!(code, "SYN1211");
    assert_eq!(
        msg,
        "pass clock_gate: register h: the enable along its new clock is not its old enable"
    );
}

#[test]
fn a_recorded_hold_of_a_flop_that_has_an_enable_fails_check_4() {
    let (d, e) = hold_fixture(|_, _, e, _| e);
    let r = go(d.ir, 3, 1000, hold_move("k", hold_of("k", e), None));
    let (code, msg) = r.failed();
    assert_eq!(code, "SYN1211");
    assert_eq!(
        msg,
        "pass clock_gate: register k: the enable along its new clock is not its old enable"
    );
}

#[test]
fn a_recorded_hold_that_does_not_hold_fails_the_reproof() {
    // The gate has the enable `e`, but `h` toggles with `f`: it does not keep its value where
    // `e` is off.
    let (d, _) = hold_fixture(|_, _, _, f| f);
    let e = d.e;
    let r = go(d.ir, 3, 1000, hold_move("h", hold_of("h", e), None));
    let (code, msg) = r.failed();
    assert_eq!(code, "SYN1211");
    assert!(msg.contains("does not hold"), "{msg}");
}

/// The enable `same = (e ^ s) ^ s`, equal to `e` by its function only: the hold is proved for
/// `same`, and the gate of `e` takes the flop by the equality `same == e` (S1).
fn merged_hold(equal_to: impl Fn(Lit, Lit) -> Lit) -> Run {
    let (d, same) = hold_fixture(|ir, m, e, _| {
        let s = ir.add_input(m, "s", 0).unwrap();
        let t = ir.xor(m, e, s, None).unwrap();
        ir.xor(m, t, s, None).unwrap()
    });
    let e = d.e;
    let eq = Relation {
        m: top(),
        kind: RelKind::Equal,
        a: same,
        b: equal_to(same, e),
    };
    go(d.ir, 3, 1000, hold_move("h", hold_of("h", same), Some(eq)))
}

#[test]
fn a_recorded_hold_merged_by_an_equality_passes() {
    let r = merged_hold(|_, e| e);
    r.result.as_ref().unwrap();
    assert_eq!(by_name(&r.after.ir, top(), "h").en, None);
}

#[test]
fn a_recorded_hold_merged_by_an_equality_to_another_enable_fails() {
    // The equality joins `same` to `f`, but the gate has the enable `e`.
    let r = merged_hold(|_, _| Lit::FALSE);
    let (code, msg) = r.failed();
    assert_eq!(code, "SYN1211");
    assert!(msg.contains("enable along its new clock"), "{msg}");
}

/// Four flops with no enable that toggle with `x`: the hold search gates them by `x` and
/// rewrites their data to the complement of their output.
fn toggling() -> Fx {
    let mut d = fx();
    let (clk, x, m) = (d.clk, d.x, d.m);
    for i in 0..4 {
        let seq = d.flop(&format!("t[{i}]"), clk, None);
        let q = Lit::new(d.ir.seq_info(seq).node, false);
        let t = d.ir.xor(m, x, q, None).unwrap();
        d.ir.set_seq_data(seq, t).unwrap();
    }
    d
}

fn hold_options() -> ClockGateOpts {
    ClockGateOpts {
        hold: true,
        ..opts(3)
    }
}

#[test]
fn a_data_rewrite_passes_its_self_check() {
    let r = go_with(toggling().ir, hold_options(), 1000, keep());
    r.result.as_ref().unwrap();
    assert_eq!(r.check.undecided(), 0);
    let info = by_name(&r.after.ir, top(), "t[0]");
    assert_eq!(info.data, Lit::new(info.node, false).not());
    assert_eq!(r.gate.inner.report.rewrites[0].bits, 4);
}

#[test]
fn a_data_rewrite_whose_relation_names_another_reset_fails_check_4() {
    let e = toggling().e;
    let edit: Edit = Box::new(move |_, rec| {
        for r in &mut rec.relations {
            if let RelKind::Rewrite { d2, .. } = r.kind {
                r.kind = RelKind::Rewrite { r: e, d2 };
            }
        }
    });
    let r = go_with(toggling().ir, hold_options(), 1000, edit);
    let (code, msg) = r.failed();
    assert_eq!(code, "SYN1211");
    assert_eq!(
        msg,
        "pass clock_gate: register t[0]: the data rewrite does not rest on its relation"
    );
}

#[test]
fn a_data_rewrite_of_a_bit_with_a_wrong_new_literal_is_not_the_replay() {
    let edit: Edit = Box::new(|_, rec| {
        for op in &mut rec.ops {
            if let GateOp::Data { bits, .. } = op {
                bits[0].d2 = Lit::TRUE;
            }
        }
    });
    let r = go_with(toggling().ir, hold_options(), 1000, edit);
    let (code, msg) = r.failed();
    assert_eq!(code, "SYN1211");
    assert!(msg.contains("the record cannot be applied"), "{msg}");
}
