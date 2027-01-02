//! Ops that move bits: constants, extracts, `concat`, `replicate` and extensions.
//! They make no node.

use craft_bit::Lit;
use craft_word::{OpId, OpKind, ValueId};

use super::{Lowerer, ModState, R};

impl Lowerer<'_> {
    /// The literals of `const`, `extract`, `concat`, `replicate`, `zext` and `sext`.
    pub(crate) fn lower_bits(&mut self, md: &mut ModState, op: OpId, kind: OpKind) -> R<Vec<Lit>> {
        self.bit_lits(md, op, kind)
    }

    fn bit_lits(&mut self, md: &mut ModState, op: OpId, kind: OpKind) -> R<Vec<Lit>> {
        let width = self
            .word
            .value_width(ValueId::new(self.word.op_results(op).start));
        let args = self.word.op_args(op);
        match kind {
            OpKind::Const => {
                let bits = self.word.const_bits(op);
                Ok((0..width)
                    .map(|k| if bits.bit(k) { Lit::TRUE } else { Lit::FALSE })
                    .collect())
            }
            OpKind::Extract => {
                let a = self.operand(md, args[0])?;
                let low = self.word.op_attr(op)[0] as usize;
                Ok(a[low..low + width as usize].to_vec())
            }
            OpKind::Concat => {
                // The first operand is the most significant.
                let mut out = Vec::with_capacity(width as usize);
                for v in args.iter().rev() {
                    out.extend(self.operand(md, *v)?);
                }
                Ok(out)
            }
            OpKind::Replicate => {
                let a = self.operand(md, args[0])?;
                let count = self.word.op_attr(op)[0] as usize;
                let mut out = Vec::with_capacity(a.len() * count);
                for _ in 0..count {
                    out.extend_from_slice(&a);
                }
                Ok(out)
            }
            _ => {
                let mut out = self.operand(md, args[0])?;
                let fill = if kind == OpKind::Sext {
                    out.last().copied().unwrap_or(Lit::FALSE)
                } else {
                    Lit::FALSE
                };
                out.resize(width as usize, fill);
                Ok(out)
            }
        }
    }
}
