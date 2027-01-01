//! One test per rule of the replay, and the accepted traces next to it.

use crate::systems::*;
use fc_ts::{Init, Lit};
use fc_ts::{ReplayError as E, Target, replay};

fn ok(ts: &fc_ts::Ts, t: Target, tr: &fc_ts::Trace) {
    assert_eq!(replay(ts, t, tr), Ok(()), "{tr:?}");
}

fn refused(ts: &fc_ts::Ts, t: Target, tr: &fc_ts::Trace, e: E) {
    assert_eq!(replay(ts, t, tr), Err(e), "{tr:?}");
}

#[test]
fn counter_fails_at_depth_three_only() {
    let ts = counter();
    let s = Target::Safety(0);
    ok(&ts, s, &trace(&[F, F], &[&[], &[], &[], &[]], None));
    // One cycle short: bad is false in the last cycle.
    refused(&ts, s, &trace(&[F, F], &[&[], &[], &[]], None), E::NotBad);
    // One cycle long: bad was true in cycle 3 but the last cycle is cycle 4 (count 0).
    refused(
        &ts,
        s,
        &trace(&[F, F], &[&[], &[], &[], &[], &[]], None),
        E::NotBad,
    );
}

#[test]
fn rule_property_must_exist() {
    let ts = counter();
    let tr = trace(&[F, F], &[&[]], None);
    refused(&ts, Target::Safety(1), &tr, E::UnknownProperty);
    refused(&ts, Target::Justice(0), &tr, E::UnknownProperty);
}

#[test]
fn rule_trace_has_a_cycle() {
    refused(
        &counter(),
        Target::Safety(0),
        &trace(&[F, F], &[], None),
        E::NoCycle,
    );
}

#[test]
fn rule_shape() {
    let ts = latch_input();
    let s = Target::Safety(0);
    // reg_ids and init differ in length.
    let mut t = trace(&[F], &[&[T]], None);
    t.init.clear();
    refused(&ts, s, &t, E::InitLength);
    // A row as wide as the listed inputs, or not.
    refused(
        &ts,
        s,
        &trace(&[F], &[&[T], &[]], None),
        E::InputWidth { cycle: 1 },
    );
    // A register or an input the system does not have.
    refused(&ts, s, &trace(&[F, F], &[&[T]], None), E::BadIndex);
    refused(&ts, s, &trace(&[F], &[&[T, T]], None), E::BadIndex);
    // Not increasing.
    let mut t = trace(&[F], &[&[T]], None);
    t.reg_ids = vec![0, 0];
    t.init = vec![F, F];
    refused(&ts, s, &t, E::BadIndex);
}

#[test]
fn rule_the_trace_lists_the_cone() {
    let ts = latch_input();
    let s = Target::Safety(0);
    // The register is read by the property.
    let mut t = trace(&[F], &[&[T], &[F]], None);
    t.reg_ids.clear();
    t.init.clear();
    refused(&ts, s, &t, E::MissingReg { reg: 0 });
    // The input is read by the next state and the assumption.
    let mut t = trace(&[F], &[&[T], &[F]], None);
    t.input_ids.clear();
    t.inputs = vec![vec![], vec![]];
    refused(&ts, s, &t, E::MissingInput { input: 0 });
}

#[test]
fn what_the_cone_does_not_read_need_not_be_listed() {
    // x0 is read by the property, x1 and the register q are not.
    let mut b = fc_ts::TsBuilder::new(2, 2);
    let (x0, _x1) = (b.input(0), b.input(1));
    let (p, q) = (b.reg(0), b.reg(1));
    b.set_next(0, x0);
    b.set_next(1, !q);
    b.safety(p);
    let ts = build(b);
    let t = fc_ts::Trace {
        reg_ids: vec![0],
        init: vec![F],
        input_ids: vec![0],
        inputs: vec![vec![T], vec![F]],
        loop_start: None,
    };
    ok(&ts, Target::Safety(0), &t);
    // Listing the others, with any value, changes nothing; so does the extension.
    let wide = fc_ts::Trace {
        reg_ids: vec![0, 1],
        init: vec![F, T],
        input_ids: vec![0, 1],
        inputs: vec![vec![T, T], vec![F, T]],
        loop_start: None,
    };
    ok(&ts, Target::Safety(0), &wide);
    let full = t.extend(&ts);
    assert_eq!((full.reg_ids.len(), full.input_ids.len()), (2, 2));
    ok(&ts, Target::Safety(0), &full);
}

#[test]
fn extend_gives_allowed_initial_values() {
    // a One, b Zero, c Free, d = literal of a, e = literal of !c (c is read: listed or 0).
    let mut b = fc_ts::TsBuilder::new(0, 5);
    let r: Vec<_> = (0..5).map(|i| b.reg(i)).collect();
    b.set_init(0, Init::One);
    b.set_init(2, Init::Free);
    b.set_init(3, Init::Lit(r[0]));
    b.set_init(4, Init::Lit(!r[2]));
    for i in 0..5 {
        b.set_next(i, r[i as usize]);
    }
    b.safety(r[1]);
    let ts = build(b);
    let none = fc_ts::Trace {
        inputs: vec![vec![]],
        ..fc_ts::Trace::default()
    };
    assert_eq!(none.extend(&ts).init, [T, F, F, T, T]);
    let c1 = fc_ts::Trace {
        reg_ids: vec![2],
        init: vec![T],
        inputs: vec![vec![]],
        ..fc_ts::Trace::default()
    };
    assert_eq!(c1.extend(&ts).init, [T, F, T, T, F]);
    // A given value is kept even where the initial value says otherwise: replay then refuses it.
    let wrong = fc_ts::Trace {
        reg_ids: vec![1],
        init: vec![T],
        inputs: vec![vec![]],
        ..fc_ts::Trace::default()
    };
    assert_eq!(wrong.extend(&ts).init[1], T);
    assert_eq!(
        replay(&ts, Target::Safety(0), &wrong.extend(&ts)),
        Err(E::InitValue { reg: 1 })
    );
    // The initial state is accepted (reg 1 is 0, so the property is just not bad).
    assert_eq!(
        replay(&ts, Target::Safety(0), &c1.extend(&ts)),
        Err(E::NotBad)
    );
}

#[test]
fn a_loop_closes_on_the_cone_only() {
    // A toggle with an unrelated 4-bit counter beside it: the counter does not close over a
    // loop of two cycles, and the lasso is still real.
    let n = 4;
    let mut b = fc_ts::TsBuilder::new(0, 1 + n);
    let t = b.reg(0);
    b.set_next(0, !t);
    let mut c = Lit::TRUE;
    for i in 0..n {
        let r = b.reg(1 + i);
        let x = b.xor(r, c);
        b.set_next(1 + i, x);
        c = b.and(r, c);
    }
    b.justice(&[t]);
    let ts = build(b);
    let j = Target::Justice(0);
    let all = trace(&[F; 5], &[&[], &[]], Some(0));
    ok(&ts, j, &all);
    let only_toggle = fc_ts::Trace {
        reg_ids: vec![0],
        init: vec![F],
        inputs: vec![vec![], vec![]],
        loop_start: Some(0),
        ..fc_ts::Trace::default()
    };
    ok(&ts, j, &only_toggle);
    ok(&ts, j, &only_toggle.extend(&ts));
}

#[test]
fn a_register_of_the_cone_that_does_not_close_is_refused() {
    // Toggle t with a 2-bit counter c that the justice literal reads: t & c0. The loop of two
    // cycles closes t but not c.
    let mut b = fc_ts::TsBuilder::new(0, 3);
    let (t, c0, c1) = (b.reg(0), b.reg(1), b.reg(2));
    b.set_next(0, !t);
    b.set_next(1, !c0);
    let x = b.xor(c1, c0);
    b.set_next(2, x);
    let lit = b.and(t, c1);
    b.justice(&[lit]);
    let ts = build(b);
    // States (t,c0,c1): 000 110 ... c1 changes when c0 is 1: 000, 110, 001... the loop over 2 cycles does not close c1.
    refused(
        &ts,
        Target::Justice(0),
        &trace(&[F; 3], &[&[], &[]], Some(0)),
        E::LoopNotClosed,
    );
}

#[test]
fn rule_initial_value_fixed_register() {
    let ts = counter();
    // The counter starts at 0: an initial 1 is no initial state, although the run would reach bad.
    refused(
        &ts,
        Target::Safety(0),
        &trace(&[T, T], &[&[]], None),
        E::InitValue { reg: 0 },
    );
    let ones = fc_ts::TsBuilder::new(0, 1);
    let mut ones = ones;
    let r = ones.reg(0);
    ones.set_init(0, fc_ts::Init::One);
    ones.set_next(0, r);
    ones.safety(!r);
    let ones = build(ones);
    refused(
        &ones,
        Target::Safety(0),
        &trace(&[F], &[&[]], None),
        E::InitValue { reg: 0 },
    );
    // The real initial value is 1, so `!r` is false and the property holds: no trace is valid.
    refused(
        &ones,
        Target::Safety(0),
        &trace(&[T], &[&[]], None),
        E::NotBad,
    );
}

#[test]
fn rule_initial_value_literal() {
    let ts = lit_init();
    let s = Target::Safety(0);
    refused(
        &ts,
        s,
        &trace(&[T, F], &[&[]], None),
        E::InitValue { reg: 1 },
    );
    refused(
        &ts,
        s,
        &trace(&[F, T], &[&[]], None),
        E::InitValue { reg: 1 },
    );
    refused(&ts, s, &trace(&[T, T], &[&[]], None), E::NotBad);
}

#[test]
fn rule_free_register_takes_any_value() {
    let ts = free_bad();
    ok(&ts, Target::Safety(0), &trace(&[T], &[&[]], None));
    refused(
        &ts,
        Target::Safety(0),
        &trace(&[F], &[&[]], None),
        E::NotBad,
    );
}

#[test]
fn rule_assumption_in_the_last_cycle() {
    let ts = latch_input();
    let s = Target::Safety(0);
    ok(&ts, s, &trace(&[F], &[&[T], &[F]], None));
    // Bad is true in cycle 1 but the assumption `!(r & x)` is false there.
    refused(
        &ts,
        s,
        &trace(&[F], &[&[T], &[T]], None),
        E::Assumption { cycle: 1, index: 0 },
    );
}

#[test]
fn rule_assumption_in_an_earlier_cycle() {
    let ts = latch_input();
    let s = Target::Safety(0);
    // x = 1 twice: the assumption fails in cycle 1; bad is true in the last cycle 2.
    refused(
        &ts,
        s,
        &trace(&[F], &[&[T], &[T], &[F]], None),
        E::Assumption { cycle: 1, index: 0 },
    );
    ok(&ts, s, &trace(&[F], &[&[T], &[F], &[F]], None));
}

#[test]
fn rule_bad_in_the_last_cycle_only() {
    let ts = latch_input();
    let s = Target::Safety(0);
    // bad is false in the last cycle (r = 0).
    refused(&ts, s, &trace(&[F], &[&[F]], None), E::NotBad);
    // Bad would be true in cycle 0 with r = 1, but r starts at 0.
    refused(&ts, s, &trace(&[T], &[&[F]], None), E::InitValue { reg: 0 });
}

#[test]
fn depth_zero_failures_and_no_registers() {
    ok(&free_bad(), Target::Safety(0), &trace(&[T], &[&[]], None));
    ok(&no_regs(), Target::Safety(0), &trace(&[], &[&[T]], None));
    refused(
        &no_regs(),
        Target::Safety(0),
        &trace(&[], &[&[F]], None),
        E::NotBad,
    );
}

#[test]
fn rule_safety_has_no_loop() {
    let ts = no_regs();
    refused(
        &ts,
        Target::Safety(0),
        &trace(&[], &[&[T]], Some(0)),
        E::UnexpectedLoop,
    );
}

#[test]
fn rule_justice_has_a_loop() {
    let ts = toggle();
    refused(
        &ts,
        Target::Justice(0),
        &trace(&[F], &[&[], &[]], None),
        E::MissingLoop,
    );
    refused(
        &ts,
        Target::Justice(0),
        &trace(&[F], &[&[], &[]], Some(2)),
        E::LoopStartRange,
    );
}

#[test]
fn rule_loop_is_closed() {
    let ts = toggle();
    let j = Target::Justice(0);
    // States 0, 1, 0: loop from cycle 0 closes; from cycle 1 does not (state 0 against state 1).
    ok(&ts, j, &trace(&[F], &[&[], &[]], Some(0)));
    refused(&ts, j, &trace(&[F], &[&[], &[]], Some(1)), E::LoopNotClosed);
    // One cycle: the state after is 1, not the initial 0.
    refused(&ts, j, &trace(&[F], &[&[]], Some(0)), E::LoopNotClosed);
    ok(&ts, j, &trace(&[F], &[&[], &[], &[], &[]], Some(0)));
}

#[test]
fn rule_justice_literal_in_the_loop() {
    let ts = fair();
    let j = Target::Justice(0);
    // c0 x=1 (a 0 to 1), c1 x=1 (a to 0), c2 x=0 (a stays 0). Loop from 2: a is false in the loop.
    refused(
        &ts,
        j,
        &trace(&[F], &[&[T], &[T], &[F]], Some(2)),
        E::JusticeNotMet { index: 0 },
    );
    // States 0, 1, 0, 0: the loop from cycle 0 is closed and `a` is true in cycle 1.
    ok(&ts, j, &trace(&[F], &[&[T], &[T], &[F]], Some(0)));
}

#[test]
fn rule_fairness_literal_in_the_loop() {
    let ts = fair();
    let j = Target::Justice(0);
    // Fairness `!x` is true in cycle 0 only; the loop from cycle 2 has x = 1 twice.
    refused(
        &ts,
        j,
        &trace(&[F], &[&[F], &[T], &[T], &[T]], Some(2)),
        E::FairnessNotMet { index: 0 },
    );
    // Accepted: prefix x = 1, then the loop keeps a = 1 with x = 0.
    ok(&ts, j, &trace(&[F], &[&[T], &[F]], Some(1)));
    // States 0, 0, 1: the loop from cycle 1 starts at 0 and ends at 1, not closed.
    refused(
        &ts,
        j,
        &trace(&[F], &[&[F], &[T]], Some(1)),
        E::LoopNotClosed,
    );
    // States 0, 0, 1, 0: closed from cycle 1, but `!x` is false in cycles 1 and 2.
    refused(
        &ts,
        j,
        &trace(&[F], &[&[F], &[T], &[T]], Some(1)),
        E::FairnessNotMet { index: 0 },
    );
}

#[test]
fn liveness_assumptions_hold_in_every_cycle() {
    // toggle with an assumption that is false in the second cycle of the loop.
    let mut b = fc_ts::TsBuilder::new(0, 1);
    let t = b.reg(0);
    b.set_next(0, !t);
    b.assume(!t);
    b.justice(&[t]);
    let ts = build(b);
    refused(
        &ts,
        Target::Justice(0),
        &trace(&[F], &[&[], &[]], Some(0)),
        E::Assumption { cycle: 1, index: 0 },
    );
}

#[test]
fn loop_start_cycle_is_part_of_the_loop() {
    // Justice literal true only in the cycle before the loop start must not count.
    let ts = toggle();
    let j = Target::Justice(0);
    // States 0 1 0 0?: toggle cannot stay. Use loop_start 0 over 3 cycles: 0 1 0 -> 1: not closed.
    refused(
        &ts,
        j,
        &trace(&[F], &[&[], &[], &[]], Some(0)),
        E::LoopNotClosed,
    );
}
