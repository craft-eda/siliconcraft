//! Reference counting: `cuddRef.c`.
//!
//! Port of CUDD 3.0.0. Copyright (c) 1995-2004, Regents of the University of Colorado. BSD-3-Clause,
//! see `LICENSE-CUDD`.

use crate::{Bdd, Manager};

impl Manager {
    /// `Cudd_Ref`: increases the reference count of a node.
    pub fn reference(&mut self, f: Bdd) {
        self.cudd_ref(f);
    }

    /// `Cudd_RecursiveDeref`: decreases the reference count of node `n`. If `n` dies,
    /// recursively decreases the reference counts of its children.
    pub fn deref(&mut self, f: Bdd) {
        let live = self.keys.wrapping_sub(self.dead);
        if live > self.peak_live_nodes {
            self.peak_live_nodes = live;
        }
        let mut stack: Vec<Bdd> = Vec::new();
        let mut n = f.regular();
        loop {
            if self.nodes[n.id()].rf == 1 {
                self.nodes[n.id()].rf = 0;
                self.dead = self.dead.wrapping_add(1);
                if self.is_const(n) {
                    self.constants.dead = self.constants.dead.wrapping_add(1);
                    match stack.pop() {
                        Some(top) => n = top,
                        None => break,
                    }
                } else {
                    let ord = self.perm[self.nodes[n.id()].index as usize] as usize;
                    stack.push(self.e(n).regular());
                    self.subtables[ord].dead = self.subtables[ord].dead.wrapping_add(1);
                    n = self.t(n);
                }
            } else {
                self.cudd_deref(n);
                match stack.pop() {
                    Some(top) => n = top,
                    None => break,
                }
            }
        }
    }

    /// `Cudd_IterDerefBdd`: like `Cudd_RecursiveDeref`, for BDDs: no constant node dies.
    pub(crate) fn iter_deref_bdd(&mut self, f: Bdd) {
        let live = self.keys.wrapping_sub(self.dead);
        if live > self.peak_live_nodes {
            self.peak_live_nodes = live;
        }
        let mut stack: Vec<Bdd> = Vec::new();
        let mut n = f.regular();
        loop {
            if self.nodes[n.id()].rf == 1 {
                self.nodes[n.id()].rf = 0;
                self.dead = self.dead.wrapping_add(1);
                let ord = self.perm[self.nodes[n.id()].index as usize] as usize;
                stack.push(self.e(n).regular());
                self.subtables[ord].dead = self.subtables[ord].dead.wrapping_add(1);
                n = self.t(n);
            } else {
                self.cudd_deref(n);
                match stack.pop() {
                    Some(top) => n = top,
                    None => break,
                }
            }
        }
    }

    /// `cuddReclaim`: brings the children of a dead node back.
    pub(crate) fn reclaim(&mut self, n: Bdd) {
        let mut stack: Vec<Bdd> = Vec::new();
        let initial_dead = f64::from(self.dead);
        let mut cur = n.regular();
        loop {
            if self.nodes[cur.id()].rf == 0 {
                self.nodes[cur.id()].rf = 1;
                self.dead = self.dead.wrapping_sub(1);
                if self.is_const(cur) {
                    self.constants.dead = self.constants.dead.wrapping_sub(1);
                    match stack.pop() {
                        Some(top) => cur = top,
                        None => break,
                    }
                } else {
                    let ord = self.perm[self.nodes[cur.id()].index as usize] as usize;
                    stack.push(self.e(cur).regular());
                    self.subtables[ord].dead = self.subtables[ord].dead.wrapping_sub(1);
                    cur = self.t(cur);
                }
            } else {
                let r = &mut self.nodes[cur.id()].rf;
                *r = r.wrapping_add(1);
                match stack.pop() {
                    Some(top) => cur = top,
                    None => break,
                }
            }
        }
        self.cudd_deref(n.regular());
        self.reclaimed += initial_dead - f64::from(self.dead);
    }
}
