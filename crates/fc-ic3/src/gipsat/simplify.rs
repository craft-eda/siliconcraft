//! Simplification at the root: satisfied clauses, subsumption among the lemmas, equivalent
//! literals, and the garbage collection. It runs in `solve_with_param` every 100 calls.
//!
//! Source: `src/gipsat/simplify.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). Not ported: the
//! list `lazy_remove` and `simplify_lazy_removed` (`src/gipsat/cdb.rs`), which nothing fills
//! or calls, and the clock of the trace output.

use std::mem::take;

use super::DagCnfSolver;
use super::cdb::{CREF_NONE, CRef};
use super::lbool::Lbool;
use super::lit::Lit;
use super::litvec::{ordered_subsume_except_one, var_sign};
use super::utils::VarMap;

#[derive(Clone)]
pub(crate) struct Simplify {
    pub(crate) last_num_assign: usize,
    pub(crate) last_simplify: usize,
    pub(crate) last_num_lemma: usize,
}

impl Default for Simplify {
    fn default() -> Self {
        Self {
            last_num_assign: 0,
            last_simplify: 0,
            last_num_lemma: 1000,
        }
    }
}

/// A clause of the subsumption pass: its reference, its literals sorted, and their signature.
struct Entry {
    cref: CRef,
    lits: Vec<Lit>,
    sign: u128,
}

impl Entry {
    fn new(cref: CRef, mut lits: Vec<Lit>) -> Self {
        lits.sort_unstable();
        let sign = var_sign(&lits);
        Self { cref, lits, sign }
    }

    /// The same test as `LitOrdVec::subsume_execpt_one`: the signatures refuse early.
    fn subsume_except_one(&self, other: &Entry) -> (bool, Option<Lit>) {
        if self.lits.len() > other.lits.len() {
            return (false, None);
        }
        if self.sign & other.sign != self.sign {
            return (false, None);
        }
        ordered_subsume_except_one(&self.lits, &other.lits)
    }
}

impl DagCnfSolver {
    pub(crate) fn simplify(&mut self) {
        assert_eq!(self.highest_level(), 0);
        assert_eq!(self.propagate(), CREF_NONE);
        if self.statistic.num_solve > self.simplify.last_simplify + self.cfg.simplify_calls {
            if self.simplify.last_num_assign < self.trail.len() {
                self.simplify_satisfied();
            }
            if self.simplify.last_num_lemma + self.cfg.subsume_lemmas < self.cdb.lemmas.len() {
                let lemmas = take(&mut self.cdb.lemmas);
                self.cdb.lemmas = self.simplify_subsume(lemmas);
                self.simplify.last_num_lemma = self.cdb.lemmas.len();
            }
            self.clean_eq();
            self.garbage_collect();
            self.simplify.last_simplify = self.statistic.num_solve;
        }
    }

    pub(crate) fn simplify_satisfied_clauses(&mut self, mut clauses: Vec<CRef>) -> Vec<CRef> {
        let mut i = 0;
        'm: while i < clauses.len() {
            let cid = clauses[i];
            let mut j = 0;
            while j < self.cdb.len(cid) {
                match self.value.v(self.cdb.lit(cid, j)) {
                    Lbool::TRUE => {
                        clauses.swap_remove(i);
                        self.detach_clause(cid);
                        continue 'm;
                    }
                    Lbool::FALSE => {
                        if j <= 1 {
                            debug_assert!(
                                self.cdb
                                    .slice(cid)
                                    .iter()
                                    .any(|&l| self.value.v(l) == Lbool::TRUE)
                            );
                            clauses.swap_remove(i);
                            self.detach_clause(cid);
                            continue 'm;
                        }
                        self.cdb.swap_remove(cid, j);
                    }
                    _ => {
                        j += 1;
                    }
                }
            }
            i += 1;
        }
        clauses
    }

    pub(crate) fn simplify_satisfied(&mut self) {
        assert_eq!(self.highest_level(), 0);
        if self.simplify.last_num_assign >= self.trail.len() {
            return;
        }
        let lemmas = take(&mut self.cdb.lemmas);
        self.cdb.lemmas = self.simplify_satisfied_clauses(lemmas);
        let learnt = take(&mut self.cdb.learnt);
        self.cdb.learnt = self.simplify_satisfied_clauses(learnt);
        let trans = take(&mut self.cdb.trans);
        self.cdb.trans = self.simplify_satisfied_clauses(trans);
        self.simplify.last_num_assign = self.trail.len();
    }

    fn simplify_subsume(&mut self, clauses: Vec<CRef>) -> Vec<CRef> {
        let mut clauses: Vec<Entry> = clauses
            .into_iter()
            .filter(|&cref| self.cdb.len(cref) <= 100)
            .map(|cref| Entry::new(cref, self.cdb.slice(cref).to_vec()))
            .collect();
        clauses.sort_by_key(|e| e.lits.len());
        let mut occurs: VarMap<Vec<usize>> = VarMap::new();
        occurs.extend_to(super::lit::Var::new(self.dc.num_var() - 1));
        for (i, cls) in clauses.iter().enumerate() {
            for l in &cls.lits {
                occurs[*l].push(i);
            }
        }
        for cls_idx in 0..clauses.len() {
            if self.cdb.is_removed(clauses[cls_idx].cref) {
                continue;
            }
            let Some(&max_occurs) = clauses[cls_idx]
                .lits
                .iter()
                .min_by_key(|l| occurs[**l].len())
            else {
                continue;
            };
            for k in 0..occurs[max_occurs].len() {
                let subsumed = occurs[max_occurs][k];
                if subsumed == cls_idx {
                    continue;
                }
                if self.cdb.is_removed(clauses[subsumed].cref) {
                    continue;
                }
                let (res, diff) = clauses[cls_idx].subsume_except_one(&clauses[subsumed]);
                if res {
                    self.detach_clause(clauses[subsumed].cref);
                    self.statistic.num_simplify_subsume += 1;
                } else if let Some(diff) = diff {
                    self.statistic.num_simplify_self_subsume += 1;
                    if clauses[cls_idx].lits.len() == clauses[subsumed].lits.len() {
                        if clauses[cls_idx].lits.len() > 2 {
                            self.detach_clause(clauses[subsumed].cref);
                            self.strengthen_clause(clauses[cls_idx].cref, diff);
                            let cref = clauses[cls_idx].cref;
                            clauses[cls_idx] = Entry::new(cref, self.cdb.slice(cref).to_vec());
                        }
                    } else {
                        self.strengthen_clause(clauses[subsumed].cref, !diff);
                        let cref = clauses[subsumed].cref;
                        clauses[subsumed] = Entry::new(cref, self.cdb.slice(cref).to_vec());
                    }
                }
            }
        }
        clauses
            .into_iter()
            .map(|e| e.cref)
            .filter(|&cref| !self.cdb.is_removed(cref))
            .collect()
    }
}
