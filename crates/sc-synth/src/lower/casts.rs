//! `bitcast` between integers and `freeze`. Both are wires. Array and memory ops never get here:
//! `lower` refuses them first (`sc_word::check_stage`, `WRD0140`).

use sc_bit::Lit;
use sc_word::{OpId, OpKind, ValueId};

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
    /// A `bitcast` loses the open bits of its operand.
    BitcastClosesOpenBits,
    /// A `freeze` keeps the open bits of its operand.
    FreezeKeepsOpenBits,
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
    /// The literals of `bitcast` between integer types and of `freeze`: those of the operand.
    /// A `bitcast` keeps the open bits of its operand (it moves bits); a `freeze` closes them,
    /// so the bits that were lowered to 0 stay 0 and no later select takes the other arm.
    pub(crate) fn lower_cast(&mut self, md: &mut ModState, op: OpId, kind: OpKind) -> R<Vec<Lit>> {
        let arg = self.word.op_args(op)[0];
        let mut lits = self.operand(md, arg)?;
        let res = ValueId::new(self.word.op_results(op).start);
        let fault = self.cast_fault;
        if kind == OpKind::Bitcast {
            if fault == CastFault::BitcastSwapsLowBits && lits.len() >= 2 {
                lits.swap(0, 1);
            }
            // A `bitcast` keeps the open bits of its operand (`dc::mask_of`).
            if fault != CastFault::BitcastClosesOpenBits {
                self.record_dc(md, op);
            }
        } else if let Some(m) = md.dc.get(&arg).cloned()
            && fault == CastFault::FreezeKeepsOpenBits
        {
            md.dc.insert(res, m);
        }
        Ok(lits)
    }
}
