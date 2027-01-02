//! Unit propagation over the watch lists, with the domain of the call, and `flip_to_none`.
//!
//! Source: `src/gipsat/propagate.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). The walk over
//! the watchers is the plain form: each step reads `self.watchers.wtrs[p]` again. The pointers
//! to the watch list that a contributor added in commit 0f3f08334 are not taken over.

use super::DagCnfSolver;
use super::cdb::{CREF_NONE, CRef};
use super::lbool::Lbool;
use super::lit::{Lit, Var};
use super::utils::LitMap;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Watcher {
    pub(crate) clause: CRef,
    pub(crate) blocker: Lit,
}

impl Watcher {
    #[inline]
    pub(crate) fn new(clause: CRef, blocker: Lit) -> Self {
        Self { clause, blocker }
    }
}

#[derive(Default, Clone)]
pub(crate) struct Watchers {
    pub(crate) wtrs: LitMap<Vec<Watcher>>,
}

impl Watchers {
    #[inline]
    pub(crate) fn extend_to(&mut self, var: Var) {
        self.wtrs.extend_to(var);
    }

    /// The clause watches its first two literals.
    #[inline]
    pub(crate) fn attach(&mut self, cref: CRef, l0: Lit, l1: Lit) {
        self.wtrs[!l0].push(Watcher::new(cref, l1));
        self.wtrs[!l1].push(Watcher::new(cref, l0));
    }

    #[inline]
    pub(crate) fn detach(&mut self, cref: CRef, l0: Lit, l1: Lit) {
        for l in [l0, l1] {
            let ws = &mut self.wtrs[!l];
            for i in (0..ws.len()).rev() {
                if ws[i].clause == cref {
                    ws.swap_remove(i);
                    break;
                }
            }
        }
    }
}

impl DagCnfSolver {
    #[inline]
    fn propagate_full(&mut self) -> CRef {
        while self.propagated < self.trail.len() as u32 {
            let p = self.trail[self.propagated as usize];
            self.propagated += 1;
            self.statistic.propagations += 1;
            let mut w = 0;
            'next_cls: while w < self.watchers.wtrs[p].len() {
                let watchers = &mut self.watchers.wtrs[p];
                let blocker = watchers[w].blocker;
                if self.value.v(blocker) == Lbool::TRUE {
                    w += 1;
                    continue;
                }
                let cid = watchers[w].clause;
                if self.cdb.lit(cid, 0) == !p {
                    self.cdb.swap(cid, 0, 1);
                }
                debug_assert_eq!(self.cdb.lit(cid, 1), !p);
                let cref0 = self.cdb.lit(cid, 0);
                if cref0 != blocker && self.value.v(cref0) == Lbool::TRUE {
                    watchers[w].blocker = cref0;
                    w += 1;
                    continue;
                }
                for i in 2..self.cdb.len(cid) {
                    let lit = self.cdb.lit(cid, i);
                    if !self.value.v(lit).is_false() {
                        self.cdb.swap(cid, 1, i);
                        watchers.swap_remove(w);
                        #[cfg(test)]
                        if self.mistake == super::tests::Mistake::WatchNotMoved {
                            continue 'next_cls;
                        }
                        let watched = self.cdb.lit(cid, 1);
                        self.watchers.wtrs[!watched].push(Watcher::new(cid, cref0));
                        continue 'next_cls;
                    }
                }
                watchers[w].blocker = cref0;
                if self.value.v(cref0).is_false() {
                    return cid;
                }
                self.assign(cref0, cid);
                w += 1;
            }
        }
        CREF_NONE
    }

    #[inline]
    fn propagate_domain(&mut self) -> CRef {
        while self.propagated < self.trail.len() as u32 {
            let p = self.trail[self.propagated as usize];
            self.propagated += 1;
            self.statistic.propagations += 1;
            let mut w = 0;
            'next_cls: while w < self.watchers.wtrs[p].len() {
                let watchers = &mut self.watchers.wtrs[p];
                let blocker = watchers[w].blocker;
                let v = self.value.v(blocker);
                if v == Lbool::TRUE || !self.domain.has(blocker.var()) {
                    w += 1;
                    continue;
                }
                let cid = watchers[w].clause;
                if self.cdb.lit(cid, 0) == !p {
                    self.cdb.swap(cid, 0, 1);
                }
                debug_assert_eq!(self.cdb.lit(cid, 1), !p);
                let cref0 = self.cdb.lit(cid, 0);
                if cref0 != blocker {
                    let v = self.value.v(cref0);
                    if v == Lbool::TRUE || !self.domain.has(cref0.var()) {
                        watchers[w].blocker = cref0;
                        w += 1;
                        continue;
                    }
                }
                for i in 2..self.cdb.len(cid) {
                    let lit = self.cdb.lit(cid, i);
                    if !self.value.v(lit).is_false() {
                        self.cdb.swap(cid, 1, i);
                        watchers.swap_remove(w);
                        #[cfg(test)]
                        if self.mistake == super::tests::Mistake::WatchNotMoved {
                            continue 'next_cls;
                        }
                        let watched = self.cdb.lit(cid, 1);
                        self.watchers.wtrs[!watched].push(Watcher::new(cid, cref0));
                        continue 'next_cls;
                    }
                }
                watchers[w].blocker = cref0;
                if self.value.v(cref0).is_false() {
                    return cid;
                }
                self.assign(cref0, cid);
                w += 1;
            }
        }
        CREF_NONE
    }

    #[inline]
    pub(super) fn propagate(&mut self) -> CRef {
        if self.highest_level() == 0 {
            self.propagate_full()
        } else {
            self.propagate_domain()
        }
    }

    /// Takes the value of `var` out of the model, when no clause needs it: every clause that
    /// watches the true literal has another watch that is true or outside the domain. True when
    /// the variable is now free.
    pub(super) fn flip_to_none_inner(&mut self, var: Var) -> bool {
        if self.level[var] == 0 {
            return false;
        }
        let l = var.lit();
        let l = match self.value.v(l) {
            Lbool::TRUE => l,
            Lbool::FALSE => !l,
            _ => return true,
        };
        self.value.set_none(var);
        let mut w = 0;
        'next_cls: while w < self.watchers.wtrs[!l].len() {
            let watchers = &mut self.watchers.wtrs[!l];
            let cid = watchers[w].clause;
            if self.cdb.lit(cid, 0) == l {
                self.cdb.swap(cid, 0, 1);
            }
            debug_assert_eq!(self.cdb.lit(cid, 1), l);
            let cref0 = self.cdb.lit(cid, 0);
            let new_watcher = Watcher::new(cid, cref0);
            let v = self.value.v(cref0);
            if v == Lbool::TRUE || (!v.is_false() && !self.domain.has(cref0.var())) {
                watchers[w].blocker = cref0;
                w += 1;
                continue;
            }
            for i in 2..self.cdb.len(cid) {
                let lit = self.cdb.lit(cid, i);
                let v = self.value.v(lit);
                if v.is_true() || (v.is_none() && !self.domain.has(lit.var())) {
                    self.cdb.swap(cid, 1, i);
                    watchers.swap_remove(w);
                    let watched = self.cdb.lit(cid, 1);
                    self.watchers.wtrs[!watched].push(new_watcher);
                    continue 'next_cls;
                }
            }
            self.value.set(l);
            return false;
        }
        true
    }
}
