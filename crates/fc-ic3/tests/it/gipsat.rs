//! The engine on GipSAT (`Config::solver`): the same checks as on the solver that the caller
//! gives, with the option set explicitly. `FC_IC3_TEST_SOLVER=gip` runs every test of the crate
//! on GipSAT; these tests are in the default run.
//!
//! The answers of the solver are checked where they are given (`Config::recheck_unsat`): each
//! unsatisfiable answer is asked again on `BatSolver` with all clauses of the solver, and its
//! core alone; each model is checked on the clauses. The engine's own checks stay: a `Holds` goes
//! through three queries on the caller's solver, a `Fails` through the replay, and the self-check
//! of each lift on a fresh solver.

use fc_ic3::{Config, Fault, Limits, SolverKind};
use fc_oracle::{Limits as OracleLimits, Verdict, generate};
use fc_ts::Outcome;

use crate::common::{bat, bounds, cfg, run};
use crate::faults::planted_with;
use crate::option_faults::options;
use crate::random::sweep;

fn gip() -> Config {
    Config {
        solver: SolverKind::Gip,
        ..cfg()
    }
}

#[test]
fn the_defaults_and_each_option_agree_with_the_oracle() {
    let (holds, fails) = sweep(0..1500, &gip());
    assert!(holds > 200 && fails > 200, "{holds} {fails}");
    let variants = [
        Config {
            ctg: false,
            ..gip()
        },
        Config { ctp: true, ..gip() },
        Config {
            self_check: true,
            recheck_unsat: true,
            solver: SolverKind::Gip,
            ..Config::dynamic()
        },
        Config {
            parent_lemma: false,
            ..gip()
        },
        Config {
            drop_po: false,
            ..gip()
        },
        Config { seed: 7, ..gip() },
    ];
    for c in variants {
        let (holds, fails) = sweep(0..300, &c);
        assert!(holds > 0 && fails > 0, "{c:?}");
    }
    for (name, base) in options() {
        let c = Config {
            solver: SolverKind::Gip,
            ..base
        };
        let (holds, fails) = sweep(0..400, &c);
        println!("{name}: {holds} hold, {fails} fail");
        assert!(holds > 0 && fails > 0, "{name}");
    }
}

#[test]
fn bat_and_gip_give_the_same_verdicts() {
    for seed in 0..400 {
        let g = generate(seed);
        for k in 0..g.ts.safety().len() as u32 {
            let verdict = |solver| {
                let c = Config {
                    property: k,
                    solver,
                    ..cfg()
                };
                match run(&g.ts, &c).unwrap().0 {
                    Outcome::Holds(_) => Some(true),
                    Outcome::Fails(_) => Some(false),
                    Outcome::Unknown { .. } => None,
                }
            };
            assert_eq!(
                verdict(SolverKind::Bat),
                verdict(SolverKind::Gip),
                "seed {seed} property {k}"
            );
        }
    }
}

#[test]
fn the_same_input_gives_the_same_result_twice() {
    for seed in 0..200 {
        let g = generate(seed);
        for k in 0..g.ts.safety().len() as u32 {
            let c = Config {
                property: k,
                ..gip()
            };
            let a = run(&g.ts, &c).unwrap();
            let b = run(&g.ts, &c).unwrap();
            assert_eq!(a.0, b.0, "seed {seed}");
            assert_eq!(a.1, b.1, "seed {seed}");
        }
    }
}

/// A limit of queries or of conflicts gives `Unknown` with a sound bound or the right answer.
#[test]
fn small_limits_give_unknown_or_the_right_answer() {
    let mut unknown = 0;
    for seed in 0..200 {
        let g = generate(seed);
        let rep = fc_oracle::check(&g.ts, &OracleLimits::default()).unwrap();
        for (k, want) in rep.safety.iter().enumerate() {
            for limits in [
                Limits {
                    max_queries: Some(7),
                    ..bounds()
                },
                Limits {
                    max_queries: Some(40),
                    ..bounds()
                },
                Limits {
                    conflicts_per_query: Some(0),
                    ..bounds()
                },
                Limits {
                    max_conflicts: Some(3),
                    ..bounds()
                },
            ] {
                let c = Config {
                    property: k as u32,
                    limits,
                    ..gip()
                };
                match (run(&g.ts, &c).unwrap().0, want) {
                    (Outcome::Holds(_), Verdict::Holds)
                    | (Outcome::Fails(_), Verdict::Fails { .. }) => {}
                    (Outcome::Unknown { bound }, v) => {
                        unknown += 1;
                        if let (Some(b), Verdict::Fails { depth, .. }) = (bound, v) {
                            assert!(
                                b < *depth,
                                "seed {seed}: bound {b} but a failure at {depth}"
                            );
                        }
                    }
                    (o, v) => panic!("seed {seed} property {k}: {o:?} but {v:?}"),
                }
            }
        }
    }
    assert!(unknown > 100, "{unknown}");
}

/// A call without an answer at each point of the run, as the engine counts them, is a stop.
#[test]
fn a_limit_at_any_call_of_the_run_gives_unknown_and_never_a_wrong_answer() {
    for seed in 0..60 {
        let g = generate(seed);
        let rep = fc_oracle::check(&g.ts, &OracleLimits::default()).unwrap();
        for (k, want) in rep.safety.iter().enumerate() {
            for stop_at in 1..120 {
                let c = Config {
                    property: k as u32,
                    limits: Limits {
                        max_queries: Some(stop_at),
                        ..bounds()
                    },
                    ..gip()
                };
                match (run(&g.ts, &c).unwrap().0, want) {
                    (Outcome::Holds(_), Verdict::Holds)
                    | (Outcome::Fails(_), Verdict::Fails { .. })
                    | (Outcome::Unknown { .. }, _) => {}
                    (o, v) => panic!("seed {seed} property {k} at {stop_at}: {o:?} but {v:?}"),
                }
            }
        }
    }
}

/// Each planted mistake of the engine is caught with GipSAT under it. The recheck of the
/// answers of the solver is off, so that the check that catches a mistake is the engine's own.
#[test]
fn the_planted_mistakes_are_caught() {
    let base = Config {
        recheck_unsat: false,
        ..gip()
    };
    for fault in [
        Fault::LemmaInFrameAbove,
        Fault::GeneraliseWithoutRelativeCheck,
        Fault::GeneraliseAtWrongFrame,
        Fault::NoInitCheckInMic,
        Fault::PushWithoutCheck,
        Fault::EarlyConvergence,
        Fault::LiftIgnoresAssumptions,
        Fault::TransitionWithoutAssumptions,
        Fault::BadWithoutAssumptions,
        Fault::WrongGate,
        Fault::DomainMissesRegisters,
        Fault::PartialStateIsFull,
        Fault::NodesShareVariable,
        Fault::ConeMissesGate,
    ] {
        planted_with(&base, fault, true, 0..600);
    }
}

#[test]
fn a_call_without_an_answer_that_counts_as_unsatisfiable_is_caught() {
    let mut caught = 0;
    for seed in 0..600 {
        let ts = generate(seed).ts;
        let rep = fc_oracle::check(&ts, &OracleLimits::default()).unwrap();
        for (k, want) in rep.safety.iter().enumerate() {
            let mut conf = Config {
                property: k as u32,
                fault: Some(Fault::ExhaustedIsUnsat),
                self_check: false,
                recheck_unsat: false,
                ..gip()
            };
            conf.limits.conflicts_per_query = Some(0);
            caught += match (run(&ts, &conf), want) {
                (
                    Err(
                        fc_ic3::Ic3Error::InvariantRejected(_) | fc_ic3::Ic3Error::TraceRejected(_),
                    ),
                    _,
                ) => 1,
                (Ok((Outcome::Unknown { bound: Some(b) }, _)), Verdict::Fails { depth, .. }) => {
                    u32::from(*depth <= b)
                }
                (Ok(_), _) => 0,
                (Err(e), _) => panic!("{e}"),
            };
        }
    }
    assert!(caught > 0);
}

/// With the recheck on, a core that leaves out an assumption that it needs is found at once.
#[test]
fn a_core_without_the_assumptions_is_caught_by_the_recheck() {
    let mut caught = 0;
    for seed in 0..300 {
        let g = generate(seed);
        for k in 0..g.ts.safety().len() {
            let c = Config {
                property: k as u32,
                fault: Some(Fault::DomainCoreWithoutAssumptions),
                recheck_unsat: true,
                ..gip()
            };
            let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&g.ts, &c)));
            caught += u32::from(res.is_err() || res.is_ok_and(|r| r.is_err()));
        }
    }
    assert!(caught > 0);
}

/// The engine with GipSAT and the lemma import: one place that a lemma comes in.
#[test]
fn the_solver_kind_is_the_default_of_the_caller() {
    assert_eq!(Config::default().solver, SolverKind::Bat);
    assert_eq!(bat().solver, SolverKind::Bat);
}

/// The states of a system with several properties, checked one after the other with one factory,
/// in both orders, on GipSAT and on the solver of the caller: the same verdicts, those of the
/// oracle. Every `Holds` and `Fails` has gone through its own check, so a refused answer is an
/// error here.
#[test]
fn several_properties_one_after_the_other_in_both_orders() {
    let mut multi = 0;
    for seed in 0..600 {
        let ts = generate(seed).ts;
        let n = ts.safety().len() as u32;
        if n < 2 {
            continue;
        }
        multi += 1;
        let rep = fc_oracle::check(&ts, &OracleLimits::default()).unwrap();
        let order: Vec<u32> = (0..n).collect();
        let reversed: Vec<u32> = (0..n).rev().collect();
        for ks in [order, reversed] {
            for solver in [SolverKind::Bat, SolverKind::Gip] {
                for &k in &ks {
                    let c = Config {
                        property: k,
                        solver,
                        ..cfg()
                    };
                    match (run(&ts, &c).unwrap().0, &rep.safety[k as usize]) {
                        (Outcome::Holds(_), Verdict::Holds)
                        | (Outcome::Fails(_), Verdict::Fails { .. }) => {}
                        (o, v) => panic!("seed {seed} property {k} {solver:?}: {o:?} but {v:?}"),
                    }
                }
            }
        }
    }
    assert!(multi > 100, "{multi}");
}

/// The lemmas of the proof of one property, true clauses, and random ones, many of them false,
/// given to the run of another property of the same system with `import_lemma`: the verdict of
/// the second is still that of the oracle and of the solver of the caller.
#[test]
fn lemmas_of_one_property_given_to_the_next_change_no_verdict() {
    let (mut taken, mut refused) = (0, 0);
    for seed in 0..700 {
        let ts = generate(seed).ts;
        let n = ts.safety().len() as u32;
        if n < 2 || ts.num_regs() > 10 {
            continue;
        }
        let rep = fc_oracle::check(&ts, &OracleLimits::default()).unwrap();
        let mut rng = fc_oracle::Rng::new(seed);
        let mut proofs: Vec<Vec<fc_ts::Lit>> = Vec::new();
        for k in 0..n {
            let c = Config {
                property: k,
                ..gip()
            };
            if let Outcome::Holds(fc_ts::Proof::Invariant(inv)) = run(&ts, &c).unwrap().0 {
                proofs.extend(inv.clauses);
            }
        }
        for k in 0..n {
            let want = &rep.safety[k as usize];
            for solver in [SolverKind::Gip, SolverKind::Bat] {
                let conf = Config {
                    property: k,
                    solver,
                    limits: Limits {
                        max_frames: Some(0),
                        ..bounds()
                    },
                    ..cfg()
                };
                crate::session::step_by_step(
                    &ts,
                    &conf,
                    want,
                    &format!("seed {seed} property {k} {solver:?}"),
                    |ic3| {
                        let mut clauses: Vec<Vec<fc_ts::Lit>> = proofs.clone();
                        for _ in 0..4 {
                            clauses.push(
                                (0..rng.range(1, 4))
                                    .map(|_| {
                                        fc_ts::Lit::new(
                                            ts.reg_node(rng.below(ts.num_regs())),
                                            rng.chance(50),
                                        )
                                    })
                                    .collect(),
                            );
                        }
                        for c in clauses {
                            if ic3.import_lemma(&c).unwrap() {
                                taken += 1;
                            } else {
                                refused += 1;
                            }
                        }
                    },
                );
            }
        }
    }
    println!("{taken} taken, {refused} refused");
    assert!(taken > 100 && refused > 100, "{taken} {refused}");
}

/// A run that a limit of conflicts of one call stopped, inside a lift or a generalisation, goes
/// on with the next `check` without a panic and without a wrong answer.
#[test]
fn a_run_goes_on_after_a_call_that_ended_at_its_limit_of_conflicts() {
    let mut stopped = 0;
    for seed in 0..300 {
        let g = generate(seed);
        let rep = fc_oracle::check(&g.ts, &OracleLimits::default()).unwrap();
        for (k, want) in rep.safety.iter().enumerate() {
            let c = Config {
                property: k as u32,
                limits: Limits {
                    conflicts_per_query: Some(1),
                    max_frames: Some(1),
                    ..bounds()
                },
                ..gip()
            };
            let mut ic3 = fc_ic3::Ic3::new(
                &g.ts,
                &c,
                sc_sat::BatSolver::new,
                &sc_kernel::Job::default(),
            )
            .unwrap();
            for _ in 0..50 {
                match (ic3.check().unwrap(), want) {
                    (Outcome::Holds(_), Verdict::Holds)
                    | (Outcome::Fails(_), Verdict::Fails { .. }) => break,
                    (Outcome::Unknown { .. }, _) => stopped += 1,
                    (o, v) => panic!("seed {seed} property {k}: {o:?} but {v:?}"),
                }
            }
        }
    }
    assert!(stopped > 100, "{stopped}");
}
