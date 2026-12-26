//! If-then-else and the Boolean connectives: `cuddBddIte.c`.
//!
//! Port of CUDD 3.0.0. Copyright (c) 1995-2004, Regents of the University of Colorado. BSD-3-Clause,
//! see `LICENSE-CUDD`.
//!
//! Not ported from the file: `Cudd_bddIteConstant`, `Cudd_bddIntersect`, `Cudd_bddNand` and
//! `Cudd_bddNor` (outside the contract). The check for a timeout or a termination request
//! (`checkWhetherToGiveUp`) never fires without a time limit and a callback and is left out, as
//! is the `reordered` loop of the exported functions, because automatic reordering is not ported.

use crate::cache::{DD_BDD_ITE_TAG, OP_AND, OP_LEQ, OP_XOR};
use crate::{Bdd, Error, Manager};

impl Manager {
    /// Runs `body` with `maxLive` set to the current number of live nodes plus `limit`, the
    /// prologue and epilogue of the `...Limit` functions of CUDD.
    pub(crate) fn with_limit(
        &mut self,
        limit: u32,
        body: impl FnOnce(&mut Manager) -> Option<Bdd>,
    ) -> Option<Bdd> {
        let save_limit = self.max_live;
        // Departure: saturating, so that `u32::MAX` means no limit.
        self.max_live = self.keys.wrapping_sub(self.dead).saturating_add(limit);
        let res = body(self);
        self.max_live = save_limit;
        res
    }

    /// `Cudd_bddIte`: ITE(f,g,h).
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` or `Error::MemoryOut` when the result cannot be built.
    pub fn ite(&mut self, f: Bdd, g: Bdd, h: Bdd) -> Result<Bdd, Error> {
        let r = self.ite_recur(f, g, h);
        self.result(r)
    }

    /// `Cudd_bddIteLimit`: ITE(f,g,h) unless more than `limit` new nodes are required.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` when the limit is exceeded.
    pub fn ite_limit(&mut self, f: Bdd, g: Bdd, h: Bdd, limit: u32) -> Result<Bdd, Error> {
        let r = self.with_limit(limit, |m| m.ite_recur(f, g, h));
        self.result(r)
    }

    /// `Cudd_bddAnd`.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` or `Error::MemoryOut` when the result cannot be built.
    pub fn and(&mut self, f: Bdd, g: Bdd) -> Result<Bdd, Error> {
        let r = self.and_recur(f, g);
        self.result(r)
    }

    /// `Cudd_bddAndLimit`.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` when the limit is exceeded.
    pub fn and_limit(&mut self, f: Bdd, g: Bdd, limit: u32) -> Result<Bdd, Error> {
        let r = self.with_limit(limit, |m| m.and_recur(f, g));
        self.result(r)
    }

    /// `Cudd_bddOr`: `cuddBddAndRecur(Not(f), Not(g))`, complemented.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` or `Error::MemoryOut` when the result cannot be built.
    pub fn or(&mut self, f: Bdd, g: Bdd) -> Result<Bdd, Error> {
        let r = self.and_recur(f.inv(), g.inv()).map(Bdd::inv);
        self.result(r)
    }

    /// `Cudd_bddOrLimit`.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` when the limit is exceeded.
    pub fn or_limit(&mut self, f: Bdd, g: Bdd, limit: u32) -> Result<Bdd, Error> {
        let r = self
            .with_limit(limit, |m| m.and_recur(f.inv(), g.inv()))
            .map(Bdd::inv);
        self.result(r)
    }

    /// `Cudd_bddXor`.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` or `Error::MemoryOut` when the result cannot be built.
    pub fn xor(&mut self, f: Bdd, g: Bdd) -> Result<Bdd, Error> {
        let r = self.xor_recur(f, g);
        self.result(r)
    }

    /// `Cudd_bddXnor`: `cuddBddXorRecur(f, Not(g))`.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` or `Error::MemoryOut` when the result cannot be built.
    pub fn xnor(&mut self, f: Bdd, g: Bdd) -> Result<Bdd, Error> {
        let r = self.xor_recur(f, g.inv());
        self.result(r)
    }

    /// `Cudd_bddXnorLimit`.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` when the limit is exceeded.
    pub fn xnor_limit(&mut self, f: Bdd, g: Bdd, limit: u32) -> Result<Bdd, Error> {
        let r = self.with_limit(limit, |m| m.xor_recur(f, g.inv()));
        self.result(r)
    }

    /// `Cudd_bddLeq`: true when `f` is less than or equal to `g`. No new nodes are created.
    pub fn leq(&mut self, f: Bdd, g: Bdd) -> bool {
        let (mut f, mut g) = (f, g);
        // Terminal cases and normalization.
        if f == g {
            return true;
        }
        if g.is_complement() {
            // Special case: if f is regular and g is complemented, f(1,...,1) = 1 > 0 = g(1,...,1).
            if !f.is_complement() {
                return false;
            }
            // Both are complemented: Swap and complement because f <= g <=> g' <= f' and we
            // want the second argument to be regular.
            let tmp = g;
            g = f.inv();
            f = tmp.inv();
        } else if f.is_complement() && g.0 < f.0 {
            let tmp = g;
            g = f.inv();
            f = tmp.inv();
        }
        // Now g is regular.
        let one = self.one;
        if g == one {
            return true; // no need to test against zero
        }
        if f == one {
            return false; // since at this point g != one
        }
        if f.inv() == g {
            return false; // because neither is constant
        }
        let zero = one.inv();
        if f == zero {
            return true;
        }
        // Here neither f nor g is constant. Check cache.
        let ff = f.regular();
        let use_cache = self.rf(ff) != 1 || self.rf(g) != 1;
        if use_cache {
            if let Some(tmp) = self.cache_lookup2(OP_LEQ, f, g) {
                return tmp == one;
            }
        }
        // Compute cofactors.
        let topf = self.level(self.idx(ff));
        let topg = self.level(self.idx(g));
        let (fv, fvn) = if topf <= topg {
            let (fv, fvn) = (self.t(ff), self.e(ff));
            if f != ff {
                (fv.inv(), fvn.inv())
            } else {
                (fv, fvn)
            }
        } else {
            (f, f)
        };
        let (gv, gvn) = if topg <= topf {
            (self.t(g), self.e(g))
        } else {
            (g, g)
        };
        // Recursive calls. Since we want to maximize the probability of the special case
        // f(1,...,1) > g(1,...,1), we consider the negative cofactors first. Indeed, the
        // complementation parity of the positive cofactors is the same as the one of the
        // parent functions.
        let res = self.leq(fvn, gvn) && self.leq(fv, gv);
        // Store result in cache and return.
        if self.rf(ff) != 1 || self.rf(g) != 1 {
            self.cache_insert2(OP_LEQ, f, g, if res { one } else { zero });
        }
        res
    }

    /// `cuddBddIteRecur`: the recursive step of `Cudd_bddIte`.
    pub(crate) fn ite_recur(&mut self, f: Bdd, g: Bdd, h: Bdd) -> Option<Bdd> {
        let (mut f, mut g, mut h) = (f, g, h);
        let one = self.one;
        let zero = one.inv();
        // Terminal cases. One variable cases.
        if f == one {
            return Some(g); // ITE(1,G,H) = G
        }
        if f == zero {
            return Some(h); // ITE(0,G,H) = H
        }
        // From now on, f is known not to be a constant.
        if g == one || f == g {
            // ITE(F,F,H) = ITE(F,1,H) = F + H
            if h == zero {
                return Some(f); // ITE(F,1,0) = F
            }
            return self.and_recur(f.inv(), h.inv()).map(Bdd::inv);
        } else if g == zero || f == g.inv() {
            // ITE(F,!F,H) = ITE(F,0,H) = !F * H
            if h == one {
                return Some(f.inv()); // ITE(F,0,1) = !F
            }
            return self.and_recur(f.inv(), h);
        }
        if h == zero || f == h {
            // ITE(F,G,F) = ITE(F,G,0) = F * G
            return self.and_recur(f, g);
        } else if h == one || f == h.inv() {
            // ITE(F,G,!F) = ITE(F,G,1) = !F + G
            return self.and_recur(f, g.inv()).map(Bdd::inv);
        }
        // Check remaining one variable case.
        if g == h {
            return Some(g); // ITE(F,G,G) = G
        } else if g == h.inv() {
            return self.xor_recur(f, h); // ITE(F,G,!G) = F <-> G
        }
        // From here, there are no constants.
        let (comple, topf, topg, toph) = self.var_to_canonical_simple(&mut f, &mut g, &mut h);
        // f & g are now regular pointers
        let mut v = topg.min(toph);
        // A shortcut: ITE(F,G,H) = (v,G,H) if F = (v,1,0), v < top(G,H).
        if topf < v && self.t(f) == one && self.e(f) == zero {
            let r = self.unique_inter(self.idx(f), g, h);
            return r.map(|r| r.not_cond(comple));
        }
        // Check cache.
        if let Some(r) = self.cache_lookup(DD_BDD_ITE_TAG, f, g, h) {
            return Some(r.not_cond(comple));
        }
        // Compute cofactors.
        let mut index = self.idx(f);
        let (fv, fnv) = if topf <= v {
            v = topf.min(v); // v = top_var(F,G,H)
            (self.t(f), self.e(f))
        } else {
            (f, f)
        };
        let (gv, gnv) = if topg == v {
            index = self.idx(g);
            (self.t(g), self.e(g))
        } else {
            (g, g)
        };
        let (hv, hnv) = if toph == v {
            let hr = h.regular();
            index = self.idx(hr);
            let (hv, hnv) = (self.t(hr), self.e(hr));
            if h.is_complement() {
                (hv.inv(), hnv.inv())
            } else {
                (hv, hnv)
            }
        } else {
            (h, h)
        };
        // Recursive step.
        let t = self.ite_recur(fv, gv, hv)?;
        self.cudd_ref(t);
        let Some(e) = self.ite_recur(fnv, gnv, hnv) else {
            self.iter_deref_bdd(t);
            return None;
        };
        self.cudd_ref(e);
        let r = if t == e {
            Some(t)
        } else {
            self.unique_inter(index, t, e)
        };
        let Some(r) = r else {
            self.iter_deref_bdd(t);
            self.iter_deref_bdd(e);
            return None;
        };
        self.cudd_deref(t);
        self.cudd_deref(e);
        self.cache_insert(DD_BDD_ITE_TAG, f, g, h, r);
        Some(r.not_cond(comple))
    }

    /// `bddVarToCanonicalSimple`: makes the first two arguments regular. Returns whether the
    /// result must be complemented and the levels of the three arguments.
    fn var_to_canonical_simple(
        &self,
        fp: &mut Bdd,
        gp: &mut Bdd,
        hp: &mut Bdd,
    ) -> (bool, i32, i32, i32) {
        let (mut f, mut g, mut h) = (*fp, *gp, *hp);
        let mut change = false;
        // adjust pointers so that the first 2 arguments to ITE are regular
        if f.is_complement() {
            // ITE(!F,G,H) = ITE(F,H,G)
            f = f.inv();
            std::mem::swap(&mut g, &mut h);
            change = true;
        }
        let mut comple = false;
        if g.is_complement() {
            // ITE(F,!G,H) = !ITE(F,G,!H)
            g = g.inv();
            h = h.inv();
            change = true;
            comple = true;
        }
        if change {
            *fp = f;
            *gp = g;
            *hp = h;
        }
        // Here we can skip the use of cuddI, because the operands are known to be non-constant.
        let topf = self.level(self.idx(f));
        let topg = self.level(self.idx(g));
        let toph = self.level(self.idx(h.regular()));
        (comple, topf, topg, toph)
    }

    /// `cuddBddAndRecur`: the recursive step of `Cudd_bddAnd`.
    pub(crate) fn and_recur(&mut self, f: Bdd, g: Bdd) -> Option<Bdd> {
        let (mut f, mut g) = (f, g);
        let one = self.one;
        // Terminal cases.
        let mut ff = f.regular();
        let mut gg = g.regular();
        if ff == gg {
            return Some(if f == g { f } else { one.inv() });
        }
        if ff == one {
            return Some(if f == one { g } else { f });
        }
        if gg == one {
            return Some(if g == one { f } else { g });
        }
        // At this point f and g are not constant.
        if f.0 > g.0 {
            // Try to increase cache efficiency.
            std::mem::swap(&mut f, &mut g);
            ff = f.regular();
            gg = g.regular();
        }
        // Check cache.
        let use_cache = self.rf(ff) != 1 || self.rf(gg) != 1;
        if use_cache {
            if let Some(r) = self.cache_lookup2(OP_AND, f, g) {
                return Some(r);
            }
        }
        // Here we can skip the use of cuddI, because the operands are known to be non-constant.
        let topf = self.level(self.idx(ff));
        let topg = self.level(self.idx(gg));
        // Compute cofactors.
        let (index, fv, fnv) = if topf <= topg {
            let (fv, fnv) = (self.t(ff), self.e(ff));
            if f.is_complement() {
                (self.idx(ff), fv.inv(), fnv.inv())
            } else {
                (self.idx(ff), fv, fnv)
            }
        } else {
            (self.idx(gg), f, f)
        };
        let (gv, gnv) = if topg <= topf {
            let (gv, gnv) = (self.t(gg), self.e(gg));
            if g.is_complement() {
                (gv.inv(), gnv.inv())
            } else {
                (gv, gnv)
            }
        } else {
            (g, g)
        };
        let t = self.and_recur(fv, gv)?;
        self.cudd_ref(t);
        let Some(e) = self.and_recur(fnv, gnv) else {
            self.iter_deref_bdd(t);
            return None;
        };
        self.cudd_ref(e);
        let r = if t == e {
            t
        } else if t.is_complement() {
            let Some(r) = self.unique_inter(index, t.inv(), e.inv()) else {
                self.iter_deref_bdd(t);
                self.iter_deref_bdd(e);
                return None;
            };
            r.inv()
        } else {
            let Some(r) = self.unique_inter(index, t, e) else {
                self.iter_deref_bdd(t);
                self.iter_deref_bdd(e);
                return None;
            };
            r
        };
        self.cudd_deref(e);
        self.cudd_deref(t);
        if self.rf(ff) != 1 || self.rf(gg) != 1 {
            self.cache_insert2(OP_AND, f, g, r);
        }
        Some(r)
    }

    /// `cuddBddXorRecur`: the recursive step of `Cudd_bddXor`.
    pub(crate) fn xor_recur(&mut self, f: Bdd, g: Bdd) -> Option<Bdd> {
        let (mut f, mut g) = (f, g);
        let one = self.one;
        let zero = one.inv();
        // Terminal cases.
        if f == g {
            return Some(zero);
        }
        if f == g.inv() {
            return Some(one);
        }
        if f.0 > g.0 {
            // Try to increase cache efficiency and simplify tests.
            std::mem::swap(&mut f, &mut g);
        }
        if g == zero {
            return Some(f);
        }
        if g == one {
            return Some(f.inv());
        }
        if f.is_complement() {
            f = f.inv();
            g = g.inv();
        }
        // Now the first argument is regular.
        if f == one {
            return Some(g.inv());
        }
        // At this point f and g are not constant. Check cache.
        if let Some(r) = self.cache_lookup2(OP_XOR, f, g) {
            return Some(r);
        }
        // Here we can skip the use of cuddI, because the operands are known to be non-constant.
        let topf = self.level(self.idx(f));
        let gg = g.regular();
        let topg = self.level(self.idx(gg));
        // Compute cofactors.
        let (index, fv, fnv) = if topf <= topg {
            (self.idx(f), self.t(f), self.e(f))
        } else {
            (self.idx(gg), f, f)
        };
        let (gv, gnv) = if topg <= topf {
            let (gv, gnv) = (self.t(gg), self.e(gg));
            if g.is_complement() {
                (gv.inv(), gnv.inv())
            } else {
                (gv, gnv)
            }
        } else {
            (g, g)
        };
        let t = self.xor_recur(fv, gv)?;
        self.cudd_ref(t);
        let Some(e) = self.xor_recur(fnv, gnv) else {
            self.iter_deref_bdd(t);
            return None;
        };
        self.cudd_ref(e);
        let r = if t == e {
            t
        } else if t.is_complement() {
            let Some(r) = self.unique_inter(index, t.inv(), e.inv()) else {
                self.iter_deref_bdd(t);
                self.iter_deref_bdd(e);
                return None;
            };
            r.inv()
        } else {
            let Some(r) = self.unique_inter(index, t, e) else {
                self.iter_deref_bdd(t);
                self.iter_deref_bdd(e);
                return None;
            };
            r
        };
        self.cudd_deref(e);
        self.cudd_deref(t);
        self.cache_insert2(OP_XOR, f, g, r);
        Some(r)
    }
}
