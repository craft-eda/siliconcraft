//! The search: assignment, backtracking, restarts (Luby) and the loop of decisions and
//! conflicts under assumptions.
//!
//! Source: `src/gipsat/search.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). The call may have
//! a limit of conflicts (`conflict_limit`) and a job that can stop it; when either stops the
//! search, the call has no answer.

use super::DagCnfSolver;
use super::cdb::{CREF_NONE, CRef, ClauseKind};
use super::lbool::Lbool;
use super::lit::Lit;

impl DagCnfSolver {
    #[inline]
    pub(crate) fn highest_level(&self) -> usize {
        self.pos_in_trail.len()
    }

    #[inline]
    pub(crate) fn assign(&mut self, lit: Lit, reason: CRef) {
        self.trail.push(lit);
        self.value.set(lit);
        self.reason[lit] = reason;
        self.level[lit] = self.highest_level() as u32;
    }

    #[inline]
    pub(crate) fn new_level(&mut self) {
        self.pos_in_trail.push(self.trail.len() as u32);
    }

    #[inline]
    pub(crate) fn backtrack(&mut self, level: usize, vsids: bool) {
        if self.highest_level() <= level {
            return;
        }
        let to = self.pos_in_trail[level] as usize;
        while self.trail.len() > to {
            let Some(bt) = self.trail.pop() else {
                break;
            };
            self.value.set_none(bt.var());
            if vsids {
                self.vsids.push(bt.var());
            }
            self.phase_saving[bt] = Lbool::from_bool(bt.polarity());
        }
        self.propagated = to as u32;
        self.pos_in_trail.truncate(level);
    }

    /// The search with restarts. `None` when `limit` restarts are done or the limit of
    /// conflicts or the job stopped it.
    pub(crate) fn search_with_restart(
        &mut self,
        assumption: &[Lit],
        limit: Option<usize>,
    ) -> Option<bool> {
        let mut restarts = 0;
        loop {
            if let Some(limit) = limit
                && restarts >= limit as u32
            {
                return None;
            }
            if restarts > 10 && self.vsids.enable_bucket {
                self.vsids.enable_bucket = false;
                self.vsids.heap.clear();
                for i in 0..self.domain.len() {
                    let d = self.domain[i];
                    if self.value.v(d.lit()).is_none() {
                        self.vsids.push(d);
                    }
                }
            }
            let rest_base = luby(2.0, restarts);
            match self.search(assumption, Some(rest_base * self.cfg.restart_conflicts)) {
                None => {
                    if self.stopped {
                        return None;
                    }
                    restarts += 1;
                }
                Some(r) => return Some(r),
            }
        }
    }

    pub(crate) fn search(&mut self, assumption: &[Lit], noc: Option<f64>) -> Option<bool> {
        let mut num_conflict = 0.0_f64;
        if assumption.is_empty() {
            // rIC3 fills the queue of decisions when the last assumption is made, so a call
            // with none decides on nothing and is satisfiable whatever the clauses say.
            self.prepare_vsids();
        }
        'ml: loop {
            #[cfg(test)]
            {
                self.fuel -= 1;
                assert!(self.fuel > 0, "the search does not end");
            }
            let conflict = self.propagate();
            if conflict != CREF_NONE {
                num_conflict += 1.0;
                self.statistic.conflicts += 1;
                if self.highest_level() == 0 {
                    self.unsat_core.clear();
                    return Some(false);
                }
                let (learnt, btl) = self.analyze(conflict);
                self.backtrack(btl, true);
                if learnt.len() == 1 {
                    debug_assert_eq!(btl, 0);
                    self.assign(learnt[0], CREF_NONE);
                } else {
                    // A clause that rests on a temporary clause has the activation variable.
                    let kind = if learnt.iter().any(|l| self.constrain_act == l.var()) {
                        ClauseKind::Temporary
                    } else {
                        ClauseKind::Learnt
                    };
                    #[cfg(test)]
                    let kind = if self.mistake == super::tests::Mistake::TemporaryLearntKept {
                        ClauseKind::Learnt
                    } else {
                        kind
                    };
                    let learnt_id = self.attach_clause(&learnt, kind);
                    self.cdb.bump(learnt_id);
                    let assign = self.cdb.lit(learnt_id, 0);
                    self.assign(assign, learnt_id);
                }
                self.vsids.decay();
                self.cdb.decay();
                if self.over_limit() {
                    // The learnt literal is not propagated yet: the next call starts at the
                    // root, where it is.
                    self.backtrack(0, self.temporary_domain);
                    self.stopped = true;
                    return None;
                }
            } else {
                if let Some(noc) = noc
                    && num_conflict >= noc
                {
                    self.backtrack(assumption.len(), true);
                    return None;
                }
                self.clean_learnt(false);
                while self.highest_level() < assumption.len() {
                    let a = assumption[self.highest_level()];
                    match self.value.v(a) {
                        Lbool::TRUE => {
                            self.new_level();
                            if self.highest_level() == assumption.len() {
                                self.prepare_vsids();
                            }
                        }
                        Lbool::FALSE => {
                            self.analyze_unsat_core(a);
                            return Some(false);
                        }
                        _ => {
                            self.new_level();
                            self.assign(a, CREF_NONE);
                            if self.highest_level() == assumption.len() {
                                self.prepare_vsids();
                            }
                            continue 'ml;
                        }
                    }
                }
                if !self.decide() {
                    return Some(true);
                }
            }
        }
    }

    /// Whether the conflicts of this call used the limit, or the job is cancelled.
    fn over_limit(&self) -> bool {
        self.conflict_limit
            .is_some_and(|m| self.statistic.conflicts - self.call_conflicts >= m)
            || self
                .cancel
                .as_ref()
                .is_some_and(sc_kernel::Job::is_cancelled)
    }
}

fn luby(y: f64, mut x: u32) -> f64 {
    let mut size = 1;
    let mut seq = 0;
    while size < x + 1 {
        seq += 1;
        size = 2 * size + 1;
    }
    while size - 1 != x {
        size = (size - 1) >> 1;
        seq -= 1;
        x %= size;
    }
    y.powi(seq)
}
