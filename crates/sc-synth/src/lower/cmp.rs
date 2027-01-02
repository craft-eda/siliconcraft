//! `icmp`: equality by XOR and a balanced OR, orderings by the carry of `a - b`.
//!
//! With `C1` the carry-out of `a + !b + 1` (that is `a >= b` unsigned) and `C0` the carry-out
//! of `a + !b` (that is `a > b` unsigned):
//!
//! - `uge = C1`, `ult = !C1`, `ugt = C0`, `ule = !C0`;
//! - signed predicates read the sign of the difference with the overflow correction
//!   (Parhami): the sign is `p ^ c` for the propagate `p` of the sign bits and the carry `c`
//!   into them, the overflow is `c ^ c_out`, and the difference is negative when
//!   `sign ^ overflow = p ^ c_out`. So `slt = p ^ C1`, `sge = !slt`, `sle = p ^ C0` and
//!   `sgt = !sle`.

#![allow(
    clippy::many_single_char_names,
    reason = "literals read best as a, b, c, p"
)]

use craft_api::diag::Diagnostic;
use craft_bit::Lit;
use craft_word::{OpId, Pred};

use super::logic::Gate;
use super::{Lowerer, ModState, R};
use crate::codes::SYN0101;

impl Lowerer<'_> {
    /// The one-bit result of `icmp`.
    pub(crate) fn lower_icmp(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let a = self.operand(md, args[0])?;
        let b = self.operand(md, args[1])?;
        let code = self.word.op_attr(op)[0];
        let Some(pred) = Pred::from_code(code) else {
            return Err(Diagnostic::new(
                SYN0101,
                format!(
                    "module {}: {op} (word.icmp) has the unknown predicate {code}",
                    self.word.module_name(md.w)
                ),
            ));
        };
        let m = md.b;
        let nb: Vec<Lit> = b.iter().map(|l| l.not()).collect();
        let res = match pred {
            Pred::Eq | Pred::Ne => {
                let mut diff = Vec::with_capacity(a.len());
                for (x, y) in a.iter().zip(&b) {
                    diff.push(self.xor(m, *x, *y, dp)?);
                }
                let any = self.tree(Gate::Or, m, &diff, dp)?;
                if pred == Pred::Ne { any } else { any.not() }
            }
            Pred::Uge | Pred::Ult => {
                let c = self.carry_out(m, &a, &nb, Lit::TRUE, dp)?;
                if pred == Pred::Uge { c } else { c.not() }
            }
            Pred::Ugt | Pred::Ule => {
                let c = self.carry_out(m, &a, &nb, Lit::FALSE, dp)?;
                if pred == Pred::Ugt { c } else { c.not() }
            }
            Pred::Slt | Pred::Sge | Pred::Sle | Pred::Sgt => {
                let cin = if matches!(pred, Pred::Slt | Pred::Sge) {
                    Lit::TRUE
                } else {
                    Lit::FALSE
                };
                let c = self.carry_out(m, &a, &nb, cin, dp)?;
                let top = a.len() - 1;
                let p = self.xor(m, a[top], nb[top], dp)?;
                let negative = self.xor(m, p, c, dp)?;
                if matches!(pred, Pred::Slt | Pred::Sle) {
                    negative
                } else {
                    negative.not()
                }
            }
        };
        Ok(vec![res])
    }
}
