//! The domain of a call: the variables that the search decides on and propagates over.
//!
//! Source: `src/gipsat/domain.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`). A domain is the
//! cone of the roots through `DagCnf::dep`. The fixed part (`add_domain`, for each clause that
//! is not a gate) stays for every call; `enable_local` adds the cone of the call.

use std::ops::Index;

use super::DagCnfSolver;
use super::dagcnf::DagCnf;
use super::lit::{Lit, Var};
use super::utils::{VarMap, VarSet};

#[derive(Clone)]
pub(crate) struct Domain {
    domain: VarSet,
    pub(crate) fixed: u32,
}

impl Domain {
    pub(crate) fn new() -> Self {
        let mut domain = VarSet::new_with(Var::CONST);
        domain.insert(Var::CONST);
        Self { domain, fixed: 1 }
    }

    pub(crate) fn extend_to(&mut self, var: Var) {
        self.domain.extend_to(var);
    }

    #[inline]
    pub(crate) fn reset(&mut self) {
        while self.domain.len() > self.fixed {
            self.domain.pop();
        }
    }

    pub(crate) fn enable_local(&mut self, domain: impl Iterator<Item = Var>, dc: &DagCnf) {
        self.reset();
        for r in domain {
            self.domain.insert(r);
        }
        let mut now = self.fixed;
        while now < self.domain.len() {
            let v = self.domain[now];
            now += 1;
            for &d in dc.dep(v) {
                self.domain.insert(d);
            }
        }
    }

    /// Takes out the variables of the call (not the fixed part) that `hidden` marks.
    pub(crate) fn retain_not(&mut self, hidden: &VarMap<bool>) {
        let mut i = self.fixed;
        while i < self.domain.len() {
            if hidden[self.domain[i]] {
                self.domain.remove(i);
            } else {
                i += 1;
            }
        }
    }

    #[inline]
    pub(crate) fn has(&self, var: Var) -> bool {
        self.domain.has(var)
    }

    pub(crate) fn iter(&self) -> impl Iterator<Item = Var> + '_ {
        self.domain.iter().copied()
    }

    #[inline]
    pub(crate) fn len(&self) -> u32 {
        self.domain.len()
    }

    #[inline]
    pub(crate) fn insert(&mut self, var: Var) {
        self.domain.insert(var);
    }
}

impl Index<u32> for Domain {
    type Output = Var;

    #[inline]
    fn index(&self, index: u32) -> &Var {
        &self.domain[index]
    }
}

impl DagCnfSolver {
    /// Puts `var`, and with `deps` its cone, in the fixed part of the domain.
    #[inline]
    pub(crate) fn add_domain(&mut self, var: Var, deps: bool) {
        assert_eq!(self.highest_level(), 0);
        if !self.value.v(var.lit()).is_none() {
            return;
        }
        self.domain.reset();
        self.domain.insert(var);
        if deps {
            let mut queue = self.dc.dep(var).to_vec();
            while let Some(d) = queue.pop() {
                if self.domain.has(d) {
                    continue;
                }
                self.domain.insert(d);
                queue.extend_from_slice(self.dc.dep(d));
            }
        }
        self.domain.fixed = self.domain.len();
    }

    /// The planted mistake of `hide_from_domain`.
    pub(crate) fn hide(&mut self) {
        if let Some(h) = &self.hidden {
            self.domain.retain_not(h);
        }
    }

    #[inline]
    pub(crate) fn domain_has(&self, var: Var) -> bool {
        self.domain.has(var)
    }

    /// One domain for the calls until `unset_domain`: the cones of `domain`.
    pub(crate) fn set_domain(&mut self, domain: impl IntoIterator<Item = Lit>) {
        self.reset();
        self.temporary_domain = true;
        self.domain
            .enable_local(domain.into_iter().map(Lit::var), &self.dc);
        self.hide();
        assert!(!self.domain.has(self.constrain_act));
        self.domain.insert(self.constrain_act);
        self.vsids.enable_bucket = true;
        self.vsids.bucket.clear();
        self.push_to_vsids();
    }

    pub(crate) fn unset_domain(&mut self) {
        self.temporary_domain = false;
    }

    #[inline]
    pub(crate) fn push_to_vsids(&mut self) {
        assert_eq!(self.highest_level(), 0);
        let mut now = 0;
        while now < self.domain.fixed {
            let d = self.domain[now];
            if self.value.v(d.lit()).is_none() {
                self.vsids.push(d);
                now += 1;
            } else {
                self.domain.domain.swap(now, self.domain.fixed - 1);
                self.domain.domain.remove(self.domain.fixed - 1);
                self.domain.fixed -= 1;
            }
        }
        while now < self.domain.len() {
            let d = self.domain[now];
            self.vsids.push(d);
            now += 1;
        }
    }

    #[inline]
    pub(crate) fn prepare_vsids(&mut self) {
        if !self.prepared_vsids && !self.temporary_domain {
            self.prepared_vsids = true;
            for i in 0..self.domain.len() {
                let d = self.domain[i];
                if self.value.v(d.lit()).is_none() {
                    self.vsids.push(d);
                }
            }
        }
    }
}
