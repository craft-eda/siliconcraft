//! Quantification: `cuddBddAbs.c`.
//!
//! Port of CUDD 3.0.0. Copyright (c) 1995-2004, Regents of the University of Colorado. BSD-3-Clause,
//! see `LICENSE-CUDD`.
//!
//! Not ported from the file: `Cudd_bddXorExistAbstract`, `Cudd_bddBooleanDiff` and
//! `Cudd_bddVarIsDependent` (outside the contract).

use crate::cache::OP_EXIST_ABSTRACT;
use crate::{Bdd, Error, Manager};

impl Manager {
    /// `Cudd_bddExistAbstract`: existentially abstracts all the variables in `cube` from `f`.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` or `Error::MemoryOut` when the result cannot be built.
    ///
    /// # Panics
    ///
    /// Panics when `cube` is not a product of positive literals (`CUDD_INVALID_ARG` in C).
    pub fn exist_abstract(&mut self, f: Bdd, cube: Bdd) -> Result<Bdd, Error> {
        assert!(
            self.check_positive_cube(cube),
            "exist_abstract: can only abstract positive cubes"
        );
        let r = self.exist_abstract_recur(f, cube);
        self.result(r)
    }

    /// `Cudd_bddExistAbstractLimit`.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` when the limit is exceeded.
    ///
    /// # Panics
    ///
    /// Panics when `cube` is not a product of positive literals.
    pub fn exist_abstract_limit(&mut self, f: Bdd, cube: Bdd, limit: u32) -> Result<Bdd, Error> {
        assert!(
            self.check_positive_cube(cube),
            "exist_abstract_limit: can only abstract positive cubes"
        );
        let r = self.with_limit(limit, |m| m.exist_abstract_recur(f, cube));
        self.result(r)
    }

    /// `Cudd_bddUnivAbstract`: universally abstracts all the variables in `cube` from `f`.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` or `Error::MemoryOut` when the result cannot be built.
    ///
    /// # Panics
    ///
    /// Panics when `cube` is not a product of positive literals.
    pub fn univ_abstract(&mut self, f: Bdd, cube: Bdd) -> Result<Bdd, Error> {
        assert!(
            self.check_positive_cube(cube),
            "univ_abstract: can only abstract positive cubes"
        );
        let r = self.exist_abstract_recur(f.inv(), cube).map(Bdd::inv);
        self.result(r)
    }

    /// `cuddBddExistAbstractRecur`: the recursive step of `Cudd_bddExistAbstract`. `cube` is
    /// guaranteed to be a positive cube here.
    pub(crate) fn exist_abstract_recur(&mut self, f: Bdd, cube: Bdd) -> Option<Bdd> {
        let mut cube = cube;
        let one = self.one;
        let ff = f.regular();
        // Cube is guaranteed to be a cube at this point.
        if cube == one || ff == one {
            return Some(f);
        }
        // From now on, f and cube are non-constant. Abstract a variable that does not appear in f.
        while self.level(self.idx(ff)) > self.level(self.idx(cube)) {
            cube = self.t(cube);
            if cube == one {
                return Some(f);
            }
        }
        // Check the cache.
        if self.rf(ff) != 1 {
            if let Some(res) = self.cache_lookup2(OP_EXIST_ABSTRACT, f, cube) {
                return Some(res);
            }
        }
        // Compute the cofactors of f.
        let (mut t, mut e) = (self.t(ff), self.e(ff));
        if f != ff {
            t = t.inv();
            e = e.inv();
        }
        // If the two indices are the same, so are their levels.
        if self.idx(ff) == self.idx(cube) {
            if t == one || e == one || t == e.inv() {
                return Some(one);
            }
            let cube_t = self.t(cube);
            let res1 = self.exist_abstract_recur(t, cube_t)?;
            if res1 == one {
                if self.rf(ff) != 1 {
                    self.cache_insert2(OP_EXIST_ABSTRACT, f, cube, one);
                }
                return Some(one);
            }
            self.cudd_ref(res1);
            let Some(res2) = self.exist_abstract_recur(e, cube_t) else {
                self.iter_deref_bdd(res1);
                return None;
            };
            self.cudd_ref(res2);
            let Some(res) = self.and_recur(res1.inv(), res2.inv()) else {
                self.iter_deref_bdd(res1);
                self.iter_deref_bdd(res2);
                return None;
            };
            let res = res.inv();
            self.cudd_ref(res);
            self.iter_deref_bdd(res1);
            self.iter_deref_bdd(res2);
            if self.rf(ff) != 1 {
                self.cache_insert2(OP_EXIST_ABSTRACT, f, cube, res);
            }
            self.cudd_deref(res);
            Some(res)
        } else {
            // if (cuddI(manager,F->index) < cuddI(manager,cube->index))
            let res1 = self.exist_abstract_recur(t, cube)?;
            self.cudd_ref(res1);
            let Some(res2) = self.exist_abstract_recur(e, cube) else {
                self.iter_deref_bdd(res1);
                return None;
            };
            self.cudd_ref(res2);
            // ITE takes care of possible complementation of res1 and of the case in which
            // res1 == res2.
            let var = self.vars[self.idx(ff) as usize];
            let Some(res) = self.ite_recur(var, res1, res2) else {
                self.iter_deref_bdd(res1);
                self.iter_deref_bdd(res2);
                return None;
            };
            self.cudd_deref(res1);
            self.cudd_deref(res2);
            if self.rf(ff) != 1 {
                self.cache_insert2(OP_EXIST_ABSTRACT, f, cube, res);
            }
            Some(res)
        }
    }

    /// `bddCheckPositiveCube`: checks whether `cube` is a BDD representing the product of
    /// positive literals.
    pub(crate) fn check_positive_cube(&self, cube: Bdd) -> bool {
        let mut cube = cube;
        loop {
            if cube.is_complement() {
                return false;
            }
            if cube == self.one {
                return true;
            }
            if self.is_const(cube) {
                return false;
            }
            if self.e(cube) == self.one.inv() {
                cube = self.t(cube);
            } else {
                return false;
            }
        }
    }
}
