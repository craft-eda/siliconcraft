//! The solver interface: what a caller sees, whichever engine answers.

use craft_api::diag::Diagnostic;
use craft_kernel::Job;

use crate::codes;
use crate::types::{Lit, Model, Var};

/// The limit of one [`SatSolver::solve`] call.
///
/// The limit counts conflicts, never time, so the same call gives the same answer on every
/// machine and at every thread count.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budget {
    /// The most conflicts the call may use, or `None` for no limit. A limit of 0 stops the
    /// search at its first step: a formula that is already unsatisfiable (an empty clause, or
    /// a conflict by unit propagation at the root) still gives `Unsat`, and any other call
    /// is exhausted. The call stops at
    /// the first search step after this many conflicts, so the count it used can be a few
    /// more.
    pub conflicts: Option<u64>,
}

impl Budget {
    /// No limit.
    pub const UNLIMITED: Self = Self { conflicts: None };

    /// A limit of `n` conflicts.
    #[must_use]
    pub const fn conflicts(n: u64) -> Self {
        Self { conflicts: Some(n) }
    }
}

/// The answer to one call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SatResult {
    /// Satisfiable under the assumptions.
    Sat(Model),
    /// Unsatisfiable under the assumptions. The core is a subset of the assumptions that is
    /// already unsatisfiable with the clauses, sorted and without repeats. It is empty when
    /// the clauses alone are unsatisfiable.
    Unsat(Vec<Lit>),
    /// The call used its conflict [`Budget`] without an answer. This is a result, not an
    /// error (`SAT0001` describes it).
    Exhausted,
}

impl SatResult {
    /// The diagnostic that describes an [`SatResult::Exhausted`] result, for callers that
    /// report it. `what` names the query.
    #[must_use]
    #[doc(hidden)]
    pub fn exhausted_diagnostic(what: &str) -> Diagnostic {
        Diagnostic::new(
            codes::EXHAUSTED,
            format!("conflict budget exhausted for {what}"),
        )
    }
}

/// Counts of the work a solver did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SatStats {
    /// Calls to [`SatSolver::solve`] that got past the cancellation check.
    pub calls: u64,
    /// Conflicts used by all calls.
    pub conflicts: u64,
    /// Conflicts used by the last call.
    pub last_conflicts: u64,
    /// Unit propagations of all calls: the work of a call grows with the clauses it
    /// propagates over, not only with its conflicts.
    pub propagations: u64,
    /// Decisions of all calls.
    pub decisions: u64,
}

/// A SAT solver that takes clauses once and answers many calls under assumptions.
///
/// - The in-process engine is [`crate::BatSolver`]. An engine in a worker process is one
///   process per job that keeps its state across the calls of that job; its budget is the
///   job (a [`Job::child`] of the caller's job), not the per-call [`Budget`].
/// - A solver is not shared between threads. Parallel callers use one solver per task, with
///   tasks cut by data (see `craft-kernel`), and one [`Job::child`] per task.
/// - The same clauses, the same calls in the same order and the same budgets give the same
///   results on every machine.
pub trait SatSolver {
    /// The engine name, for reports.
    fn name(&self) -> &'static str;

    /// Makes a new variable. Variables are numbered from 0 in creation order.
    fn new_var(&mut self) -> Var;

    /// The number of variables.
    fn num_vars(&self) -> u32;

    /// Adds a clause. A literal over a variable that does not exist yet creates the
    /// variables up to it. An empty clause makes the clauses unsatisfiable.
    fn add_clause(&mut self, lits: &[Lit]);

    /// Solves under `assumptions`.
    ///
    /// The call charges the job one work unit plus its conflicts. The budget counts conflicts
    /// of this call only; the job budget counts all calls that charge the same job.
    ///
    /// # Errors
    ///
    /// `KRN0003` when the job is cancelled before or during the call. `KRN0002` when the
    /// call's work exceeds the job budget; the search stops as soon as the job's remaining
    /// units are used, so `Budget::UNLIMITED` is still bounded by the job.
    ///
    /// The result is the same at any thread count only when each task has its own job, made
    /// with [`Job::child`]. A job shared by parallel tasks makes the stop point depend on
    /// timing: pass `KRN0002` up and never branch on it per task. A per-call [`Budget`] stop
    /// is not an error: it is [`SatResult::Exhausted`].
    fn solve(
        &mut self,
        assumptions: &[Lit],
        budget: Budget,
        job: &Job,
    ) -> Result<SatResult, Diagnostic>;

    /// Drops every variable and clause, so the next variable is 0 again. The work counts
    /// keep counting. A caller that loads only the cones it asks about uses it to keep the
    /// clauses small.
    fn reset(&mut self);

    /// Restricts the variables that the search may choose to decide on to `vars` and, until
    /// [`SatSolver::lift_decisions`] or [`SatSolver::reset`], to nothing else: a variable made
    /// after the call is not one either. The variables outside the set are still propagated
    /// and still constrain the search; they are only never picked, as in the decisions limited
    /// to the cones of a query (Mishchenko, Chatterjee, Brayton and Een, ICCAD 2006, section
    /// 3.3).
    ///
    /// The contract is the caller's. Every variable that the next call can reach by a clause
    /// must be in `vars` or be fixed by propagation from the variables in it (a variable tied
    /// to one in the set by the two clauses of an equivalence, for example). A search that ends
    /// satisfiable when every variable of the set is assigned is then a model of the clauses
    /// that touch the set; a variable that neither the set nor propagation reaches stays
    /// unassigned and reads as false in [`Model`], so the model is not a model of the clauses
    /// that touch only such variables. Unsatisfiable answers are those of the full clause set
    /// whatever the restriction. A call that stops at its conflict budget may stop at another
    /// point than an unrestricted search would, so verdicts are the same only for the answers
    /// that were within the budget in both.
    ///
    /// An engine that cannot restrict its decisions ignores the call and decides over every
    /// clause.
    fn restrict_decisions(&mut self, _vars: &[Var]) {}

    /// Lifts the restriction of [`SatSolver::restrict_decisions`]: every variable may be decided
    /// on again.
    fn lift_decisions(&mut self) {}

    /// The number of variables that the search may choose at the moment: every variable of an
    /// engine that was never restricted. [`SatSolver::reset`] and [`SatSolver::lift_decisions`] lift
    /// the restriction.
    fn decision_vars(&self) -> u32 {
        self.num_vars()
    }

    /// The work counts so far.
    fn stats(&self) -> SatStats;
}
