//! The interaction matrix: `cuddInteract.c`.
//!
//! Port of CUDD 3.0.0. Copyright (c) 1995-2004, Regents of the University of Colorado. BSD-3-Clause,
//! see `LICENSE-CUDD`.
//!
//! The matrix is a bit vector of the upper triangle. Two variables interact when some node
//! of the diagrams depends on both. CUDD marks the visited nodes in the low bits of the
//! `then` and `next` pointers; here two flag vectors do it.

use crate::{Bdd, Manager};

/// `BPL`: bits per word.
const BPL: u64 = 64;
/// `LOGBPL`.
const LOGBPL: u32 = 6;

impl Manager {
    /// The bit position of the pair `x < y` (the `posn` of `cuddSetInteract`).
    fn interact_posn(&self, x: i64, y: i64) -> u64 {
        let n = self.size as i64;
        ((((n << 1) - x - 3) * x) >> 1) as u64 + y as u64 - 1
    }

    /// `cuddSetInteract`: sets the entry of the pair `x < y`.
    pub(crate) fn set_interact(&mut self, x: i32, y: i32) {
        let posn = self.interact_posn(i64::from(x), i64::from(y));
        self.interact[(posn >> LOGBPL) as usize] |= 1u64 << (posn & (BPL - 1));
    }

    /// `cuddTestInteract`: tests the entry of the pair `x`, `y`.
    pub(crate) fn test_interact(&self, x: i32, y: i32) -> bool {
        let (x, y) = if x > y { (y, x) } else { (x, y) };
        let posn = self.interact_posn(i64::from(x), i64::from(y));
        (self.interact[(posn >> LOGBPL) as usize] >> (posn & (BPL - 1))) & 1 != 0
    }

    /// `cuddInitInteract`: initializes the interaction matrix with a series of depth-first
    /// searches, one for each root of the DAG. The local visited flag marks the nodes of the
    /// current search; the global visited flag marks the nodes reached by any search.
    pub(crate) fn init_interact(&mut self) {
        let n = self.size as u64;
        if n == 0 {
            self.interact = vec![0];
            return;
        }
        let words = ((n * (n - 1)) >> (1 + LOGBPL)) + 1;
        self.interact = vec![0; words as usize];
        let mut support = vec![false; n as usize];
        let mut local = vec![false; self.nodes.len()];
        let mut global = vec![false; self.nodes.len()];
        for i in 0..self.size {
            for j in 0..self.subtables[i].slots as usize {
                let mut f = self.subtables[i].nodelist[j];
                while f != 0 {
                    // A node is a root of the DAG if it cannot be reached by nodes above it.
                    // If a node was never reached during the previous depth-first searches,
                    // then it is a root, and we start a new depth-first search from it.
                    if !global[(f >> 4) as usize] {
                        self.supp_interact(Bdd(f), &mut support, &mut local, &mut global);
                        self.clear_local(Bdd(f), &mut local);
                        self.update_interact(&mut support);
                    }
                    f = self.nodes[(f >> 4) as usize].next;
                }
            }
        }
    }

    /// `ddSuppInteract`: finds the support of `f` with a depth-first search.
    fn supp_interact(&self, f: Bdd, support: &mut [bool], local: &mut [bool], global: &mut [bool]) {
        if self.is_const(f) || local[f.id()] {
            return;
        }
        support[self.idx(f) as usize] = true;
        self.supp_interact(self.t(f), support, local, global);
        self.supp_interact(self.e(f).regular(), support, local, global);
        // mark as visited
        local[f.id()] = true;
        global[f.id()] = true;
    }

    /// `ddClearLocal`: a depth-first search that clears the local flags.
    fn clear_local(&self, f: Bdd, local: &mut [bool]) {
        if self.is_const(f) || !local[f.id()] {
            return;
        }
        local[f.id()] = false;
        self.clear_local(self.t(f), local);
        self.clear_local(self.e(f).regular(), local);
    }

    /// `ddUpdateInteract`: marks as interacting all pairs of variables that appear in
    /// `support`, and clears `support`.
    fn update_interact(&mut self, support: &mut [bool]) {
        let n = self.size;
        for i in 0..n.saturating_sub(1) {
            if support[i] {
                support[i] = false;
                for j in i + 1..n {
                    if support[j] {
                        self.set_interact(i as i32, j as i32);
                    }
                }
            }
        }
        support[n - 1] = false;
    }
}
