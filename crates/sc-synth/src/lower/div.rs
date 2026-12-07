//! `divu`, `divs`, `modu` and `mods`.
//!
//! - A divisor that is the constant 0 is a don't-care in the Word IR: the result is 0 and the
//!   note `SYN0113` counts the bits. A divisor that is not constant makes no extra gates for
//!   zero: the array gives whatever it gives, and the bits are don't-care.
//! - A divisor `2^k` and a dividend with constant zero top bits are rules of the Word IR
//!   (`canonicalize`: `div_pow2_u`, `mod_pow2_u`, `div_pow2_s`, `mod_pow2_s`; `width_reduce`:
//!   `div_dividend`), not choices of this lowering.
//! - Every other form is the restoring array divider (Parhami, ch. 13 and 15), the `divider`
//!   entry of the architecture table: for each quotient bit from the top, the partial remainder is shifted left, the next bit of the
//!   dividend enters, the divisor is subtracted, and the quotient bit is 1 when the difference
//!   is not negative; then the remainder is the difference or the shifted value. Each step is
//!   one adder of `width + 2` bits, whose top sum bit is the sign.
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

use super::{Lowerer, ModState, R};
use crate::arch::{CANONICAL, DivArch};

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

    /// The quotient and remainder of the unsigned `a / d` in the architecture of the table.
    fn divider(
        &mut self,
        m: BModuleId,
        a: &[Lit],
        d: &[Lit],
        want_r: bool,
        dp: Option<DpRegionId>,
    ) -> R<(Vec<Lit>, Vec<Lit>)> {
        match CANONICAL.divider {
            DivArch::Restoring => self.restoring(m, a, d, want_r, dp),
        }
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
        // The constant 0 divisor is the one literal-constant form left here; #1699 turns it into
        // `undef` and `refine_undef`.
        if let Some(c) = const_bits(&b)
            && c.iter().all(|x| !*x)
        {
            md.div_zero_bits += w as u64;
            return Ok(vec![Lit::FALSE; w]);
        }
        if !signed {
            let (q, r) = self.divider(m, &a, &b, !quotient, dp)?;
            return Ok(if quotient { q } else { r });
        }
        let (sa, sb) = (a[w - 1], b[w - 1]);
        let abs_a = self.cond_neg(m, &a, sa, dp)?;
        let abs_b = self.cond_neg(m, &b, sb, dp)?;
        let (q, r) = self.divider(m, &abs_a, &abs_b, !quotient, dp)?;
        if quotient {
            let flip = self.xor(m, sa, sb, dp)?;
            self.cond_neg(m, &q, flip, dp)
        } else {
            self.cond_neg(m, &r, sa, dp)
        }
    }
}

/// The value of `l` when every bit is a constant. A literal pattern that is left here: the
/// constant zero divisor is turned into `undef` by #1699.
fn const_bits(l: &[Lit]) -> Option<Vec<bool>> {
    l.iter()
        .map(|x| {
            if *x == Lit::FALSE {
                Some(false)
            } else if *x == Lit::TRUE {
                Some(true)
            } else {
                None
            }
        })
        .collect()
}
