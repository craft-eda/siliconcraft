//! Calls that end without an answer, and a job that stops.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use fc_ic3::{Config, Ic3Error, InvariantError, check, check_invariant};
use fc_oracle::generate;
use fc_ts::{Init, Invariant, Ts, TsBuilder};
use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget, Lit, SatResult, SatSolver, SatStats, Var};

use crate::common::cfg;

/// A solver behind a handle, whose call number `stop_at` of the run ends without an answer.
struct Handle {
    sat: Rc<RefCell<BatSolver>>,
    calls: Rc<Cell<u64>>,
    stop_at: u64,
}

impl Handle {
    fn new(sat: BatSolver) -> Self {
        Self {
            sat: Rc::new(RefCell::new(sat)),
            calls: Rc::default(),
            stop_at: u64::MAX,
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
        self.sat.borrow_mut().reset();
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
