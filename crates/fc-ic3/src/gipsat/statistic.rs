//! The counts of the solver.
//!
//! Source: `src/gipsat/statistic.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`), without the
//! times: nothing in the engine reads a clock. The counts of propagated literals, decisions and
//! conflicts are added, for the reports.

use std::ops::AddAssign;

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct SolverStatistic {
    pub(crate) num_solve: usize,
    /// The sum over the calls of the share of the variables that the domain has.
    pub(crate) avg_decide_var: f64,
    pub(crate) num_simplify_subsume: usize,
    pub(crate) num_simplify_self_subsume: usize,
    pub(crate) propagations: u64,
    pub(crate) decisions: u64,
    pub(crate) conflicts: u64,
    /// Reductions of the learnt clauses and garbage collections of the arena.
    pub(crate) reductions: u64,
    pub(crate) collections: u64,
}

impl AddAssign for SolverStatistic {
    fn add_assign(&mut self, rhs: Self) {
        self.num_solve += rhs.num_solve;
        self.avg_decide_var += rhs.avg_decide_var;
        self.num_simplify_subsume += rhs.num_simplify_subsume;
        self.num_simplify_self_subsume += rhs.num_simplify_self_subsume;
        self.propagations += rhs.propagations;
        self.decisions += rhs.decisions;
        self.conflicts += rhs.conflicts;
        self.reductions += rhs.reductions;
        self.collections += rhs.collections;
    }
}
