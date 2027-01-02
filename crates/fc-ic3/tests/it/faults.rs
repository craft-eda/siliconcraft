//! Planted mistakes: the eight of the toy engine in `fc-oracle/tests/it/ic3.rs`, and one more.
//! Each changes one rule of the engine, and the tests must fail.
//!
//! A run with a fault is caught when it panics (the self-check of the lift, an assertion), when
//! the engine refuses its own answer (the replay of a trace, the three queries of an invariant),
//! when it gives no answer within its bound (a run that never ends) or when the answer differs
//! from the oracle. The counts are printed.

use std::panic::{AssertUnwindSafe, catch_unwind};

use fc_ic3::{Config, Fault, Ic3Error, Limits};
use fc_oracle::{Limits as OracleLimits, Verdict, generate};
use fc_ts::{Outcome, Proof};

use crate::common::{cfg, run};

#[derive(Default, Debug)]
pub(crate) struct Caught {
    runs: u32,
    panic: u32,
    trace_rejected: u32,
    invariant_rejected: u32,
    no_answer: u32,
    wrong: u32,
}

impl Caught {
    fn total(&self) -> u32 {
        self.panic + self.trace_rejected + self.invariant_rejected + self.no_answer + self.wrong
    }
}

fn hunt(fault: Fault, self_check: bool, seeds: std::ops::Range<u64>) -> Caught {
    hunt_with(&cfg(), fault, self_check, seeds)
}

/// `hunt` with the options of `base` on.
pub(crate) fn hunt_with(
    base: &Config,
    fault: Fault,
    self_check: bool,
    seeds: std::ops::Range<u64>,
) -> Caught {
    let mut c = Caught::default();
    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    for seed in seeds {
        let g = generate(seed);
        if g.ts.num_regs() > 16 {
            continue;
        }
        let rep = fc_oracle::check(&g.ts, &OracleLimits::default()).unwrap();
        for k in 0..g.ts.safety().len() {
            let conf = Config {
                property: k as u32,
                self_check,
                fault: Some(fault),
                ..base.clone()
            };
            c.runs += 1;
            match catch_unwind(AssertUnwindSafe(|| run(&g.ts, &conf))) {
                Err(_) => c.panic += 1,
                Ok(Err(Ic3Error::TraceRejected(_))) => c.trace_rejected += 1,
                Ok(Err(Ic3Error::InvariantRejected(_))) => c.invariant_rejected += 1,
                Ok(Err(e)) => panic!("{e}"),
                Ok(Ok((out, _))) => match (out, &rep.safety[k]) {
                    (Outcome::Holds(Proof::Invariant(_)), Verdict::Holds)
                    | (Outcome::Fails(_), Verdict::Fails { .. }) => {}
                    (Outcome::Unknown { .. }, _) => c.no_answer += 1,
                    _ => c.wrong += 1,
                },
            }
        }
    }
    drop(std::panic::take_hook());
    std::panic::set_hook(quiet);
    c
}

fn planted(fault: Fault, self_check: bool, seeds: std::ops::Range<u64>) -> Caught {
    planted_with(&cfg(), fault, self_check, seeds)
}

pub(crate) fn planted_with(
    base: &Config,
    fault: Fault,
    self_check: bool,
    seeds: std::ops::Range<u64>,
) -> Caught {
    let c = hunt_with(base, fault, self_check, seeds);
    println!("{fault:?} (self_check {self_check}): {c:?}");
    assert!(c.total() > 0, "{fault:?} is not caught in {} runs", c.runs);
    c
}

const SEEDS: std::ops::Range<u64> = 0..1500;

#[test]
fn a_lemma_taken_for_a_fact_of_the_frame_above() {
    planted(Fault::LemmaInFrameAbove, true, SEEDS);
}

#[test]
fn a_generalisation_that_reaches_the_initial_states() {
    planted(Fault::NoInitCheckInMic, true, SEEDS);
}

#[test]
fn a_generalisation_without_the_relative_check() {
    planted(Fault::GeneraliseWithoutRelativeCheck, true, SEEDS);
}

#[test]
fn a_generalisation_at_the_wrong_frame() {
    planted(Fault::GeneraliseAtWrongFrame, true, SEEDS);
}

#[test]
fn a_push_without_the_query() {
    planted(Fault::PushWithoutCheck, true, SEEDS);
}

#[test]
fn early_convergence() {
    planted(Fault::EarlyConvergence, true, SEEDS);
}

#[test]
fn two_nodes_that_share_a_variable() {
    planted(Fault::NodesShareVariable, true, SEEDS);
}

#[test]
fn a_core_read_with_the_numbers_of_another_solver() {
    planted_with(&crate::common::bat(), Fault::CoreOfAnotherMap, true, SEEDS);
}

#[test]
fn a_lift_that_ignores_the_assumptions() {
    // With the self-check of the lift on, the first lift that is wrong panics.
    planted(Fault::LiftIgnoresAssumptions, true, SEEDS);
}

#[test]
fn a_lift_that_ignores_the_assumptions_without_the_self_check() {
    // Only the replay and the invariant check stand between the fault and a wrong answer.
    let c = planted(Fault::LiftIgnoresAssumptions, false, SEEDS);
    assert_eq!(c.panic, 0);
}

#[test]
fn a_transition_without_the_assumptions() {
    planted(Fault::TransitionWithoutAssumptions, true, SEEDS);
}

#[test]
fn a_bad_cycle_without_the_assumptions() {
    planted(Fault::BadWithoutAssumptions, true, SEEDS);
}

#[test]
fn an_internal_signal_whose_next_is_itself() {
    planted_with(
        &Config { inn: true, ..cfg() },
        Fault::InnNextIsCurrent,
        true,
        SEEDS,
    );
}

#[test]
fn an_internal_signal_with_the_wrong_initial_value() {
    planted_with(
        &Config { inn: true, ..cfg() },
        Fault::InnInitFlipped,
        true,
        SEEDS,
    );
}

#[test]
fn a_predicate_property_without_the_base_query() {
    planted_with(
        &Config {
            pred_prop: true,
            ..cfg()
        },
        Fault::PredPropNoBase,
        true,
        SEEDS,
    );
}

#[test]
fn a_bad_state_query_without_the_lemmas() {
    // The same state is found again and again: a run that is cut at a few queries is caught as
    // "no answer".
    let base = Config {
        pred_prop: true,
        limits: Limits {
            max_queries: Some(1500),
            ..crate::common::bounds()
        },
        ..cfg()
    };
    planted_with(&base, Fault::PredPropBadLemmasIgnored, true, 0..300);
}

#[test]
fn a_bad_state_query_with_a_free_second_cycle() {
    planted_with(
        &Config {
            pred_prop: true,
            ..cfg()
        },
        Fault::PredPropSecondCycleFree,
        true,
        SEEDS,
    );
}

#[test]
fn an_abstract_path_taken_for_a_counterexample() {
    planted_with(
        &Config {
            abs_trans: true,
            ..cfg()
        },
        Fault::LocalAbsTrustsCex,
        true,
        SEEDS,
    );
}

#[test]
fn a_check_of_an_abstract_path_that_assumes_nothing() {
    planted_with(
        &Config {
            abs_trans: true,
            ..cfg()
        },
        Fault::LocalAbsAssumesNothing,
        true,
        SEEDS,
    );
}

#[test]
fn a_check_of_an_abstract_path_that_refines_nothing() {
    // The same path is found again and again: a run that is cut at a few queries is caught as
    // "no answer".
    let base = Config {
        abs_trans: true,
        limits: Limits {
            max_queries: Some(1500),
            ..crate::common::bounds()
        },
        ..cfg()
    };
    planted_with(&base, Fault::LocalAbsNoRefine, true, 0..300);
}

#[test]
fn a_call_without_an_answer_that_counts_as_unsatisfiable() {
    // One conflict for each call, so calls end without an answer.
    let mut c = 0;
    for seed in SEEDS {
        let ts = generate(seed).ts;
        let rep = fc_oracle::check(&ts, &OracleLimits::default()).unwrap();
        for (k, want) in rep.safety.iter().enumerate() {
            let mut conf = Config {
                property: k as u32,
                fault: Some(Fault::ExhaustedIsUnsat),
                self_check: false,
                ..cfg()
            };
            conf.limits.conflicts_per_query = Some(0);
            c += match (run(&ts, &conf), want) {
                (Err(Ic3Error::InvariantRejected(_) | Ic3Error::TraceRejected(_)), _) => 1,
                (Ok((Outcome::Unknown { bound: Some(b) }, _)), Verdict::Fails { depth, .. }) => {
                    u32::from(*depth <= b)
                }
                (Ok(_), _) => 0,
                (Err(e), _) => panic!("{e}"),
            };
        }
    }
    println!("caught {c}");
    assert!(c > 0);
}

/// The wide range of seeds, for the numbers of a report: `cargo nextest run --run-ignored all`.
#[test]
#[ignore = "slow: numbers for a report"]
fn the_lifting_fault_on_many_seeds() {
    for self_check in [false, true] {
        let c = hunt(Fault::LiftIgnoresAssumptions, self_check, 0..12000);
        println!("wide, self_check {self_check}: {c:?}");
    }
}

#[test]
fn the_engine_without_a_fault_is_never_caught() {
    for seed in 0..300 {
        let g = generate(seed);
        for k in 0..g.ts.safety().len() {
            let conf = Config {
                property: k as u32,
                ..cfg()
            };
            if let Err(e) = run(&g.ts, &conf) {
                panic!("seed {seed} property {k}: {e}");
            }
        }
    }
}

#[test]
fn a_domain_without_the_registers_that_the_query_needs() {
    for self_check in [true, false] {
        planted(Fault::DomainMissesRegisters, self_check, SEEDS);
    }
}

#[test]
fn a_partial_state_taken_for_a_full_one_in_the_initial_test() {
    planted(Fault::PartialStateIsFull, true, SEEDS);
}

#[test]
fn a_core_of_a_limited_query_without_its_assumptions() {
    planted(Fault::DomainCoreWithoutAssumptions, true, SEEDS);
}

#[test]
fn a_gate_missing_from_the_cone_of_the_engine_and_of_the_replay() {
    // The engine and the replay read a system in which the gate of the bad literal is a free
    // input; only the last check over the whole system refuses the trace.
    let c = planted(Fault::ConeMissesGate, true, SEEDS);
    assert_eq!(c.panic, 0);
    assert!(c.trace_rejected > 0, "{c:?}");
}
