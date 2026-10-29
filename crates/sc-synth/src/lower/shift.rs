//! `shl`, `shru` and `shrs`: a logarithmic barrel shifter (Pillmeier, Schulte and Walters, 2002).
//!
//! Stage `j` shifts by `2^j` when bit `j` of the amount is set, for every `j` with
//! `2^j < width`; the stages compose, so a total shift of at least the width pushes every bit
//! out. The amount bits at and above the number of stages are not stages: when any of them is
//! set the amount is at least `2^stages`, which is at least the width, and the result is the
//! fill. The fill is 0 for `shl` and `shru` and the sign bit for `shrs`. This is the
//! out-of-range rule of the Word IR: an amount at or above the width gives 0, or the sign
//! fill for `shrs`.

use sc_bit::Lit;
use sc_word::{OpId, OpKind};

use super::logic::Gate;
use super::{Lowerer, ModState, R};

impl Lowerer<'_> {
    /// The result of a shift.
    pub(crate) fn lower_shift(&mut self, md: &mut ModState, op: OpId, kind: OpKind) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let x = self.operand(md, args[0])?;
        let amount = self.operand(md, args[1])?;
        let m = md.b;
        let w = x.len();
        let fill = if kind == OpKind::ShrS {
            x.last().copied().unwrap_or(Lit::FALSE)
        } else {
            Lit::FALSE
        };
        // The number of stages: the least k with 2^k >= width.
        let mut stages = 0usize;
        while (1usize << stages) < w {
            stages += 1;
        }
        let mut cur = x;
        for (j, sel) in amount.iter().take(stages).enumerate() {
            let sh = 1usize << j;
            let mut next = Vec::with_capacity(w);
            for i in 0..w {
                let moved = if kind == OpKind::Shl {
                    if i >= sh { cur[i - sh] } else { Lit::FALSE }
                } else if i + sh < w {
                    cur[i + sh]
                } else {
                    fill
                };
                next.push(self.mux(m, *sel, moved, cur[i], dp)?);
            }
            cur = next;
        }
        let high = amount.get(stages..).unwrap_or(&[]);
        let big = self.tree(Gate::Or, m, high, dp)?;
        let mut out = Vec::with_capacity(w);
        for l in &cur {
            out.push(self.mux(m, big, fill, *l, dp)?);
        }
        Ok(out)
    }
}
