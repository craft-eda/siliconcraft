//! Generalized cofactors: `cuddGenCof.c` (`Cudd_bddRestrict`, `Cudd_bddConstrain`) and
//! `cuddCof.c` (`Cudd_Cofactor`), with the support functions of `cuddUtil.c` that restrict uses.
//!
//! Port of CUDD 3.0.0. Copyright (c) 1995-2004, Regents of the University of Colorado. BSD-3-Clause,
//! see `LICENSE-CUDD`.

use crate::cache::{OP_COFACTOR, OP_CONSTRAIN, OP_RESTRICT};
use crate::{Bdd, Error, Manager};

impl Manager {
    /// `Cudd_bddConstrain`: the generalized cofactor of `f` with respect to `c` (Coudert and
    /// Madre).
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` or `Error::MemoryOut` when the result cannot be built.
    pub fn constrain(&mut self, f: Bdd, c: Bdd) -> Result<Bdd, Error> {
        let r = self.constrain_recur(f, c);
        self.result(r)
    }

    /// `Cudd_bddRestrict`: BDD restrict according to Coudert and Madre's algorithm. If the
    /// result is larger than `f`, `f` is returned.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` or `Error::MemoryOut` when the result cannot be built.
    pub fn restrict(&mut self, f: Bdd, c: Bdd) -> Result<Bdd, Error> {
        let one = self.one;
        // Check terminal cases here to avoid computing supports in trivial cases. This also
        // allows us not to check later for the case c == 0, in which there is no common support.
        if c == one.inv() {
            return Ok(one.inv());
        }
        if self.is_const(f) {
            return Ok(f);
        }
        if f == c {
            return Ok(one);
        }
        if f == c.inv() {
            return Ok(one.inv());
        }
        // Check if supports intersect.
        let r = self.classify_support(f, c);
        let (common_support, supp_f, supp_c) = self.result_triple(r)?;
        self.cudd_ref(common_support);
        self.cudd_ref(supp_f);
        self.cudd_ref(supp_c);
        self.iter_deref_bdd(supp_f);
        if common_support == one {
            self.iter_deref_bdd(common_support);
            self.iter_deref_bdd(supp_c);
            return Ok(f);
        }
        self.iter_deref_bdd(common_support);
        // Abstract from c the variables that do not appear in f.
        let Ok(cplus) = self.exist_abstract(c, supp_c) else {
            self.iter_deref_bdd(supp_c);
            return Err(self.error_code.unwrap_or(Error::MemoryOut));
        };
        self.cudd_ref(cplus);
        self.iter_deref_bdd(supp_c);
        let Some(res) = self.restrict_recur(f, cplus) else {
            self.iter_deref_bdd(cplus);
            return Err(self.error_code.unwrap_or(Error::MemoryOut));
        };
        self.cudd_ref(res);
        self.iter_deref_bdd(cplus);
        // Make restrict safe by returning the smaller of the input and the result.
        let size_f = self.dag_size(f);
        let size_res = self.dag_size(res);
        if size_f <= size_res {
            self.iter_deref_bdd(res);
            Ok(f)
        } else {
            self.cudd_deref(res);
            Ok(res)
        }
    }

    fn result_triple(&self, r: Option<(Bdd, Bdd, Bdd)>) -> Result<(Bdd, Bdd, Bdd), Error> {
        r.ok_or(self.error_code.unwrap_or(Error::MemoryOut))
    }

    /// `Cudd_ClassifySupport`: classifies the variables in the support of `f` and `g` into
    /// those in both (the first cube), only in `f` and only in `g`. The cubes are returned
    /// unreferenced.
    pub(crate) fn classify_support(&mut self, f: Bdd, g: Bdd) -> Option<(Bdd, Bdd, Bdd)> {
        let support_f = self.support_indices(f);
        let support_g = self.support_indices(g);
        // Classify variables and create cubes. This part of the procedure relies on the
        // sorting of the indices in the two support arrays.
        let one = self.one;
        let mut cubes = [one, one, one]; // common, onlyF, onlyG
        for c in cubes {
            self.cudd_ref(c);
        }
        let mut fi = support_f.len() as i64 - 1;
        let mut gi = support_g.len() as i64 - 1;
        while fi >= 0 || gi >= 0 {
            let index_f: i64 = if fi >= 0 {
                i64::from(support_f[fi as usize])
            } else {
                -1
            };
            let index_g: i64 = if gi >= 0 {
                i64::from(support_g[gi as usize])
            } else {
                -1
            };
            let index = index_f.max(index_g);
            let var = self.vars[index as usize];
            let which = if index_f == index_g {
                fi -= 1;
                gi -= 1;
                0
            } else if index == index_f {
                fi -= 1;
                1
            } else {
                // index == indexG
                gi -= 1;
                2
            };
            let Some(tmp) = self.and_recur(cubes[which], var) else {
                for c in cubes {
                    self.deref(c);
                }
                return None;
            };
            self.cudd_ref(tmp);
            self.deref(cubes[which]);
            cubes[which] = tmp;
        }
        for c in cubes {
            self.cudd_deref(c);
        }
        Some((cubes[0], cubes[1], cubes[2]))
    }

    /// `cuddBddConstrainRecur`: the recursive step of `Cudd_bddConstrain`.
    pub(crate) fn constrain_recur(&mut self, f: Bdd, c: Bdd) -> Option<Bdd> {
        let mut f = f;
        let one = self.one;
        let zero = one.inv();
        let mut comple = false;
        // Trivial cases.
        if c == one {
            return Some(f);
        }
        if c == zero {
            return Some(zero);
        }
        if self.is_const(f) {
            return Some(f);
        }
        if f == c {
            return Some(one);
        }
        if f == c.inv() {
            return Some(zero);
        }
        // Make canonical to increase the utilization of the cache.
        if f.is_complement() {
            f = f.inv();
            comple = true;
        }
        // Now f is a regular pointer to a non-constant node; c is also non-constant, but may
        // be complemented. Check the cache.
        if let Some(r) = self.cache_lookup2(OP_CONSTRAIN, f, c) {
            return Some(r.not_cond(comple));
        }
        // Recursive step.
        let topf = self.level(self.idx(f));
        let creg = c.regular();
        let topc = self.level(self.idx(creg));
        let (index, fv, fnv) = if topf <= topc {
            (self.idx(f), self.t(f), self.e(f))
        } else {
            (self.idx(creg), f, f)
        };
        let (cv, cnv) = if topc <= topf {
            let (cv, cnv) = (self.t(creg), self.e(creg));
            if c.is_complement() {
                (cv.inv(), cnv.inv())
            } else {
                (cv, cnv)
            }
        } else {
            (c, c)
        };
        let t;
        if !self.is_const(cv) {
            t = self.constrain_recur(fv, cv)?;
        } else if cv == one {
            t = fv;
        } else {
            // Cv == zero: return Fnv @ Cnv
            let r = if cnv == one {
                fnv
            } else {
                self.constrain_recur(fnv, cnv)?
            };
            return Some(r.not_cond(comple));
        }
        self.cudd_ref(t);
        let e;
        if !self.is_const(cnv) {
            let Some(e1) = self.constrain_recur(fnv, cnv) else {
                self.iter_deref_bdd(t);
                return None;
            };
            e = e1;
        } else if cnv == one {
            e = fnv;
        } else {
            // Cnv == zero: return Fv @ Cv previously computed
            self.cudd_deref(t);
            return Some(t.not_cond(comple));
        }
        self.cudd_ref(e);
        let r = self.build_cof_node(index, t, e)?;
        self.cudd_deref(t);
        self.cudd_deref(e);
        self.cache_insert2(OP_CONSTRAIN, f, c, r);
        Some(r.not_cond(comple))
    }

    /// The node construction at the end of `cuddBddConstrainRecur` and `cuddBddRestrictRecur`:
    /// makes `t` regular, builds the node (or takes `t` when `t == e`) and complements it back.
    /// On failure `t` and `e` are dereferenced, as in C.
    fn build_cof_node(&mut self, index: u32, t: Bdd, e: Bdd) -> Option<Bdd> {
        let (mut t, mut e) = (t, e);
        let negate = t.is_complement();
        if negate {
            t = t.inv();
            e = e.inv();
        }
        let r = if t == e {
            Some(t)
        } else {
            self.unique_inter(index, t, e)
        };
        let Some(r) = r else {
            self.iter_deref_bdd(e);
            self.iter_deref_bdd(t);
            return None;
        };
        Some(if negate { r.inv() } else { r })
    }

    /// `cuddBddRestrictRecur`: the recursive step of `Cudd_bddRestrict`.
    pub(crate) fn restrict_recur(&mut self, f: Bdd, c: Bdd) -> Option<Bdd> {
        let mut f = f;
        let one = self.one;
        let zero = one.inv();
        let mut comple = false;
        // Trivial cases.
        if c == one {
            return Some(f);
        }
        if c == zero {
            return Some(zero);
        }
        if self.is_const(f) {
            return Some(f);
        }
        if f == c {
            return Some(one);
        }
        if f == c.inv() {
            return Some(zero);
        }
        // Make canonical to increase the utilization of the cache.
        if f.is_complement() {
            f = f.inv();
            comple = true;
        }
        // Now f is a regular pointer to a non-constant node; c is also non-constant, but may
        // be complemented. Check the cache.
        if let Some(r) = self.cache_lookup2(OP_RESTRICT, f, c) {
            return Some(r.not_cond(comple));
        }
        let topf = self.level(self.idx(f));
        let creg = c.regular();
        let topc = self.level(self.idx(creg));
        if topc < topf {
            // abstract top variable from c
            // Find complements of cofactors of c.
            let (s1, s2) = if c.is_complement() {
                (self.t(creg), self.e(creg))
            } else {
                (self.t(c).inv(), self.e(c).inv())
            };
            // Take the OR by applying DeMorgan.
            let d = self.and_recur(s1, s2)?;
            let d = d.inv();
            self.cudd_ref(d);
            let Some(r) = self.restrict_recur(f, d) else {
                self.iter_deref_bdd(d);
                return None;
            };
            self.cudd_ref(r);
            self.iter_deref_bdd(d);
            self.cache_insert2(OP_RESTRICT, f, c, r);
            self.cudd_deref(r);
            return Some(r.not_cond(comple));
        }
        // Recursive step. Here topf <= topc.
        let index = self.idx(f);
        let (fv, fnv) = (self.t(f), self.e(f));
        let (cv, cnv) = if topc == topf {
            let (cv, cnv) = (self.t(creg), self.e(creg));
            if c.is_complement() {
                (cv.inv(), cnv.inv())
            } else {
                (cv, cnv)
            }
        } else {
            (c, c)
        };
        let t;
        if !self.is_const(cv) {
            t = self.restrict_recur(fv, cv)?;
        } else if cv == one {
            t = fv;
        } else {
            // Cv == zero: return(Fnv @ Cnv)
            let r = if cnv == one {
                fnv
            } else {
                self.restrict_recur(fnv, cnv)?
            };
            return Some(r.not_cond(comple));
        }
        self.cudd_ref(t);
        let e;
        if !self.is_const(cnv) {
            let Some(e1) = self.restrict_recur(fnv, cnv) else {
                self.iter_deref_bdd(t);
                return None;
            };
            e = e1;
        } else if cnv == one {
            e = fnv;
        } else {
            // Cnv == zero: return (Fv @ Cv) previously computed
            self.cudd_deref(t);
            return Some(t.not_cond(comple));
        }
        self.cudd_ref(e);
        let r = self.build_cof_node(index, t, e)?;
        self.cudd_deref(t);
        self.cudd_deref(e);
        self.cache_insert2(OP_RESTRICT, f, c, r);
        Some(r.not_cond(comple))
    }

    /// `Cudd_Cofactor`: the cofactor of `f` with respect to the cube `g`.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` or `Error::MemoryOut` when the result cannot be built.
    ///
    /// # Panics
    ///
    /// Panics when `g` is not a cube or is the constant 0 (`CUDD_INVALID_ARG` in C).
    pub fn cofactor(&mut self, f: Bdd, g: Bdd) -> Result<Bdd, Error> {
        let zero = self.one.inv();
        assert!(
            !(g == zero || g == self.zero),
            "cofactor: invalid restriction 1"
        );
        self.invalid_arg = false;
        let r = self.cofactor_recur(f, g);
        assert!(!self.invalid_arg, "cofactor: invalid restriction 2");
        self.result(r)
    }

    /// `cuddCofactorRecur`: the recursive step of `Cudd_Cofactor`.
    pub(crate) fn cofactor_recur(&mut self, f: Bdd, g: Bdd) -> Option<Bdd> {
        let ff = f.regular();
        if self.is_const(ff) {
            return Some(f);
        }
        let one = self.one;
        // The invariant g != 0 is true on entry to this procedure and is recursively
        // maintained by it. Therefore it suffices to test g against one to make sure it is not
        // constant.
        if g == one {
            return Some(f);
        }
        // From now on, f and g are known not to be constants.
        let comple = f != ff;
        if let Some(r) = self.cache_lookup2(OP_COFACTOR, ff, g) {
            return Some(r.not_cond(comple));
        }
        let topf = self.level(self.idx(ff));
        let gg = g.regular();
        let topg = self.level(self.idx(gg));
        // We take the cofactors of F because we are going to rely on the fact that the
        // cofactors of the complement are the complements of the cofactors to better utilize
        // the cache. Variable comple remembers whether we have to complement the result or not.
        let (f1, f0) = if topf <= topg {
            (self.t(ff), self.e(ff))
        } else {
            (ff, ff)
        };
        let (g1, g0) = if topg <= topf {
            let (g1, g0) = (self.t(gg), self.e(gg));
            if g != gg {
                (g1.inv(), g0.inv())
            } else {
                (g1, g0)
            }
        } else {
            (g, g)
        };
        let zero = one.inv();
        let r;
        if topf >= topg {
            if g0 == zero || g0 == self.zero {
                r = self.cofactor_recur(f1, g1);
            } else if g1 == zero || g1 == self.zero {
                r = self.cofactor_recur(f0, g0);
            } else {
                self.invalid_arg = true;
                return None;
            }
            r?;
        } else {
            // topf < topg
            let t = self.cofactor_recur(f1, g)?;
            self.cudd_ref(t);
            let Some(e) = self.cofactor_recur(f0, g) else {
                self.deref(t);
                return None;
            };
            self.cudd_ref(e);
            let index = self.idx(ff);
            let rr = if t == e {
                Some(t)
            } else if t.is_complement() {
                self.unique_inter(index, t.inv(), e.inv()).map(Bdd::inv)
            } else {
                self.unique_inter(index, t, e)
            };
            let Some(rr) = rr else {
                self.deref(e);
                self.deref(t);
                return None;
            };
            self.cudd_deref(t);
            self.cudd_deref(e);
            r = Some(rr);
        }
        let r = r?;
        self.cache_insert2(OP_COFACTOR, ff, g, r);
        Some(r.not_cond(comple))
    }
}
