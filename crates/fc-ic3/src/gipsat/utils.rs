//! Maps and sets over variables and literals.
//!
//! Source: `deps/logicrs/src/utils.rs` (`VarMap`, `LitMap`, `VarSet`, `LitSet`) of rIC3
//! (BSD-3-Clause, see `LICENSE-RIC3`). The access is checked: no `get_unchecked`.

use std::ops::{Index, IndexMut};

use super::lit::{Lit, Var};

#[derive(Clone, Debug)]
pub(crate) struct VarMap<T> {
    map: Vec<T>,
}

impl<T> Default for VarMap<T> {
    fn default() -> Self {
        Self { map: Vec::new() }
    }
}

impl<T: Default> VarMap<T> {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Extends through `var` (inclusive), filling new entries with defaults.
    #[inline]
    pub(crate) fn extend_to(&mut self, var: Var) {
        let len = var.idx() + 1;
        if self.map.len() < len {
            self.map.resize_with(len, Default::default);
        }
    }
}

impl<T> VarMap<T> {
    pub(crate) fn iter_mut(&mut self) -> std::slice::IterMut<'_, T> {
        self.map.iter_mut()
    }
}

impl<T, I: Into<Var>> Index<I> for VarMap<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: I) -> &T {
        &self.map[index.into().idx()]
    }
}

impl<T, I: Into<Var>> IndexMut<I> for VarMap<T> {
    #[inline]
    fn index_mut(&mut self, index: I) -> &mut T {
        &mut self.map[index.into().idx()]
    }
}

#[derive(Clone, Debug)]
pub(crate) struct LitMap<T> {
    map: Vec<T>,
}

impl<T> Default for LitMap<T> {
    fn default() -> Self {
        Self { map: Vec::new() }
    }
}

impl<T> LitMap<T> {
    pub(crate) fn iter_mut(&mut self) -> std::slice::IterMut<'_, T> {
        self.map.iter_mut()
    }

    /// The number of variables.
    pub(crate) fn num_vars(&self) -> usize {
        self.map.len() / 2
    }
}

impl<T: Default> LitMap<T> {
    /// Extends through both literals of `var`, filling new entries with defaults.
    #[inline]
    pub(crate) fn extend_to(&mut self, var: Var) {
        let len = (var.idx() + 1) * 2;
        if self.map.len() < len {
            self.map.resize_with(len, Default::default);
        }
    }
}

impl<T> Index<Lit> for LitMap<T> {
    type Output = T;

    #[inline]
    fn index(&self, index: Lit) -> &T {
        &self.map[index.idx()]
    }
}

impl<T> IndexMut<Lit> for LitMap<T> {
    #[inline]
    fn index_mut(&mut self, index: Lit) -> &mut T {
        &mut self.map[index.idx()]
    }
}

/// A set of variables with its members in the order they came in.
#[derive(Clone, Debug, Default)]
pub(crate) struct VarSet {
    pub(crate) set: Vec<Var>,
    has: VarMap<bool>,
}

impl VarSet {
    pub(crate) fn new_with(var: Var) -> Self {
        let mut res = Self::default();
        res.extend_to(var);
        res
    }

    #[inline]
    pub(crate) fn len(&self) -> u32 {
        self.set.len() as u32
    }

    #[inline]
    pub(crate) fn extend_to(&mut self, var: Var) {
        self.has.extend_to(var);
    }

    #[inline]
    pub(crate) fn has(&self, var: Var) -> bool {
        self.has[var]
    }

    #[inline]
    pub(crate) fn insert(&mut self, var: Var) {
        if !self.has[var] {
            self.set.push(var);
            self.has[var] = true;
        }
    }

    /// Takes the last member out.
    #[inline]
    pub(crate) fn pop(&mut self) -> Option<Var> {
        let v = self.set.pop()?;
        self.has[v] = false;
        Some(v)
    }

    /// Takes the member at `i` out, and puts the last one there.
    #[inline]
    pub(crate) fn remove(&mut self, i: u32) {
        let v = self.set.swap_remove(i as usize);
        self.has[v] = false;
    }

    #[inline]
    pub(crate) fn swap(&mut self, a: u32, b: u32) {
        self.set.swap(a as usize, b as usize);
    }

    #[inline]
    pub(crate) fn iter(&self) -> std::slice::Iter<'_, Var> {
        self.set.iter()
    }
}

impl Index<u32> for VarSet {
    type Output = Var;

    #[inline]
    fn index(&self, index: u32) -> &Var {
        &self.set[index as usize]
    }
}

/// A set of literals with its members in the order they came in.
#[derive(Clone, Debug, Default)]
pub(crate) struct LitSet {
    set: Vec<Lit>,
    has: LitMap<bool>,
}

impl LitSet {
    #[inline]
    pub(crate) fn extend_to(&mut self, var: Var) {
        self.has.extend_to(var);
    }

    #[inline]
    pub(crate) fn insert(&mut self, lit: Lit) {
        if !self.has[lit] {
            self.set.push(lit);
            self.has[lit] = true;
        }
    }

    #[inline]
    pub(crate) fn has(&self, lit: Lit) -> bool {
        self.has[lit]
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        for &l in &self.set {
            self.has[l] = false;
        }
        self.set.clear();
    }
}
