//! `shl`, `shru` and `shrs`: a logarithmic barrel shifter (Pillmeier, Schulte and Walters, 2002).
//!
//! Stage `j` shifts by `2^j` when bit `j` of the amount is set, for every `j` with
//! `2^j < width`; the stages compose, so a total shift of at least the width pushes every bit
//! out. The amount bits at and above the number of stages are not stages: when any of them is
//! set the amount is at least `2^stages`, which is at least the width, and the result is the
//! fill. The fill is 0 for `shl` and `shru` and the sign bit for `shrs`. This is the
//! out-of-range rule of the Word IR: an amount at or above the width gives 0, or the sign
//! fill for `shrs`.

use craft_bit::Lit;
use craft_word::{OpId, OpKind};

use super::{Lowerer, ModState, R};

impl Lowerer<'_> {
    /// The result of a shift.
    pub(crate) fn lower_shift(&mut self, md: &mut ModState, op: OpId, kind: OpKind) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let x = self.operand(md, args[0])?;
        let amount = self.operand(md, args[1])?;
        let m = md.b;
        self.shift_network(m, kind, x, &amount, dp)
    }
}
