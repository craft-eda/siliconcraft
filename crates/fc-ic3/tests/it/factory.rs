//! What the caller's factory and the limits may do to an answer: solvers that were used before,
//! one solver handed out again, calls that end without an answer, a job that stops.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use fc_ic3::{Config, Ic3Error, InvariantError, Limits, check, check_invariant};
use fc_oracle::{Limits as OracleLimits, Rng, Verdict, generate};
use fc_ts::{Init, Invariant, Lit as TsLit, Outcome, Ts, TsBuilder};
use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget, Lit, SatResult, SatSolver, SatStats, Var};

use crate::common::{bounds, cfg, run};

/// A solver behind a handle, whose call number `stop_at` of the run ends without an answer.
struct Handle {
    sat: Rc<RefCell<BatSolver>>,
    calls: Rc<Cell<u64>>,
    stop_at: u64,
    resets: bool,
}

impl Handle {
    fn new(sat: BatSolver) -> Self {
        Self {
            sat: Rc::new(RefCell::new(sat)),
            calls: Rc::default(),
            stop_at: u64::MAX,
            resets: true,
        }
    }
}

impl SatSolver for Handle {
    fn name(&self) -> &'static str {
        "handle"
    }
    fn new_var(&mut self) -> Var {
        self.sat.borrow_mut().new_var()
    }
    fn num_vars(&self) -> u32 {
        self.sat.borrow().num_vars()
    }
    fn add_clause(&mut self, lits: &[Lit]) {
        self.sat.borrow_mut().add_clause(lits);
    }
    fn solve(&mut self, a: &[Lit], b: Budget, job: &Job) -> Result<SatResult, Diagnostic> {
        self.calls.set(self.calls.get() + 1);
        if self.calls.get() == self.stop_at {
            return Ok(SatResult::Exhausted);
        }
        self.sat.borrow_mut().solve(a, b, job)
    }
    fn reset(&mut self) {
        if self.resets {
            self.sat.borrow_mut().reset();
        }
    }
    fn restrict_decisions(&mut self, vars: &[Var]) {
        self.sat.borrow_mut().restrict_decisions(vars);
    }
    fn lift_decisions(&mut self) {
        self.sat.borrow_mut().lift_decisions();
    }
    fn stats(&self) -> SatStats {
        self.sat.borrow().stats()
    }
}

/// r is free at the start and stays, and bad is r: the property fails in the first cycle.
fn fails_at_once() -> Ts {
    let mut b = TsBuilder::new(0, 1);
    let r = b.reg(0);
    b.set_init(0, Init::Free);
    b.set_next(0, r);
    b.safety(r);
    b.build().unwrap()
}

/// A solver with clauses of another use: "node 1 is 0".
fn dirty() -> BatSolver {
    let mut s = BatSolver::new();
    s.new_var();
    let x = Lit::pos(s.new_var());
    s.add_clause(&[!x]);
    s
}

#[test]
fn a_solver_with_clauses_of_another_use_does_not_change_the_answer() {
    let ts = fails_at_once();
    let (out, _) = check(&ts, &cfg(), dirty, &Job::default()).unwrap();
    assert!(matches!(out, Outcome::Fails(_)), "{out:?}");
    let none = Invariant::default();
    assert_eq!(
        check_invariant(&ts, 0, &none, &dirty, &Job::default()),
        Err(InvariantError::NotSafe)
    );
}

#[test]
fn a_solver_that_keeps_its_clauses_is_an_error() {
    let ts = fails_at_once();
    let make = || Handle {
        resets: false,
        ..Handle::new(dirty())
    };
    let e = check(&ts, &cfg(), make, &Job::default()).unwrap_err();
    assert!(matches!(e, Ic3Error::SolverNotEmpty), "{e}");
    assert_eq!(
        check_invariant(&ts, 0, &Invariant::default(), &make, &Job::default()),
        Err(InvariantError::SolverNotEmpty)
    );
}

#[test]
fn one_solver_handed_out_for_every_use_is_an_error() {
    for seed in 0..100 {
        let ts = generate(seed).ts;
        if ts.safety().is_empty() {
            continue;
        }
        let one = Rc::new(RefCell::new(BatSolver::new()));
        let make = move || Handle {
            sat: one.clone(),
            ..Handle::new(BatSolver::new())
        };
        let e = check(&ts, &cfg(), make, &Job::default()).unwrap_err();
        assert!(matches!(e, Ic3Error::SolverNotEmpty), "seed {seed}: {e}");
    }
}

#[test]
fn the_check_of_an_invariant_may_use_one_solver_again() {
    // Its queries come one after the other, each from an empty solver.
    let ts = fails_at_once();
    let one = Rc::new(RefCell::new(BatSolver::new()));
    let make = move || Handle {
        sat: one.clone(),
        ..Handle::new(BatSolver::new())
    };
    let r = TsLit::new(1, false);
    for (clauses, want) in [
        (vec![], InvariantError::NotSafe),
        (vec![vec![!r]], InvariantError::InitNotIncluded),
    ] {
        let got = check_invariant(&ts, 0, &Invariant { clauses }, &make, &Job::default());
        assert_eq!(got, Err(want));
    }
}

/// The answer is right as far as it goes: no wrong verdict, and no failure at the bound or below.
fn sound(out: &Outcome, want: &Verdict, what: &str) {
    match (out, want) {
        (Outcome::Holds(_) | Outcome::Unknown { .. }, Verdict::Holds)
        | (Outcome::Fails(_), Verdict::Fails { .. })
        | (Outcome::Unknown { bound: None }, _) => {}
        (Outcome::Unknown { bound: Some(b) }, Verdict::Fails { depth, .. }) if depth > b => {}
        _ => panic!("{what}: {out:?} but {want:?}"),
    }
}

#[test]
fn a_call_without_an_answer_at_any_place_of_the_run_gives_unknown() {
    // Call n of the run is exhausted, for every n: a blocking query, a generalisation, a push, a
    // lift, its self-check, the query for the initial states, a call after a renewal, and each
    // query of the final check come in turn.
    let base = cfg();
    let variants = [
        base.clone(),
        Config {
            ctp: true,
            self_check: false,
            ..base.clone()
        },
        Config {
            self_check: false,
            limits: Limits {
                renew_after: 1,
                ..bounds()
            },
            ..Config::dynamic()
        },
    ];
    let (mut runs, mut unknown) = (0u32, 0u32);
    for seed in 0..14 * 4 {
        let ts = generate(seed).ts;
        let rep = fc_oracle::check(&ts, &OracleLimits::default()).unwrap();
        for (k, want) in rep.safety.iter().enumerate() {
            let conf = Config {
                property: k as u32,
                ..variants[seed as usize % 3].clone()
            };
            for stop_at in 1.. {
                let calls = Rc::new(Cell::new(0));
                let seen = calls.clone();
                let make = move || Handle {
                    calls: seen.clone(),
                    stop_at,
                    ..Handle::new(BatSolver::new())
                };
                let what = format!("seed {seed} property {k} call {stop_at}");
                let (out, _) = check(&ts, &conf, make, &Job::default())
                    .unwrap_or_else(|e| panic!("{what}: {e}"));
                sound(&out, want, &what);
                runs += 1;
                unknown += u32::from(matches!(out, Outcome::Unknown { .. }));
                if calls.get() < stop_at {
                    assert!(!matches!(out, Outcome::Unknown { .. }), "{what}");
                    break;
                }
                // Only the self-check of a lift may go on: it decides nothing.
                assert!(
                    conf.self_check || matches!(out, Outcome::Unknown { .. }),
                    "{what}"
                );
                if stop_at > 200 {
                    break;
                }
            }
        }
    }
    println!("{runs} runs, {unknown} unknown");
    assert!(unknown > 1000, "{unknown}");
}

#[test]
fn an_exhausted_query_of_the_check_is_not_a_pass() {
    // Every query of the check has no answer: nothing is proved.
    let ts = fails_at_once();
    let make = || Handle {
        stop_at: 1,
        ..Handle::new(BatSolver::new())
    };
    assert_eq!(
        check_invariant(&ts, 0, &Invariant::default(), &make, &Job::default()),
        Err(InvariantError::NoAnswer)
    );
}

#[test]
fn the_smallest_limits_give_no_wrong_answer() {
    let mut unknown = 0u32;
    for seed in 0..280 {
        let ts = generate(seed).ts;
        let rep = fc_oracle::check(&ts, &OracleLimits::default()).unwrap();
        for (k, want) in rep.safety.iter().enumerate() {
            for n in 0..7u64 {
                let limits = [
                    Limits {
                        max_queries: Some(n * n),
                        ..bounds()
                    },
                    Limits {
                        max_conflicts: Some(n),
                        ..bounds()
                    },
                    Limits {
                        conflicts_per_query: Some(n),
                        ..bounds()
                    },
                    Limits {
                        max_frames: Some(n as usize),
                        ..bounds()
                    },
                ];
                for l in limits {
                    let c = Config {
                        property: k as u32,
                        limits: l,
                        ..cfg()
                    };
                    let what = format!("seed {seed} property {k} {l:?}");
                    let (out, r) = run(&ts, &c).unwrap_or_else(|e| panic!("{what}: {e}"));
                    sound(&out, want, &what);
                    assert!(l.max_queries.is_none_or(|m| r.queries <= m), "{what}");
                    unknown += u32::from(matches!(out, Outcome::Unknown { .. }));
                }
            }
        }
    }
    assert!(unknown > 1000, "{unknown}");
}

#[test]
fn a_job_that_ends_in_the_final_check_is_a_stop_of_the_job() {
    // The budget of the job runs out at every place of the run, the check of the invariant too.
    let mut stopped = 0;
    for seed in [1, 2, 3, 5, 6, 9, 10, 11, 12, 13] {
        let ts = generate(seed).ts;
        let c = Config {
            self_check: false,
            ..cfg()
        };
        for budget in 0.. {
            match check(&ts, &c, BatSolver::new, &Job::new(Some(budget))) {
                Ok(_) => break,
                Err(Ic3Error::Job(d)) => {
                    assert_eq!(d.code().as_str(), "KRN0002");
                    stopped += 1;
                }
                Err(e) => panic!("seed {seed} budget {budget}: {e}"),
            }
        }
    }
    assert!(stopped > 50, "{stopped}");
}

/// A solver that checks the contract of `restrict_decisions`: a model of a restricted search,
/// read at the registers and at the variables of the set, is part of a model of all clauses.
struct Contract {
    sat: BatSolver,
    /// The same clauses, never restricted.
    twin: BatSolver,
    set: Option<Vec<Var>>,
    regs: std::ops::Range<u32>,
    checked: Rc<Cell<u32>>,
}

impl SatSolver for Contract {
    fn name(&self) -> &'static str {
        "contract"
    }
    fn new_var(&mut self) -> Var {
        self.twin.new_var();
        self.sat.new_var()
    }
    fn num_vars(&self) -> u32 {
        self.sat.num_vars()
    }
    fn add_clause(&mut self, lits: &[Lit]) {
        self.twin.add_clause(lits);
        self.sat.add_clause(lits);
    }
    fn solve(&mut self, a: &[Lit], b: Budget, job: &Job) -> Result<SatResult, Diagnostic> {
        let res = self.sat.solve(a, b, job)?;
        if let (SatResult::Sat(m), Some(set)) = (&res, &self.set) {
            let mut given = a.to_vec();
            let read = set.iter().copied().chain(self.regs.clone().map(Var));
            let read = read.filter(|v| v.0 < self.sat.num_vars());
            given.extend(read.map(|v| Lit::new(v, m.value(v))));
            let full = self
                .twin
                .solve(&given, Budget::UNLIMITED, &Job::default())?;
            assert!(
                matches!(full, SatResult::Sat(_)),
                "a restricted model is no model"
            );
            self.checked.set(self.checked.get() + 1);
        }
        Ok(res)
    }
    fn reset(&mut self) {
        self.sat.reset();
        self.twin.reset();
        self.set = None;
    }
    fn restrict_decisions(&mut self, vars: &[Var]) {
        self.sat.restrict_decisions(vars);
        self.set = Some(vars.to_vec());
    }
    fn lift_decisions(&mut self) {
        self.sat.lift_decisions();
        self.set = None;
    }
    fn stats(&self) -> SatStats {
        self.sat.stats()
    }
}

/// Next-state functions and assumptions that are products of clauses over inputs and registers,
/// three inputs for the assumption and three others for the registers. Whether the inputs have a solution takes decisions, not only propagation, so a
/// set without the gates of a cone, or without its inputs, shows. A register may start at 1: one that
/// no search decides on reads 0, and a lemma over it may then be false. Two free registers that
/// keep their value give the initial value of others.
fn products_of_clauses(seed: u64) -> Ts {
    let mut rng = Rng::new(seed);
    let mut b = TsBuilder::new(6, 6);
    let inputs: Vec<TsLit> = (0..6).map(|i| b.input(i)).collect();
    let regs: Vec<TsLit> = (0..4).map(|r| b.reg(r)).collect();
    let free = [b.reg(4), b.reg(5)];
    for r in 0..4 {
        let init = match rng.below(5) {
            0 | 1 => Init::One,
            2 => {
                let [x, y] = free.map(|f| f.not_if(rng.chance(50)));
                Init::Lit(b.and(x, y))
            }
            3 => Init::Free,
            _ => Init::Zero,
        };
        b.set_init(r, init);
    }
    for (r, value) in (4..).zip(free) {
        b.set_init(r, Init::Free);
        b.set_next(r, value);
    }
    let mut product = |b: &mut TsBuilder, of: &[TsLit], clauses: u32| {
        (0..clauses).fold(TsLit::TRUE, |all, _| {
            let [x, y, z] = [0; 3].map(|_| {
                let from = if rng.chance(80) { of } else { &regs };
                from[rng.below(from.len() as u32) as usize].not_if(rng.chance(50))
            });
            let or = b.or(x, y);
            let or = b.or(or, z);
            b.and(all, or)
        })
    };
    for r in 0..4 {
        let next = product(&mut b, &inputs[3..], 5);
        b.set_next(r, next);
    }
    let allowed = product(&mut b, &inputs[..3], 9);
    b.assume(allowed);
    let bad = regs.iter().fold(TsLit::TRUE, |all, &r| b.and(all, r));
    b.safety(bad);
    b.build().unwrap()
}

#[test]
fn a_model_of_a_restricted_search_is_a_model() {
    let checked = Rc::new(Cell::new(0));
    let variants = [
        Config {
            ctg: false,
            ..cfg()
        },
        Config { ctp: true, ..cfg() },
        Config {
            limits: Limits {
                renew_after: 1,
                ..bounds()
            },
            ..Config::dynamic()
        },
        Config {
            pred_prop: true,
            ..cfg()
        },
        Config {
            // With `ctg` the clause of a counterexample may leave the domain by an internal signal.
            inn: true,
            ctg: false,
            limits: Limits {
                renew_after: 2,
                ..bounds()
            },
            ..cfg()
        },
        Config {
            abs_trans: true,
            abs_cst: true,
            limits: Limits {
                renew_after: 1,
                ..bounds()
            },
            ..cfg()
        },
    ];
    for seed in 0..1800 {
        let ts = if seed % 2 == 0 {
            generate(seed / 2).ts
        } else {
            products_of_clauses(seed)
        };
        for k in 0..ts.safety().len() as u32 {
            let regs = ts.reg_node(0)..ts.reg_node(0) + ts.num_regs();
            let conf = Config {
                property: k,
                ..variants[seed as usize / 2 % variants.len()].clone()
            };
            let count = checked.clone();
            let make = move || Contract {
                sat: BatSolver::new(),
                twin: BatSolver::new(),
                set: None,
                regs: regs.clone(),
                checked: count.clone(),
            };
            check(&ts, &conf, make, &Job::default()).unwrap();
        }
    }
    println!("{} models", checked.get());
    assert!(checked.get() > 500, "{}", checked.get());
}
