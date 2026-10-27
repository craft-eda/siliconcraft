//! Variables, literals and models.

use std::ops::Not;

/// A variable, numbered from 0.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Var(pub u32);

/// A literal: a variable or its negation. The order is by variable, positive first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Lit(u32);

impl Lit {
    /// The positive literal of `v`.
    ///
    /// # Panics
    ///
    /// When the variable number is `2^31` or more.
    #[must_use]
    pub fn pos(v: Var) -> Self {
        assert!(v.0 < 1 << 31, "variable number out of range");
        Self(v.0 << 1)
    }

    /// The negative literal of `v`.
    #[must_use]
    pub fn neg(v: Var) -> Self {
        !Self::pos(v)
    }

    /// The literal of `v` that is true when `v` is `value`.
    #[must_use]
    pub fn new(v: Var, value: bool) -> Self {
        if value { Self::pos(v) } else { Self::neg(v) }
    }

    /// The variable.
    #[must_use]
    pub fn var(self) -> Var {
        Var(self.0 >> 1)
    }

    /// True for a negated variable.
    #[must_use]
    pub fn is_neg(self) -> bool {
        self.0 & 1 == 1
    }
}

impl Not for Lit {
    type Output = Self;

    fn not(self) -> Self {
        Self(self.0 ^ 1)
    }
}

/// A satisfying assignment: one value per variable known to the solver.
///
/// A variable the solver left unassigned is `false`, so a model is a total function.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model(pub(crate) Vec<bool>);

impl Model {
    /// A model from one value per variable, in variable order. Engines and test doubles
    /// outside this crate use it to build a [`SatResult::Sat`](crate::SatResult::Sat).
    #[must_use]
    pub fn new(values: Vec<bool>) -> Self {
        Self(values)
    }

    /// The value of `v`. A variable the solver does not know is `false`.
    #[must_use]
    pub fn value(&self, v: Var) -> bool {
        self.0.get(v.0 as usize).copied().unwrap_or(false)
    }

    /// The value of `l`.
    #[must_use]
    pub fn lit_value(&self, l: Lit) -> bool {
        self.value(l.var()) != l.is_neg()
    }

    /// The number of variables the model covers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// True when the solver knew no variables.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negation_flips_only_the_sign() {
        let l = Lit::pos(Var(7));
        assert!(!l.is_neg());
        assert!((!l).is_neg());
        assert_eq!((!l).var(), Var(7));
        assert_eq!(!!l, l);
    }

    #[test]
    fn order_is_by_variable_positive_first() {
        let mut v = vec![Lit::neg(Var(1)), Lit::pos(Var(1)), Lit::neg(Var(0))];
        v.sort();
        assert_eq!(v, [Lit::neg(Var(0)), Lit::pos(Var(1)), Lit::neg(Var(1))]);
    }
}
