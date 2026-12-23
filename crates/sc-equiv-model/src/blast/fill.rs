//! The undefined bits of gold as free inputs.
//!
//! The value rail of a bit whose x rail is 1 has no meaning. With a [`Fills`] the blaster makes one free
//! input for each bit that a constant or a dynamic slice makes undefined, in place of the 0 of the op.
//! A claim about the graph is then a claim for every value of these bits, so it also says that no
//! defined bit depends on them.
//!
//! Why that holds: the input is on the value rail only where the x rail of the same bit is 1. By
//! property (b) of [`super::logic`] no defined bit of any later op depends on it. An x constant has
//! the x rail 1. A dynamic slice makes its undefined part itself, so its input is gated by "the index
//! is outside the value" (`Fills::own`).
//!
//! Not every undefined bit is an input: a division by 0, an undriven or a three-state net keep the 0
//! of the op.

use super::{Encoding, Refusal, XLit, logic};
use crate::aig::{AigBuilder, Lit};
use crate::ir::Op;
use crate::rules::Rules;

/// The free inputs of the undefined bits of an encoding, in the order they were made.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct Fills(pub Vec<Lit>);

impl Fills {
    fn fresh(&mut self, aig: &mut AigBuilder) -> Lit {
        let l = aig.input(format!("undefined{}", self.0.len()));
        self.0.push(l);
        l
    }

    /// Puts free inputs on the bits `bits` of the result of a constant or a dynamic slice that
    /// the op itself makes undefined.
    pub(crate) fn own(
        &mut self,
        op: &Op,
        args: &[&[XLit]],
        rules: Rules,
        aig: &mut AigBuilder,
        bits: &mut [XLit],
    ) -> Result<(), Refusal> {
        match op {
            Op::Const(_) => {
                for b in bits.iter_mut().filter(|b| b.x == Lit::TRUE) {
                    b.v = self.fresh(aig);
                }
            }
            Op::DynSlice { .. } => {
                // On operands that are not x, the x rail of a slice says "outside the value".
                let plain: Vec<Vec<XLit>> = args
                    .iter()
                    .map(|a| a.iter().map(|b| XLit::defined(b.v)).collect())
                    .collect();
                let refs: Vec<&[XLit]> = plain.iter().map(Vec::as_slice).collect();
                let width = u32::try_from(bits.len()).unwrap_or(u32::MAX);
                let two = logic::blast(op, &refs, width, Encoding::Dual, &rules, aig)?;
                for (b, p) in bits.iter_mut().zip(two).filter(|(_, p)| p.x != Lit::FALSE) {
                    let f = self.fresh(aig);
                    // The slice gives 0 outside the value, so the or adds the input there only.
                    let f = if logic::mutated(rules, logic::Hook::FillInsideTheValue) {
                        f
                    } else {
                        aig.and(p.x, f)
                    };
                    b.v = !aig.and(!p.v, !f);
                }
            }
            _ => {}
        }
        Ok(())
    }
}
