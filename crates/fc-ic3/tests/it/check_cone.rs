//! The memory of the final check of an invariant, counted in variables: the solvers of its three
//! queries have the part of the system that the constraints reach.

use std::cell::Cell;
use std::rc::Rc;

use fc_ic3::Config;
use fc_ts::{Outcome, Proof};
use sc_api::diag::Diagnostic;
use sc_kernel::Job;
use sc_sat::{BatSolver, Budget, Lit, SatResult, SatSolver, SatStats, Var};

use crate::dense::wide;

/// A solver that keeps the most variables that any solver of a run had when it was called.
struct Counted {
    inner: BatSolver,
    most: Rc<Cell<u32>>,
}

impl SatSolver for Counted {
    fn name(&self) -> &'static str {
        "counted"
    }
    fn new_var(&mut self) -> Var {
        self.inner.new_var()
    }
    fn num_vars(&self) -> u32 {
        self.inner.num_vars()
    }
    fn add_clause(&mut self, lits: &[Lit]) {
        self.inner.add_clause(lits);
    }
    fn solve(&mut self, a: &[Lit], b: Budget, job: &Job) -> Result<SatResult, Diagnostic> {
        self.most.set(self.most.get().max(self.inner.num_vars()));
        self.inner.solve(a, b, job)
    }
    fn reset(&mut self) {
        self.inner.reset();
    }
    fn stats(&self) -> SatStats {
        self.inner.stats()
    }
}

#[test]
fn the_check_of_an_invariant_has_the_part_of_the_system_that_it_reaches() {
    let ts = wide(300);
    let Outcome::Holds(Proof::Invariant(inv)) =
        fc_ic3::check(&ts, &Config::default(), BatSolver::new, &Job::default())
            .unwrap()
            .0
    else {
        panic!("the counter never gets to 7");
    };
    let most = Rc::new(Cell::new(0));
    let m = most.clone();
    let make = move || Counted {
        inner: BatSolver::new(),
        most: m.clone(),
    };
    fc_ic3::check_invariant(&ts, 0, &inv, &make, &Job::default()).unwrap();
    // The step query has two cycles; with a variable for each node it would have twice the nodes.
    let whole = 2 * ts.num_nodes();
    println!("{} variables of {whole}", most.get());
    assert!(most.get() * 4 < whole, "{} of {whole}", most.get());
}
