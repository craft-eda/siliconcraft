//! Division and remainder by a constant power of two: the rules `div_pow2_u`, `mod_pow2_u`,
//! `div_pow2_s` and `mod_pow2_s` of the canonicalization.
//!
//! - Unsigned. `divu(a, 2^k)` is `zext(extract(a, k, w - k))` and `modu(a, 2^k)` is
//!   `zext(extract(a, 0, k))`.
//! - Signed. `divs` and `mods` round toward zero, so a negative dividend gets the bias
//!   `2^k - 1` before the arithmetic shift (Warren, Hacker's Delight, ch. 10, key warren12 in docs/references.toml):
//!   `t = a + (a < 0 ? 2^k - 1 : 0)`, `divs(a, 2^k) = t >>s k`, and `mods(a, 2^k) = a - (t with
//!   its low `k` bits cleared)`. The sum cannot wrap: the bias is added to a negative value only.
//!   The divisor must be positive, so `k + 1 < w`; the constant `2^(w-1)` is the most negative
//!   value, and a divisor of one bit is `-1`. Both stay.
//! - A divisor of 1 is the dividend (quotient) or 0 (remainder).
//!
//! The divisor 0 is not decided here. A rule never changes a node with a region tag (the node
//! is frozen).

use crate::bits::Bits;
use crate::op::OpKind;

use super::{FoldGraph, FoldMutation, Out, Rule, Term, zeros};

/// The exponent `k` when `c` is the single bit `2^k`.
fn power_of_two(c: &Bits) -> Option<u32> {
    let mut ones = (0..c.width()).filter(|i| c.bit(*i));
    let k = ones.next()?;
    ones.next().is_none().then_some(k)
}

impl FoldGraph {
    /// `divu`, `modu`, `divs` and `mods` by a constant `2^k`.
    pub(super) fn fold_div_pow2(&mut self, t: &Term) -> Option<(Rule, Out)> {
        let (a, w) = (t.args[0], t.width);
        let k = power_of_two(self.cb(t.args[1])?)?;
        let signed = matches!(t.kind, OpKind::DivS | OpKind::ModS);
        let quotient = matches!(t.kind, OpKind::DivU | OpKind::DivS);
        let rule = match t.kind {
            OpKind::DivU => Rule::DivPow2U,
            OpKind::ModU => Rule::ModPow2U,
            OpKind::DivS => Rule::DivPow2S,
            _ => Rule::ModPow2S,
        };
        if signed && k + 1 >= w {
            return None;
        }
        if k == 0 {
            return Some((
                rule,
                if quotient {
                    Out::Node(a)
                } else {
                    Out::Const(zeros(w))
                },
            ));
        }
        let off = |g: &FoldGraph, m: FoldMutation, at: u32| {
            if g.mutated(m) && at + 1 < w {
                at + 1
            } else {
                at
            }
        };
        let out = match (signed, quotient) {
            (false, true) => {
                let k = off(self, FoldMutation::DivPow2UOff, k);
                let hi = self.mk(Term::extract(a, k, w - k), None);
                Term::new(OpKind::Zext, [0, 0], w, vec![hi])
            }
            (false, false) => {
                let mut n = k;
                if self.mutated(FoldMutation::ModPow2UOff) {
                    n += 1;
                }
                let lo = self.mk(Term::extract(a, 0, n.min(w)), None);
                Term::new(OpKind::Zext, [0, 0], w, vec![lo])
            }
            (true, _) => {
                let (no_bias, shift_off) = if quotient {
                    (FoldMutation::DivPow2SNoBias, FoldMutation::DivPow2SOff)
                } else {
                    (FoldMutation::ModPow2SNoBias, FoldMutation::ModPow2SOff)
                };
                let sum = if self.mutated(no_bias) {
                    a
                } else {
                    let sign = self.mk(Term::extract(a, w - 1, 1), None);
                    let fill = self.mk(Term::new(OpKind::Replicate, [k, 0], k, vec![sign]), None);
                    let bias = self.mk(Term::new(OpKind::Zext, [0, 0], w, vec![fill]), None);
                    self.mk(Term::nary(OpKind::Add, w, vec![a, bias]), None)
                };
                let s = off(self, shift_off, k);
                let hi = self.mk(Term::extract(sum, s, w - s), None);
                if quotient {
                    Term::new(OpKind::Sext, [0, 0], w, vec![hi])
                } else {
                    let z = self.konst(zeros(s));
                    let cleared = self.mk(Term::nary(OpKind::Concat, w, vec![hi, z]), None);
                    Term::nary(OpKind::Sub, w, vec![a, cleared])
                }
            }
        };
        Some((rule, Out::Term(out)))
    }
}
