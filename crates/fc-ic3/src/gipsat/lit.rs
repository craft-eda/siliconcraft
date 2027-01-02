//! Variables and literals of the solver.
//!
//! Source: `deps/logicrs/src/lib.rs` (`Var`, `Lit`) of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`).
//! Variable 0 is the constant: its positive literal is false. A literal is the variable
//! twice, plus one when it is negated. The solver has its own numbers; `ts.rs` translates the
//! nodes of the system to them.

use std::ops::Not;

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub(crate) struct Var(pub(crate) u32);

impl Var {
    pub(crate) const CONST: Var = Var(0);

    #[inline]
    pub(crate) const fn new(x: usize) -> Self {
        Self(x as u32)
    }

    /// The positive literal.
    #[inline]
    pub(crate) const fn lit(self) -> Lit {
        Lit(self.0 << 1)
    }

    #[inline]
    pub(crate) const fn idx(self) -> usize {
        self.0 as usize
    }
}

impl From<Lit> for Var {
    #[inline]
    fn from(value: Lit) -> Self {
        value.var()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub(crate) struct Lit(u32);

impl Lit {
    /// The literal that is not one: the blocker of a watcher that has none yet.
    pub(crate) const NONE: Lit = Lit(u32::MAX);
    pub(crate) const FALSE: Lit = Lit(0);
    pub(crate) const TRUE: Lit = Lit(1);

    /// The literal of `var` that is true when `var` is `polarity`.
    #[inline]
    pub(crate) const fn new(var: Var, polarity: bool) -> Self {
        Lit(var.0 + var.0 + !polarity as u32)
    }

    #[inline]
    pub(crate) const fn var(self) -> Var {
        Var(self.0 >> 1)
    }

    #[inline]
    pub(crate) const fn polarity(self) -> bool {
        self.0 & 1 == 0
    }

    /// The code: the index in a map of literals.
    #[inline]
    pub(crate) const fn code(self) -> u32 {
        self.0
    }

    #[inline]
    pub(crate) const fn from_code(code: u32) -> Self {
        Lit(code)
    }

    #[inline]
    pub(crate) const fn idx(self) -> usize {
        self.0 as usize
    }
}

impl Not for Lit {
    type Output = Self;

    #[inline]
    fn not(self) -> Self::Output {
        Lit(self.0 ^ 1)
    }
}

impl Default for Lit {
    #[inline]
    fn default() -> Self {
        Self::NONE
    }
}
