//! Conflict analysis: the first unique implication point, the minimisation of the learnt clause,
//! and the core of the assumptions.
//!
//! Source: `src/gipsat/analyze.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`).

use super::DagCnfSolver;
use super::cdb::{CREF_NONE, CRef};
use super::lit::{Lit, Var};
use super::utils::VarMap;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) enum Mark {
    #[default]
    Unseen,
    Seen,
    Removable,
    Failed,
}

#[derive(Default, Clone)]
pub(crate) struct Analyze {
    mark: VarMap<Mark>,
    clear: Vec<Lit>,
}

impl Analyze {
    pub(crate) fn extend_to(&mut self, var: Var) {
        self.mark.extend_to(var);
    }

    #[inline]
    fn seen(&self, lit: Lit) -> bool {
        !matches!(self.mark[lit], Mark::Unseen)
    }

    #[inline]
    fn see(&mut self, lit: Lit) {
        self.mark[lit] = Mark::Seen;
        self.clear.push(lit);
    }

    #[inline]
    fn set(&mut self, lit: Lit, m: Mark) {
        self.mark[lit] = m;
        self.clear.push(lit);
    }

    fn clear(&mut self) {
        for &c in &self.clear {
            self.mark[c] = Mark::Unseen;
        }
        self.clear.clear();
    }
}

impl DagCnfSolver {
    /// The variables that a mark is left on: none between two calls.
    #[cfg(test)]
    pub(crate) fn analyze_marks(&self) -> Vec<Var> {
        (0..=self.num_var())
            .map(Var::new)
            .filter(|&v| self.analyze.seen(v.lit()))
            .collect()
    }

    fn lit_redundant(&mut self, lit: Lit) -> bool {
        debug_assert!(matches!(self.analyze.mark[lit], Mark::Unseen | Mark::Seen));
        if self.reason[lit] == CREF_NONE {
            return false;
        }
        let mut stack: Vec<(Lit, usize)> = vec![(lit, 1)];
        'a: while let Some((p, b)) = stack.pop() {
            let c = self.reason[p];
            for i in b..self.cdb.len(c) {
                let l = self.cdb.lit(c, i);
                if self.level[l] == 0
                    || matches!(self.analyze.mark[l], Mark::Seen | Mark::Removable)
                {
                    continue;
                }
                if self.reason[l] == CREF_NONE || matches!(self.analyze.mark[l], Mark::Failed) {
                    stack.push((p, 0));
                    for (l, _) in stack {
                        if matches!(self.analyze.mark[l], Mark::Unseen) {
                            self.analyze.set(l, Mark::Failed);
                        }
                    }
                    return false;
                }
                stack.push((p, i + 1));
                stack.push((l, 1));
                continue 'a;
            }
            if matches!(self.analyze.mark[p], Mark::Unseen) {
                self.analyze.set(p, Mark::Removable);
            }
        }
        true
    }

    fn minimal_learnt(&mut self, mut learnt: Vec<Lit>) -> Vec<Lit> {
        let mut now = 1;
        for i in 1..learnt.len() {
            if !self.lit_redundant(learnt[i]) {
                learnt[now] = learnt[i];
                now += 1;
            }
        }
        learnt.truncate(now);
        learnt
    }

    /// The learnt clause of a conflict, with the asserting literal first and the literal of the
    /// highest other level second, and the level to go back to.
    pub(crate) fn analyze(&mut self, mut conflict: CRef) -> (Vec<Lit>, usize) {
        let mut learnt = vec![Lit::default()];
        let mut path = 0;
        let mut trail_idx = self.trail.len() - 1;
        let mut resolve_lit: Option<Lit> = None;
        loop {
            self.cdb.bump(conflict);
            let begin = usize::from(resolve_lit.is_some());
            for i in begin..self.cdb.len(conflict) {
                let lit = self.cdb.lit(conflict, i);
                if !self.analyze.seen(lit) && self.level[lit] > 0 {
                    #[cfg(test)]
                    let bump = self.mistake != super::tests::Mistake::ActivityNotBumped;
                    #[cfg(not(test))]
                    let bump = true;
                    if bump && lit.var() != self.constrain_act {
                        self.vsids.bump(lit.var());
                    }
                    self.analyze.mark[lit] = Mark::Seen;
                    if self.level[lit] >= self.highest_level() as u32 {
                        path += 1;
                    } else {
                        learnt.push(lit);
                    }
                }
            }
            while !self.analyze.seen(self.trail[trail_idx]) {
                trail_idx -= 1;
            }
            let at = self.trail[trail_idx];
            self.analyze.mark[at] = Mark::Unseen;
            resolve_lit = Some(at);
            path -= 1;
            if path == 0 {
                break;
            }
            conflict = self.reason[at];
        }
        let Some(resolved) = resolve_lit else {
            panic!("a conflict resolves at least one literal");
        };
        learnt[0] = !resolved;
        self.analyze.clear.extend_from_slice(&learnt);
        learnt = self.minimal_learnt(learnt);
        self.analyze.clear();
        let btl = if learnt.len() == 1 {
            0
        } else {
            let mut max_idx = 1;
            for idx in 2..learnt.len() {
                if self.level[learnt[idx]] >= self.level[learnt[max_idx]] {
                    max_idx = idx;
                }
            }
            learnt.swap(1, max_idx);
            #[cfg(test)]
            if self.mistake == super::tests::Mistake::WrongBackjump {
                return (
                    learnt.clone(),
                    self.level[learnt[1]].saturating_sub(1) as usize,
                );
            }
            self.level[learnt[1]]
        };
        (learnt, btl as usize)
    }

    /// The assumptions that the falsified assumption `p` rests on.
    pub(crate) fn analyze_unsat_core(&mut self, mut p: Lit) {
        self.unsat_core.clear();
        self.unsat_core.insert(p);
        if self.highest_level() == 0 {
            return;
        }
        self.analyze.see(p);
        for i in (self.pos_in_trail[0] as usize..self.trail.len()).rev() {
            p = self.trail[i];
            if self.analyze.seen(p) {
                if self.reason[p] != CREF_NONE {
                    let c = self.reason[p];
                    for l in 1..self.cdb.len(c) {
                        let l = self.cdb.lit(c, l);
                        if self.level[l] > 0 {
                            self.analyze.see(l);
                        }
                    }
                } else {
                    self.unsat_core.insert(p);
                }
            }
        }
        self.analyze.clear();
    }
}
