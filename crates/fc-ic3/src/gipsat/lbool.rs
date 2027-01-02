//! Three-valued booleans and the assignment of the variables.
//!
//! Source: `deps/logicrs/src/lbool.rs` (`Lbool`) and `deps/logicrs/src/assign.rs`
//! (`VarAssign`) of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`).

use super::lit::{Lit, Var};
use super::utils::VarMap;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Lbool(u8);

impl Lbool {
    pub(crate) const FALSE: Lbool = Lbool(0);
    pub(crate) const TRUE: Lbool = Lbool(1);
    pub(crate) const NONE: Lbool = Lbool(2);

    #[inline]
    pub(crate) fn is_true(self) -> bool {
        self == Self::TRUE
    }

    #[inline]
    pub(crate) fn is_false(self) -> bool {
        self == Self::FALSE
    }

    #[inline]
    pub(crate) fn is_none(self) -> bool {
        self.0 & 2 != 0
    }

    /// The value for the value of a literal.
    #[inline]
    pub(crate) fn from_bool(b: bool) -> Self {
        Self(u8::from(b))
    }

    #[inline]
    pub(crate) fn to_option(self) -> Option<bool> {
        match self {
            Self::TRUE => Some(true),
            Self::FALSE => Some(false),
            _ => None,
        }
    }
}

impl Default for Lbool {
    #[inline]
    fn default() -> Self {
        Self::NONE
    }
}

#[derive(Clone)]
pub(crate) struct VarAssign {
    v: VarMap<Lbool>,
}

impl VarAssign {
    /// An assignment over the variables through `var`, with the constant set.
    pub(crate) fn new_with(var: Var) -> Self {
        let mut res = Self { v: VarMap::new() };
        res.extend_to(Var::CONST);
        res.set(Lit::TRUE);
        res.extend_to(var);
        res
    }

    #[inline]
    pub(crate) fn extend_to(&mut self, var: Var) {
        self.v.extend_to(var);
    }

    #[inline]
    pub(crate) fn v(&self, lit: Lit) -> Lbool {
        Lbool(self.v[lit].0 ^ u8::from(!lit.polarity()))
    }

    #[inline]
    pub(crate) fn set(&mut self, lit: Lit) {
        self.v[lit] = Lbool(u8::from(lit.polarity()));
    }

    #[inline]
    pub(crate) fn set_none(&mut self, var: Var) {
        self.v[var] = Lbool::NONE;
    }
}
