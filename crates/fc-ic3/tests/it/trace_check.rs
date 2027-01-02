//! The last check of a counterexample, over the whole system and without a cone.

use fc_ic3::{Config, Fault, Ic3Error, check_trace};
use fc_ts::{Init, Outcome, ReplayError, Target, Trace, Ts, TsBuilder, replay};

use crate::common::{cfg, run};

/// Two registers that stay 0 and a gate of them that is the bad literal: the property holds.
/// `free_gate` makes the gate an input instead, as a cone that leaves the gate out sees it.
fn system(free_gate: bool) -> Ts {
    let mut b = TsBuilder::new(1, 2);
    let (r0, r1) = (b.reg(0), b.reg(1));
    b.set_next(0, r0);
    b.set_next(1, r1);
    let bad = if free_gate { b.input(0) } else { b.and(r0, r1) };
    b.safety(bad);
    b.build().unwrap()
}

#[test]
fn the_check_refuses_what_a_replay_over_a_cone_without_the_gate_accepts() {
    let spoiled = system(true);
    let truth = system(false);
    // The engine reads the system with the free gate and finds a counterexample of it.
    let (out, _) = run(&spoiled, &cfg()).unwrap();
    let Outcome::Fails(trace) = out else {
        panic!("the system with a free bad literal fails: {out:?}");
    };
    assert_eq!(replay(&spoiled, Target::Safety(0), &trace), Ok(()));
    assert_eq!(check_trace(&spoiled, 0, &trace), Ok(()));
    // On the real system the gate is a function of the registers and the bad literal is false.
    assert_eq!(check_trace(&truth, 0, &trace), Err(ReplayError::NotBad));
}

#[test]
fn the_planted_fault_is_refused_by_the_engine() {
    let truth = system(false);
    let c = Config {
        fault: Some(Fault::ConeMissesGate),
        ..cfg()
    };
    match run(&truth, &c) {
        Err(Ic3Error::TraceRejected(ReplayError::NotBad)) => {}
        other => panic!("{other:?}"),
    }
    // Without the fault the same system holds.
    assert!(matches!(run(&truth, &cfg()).unwrap().0, Outcome::Holds(_)));
}

#[test]
fn a_register_outside_the_trace_does_not_hide_a_broken_initial_value() {
    // Register 1 starts at 1 and the bad literal is a gate of both registers: a trace that
    // lists register 0 only is extended with the initial value of register 1.
    let mut b = TsBuilder::new(0, 2);
    let (r0, r1) = (b.reg(0), b.reg(1));
    b.set_next(0, r0);
    b.set_next(1, r1);
    b.set_init(1, Init::One);
    let bad = b.and(!r0, r1);
    b.safety(bad);
    let ts = b.build().unwrap();
    let good = Trace {
        reg_ids: vec![0],
        init: vec![false],
        input_ids: vec![],
        inputs: vec![vec![]],
        loop_start: None,
    };
    assert_eq!(check_trace(&ts, 0, &good), Ok(()));
    let wrong_init = Trace {
        reg_ids: vec![0, 1],
        init: vec![false, false],
        ..good.clone()
    };
    assert_eq!(
        check_trace(&ts, 0, &wrong_init),
        Err(ReplayError::InitValue { reg: 1 })
    );
}

#[test]
fn an_assumption_is_checked_in_every_cycle_up_to_the_last() {
    // The input must be 0 in every cycle; the bad literal is the register, set by the input.
    let mut b = TsBuilder::new(1, 1);
    let (i, r) = (b.input(0), b.reg(0));
    b.set_next(0, i);
    b.assume(!i);
    b.safety(r);
    let ts = b.build().unwrap();
    let trace = |rows: Vec<bool>| Trace {
        reg_ids: vec![0],
        init: vec![false],
        input_ids: vec![0],
        inputs: rows.into_iter().map(|v| vec![v]).collect(),
        loop_start: None,
    };
    // Cycle 0 breaks the assumption, then the register is 1 in cycle 1.
    assert_eq!(
        check_trace(&ts, 0, &trace(vec![true, false])),
        Err(ReplayError::Assumption { cycle: 0, index: 0 })
    );
    // The last cycle breaks it.
    assert_eq!(
        check_trace(&ts, 0, &trace(vec![false, true])),
        Err(ReplayError::Assumption { cycle: 1, index: 0 })
    );
}
