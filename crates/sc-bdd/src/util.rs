//! Utilities: the BDD parts of `cuddUtil.c` (`Cudd_DagSize`, `Cudd_CountMinterm`,
//! `Cudd_SupportIndices`, `Cudd_bddComputeCube`).
//!
//! Port of CUDD 3.0.0. Copyright (c) 1995-2004, Regents of the University of Colorado. BSD-3-Clause,
//! see `LICENSE-CUDD`.
//!
//! The functions that take `&self` use manager-owned visited stamps (and a local table for
//! `count_minterm`) where CUDD marks the `next` pointers of the nodes.

use std::collections::BTreeMap;

use crate::manager::Marks;
use crate::{Bdd, Error, Manager};

/// `DBL_MIN_EXP`.
const DBL_MIN_EXP: i32 = -1021;
/// `DBL_MAX_EXP`.
const DBL_MAX_EXP: i32 = 1024;

impl Manager {
    /// `Cudd_bddComputeCube`: the cube of the variables `vars`. If `phase` is given, a `true`
    /// entry selects the positive literal; without it the cube is positive.
    ///
    /// # Errors
    ///
    /// `Error::TooManyNodes` or `Error::MemoryOut` when the cube cannot be built.
    pub fn compute_cube(&mut self, vars: &[Bdd], phase: Option<&[bool]>) -> Result<Bdd, Error> {
        let mut cube = self.one;
        self.cudd_ref(cube);
        for i in (0..vars.len()).rev() {
            let r = if phase.is_none_or(|p| p[i]) {
                self.and_recur(vars[i], cube)
            } else {
                self.and_recur(vars[i].inv(), cube)
            };
            let Some(fn_) = r else {
                self.deref(cube);
                return Err(self.error_code.unwrap_or(Error::MemoryOut));
            };
            self.cudd_ref(fn_);
            self.deref(cube);
            cube = fn_;
        }
        self.cudd_deref(cube);
        Ok(cube)
    }

    /// Starts a traversal: a fresh epoch over the stamps, grown to the arena. Clearing costs
    /// nothing; only the first use after the arena grew touches the new part.
    fn begin_marks(&self) -> (std::cell::RefMut<'_, Marks>, u32) {
        let mut m = self.marks.borrow_mut();
        if m.stamps.len() < self.nodes.len() {
            m.stamps.resize(self.nodes.len(), 0);
        }
        m.epoch = m.epoch.wrapping_add(1);
        if m.epoch == 0 {
            m.stamps.fill(0);
            m.epoch = 1;
        }
        let epoch = m.epoch;
        (m, epoch)
    }

    /// `Cudd_DagSize`: the number of nodes (constants included) of the graph rooted at `f`.
    #[must_use]
    pub fn dag_size(&self, f: Bdd) -> usize {
        let (mut marks, epoch) = self.begin_marks();
        self.dag_int(f.regular(), &mut marks.stamps, epoch)
    }

    /// `ddDagInt`.
    fn dag_int(&self, n: Bdd, seen: &mut [u32], epoch: u32) -> usize {
        if seen[n.id()] == epoch {
            return 0;
        }
        seen[n.id()] = epoch;
        if self.is_const(n) {
            return 1;
        }
        let tval = self.dag_int(self.t(n), seen, epoch);
        let eval = self.dag_int(self.e(n).regular(), seen, epoch);
        1 + tval + eval
    }

    /// `Cudd_SupportIndices`: the indices of the variables on which `f` depends, ascending.
    #[must_use]
    pub fn support_indices(&self, f: Bdd) -> Vec<u32> {
        let (mut marks, epoch) = self.begin_marks();
        let mut var_seen = vec![false; self.size];
        let mut out = Vec::new();
        self.find_support(
            f.regular(),
            &mut marks.stamps,
            epoch,
            &mut var_seen,
            &mut out,
        );
        out.sort_unstable();
        out
    }

    /// `ddFindSupport`.
    fn find_support(
        &self,
        f: Bdd,
        seen: &mut [u32],
        epoch: u32,
        var_seen: &mut [bool],
        out: &mut Vec<u32>,
    ) {
        if self.is_const(f) || seen[f.id()] == epoch {
            return;
        }
        let index = self.idx(f);
        if !var_seen[index as usize] {
            var_seen[index as usize] = true;
            out.push(index);
        }
        self.find_support(self.t(f), seen, epoch, var_seen, out);
        self.find_support(self.e(f).regular(), seen, epoch, var_seen, out);
        seen[f.id()] = epoch; // mark as visited
    }

    /// `Cudd_CountMinterm`: the number of minterms of `f` over `nvars` variables. Returns -1.0
    /// (`CUDD_OUT_OF_MEM`) when `nvars` is too large for a `f64`.
    #[must_use]
    pub fn count_minterm(&self, f: Bdd, nvars: u32) -> f64 {
        // Scale the maximum number of minterm.
        let max = 2.0_f64.powf(f64::from(nvars) + f64::from(DBL_MIN_EXP));
        if max >= f64::INFINITY {
            return -1.0;
        }
        let mut table = BTreeMap::new();
        let res = self.count_minterm_aux(f, max, &mut table);
        if res >= 2.0_f64.powf(f64::from(DBL_MAX_EXP + DBL_MIN_EXP)) {
            // Minterm count is too large to be scaled back.
            f64::INFINITY
        } else {
            // Undo the scaling.
            res * 2.0_f64.powf(-f64::from(DBL_MIN_EXP))
        }
    }

    /// `ddCountMintermAux`: |f| = (|f0| + |f1|) / 2.
    fn count_minterm_aux(&self, node: Bdd, max: f64, table: &mut BTreeMap<u32, f64>) -> f64 {
        let n = node.regular();
        if self.is_const(n) {
            return if node == self.background || node == self.one.inv() {
                0.0
            } else {
                max
            };
        }
        if self.rf(n) != 1 {
            if let Some(&min) = table.get(&node.0) {
                return min;
            }
        }
        let (mut nt, mut ne) = (self.t(n), self.e(n));
        if node.is_complement() {
            nt = nt.inv();
            ne = ne.inv();
        }
        let min_t = self.count_minterm_aux(nt, max, table) * 0.5;
        let min_e = self.count_minterm_aux(ne, max, table) * 0.5;
        let min = min_t + min_e;
        if self.rf(n) != 1 {
            table.insert(node.0, min);
        }
        min
    }
}
