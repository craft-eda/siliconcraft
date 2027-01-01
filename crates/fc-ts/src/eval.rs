//! Evaluation of one cycle.

use crate::{Init, Lit, Ts};

impl Ts {
    /// The value of every node in one cycle, given the registers and the inputs: `values[n]` is
    /// the value of node `n`. `regs` has `num_regs` entries and `inputs` `num_inputs`; a shorter
    /// slice reads as false for the rest. The cost is linear in the design.
    pub fn eval(&self, regs: &[bool], inputs: &[bool], values: &mut Vec<bool>) {
        values.clear();
        values.push(false);
        let get = |s: &[bool], i: usize| s.get(i).copied().unwrap_or(false);
        for i in 0..self.num_inputs as usize {
            values.push(get(inputs, i));
        }
        for r in 0..self.reg_next.len() {
            values.push(get(regs, r));
        }
        for &[a, b] in &self.ands {
            let v = lit_value(values, a) && lit_value(values, b);
            values.push(v);
        }
    }

    /// The registers after the cycle whose node values are `values`.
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
    #[must_use]
    pub fn forced_init(&self, regs: &[bool]) -> Vec<Option<bool>> {
        let mut values = Vec::new();
        let needs_frame = self.reg_init.iter().any(|i| matches!(i, Init::Lit(_)));
        if needs_frame {
            self.eval(regs, &[], &mut values);
        }
        self.reg_init
            .iter()
            .map(|i| match *i {
                Init::Zero => Some(false),
                Init::One => Some(true),
                Init::Free => None,
                Init::Lit(l) => Some(lit_value(&values, l)),
            })
            .collect()
    }
}

/// The value of `lit` in a frame made by [`Ts::eval`]; false for a node that is not there.
#[must_use]
pub fn lit_value(values: &[bool], lit: Lit) -> bool {
    values.get(lit.node() as usize).copied().unwrap_or(false) ^ lit.is_compl()
}
