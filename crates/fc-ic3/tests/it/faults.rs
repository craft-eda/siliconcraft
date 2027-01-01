//! Planted mistakes: each one changes one rule of the engine, and the tests must fail.
//!
//! A run with a fault is caught when it panics (the self-check of the lift, an assertion), when
//! the engine refuses its own answer (the replay of a trace, the three queries of an invariant)
//! or when the answer differs from the oracle. The counts are printed.

use std::panic::{AssertUnwindSafe, catch_unwind};

use fc_ic3::{Config, Fault, Ic3Error};
use fc_oracle::{Limits as OracleLimits, Verdict, generate};
use fc_ts::{Outcome, Proof};

use crate::common::{cfg, run};

#[derive(Default, Debug)]
struct Caught {
    runs: u32,
    panic: u32,
    trace_rejected: u32,
    invariant_rejected: u32,
    wrong: u32,
}

impl Caught {
    fn total(&self) -> u32 {
        self.panic + self.trace_rejected + self.invariant_rejected + self.wrong
    }
}

fn hunt(fault: Fault, self_check: bool, seeds: u64) -> Caught {
    let mut c = Caught::default();
    let quiet = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    for seed in 0..seeds {
        let g = generate(seed);
        let rep = fc_oracle::check(&g.ts, &OracleLimits::default()).unwrap();
        for k in 0..g.ts.safety().len() {
            let conf = Config {
                property: k as u32,
                self_check,
                fault: Some(fault),
                ..cfg()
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
                    _ => c.wrong += 1,
                },
            }
        }
    }
    drop(std::panic::take_hook());
    std::panic::set_hook(quiet);
    c
}

fn planted(fault: Fault, self_check: bool, seeds: u64) {
    let c = hunt(fault, self_check, seeds);
    println!("{fault:?} (self_check {self_check}): {c:?}");
    assert!(c.total() > 0, "{fault:?} is not caught in {} runs", c.runs);
}

#[test]
fn a_lemma_taken_for_a_fact_of_the_frame_above() {
    planted(Fault::WrongFrame, true, 1500);
}

#[test]
fn a_generalisation_that_reaches_the_initial_states() {
    planted(Fault::NoInitCheckInMic, true, 1500);
}

#[test]
fn a_push_without_the_query() {
    planted(Fault::PushWithoutCheck, true, 1500);
}

#[test]
fn early_convergence() {
    planted(Fault::EarlyConvergence, true, 1500);
}

#[test]
fn a_lift_that_ignores_the_assumptions() {
    // With the self-check of the lift on, the first lift that is wrong panics.
    planted(Fault::LiftIgnoresAssumptions, true, 1500);
}

#[test]
fn a_transition_without_the_assumptions() {
    planted(Fault::TransitionWithoutAssumptions, true, 1500);
}

#[test]
fn a_bad_cycle_without_the_assumptions() {
    planted(Fault::BadWithoutAssumptions, true, 1500);
}

#[test]
fn the_engine_without_a_fault_is_never_caught() {
    let mut c = Caught::default();
    for seed in 0..300 {
        let g = generate(seed);
        for k in 0..g.ts.safety().len() {
            let conf = Config { property: k as u32, ..cfg() };
            c.runs += 1;
            if let Err(e) = run(&g.ts, &conf) {
                panic!("seed {seed} property {k}: {e}");
            }
        }
    }
    assert_eq!(c.total(), 0);
}
