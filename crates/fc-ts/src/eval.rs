//! Evaluation of one cycle.

use crate::{Init, Lit, Ts};
use std::fmt;

/// A slice given to an evaluation has the wrong length.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ShapeError {
    /// What was too short or too long: `"registers"` or `"inputs"`.
    pub what: &'static str,
    /// The length that the system has.
    pub expected: usize,
    /// The length that was given.
    pub got: usize,
}

impl fmt::Display for ShapeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} {} given, {} expected",
            self.got, self.what, self.expected
        )
    }
}

impl std::error::Error for ShapeError {}

impl Ts {
    /// The value of every node in one cycle, given the registers and the inputs: `values[n]` is
    /// the value of node `n`. The cost is linear in the design.
    ///
    /// # Errors
    ///
    /// [`ShapeError`] when `regs` has not `num_regs` entries or `inputs` not `num_inputs`.
    pub fn eval(
        &self,
        regs: &[bool],
        inputs: &[bool],
        values: &mut Vec<bool>,
    ) -> Result<(), ShapeError> {
        if regs.len() != self.reg_next.len() {
            return Err(ShapeError {
                what: "registers",
                expected: self.reg_next.len(),
                got: regs.len(),
            });
        }
        if inputs.len() != self.num_inputs as usize {
            return Err(ShapeError {
                what: "inputs",
                expected: self.num_inputs as usize,
                got: inputs.len(),
            });
        }
        values.clear();
        values.push(false);
        values.extend_from_slice(inputs);
        values.extend_from_slice(regs);
        for &[a, b] in &self.ands {
            let v = lit_value(values, a) && lit_value(values, b);
            values.push(v);
        }
        Ok(())
    }

    /// The registers after the cycle whose node values are `values` (made by [`Ts::eval`]).
    #[must_use]
    pub fn next_state(&self, values: &[bool]) -> Vec<bool> {
        self.reg_next
            .iter()
            .map(|&l| lit_value(values, l))
            .collect()
    }

    /// Whether the assumptions all hold in the cycle with `values`.
    #[must_use]
    pub fn allowed(&self, values: &[bool]) -> bool {
        self.assumptions.iter().all(|&l| lit_value(values, l))
    }

    /// The register values that an initial state must have, as far as the initial values fix
    /// them: `Some(v)` for `Zero`, `One` and `Lit` (computed from the entries of `regs` of
    /// the registers that are not `Lit`), `None` for `Free`.
    ///
    /// # Errors
    ///
    /// [`ShapeError`] when `regs` has not `num_regs` entries.
    pub fn forced_init(&self, regs: &[bool]) -> Result<Vec<Option<bool>>, ShapeError> {
        let mut values = Vec::new();
        if self.reg_init.iter().any(|i| matches!(i, Init::Lit(_))) {
            self.eval(regs, &vec![false; self.num_inputs as usize], &mut values)?;
        } else if regs.len() != self.reg_next.len() {
            return Err(ShapeError {
                what: "registers",
                expected: self.reg_next.len(),
                got: regs.len(),
            });
        }
        Ok(self
            .reg_init
            .iter()
            .map(|i| match *i {
                Init::Zero => Some(false),
                Init::One => Some(true),
                Init::Free => None,
                Init::Lit(l) => Some(lit_value(&values, l)),
            })
            .collect())
    }
}

/// The value of `lit` in a frame made by [`Ts::eval`]; false for a node that is not there.
#[must_use]
pub fn lit_value(values: &[bool], lit: Lit) -> bool {
    values.get(lit.node() as usize).copied().unwrap_or(false) ^ lit.is_compl()
}
