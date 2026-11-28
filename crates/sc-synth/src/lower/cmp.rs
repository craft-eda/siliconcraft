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

use sc_api::diag::Diagnostic;
use sc_bit::Lit;
use sc_word::{OpId, OpKind, Pred, WModuleId, decoder_groups};

use super::logic::Gate;
use super::{Lowerer, ModState, R};
use crate::codes::SYN0101;

/// A fault of the decoder sharing that the tests put in, so that their oracle must reject it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DecoderFault {
    /// The lowest bit of the first field has the wrong polarity.
    Polarity,
    /// The second field takes the field value of the first one.
    SharedTerm,
}

/// An `eq` built through predecoders: the fields of the value and the constant.
#[derive(Clone, Debug)]
pub(crate) struct DecoderPlan {
    pub(crate) split: Vec<(u32, u32)>,
    pub(crate) value: u64,
    pub(crate) x_first: bool,
}

impl Lowerer<'_> {
    /// Finds the `eq` ops of the module that are built through shared predecoders.
    pub(crate) fn plan_decoders(&mut self, _wm: WModuleId, body: &[OpId]) {
        self.decoders.clear();
        if !self.decoder_sharing {
            return;
        }
        let ops: Vec<OpId> = body
            .iter()
            .copied()
            .filter(|o| self.word.op_kind(*o) == OpKind::Icmp)
            .collect();
        for g in decoder_groups(self.word, &ops) {
            if !g.shared() {
                continue;
            }
            for m in &g.members {
                self.decoders.insert(
                    m.op,
                    DecoderPlan {
                        split: g.split.clone(),
                        value: m.value,
                        x_first: m.x_first,
                    },
                );
            }
        }
    }

    /// The `eq` of a value with a constant as the AND of its field terms. The terms are gates
    /// that the hash shares among the constants of a group.
    fn lower_decoded(
        &mut self,
        md: &mut ModState,
        plan: &DecoderPlan,
        x: &[Lit],
        dp: Option<sc_core::id::DpRegionId>,
    ) -> R<Lit> {
        let mut terms = Vec::with_capacity(plan.split.len());
        for (fi, (lo, fw)) in plan.split.iter().enumerate() {
            let mut lits = Vec::with_capacity(*fw as usize);
            for i in *lo..lo + fw {
                let mut bit = (plan.value >> i) & 1 == 1;
                if self.decoder_fault == Some(DecoderFault::Polarity) && fi == 0 && i == *lo {
                    bit = !bit;
                }
                if self.decoder_fault == Some(DecoderFault::SharedTerm) && fi == 1 {
                    bit = (plan.value >> (i - lo)) & 1 == 1;
                }
                let l = x[i as usize];
                lits.push(if bit { l } else { l.not() });
            }
            terms.push(self.tree(Gate::And, md.b, &lits, dp)?);
        }
        self.tree(Gate::And, md.b, &terms, dp)
    }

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
        if let Some(plan) = self.decoders.get(&op).cloned()
            && dp.is_none()
        {
            let x = if plan.x_first { &a } else { &b };
            let r = self.lower_decoded(md, &plan, x, dp)?;
            return Ok(vec![r]);
        }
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
