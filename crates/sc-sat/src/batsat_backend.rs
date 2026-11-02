//! The in-process engine: `BatSat`, a Rust port of `MiniSat`.

use batsat::callbacks::Callbacks;
use batsat::clause::Kind;
use batsat::{Lit as BLit, SolverInterface, SolverOpts, Var as BVar, intmap::AsIndex, lbool};
use sc_api::diag::Diagnostic;
use sc_kernel::Job;

use crate::solver::{Budget, SatResult, SatSolver, SatStats};
use crate::types::{Lit, Model, Var};

/// The hooks `BatSat` calls during search: they count learnt clauses (one per conflict) and
/// tell the search to stop when the call's budget is used, the job's remaining work units are
/// used, or the job is cancelled.
///
/// A stop is checked once per search step, so it depends only on the search state, the work
/// units left in the job when the call started, and the cancellation flag, never on time.
struct Hooks {
    job: Job,
    limit: u64,
    job_limit: u64,
    learnt: u64,
    /// Test only: cancel this job when the learnt count reaches the number.
    #[cfg(test)]
    cancel_after: Option<(u64, Job)>,
}

impl Callbacks for Hooks {
    fn on_new_clause(&mut self, _lits: &[BLit], kind: Kind) {
        if matches!(kind, Kind::Learnt) {
            self.learnt += 1;
            #[cfg(test)]
            if let Some((n, job)) = &self.cancel_after
                && self.learnt == *n
            {
                job.cancel();
            }
        }
    }

    fn stop(&self) -> bool {
        self.learnt >= self.limit || self.learnt >= self.job_limit || self.job.is_cancelled()
    }
}

/// An incremental solver in process, with assumptions, unsatisfiable cores and conflict
/// budgets. It is `BatSat` with its default options, which are the `MiniSat` defaults: Luby
/// restarts, phase saving and deep conflict-clause minimisation, no random decisions.
pub struct BatSolver {
    inner: batsat::Solver<Hooks>,
    stats: SatStats,
}

impl Default for BatSolver {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for BatSolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BatSolver")
            .field("vars", &self.inner.num_vars())
            .field("stats", &self.stats)
            .finish_non_exhaustive()
    }
}

fn to_b(inner: &mut batsat::Solver<Hooks>, l: Lit) -> BLit {
    let v = inner.var_of_int(l.var().0);
    BLit::new(v, !l.is_neg())
}

fn engine() -> batsat::Solver<Hooks> {
    let hooks = Hooks {
        job: Job::default(),
        limit: u64::MAX,
        job_limit: u64::MAX,
        learnt: 0,
        #[cfg(test)]
        cancel_after: None,
    };
    batsat::Solver::new(SolverOpts::default(), hooks)
}

impl BatSolver {
    /// A solver without clauses.
    #[must_use]
    pub fn new() -> Self {
        Self {
            inner: engine(),
            stats: SatStats::default(),
        }
    }
}

impl SatSolver for BatSolver {
    fn name(&self) -> &'static str {
        "batsat"
    }

    fn new_var(&mut self) -> Var {
        Var(self.inner.new_var_default().idx())
    }

    fn num_vars(&self) -> u32 {
        self.inner.num_vars()
    }

    fn add_clause(&mut self, lits: &[Lit]) {
        let mut clause: Vec<BLit> = lits.iter().map(|&l| to_b(&mut self.inner, l)).collect();
        self.inner.add_clause_reuse(&mut clause);
    }

    fn solve(
        &mut self,
        assumptions: &[Lit],
        budget: Budget,
        job: &Job,
    ) -> Result<SatResult, Diagnostic> {
        job.check()?;
        let assumps: Vec<BLit> = assumptions
            .iter()
            .map(|&l| to_b(&mut self.inner, l))
            .collect();
        let hooks = self.inner.cb_mut();
        hooks.job = job.clone();
        hooks.limit = budget.conflicts.unwrap_or(u64::MAX);
        hooks.job_limit = job.remaining().unwrap_or(u64::MAX);
        hooks.learnt = 0;
        let before = self.inner.num_conflicts();
        let (props, decs) = (self.inner.num_propagations(), self.inner.num_decisions());
        let res = self.inner.solve_limited(&assumps);
        let used = self.inner.num_conflicts() - before;
        self.stats.propagations += self.inner.num_propagations() - props;
        self.stats.decisions += self.inner.num_decisions() - decs;
        self.inner.cb_mut().job = Job::default();
        self.stats.calls += 1;
        self.stats.conflicts += used;
        self.stats.last_conflicts = used;
        // Work is charged at the serial point after the call: exactly what was spent. The
        // search already stopped when the job's units ran out, so an overrun is reported
        // here as `KRN0002`, and a cancellation as `KRN0003`.
        job.charge(used.saturating_add(1))?;
        if res == lbool::TRUE {
            let model = (0..self.inner.num_vars())
                .map(|i| self.inner.value_var(BVar::from_index(i as usize)) == lbool::TRUE)
                .collect();
            Ok(SatResult::Sat(Model(model)))
        } else if res == lbool::FALSE {
            let mut core: Vec<Lit> = assumptions
                .iter()
                .copied()
                .filter(|&l| {
                    let b = to_b(&mut self.inner, l);
                    self.inner.unsat_core_contains_lit(!b)
                })
                .collect();
            core.sort_unstable();
            core.dedup();
            Ok(SatResult::Unsat(core))
        } else {
            Ok(SatResult::Exhausted)
        }
    }

    fn reset(&mut self) {
        self.inner = engine();
    }

    fn stats(&self) -> SatStats {
        self.stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::benchset::pigeonhole;

    fn loaded() -> BatSolver {
        let mut s = BatSolver::new();
        pigeonhole(9).load(&mut s);
        s
    }

    #[test]
    fn reset_drops_the_clauses_and_keeps_the_counts() {
        let mut s = BatSolver::new();
        let x = Lit::pos(s.new_var());
        s.add_clause(&[x]);
        s.add_clause(&[!x]);
        let job = Job::default();
        assert_eq!(
            s.solve(&[], Budget::UNLIMITED, &job).unwrap(),
            SatResult::Unsat(vec![])
        );
        s.reset();
        assert_eq!(s.num_vars(), 0);
        let y = Lit::pos(s.new_var());
        assert_eq!(y.var().0, 0);
        s.add_clause(&[!y]);
        let SatResult::Sat(model) = s.solve(&[], Budget::UNLIMITED, &job).unwrap() else {
            panic!("satisfiable after the reset");
        };
        assert!(!model.lit_value(y));
        assert_eq!(s.stats().calls, 2);
    }

    #[test]
    fn propagations_and_decisions_are_counted_across_a_reset() {
        let mut s = loaded();
        let job = Job::default();
        assert_eq!(s.stats().propagations, 0);
        let _ = s.solve(&[], Budget::conflicts(50), &job).unwrap();
        let first = s.stats();
        assert!(first.propagations > 0 && first.decisions > 0, "{first:?}");
        s.reset();
        pigeonhole(9).load(&mut s);
        let _ = s.solve(&[], Budget::conflicts(50), &job).unwrap();
        let second = s.stats();
        // The same search again: the counts add up and the engine is deterministic.
        assert_eq!(second.propagations, 2 * first.propagations, "{second:?}");
        assert_eq!(second.decisions, 2 * first.decisions, "{second:?}");
    }

    #[test]
    fn the_stop_hook_ends_a_search_when_the_job_is_cancelled() {
        let mut s = loaded();
        let job = Job::default();
        job.cancel();
        s.inner.cb_mut().job = job;
        assert_eq!(s.inner.solve_limited(&[]), lbool::UNDEF);
        assert!(s.inner.num_conflicts() < 100);
    }

    #[test]
    fn cancelling_during_the_search_gives_krn0003() {
        let mut s = loaded();
        let job = Job::default();
        s.inner.cb_mut().cancel_after = Some((20, job.clone()));
        let err = s.solve(&[], Budget::UNLIMITED, &job).unwrap_err();
        assert_eq!(err.code().as_str(), "KRN0003");
        // The search ran, and stopped soon after the cancel.
        let used = s.stats().last_conflicts;
        assert!((20..200).contains(&used), "used {used} conflicts");
    }

    #[test]
    fn cancelling_the_parent_stops_a_child_job_search() {
        let mut s = loaded();
        let parent = Job::default();
        let child = parent.child(Some(1_000_000));
        s.inner.cb_mut().cancel_after = Some((20, parent.clone()));
        let err = s.solve(&[], Budget::UNLIMITED, &child).unwrap_err();
        assert_eq!(err.code().as_str(), "KRN0003");
        let used = s.stats().last_conflicts;
        assert!((20..200).contains(&used), "used {used} conflicts");
    }
}
