//! The in-process engine: `BatSat`, a Rust port of `MiniSat`.

use batsat::callbacks::Callbacks;
use batsat::clause::Kind;
use batsat::{Lit as BLit, SolverInterface, SolverOpts, Var as BVar, intmap::AsIndex, lbool};
use craft_api::diag::Diagnostic;
use craft_kernel::Job;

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
    /// Whether the decisions are restricted to `eligible` ([`SatSolver::restrict_decisions`]).
    restricted: bool,
    /// The unique variables that may be decided on while restricted.
    eligible: Vec<u32>,
    /// Per variable index: 1 while in `eligible` (2 or 3 transiently during restriction update).
    in_eligible: Vec<u8>,
    /// Reused scratch buffer for rebuilding `eligible` across restrictions.
    next_eligible: Vec<u32>,
    /// The variables that existed at the last restriction.
    known: u32,
    /// The literals of the clause in hand, kept between calls of `add_clause`.
    clause: Vec<BLit>,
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
            restricted: false,
            eligible: Vec::new(),
            in_eligible: Vec::new(),
            next_eligible: Vec::new(),
            known: 0,
            clause: Vec::new(),
        }
    }
}

impl SatSolver for BatSolver {
    fn name(&self) -> &'static str {
        "batsat"
    }

    fn new_var(&mut self) -> Var {
        if self.restricted {
            Var(self.inner.new_var(lbool::UNDEF, false).idx())
        } else {
            Var(self.inner.new_var_default().idx())
        }
    }

    fn num_vars(&self) -> u32 {
        self.inner.num_vars()
    }

    fn add_clause(&mut self, lits: &[Lit]) {
        let mut clause = std::mem::take(&mut self.clause);
        clause.clear();
        clause.extend(lits.iter().map(|&l| to_b(&mut self.inner, l)));
        self.inner.add_clause_reuse(&mut clause);
        self.clause = clause;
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
            let model = self
                .inner
                .get_model()
                .iter()
                .map(|&v| v == lbool::TRUE)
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
        self.restricted = false;
        self.eligible.clear();
        self.in_eligible.clear();
        self.next_eligible.clear();
        self.known = 0;
    }

    fn restrict_decisions(&mut self, vars: &[Var]) {
        // Diff against the previous restricted set so variables shared by consecutive cone
        // queries stay enabled without re-touching their heap entries.
        let nvars = self.inner.num_vars();
        if self.in_eligible.len() < nvars as usize {
            self.in_eligible.resize(nvars as usize, 0);
        }
        self.next_eligible.clear();
        if self.restricted {
            for &v in vars {
                debug_assert!(v.0 < nvars, "a decision variable that does not exist");
                if v.0 < nvars {
                    let flag = &mut self.in_eligible[v.0 as usize];
                    if *flag < 2 {
                        if *flag == 0 {
                            self.inner
                                .set_decision_var(BVar::from_index(v.0 as usize), true);
                        }
                        *flag += 2;
                        self.next_eligible.push(v.0);
                    }
                }
            }
            for &v in &self.eligible {
                if self.in_eligible[v as usize] == 1 {
                    self.inner
                        .set_decision_var(BVar::from_index(v as usize), false);
                }
                self.in_eligible[v as usize] = 0;
            }
            for v in self.known..nvars {
                if self.in_eligible[v as usize] < 2 {
                    self.inner
                        .set_decision_var(BVar::from_index(v as usize), false);
                }
            }
            for &v in &self.next_eligible {
                self.in_eligible[v as usize] = 1;
            }
        } else {
            for &v in vars {
                debug_assert!(v.0 < nvars, "a decision variable that does not exist");
                if v.0 < nvars && self.in_eligible[v.0 as usize] == 0 {
                    self.in_eligible[v.0 as usize] = 1;
                    self.next_eligible.push(v.0);
                }
            }
            for v in 0..nvars {
                if self.in_eligible[v as usize] == 0 {
                    self.inner
                        .set_decision_var(BVar::from_index(v as usize), false);
                }
            }
        }
        std::mem::swap(&mut self.eligible, &mut self.next_eligible);
        self.known = nvars;
        self.restricted = true;
    }

    fn lift_decisions(&mut self) {
        if self.restricted {
            for v in 0..self.inner.num_vars() {
                self.inner
                    .set_decision_var(BVar::from_index(v as usize), true);
            }
            for &v in &self.eligible {
                if let Some(slot) = self.in_eligible.get_mut(v as usize) {
                    *slot = 0;
                }
            }
            self.restricted = false;
            self.eligible.clear();
        }
    }

    fn decision_vars(&self) -> u32 {
        if self.restricted {
            u32::try_from(self.eligible.len()).unwrap_or(u32::MAX)
        } else {
            self.inner.num_vars()
        }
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
    fn only_the_restricted_variables_are_decided_on() {
        let job = Job::default();
        // 100 variables with no clause: the search decides on every one it may.
        let decisions = |restrict: Option<&[u32]>| {
            let mut s = BatSolver::new();
            let vars: Vec<Var> = (0..100).map(|_| s.new_var()).collect();
            if let Some(keep) = restrict {
                let keep: Vec<Var> = keep.iter().map(|&i| vars[i as usize]).collect();
                s.restrict_decisions(&keep);
                assert_eq!(s.decision_vars(), u32::try_from(keep.len()).unwrap());
            } else {
                assert_eq!(s.decision_vars(), 100);
            }
            assert!(matches!(
                s.solve(&[], Budget::UNLIMITED, &job).unwrap(),
                SatResult::Sat(_)
            ));
            s.stats().decisions
        };
        assert_eq!(decisions(None), 100);
        assert_eq!(decisions(Some(&[3, 50, 99])), 3);
        assert_eq!(decisions(Some(&[])), 0);
    }

    #[test]
    fn a_restriction_moves_with_each_call_and_covers_the_variables_made_after_it() {
        let job = Job::default();
        let mut s = BatSolver::new();
        let vars: Vec<Var> = (0..10).map(|_| s.new_var()).collect();
        s.restrict_decisions(&vars[..2]);
        // A variable made now is not one to decide on, and a new restriction replaces the old.
        let late = s.new_var();
        s.restrict_decisions(&vars[5..6]);
        assert_eq!(s.decision_vars(), 1);
        let before = s.stats().decisions;
        s.solve(&[], Budget::UNLIMITED, &job).unwrap();
        assert_eq!(s.stats().decisions - before, 1);
        // The variable made after the last restriction is left out of the next one that does
        // not name it, and one that names it brings it back.
        s.restrict_decisions(&[late]);
        let before = s.stats().decisions;
        s.solve(&[], Budget::UNLIMITED, &job).unwrap();
        assert_eq!(s.stats().decisions - before, 1);
        // A reset lifts the restriction.
        s.reset();
        for _ in 0..4 {
            s.new_var();
        }
        assert_eq!(s.decision_vars(), 4);
        s.solve(&[], Budget::UNLIMITED, &job).unwrap();
        assert_eq!(s.stats().decisions, 1 + 1 + 4);
    }

    #[test]
    fn lifting_the_restriction_makes_every_variable_a_decision_again() {
        let job = Job::default();
        let mut s = BatSolver::new();
        let vars: Vec<Var> = (0..10).map(|_| s.new_var()).collect();
        s.restrict_decisions(&vars[..2]);
        s.lift_decisions();
        assert_eq!(s.decision_vars(), 10);
        s.solve(&[], Budget::UNLIMITED, &job).unwrap();
        assert_eq!(s.stats().decisions, 10);
    }

    #[test]
    fn a_restricted_search_still_propagates_through_the_other_variables() {
        // x implies y implies z; only x is decided on. The search must still find z true.
        let job = Job::default();
        let mut s = BatSolver::new();
        let (x, y, z) = (
            Lit::pos(s.new_var()),
            Lit::pos(s.new_var()),
            Lit::pos(s.new_var()),
        );
        s.add_clause(&[!x, y]);
        s.add_clause(&[!y, z]);
        s.restrict_decisions(&[x.var()]);
        let SatResult::Sat(model) = s.solve(&[x], Budget::UNLIMITED, &job).unwrap() else {
            panic!("satisfiable");
        };
        assert!(model.lit_value(x) && model.lit_value(y) && model.lit_value(z));
        // Unsatisfiability is found just the same.
        s.add_clause(&[!z]);
        assert!(matches!(
            s.solve(&[x], Budget::UNLIMITED, &job).unwrap(),
            SatResult::Unsat(_)
        ));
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

    #[test]
    fn differential_restriction_and_readd_keep_decision_vars_exact() {
        let job = Job::default();
        let mut s = BatSolver::new();
        let vars: Vec<Var> = (0..12).map(|_| s.new_var()).collect();
        // Repeated overlapping sets with duplicates: `decision_vars` stays deduplicated and the
        // unconstrained search decides on exactly those variables.
        s.restrict_decisions(&[vars[0], vars[1], vars[2], vars[1], vars[3]]);
        assert_eq!(s.decision_vars(), 4);
        let before = s.stats().decisions;
        assert!(matches!(
            s.solve(&[], Budget::UNLIMITED, &job).unwrap(),
            SatResult::Sat(_)
        ));
        assert_eq!(s.stats().decisions - before, 4);

        // Drop vars[1] and vars[2], keep vars[0] and vars[3], add vars[4] and a new var made while
        // restricted. Solving pops removed vars lazily from the heap.
        let late_kept = s.new_var();
        let late_ignored = s.new_var();
        s.restrict_decisions(&[vars[3], vars[4], vars[0], late_kept]);
        assert_eq!(s.decision_vars(), 4);
        let before = s.stats().decisions;
        assert!(matches!(
            s.solve(&[], Budget::UNLIMITED, &job).unwrap(),
            SatResult::Sat(_)
        ));
        assert_eq!(s.stats().decisions - before, 4);

        // Re-add previously dropped vars[1] and verify it returns to decision eligibility.
        s.restrict_decisions(&[vars[1], late_kept, vars[0]]);
        assert_eq!(s.decision_vars(), 3);
        let before = s.stats().decisions;
        assert!(matches!(
            s.solve(&[], Budget::UNLIMITED, &job).unwrap(),
            SatResult::Sat(_)
        ));
        assert_eq!(s.stats().decisions - before, 3);

        // An implicit variable created by add_clause while restricted is not kept if left out of
        // the next restriction.
        let implicit = Lit::pos(Var(late_ignored.0 + 1));
        s.add_clause(&[implicit, !implicit]);
        s.restrict_decisions(&[vars[0]]);
        assert_eq!(s.decision_vars(), 1);
        let before = s.stats().decisions;
        assert!(matches!(
            s.solve(&[], Budget::UNLIMITED, &job).unwrap(),
            SatResult::Sat(_)
        ));
        assert_eq!(s.stats().decisions - before, 1);

        // Lifting re-enables all variables, including ones skipped while restricted.
        s.lift_decisions();
        assert_eq!(s.decision_vars(), s.num_vars());
        let before = s.stats().decisions;
        assert!(matches!(
            s.solve(&[], Budget::UNLIMITED, &job).unwrap(),
            SatResult::Sat(_)
        ));
        assert_eq!(s.stats().decisions - before, u64::from(s.num_vars()));
    }
}
