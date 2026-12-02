//! `divu`, `divs`, `modu` and `mods`.
//!
//! - A divisor that is the constant 0 is a don't-care in the Word IR: the result is 0 and the
//!   note `SYN0113` counts the bits. A divisor that is not constant makes no extra gates for
//!   zero: the array gives whatever it gives, and the bits are don't-care.
//! - `divu` and `modu` by `2^k` are an extract: the quotient is `a >> k` and the remainder the
//!   low `k` bits.
//! - `divs` and `mods` by `2^k` (a positive power of two) round toward zero with a sign bias
//!   (our own derivation): `t = a + (2^k - 1)` when `a` is negative, else `a`; the quotient is the
//!   arithmetic shift `t >>s k`, and the remainder is `a - (q << k)`. The sum cannot overflow.
//! - Any other divisor goes through the restoring array divider (Parhami, ch. 13 and 15): for
//!   each quotient bit from the top, the partial remainder is shifted left, the next bit of the
//!   dividend enters, the divisor is subtracted, and the quotient bit is 1 when the difference
//!   is not negative; then the remainder is the difference or the shifted value. Each step is
//!   one adder of `width + 2` bits, whose top sum bit is the sign.
//! - `divu` and `modu` of a dividend whose top bits are constant zeros (a zero extension, as
//!   `crate::narrow` makes for a guarded dividend) use an array of the low `k` bits only: a
//!   divisor with a 1 above bit `k - 1` gives the quotient 0 and the remainder `a`, any other
//!   divisor is divided on its low `k` bits.
//! - Signed division works on the absolute values: `divs` negates the quotient when the signs
//!   of the operands differ, `mods` gives the remainder the sign of the dividend. The most
//!   negative value divided by -1 has the absolute value `2^(w-1)`, which is the most negative
//!   value again: the quotient wraps as the Word IR defines.

#![allow(
    clippy::many_single_char_names,
    reason = "literals read best as a, b, d, q, r, s"
)]

use sc_bit::{BModuleId, Lit};
use sc_core::id::DpRegionId;
use sc_word::{OpId, OpKind};

use super::logic::Gate;
use super::mul::const_bits;
use super::{Lowerer, ModState, R};

/// The exponent `k` when the constant is `2^k`.
fn power_of_two(bits: &[bool]) -> Option<usize> {
    let mut ones = bits.iter().enumerate().filter(|(_, b)| **b);
    let (k, _) = ones.next()?;
    ones.next().is_none().then_some(k)
}

impl Lowerer<'_> {
    /// `s ? -x : x`.
    fn cond_neg(&mut self, m: BModuleId, x: &[Lit], s: Lit, dp: Option<DpRegionId>) -> R<Vec<Lit>> {
        let mut flipped = Vec::with_capacity(x.len());
        for l in x {
            flipped.push(self.xor(m, *l, s, dp)?);
        }
        let zero = vec![Lit::FALSE; x.len()];
        self.adder(m, &flipped, &zero, s, dp)
    }

    /// The quotient and remainder of the unsigned `a / d` by the restoring array. The
    /// remainder is only made when `want_r`.
    fn restoring(
        &mut self,
        m: BModuleId,
        a: &[Lit],
        d: &[Lit],
        want_r: bool,
        dp: Option<DpRegionId>,
    ) -> R<(Vec<Lit>, Vec<Lit>)> {
        let w = a.len();
        let mut r = vec![Lit::FALSE; w];
        let mut q = vec![Lit::FALSE; w];
        // The divisor complemented, on `w + 2` positions: it is zero-extended, so the two top
        // positions are ones.
        let mut nd: Vec<Lit> = d.iter().map(|l| l.not()).collect();
        nd.extend([Lit::TRUE, Lit::TRUE]);
        for i in (0..w).rev() {
            // The shifted remainder with the next bit of the dividend: `w + 1` bits, and a
            // zero above them for the sign of the difference.
            let mut s = Vec::with_capacity(w + 2);
            s.push(a[i]);
            s.extend_from_slice(&r);
            s.push(Lit::FALSE);
            let diff = self.adder(m, &s, &nd, Lit::TRUE, dp)?;
            let qi = diff[w + 1].not();
            q[i] = qi;
            if i > 0 || want_r {
                let mut next = Vec::with_capacity(w);
                for k in 0..w {
                    next.push(self.mux(m, qi, diff[k], s[k], dp)?);
                }
                r = next;
            }
        }
        Ok((q, r))
    }

    /// `divu`, `divs`, `modu` and `mods`.
    pub(crate) fn lower_div(&mut self, md: &mut ModState, op: OpId, kind: OpKind) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let a = self.operand(md, args[0])?;
        let b = self.operand(md, args[1])?;
        let m = md.b;
        let w = a.len();
        let signed = matches!(kind, OpKind::DivS | OpKind::ModS);
        let quotient = matches!(kind, OpKind::DivU | OpKind::DivS);
        if let Some(c) = const_bits(&b) {
            if c.iter().all(|x| !*x) {
                md.div_zero_bits += w as u64;
                return Ok(vec![Lit::FALSE; w]);
            }
            if let Some(k) = power_of_two(&c) {
                if !signed {
                    return Ok(if quotient {
                        (0..w)
                            .map(|i| a.get(i + k).copied().unwrap_or(Lit::FALSE))
                            .collect()
                    } else {
                        (0..w)
                            .map(|i| if i < k { a[i] } else { Lit::FALSE })
                            .collect()
                    });
                }
                if k + 1 < w {
                    return self.signed_pow2(m, &a, k, quotient, dp);
                }
            }
        }
        if !signed {
            return self.unsigned(m, &a, &b, quotient, dp);
        }
        let (sa, sb) = (a[w - 1], b[w - 1]);
        let abs_a = self.cond_neg(m, &a, sa, dp)?;
        let abs_b = self.cond_neg(m, &b, sb, dp)?;
        let (q, r) = self.restoring(m, &abs_a, &abs_b, !quotient, dp)?;
        if quotient {
            let flip = self.xor(m, sa, sb, dp)?;
            self.cond_neg(m, &q, flip, dp)
        } else {
            self.cond_neg(m, &r, sa, dp)
        }
    }

    /// `divu` or `modu` of `a` by `b`. When the top bits of `a` are constant zeros, only its
    /// low `k` bits can be 1: a divisor with a 1 above bit `k - 1` is larger than `a`, so the
    /// quotient is 0 and the remainder `a`; any other divisor fits in `k` bits, and a `k`-bit
    /// array gives the quotient and remainder. A divisor of 0 is don't-care either way.
    fn unsigned(
        &mut self,
        m: BModuleId,
        a: &[Lit],
        b: &[Lit],
        quotient: bool,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        let w = a.len();
        let k = a
            .iter()
            .rposition(|l| *l != Lit::FALSE)
            .map_or(0, |i| i + 1);
        if k == w {
            let (q, r) = self.restoring(m, a, b, !quotient, dp)?;
            return Ok(if quotient { q } else { r });
        }
        let mut out = vec![Lit::FALSE; w];
        if k == 0 {
            return Ok(out);
        }
        let big = self.tree(Gate::Or, m, &b[k..], dp)?;
        let (q, r) = self.restoring(m, &a[..k], &b[..k], !quotient, dp)?;
        for i in 0..k {
            out[i] = if quotient {
                self.and(m, q[i], big.not(), dp)?
            } else {
                self.mux(m, big, a[i], r[i], dp)?
            };
        }
        Ok(out)
    }

    /// `divs` or `mods` of `a` by the positive power of two `2^k`, `k + 1 < width`.
    fn signed_pow2(
        &mut self,
        m: BModuleId,
        a: &[Lit],
        k: usize,
        quotient: bool,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        let w = a.len();
        if k == 0 {
            return Ok(if quotient {
                a.to_vec()
            } else {
                vec![Lit::FALSE; w]
            });
        }
        let sign = a[w - 1];
        let bias: Vec<Lit> = (0..w)
            .map(|i| if i < k { sign } else { Lit::FALSE })
            .collect();
        let t = self.adder(m, a, &bias, Lit::FALSE, dp)?;
        if quotient {
            return Ok((0..w)
                .map(|i| t.get(i + k).copied().unwrap_or(t[w - 1]))
                .collect());
        }
        // The remainder: `a` minus `t` with the low `k` bits cleared.
        let cleared: Vec<Lit> = (0..w)
            .map(|i| if i < k { Lit::TRUE } else { t[i].not() })
            .collect();
        self.adder(m, a, &cleared, Lit::TRUE, dp)
    }
}
