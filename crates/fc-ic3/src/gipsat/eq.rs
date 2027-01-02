//! Equivalent literals: a union-find over literals, and the clean-up that replaces each
//! literal of a clause by its representative.
//!
//! Source: `src/gipsat/eq.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`).

use std::mem::take;

use super::DagCnfSolver;
use super::cdb::{CRef, ClauseKind};
use super::lit::{Lit, Var};
use super::utils::LitMap;

#[derive(Clone)]
pub(crate) struct Eqc {
    eq: LitMap<Lit>,
}

impl Eqc {
    pub(crate) fn extend_to(&mut self, var: Var) {
        while self.eq.num_vars() <= var.idx() {
            let x = Var::new(self.eq.num_vars());
            self.eq.extend_to(x);
            let x = x.lit();
            self.eq[x] = x;
            self.eq[!x] = !x;
        }
    }

    pub(crate) fn get_eq(&mut self, x: Lit) -> Lit {
        if self.eq[x] != x {
            let p = self.get_eq(self.eq[x]);
            self.eq[x] = p;
            self.eq[!x] = !p;
        }
        self.eq[x]
    }

    #[allow(
        dead_code,
        reason = "rIC3 calls it from the simplification of the transition system, which is not ported; the tests do"
    )]
    pub(crate) fn add_eq(&mut self, x: Lit, y: Lit) {
        let mut xp = self.get_eq(x);
        let mut yp = self.get_eq(y);
        if xp == yp {
            return;
        }
        if xp.var() > yp.var() {
            (xp, yp) = (yp, xp);
        }
        self.eq[yp] = xp;
        self.eq[!yp] = !xp;
    }
}

impl Default for Eqc {
    fn default() -> Self {
        let mut eq = LitMap::default();
        eq.extend_to(Var::CONST);
        eq[Lit::TRUE] = Lit::TRUE;
        eq[Lit::FALSE] = Lit::FALSE;
        Self { eq }
    }
}

impl DagCnfSolver {
    fn clean_eq_inner(&mut self, mut clauses: Vec<CRef>, kind: ClauseKind) -> Vec<CRef> {
        let mut i = 0;
        while i < clauses.len() {
            let cid = clauses[i];
            let mut moved = false;
            for j in 0..self.cdb.len(cid) {
                let l = self.cdb.lit(cid, j);
                if self.eqc.get_eq(l) != l {
                    moved = true;
                    break;
                }
            }
            if moved {
                let mut cls = self.cdb.slice(cid).to_vec();
                self.detach_clause(cid);
                for l in &mut cls {
                    *l = self.eqc.get_eq(*l);
                }
                self.add_clause_inner(&cls, kind);
                clauses.swap_remove(i);
                continue;
            }
            i += 1;
        }
        clauses
    }

    pub(crate) fn clean_eq(&mut self) {
        let lemmas = take(&mut self.cdb.lemmas);
        let lemmas = self.clean_eq_inner(lemmas, ClauseKind::Lemma);
        self.cdb.lemmas.extend(lemmas);
        let learnt = take(&mut self.cdb.learnt);
        let learnt = self.clean_eq_inner(learnt, ClauseKind::Learnt);
        self.cdb.learnt.extend(learnt);
        let trans = take(&mut self.cdb.trans);
        let trans = self.clean_eq_inner(trans, ClauseKind::Trans);
        self.cdb.trans.extend(trans);
    }
}
