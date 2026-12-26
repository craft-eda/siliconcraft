//! Composition: `cuddCompose.c` (`Cudd_bddCompose`).
//!
//! Port of CUDD 3.0.0. Copyright (c) 1995-2004, Regents of the University of Colorado. BSD-3-Clause,
//! see `LICENSE-CUDD`.

use crate::cache::DD_BDD_COMPOSE_RECUR_TAG;
use crate::{Bdd, Error, Manager};

impl Manager {
    /// `Cudd_bddCompose`: substitutes `g` for the variable with index `v` in `f`.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` or `Error::MemoryOut` when the result cannot be built.
    ///
    /// # Panics
    ///
    /// Panics when `v` is not the index of an existing variable (C returns `NULL`).
    pub fn compose(&mut self, f: Bdd, g: Bdd, v: u32) -> Result<Bdd, Error> {
        assert!(
            (v as usize) < self.size,
            "compose: variable index out of range"
        );
        let proj = self.vars[v as usize];
        let r = self.compose_recur(f, g, proj);
        self.result(r)
    }

    /// `cuddBddComposeRecur`: the recursive step of `Cudd_bddCompose`. Exploits the fact that
    /// the composition of f' with g produces the complement of the composition of f with g.
    pub(crate) fn compose_recur(&mut self, f: Bdd, g: Bdd, proj: Bdd) -> Option<Bdd> {
        let v = self.level(self.idx(proj));
        let ff = f.regular();
        let topf = self.cudd_i(self.idx(ff));
        // Terminal case. Subsumes the test for constant f.
        if topf > v {
            return Some(f);
        }
        // We solve the problem for a regular pointer, and then complement the result if the
        // pointer was originally complemented.
        let comple = f.is_complement();
        // Check cache.
        if let Some(r) = self.cache_lookup(DD_BDD_COMPOSE_RECUR_TAG, ff, g, proj) {
            return Some(r.not_cond(comple));
        }
        let r;
        if topf == v {
            // Compose.
            let (f1, f0) = (self.t(ff), self.e(ff));
            r = self.ite_recur(g, f1, f0)?;
        } else {
            // Compute cofactors of f and g. Remember the index of the top variable.
            let gg = g.regular();
            let topg = self.cudd_i(self.idx(gg));
            let (topindex, f1, f0) = if topf > topg {
                (self.idx(gg), ff, ff)
            } else {
                (self.idx(ff), self.t(ff), self.e(ff))
            };
            let (g1, g0) = if topg > topf {
                (g, g)
            } else {
                let (g1, g0) = (self.t(gg), self.e(gg));
                if g != gg {
                    (g1.inv(), g0.inv())
                } else {
                    (g1, g0)
                }
            };
            // Recursive step.
            let t = self.compose_recur(f1, g1, proj)?;
            self.cudd_ref(t);
            let Some(e) = self.compose_recur(f0, g0, proj) else {
                self.iter_deref_bdd(t);
                return None;
            };
            self.cudd_ref(e);
            let var = self.vars[topindex as usize];
            let Some(rr) = self.ite_recur(var, t, e) else {
                self.iter_deref_bdd(t);
                self.iter_deref_bdd(e);
                return None;
            };
            self.cudd_ref(rr);
            self.iter_deref_bdd(t); // t & e not necessarily part of r
            self.iter_deref_bdd(e);
            self.cudd_deref(rr);
            r = rr;
        }
        self.cache_insert(DD_BDD_COMPOSE_RECUR_TAG, ff, g, proj, r);
        Some(r.not_cond(comple))
    }
}
