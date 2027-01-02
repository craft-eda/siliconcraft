//! `bitcast` between integers, a wire. `freeze` and `undef` never get here: `lower` refuses them first
//! (`WRD0140`; the pass `refine_undef` removes them). Array and memory ops never get here:
//! `lower` refuses them first (`craft_word::check_stage`, `WRD0140`).

use craft_bit::Lit;
use craft_word::OpId;

use super::{Lowerer, ModState, R};

/// A fault of the cast and `macc` lowering that the tests inject to see them fail.
#[doc(hidden)]
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default)]
pub enum CastFault {
    /// None.
    #[default]
    None,
    /// A `bitcast` swaps its two lowest bits.
    BitcastSwapsLowBits,
    /// A subtracted term of a `macc` is added.
    MaccSignDropped,
    /// The Baugh-Wooley rows with exactly one sign bit are not complemented: the sign bits of a
    /// signed product keep a positive weight.
    MaccBaughWooleySignPositive,
    /// A borrow in the constant row (`Matrix::sub_pow`) is not made.
    MaccSubPowNoop,
    /// The shift of a term of a `macc` is ignored.
    MaccShiftIgnored,
    /// A constant term of a `macc` is dropped.
    MaccConstantDropped,
    /// The sign of every canonical signed digit of a product by a constant is flipped.
    MaccCsdSignFlipped,
    /// A product reads a stated sign extension of a factor as no extension: the unsigned rows.
    ProductExtIgnored,
    /// A product reads a `word.const` factor as a variable: no constant digit form, so the
    /// signed or unsigned rows.
    ProductConstIgnored,
}

impl Lowerer<'_> {
    /// The literals of `bitcast` between integer types: those of the operand.
    pub(crate) fn lower_cast(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let arg = self.word.op_args(op)[0];
        let mut lits = self.operand(md, arg)?;
        if self.cast_fault == CastFault::BitcastSwapsLowBits && lits.len() >= 2 {
            lits.swap(0, 1);
        }
        Ok(lits)
    }
}
