//! The Booth rows of a product: the multiplier is recoded in signed digits of radix 4 or 8, each
//! digit selects one multiple of the multiplicand, and the rows go to the counter tree of
//! counter tree of the lowering like the AND rows do. This module belongs to the bench
//! ([`multipliers`](super)): the lowering cannot reach it and reads no form but the one of the
//! architecture table.
//!
//! The recoding of a two's complement multiplier `b` of `k` bits in radix `2^r` has the digits
//! `d_i = c_0 + sum_{t=1}^{r-1} 2^(t-1) c_t - 2^(r-1) c_r` with `c_t = b[r i + t - 1]`,
//! `b[-1] = 0` and `b[j] = b[k-1]` above the top, for `i < ceil(k / r)` \[@macsorley61\]. A digit
//! is in `-2^(r-1)..=2^(r-1)`: radix 4 needs the multiples `a` and `2a` (shifts), radix 8 also
//! `3a`, which is one adder.
//!
//! A row is the selected multiple of the multiplicand (a `w`-bit two's complement number,
//! `w = n + r - 1`, which holds every multiple of the digits), complemented when the digit is
//! negative, plus the carry-in `neg` at the lowest column of the row. The sign bit `s` of a row
//! weighs `-s 2^c`, which is `!s 2^c - 2^c`: a complemented bit and a borrow in the constant of
//! the matrix, so no row is sign extended \[@bewick94\]. The rows add up to the product modulo
//! `2^(columns of the matrix)`.

use craft_bit::{BModuleId, Lit};
use craft_core::id::DpRegionId;

use crate::lower::{Lowerer, Matrix, R};

/// The one-hot selects of the multiples `1..=2^(r-1)` of a digit and its sign.
struct Digit {
    /// `sel[m - 1]` is true when the magnitude of the digit is `m`.
    sel: Vec<Lit>,
    /// The digit is negative: the top bit `c_r`.
    neg: Lit,
}

/// The value of the digit for the combination `v` of `c_0..=c_r` (bit `t` of `v` is `c_t`).
fn digit_value(r: usize, v: usize) -> i64 {
    let bit = |t: usize| i64::try_from((v >> t) & 1).unwrap_or(0);
    let mut d = bit(0);
    for t in 1..r {
        d += bit(t) << (t - 1);
    }
    d - (bit(r) << (r - 1))
}

impl Lowerer<'_> {
    /// The selects of one digit from the bits `c_0..=c_r` of the multiplier. Every combination
    /// is decoded by a minterm, so both radices go through one rule.
    fn digit(
        &mut self,
        module: BModuleId,
        radix: usize,
        bits: &[Lit],
        dp: Option<DpRegionId>,
    ) -> R<Digit> {
        let mut sel = vec![Lit::FALSE; 1usize << (radix - 1)];
        for combo in 0..(1usize << (radix + 1)) {
            let mag = digit_value(radix, combo).unsigned_abs();
            if mag == 0 {
                continue;
            }
            let mut term = Lit::TRUE;
            for (pos, lit) in bits.iter().enumerate() {
                let lit = if (combo >> pos) & 1 == 1 {
                    *lit
                } else {
                    lit.not()
                };
                term = self.and(module, term, lit, dp)?;
            }
            let at = usize::try_from(mag).unwrap_or(1) - 1;
            sel[at] = self.or(module, sel[at], term, dp)?;
        }
        Ok(Digit {
            sel,
            neg: bits[radix],
        })
    }

    /// The multiples of `mcand` by magnitude (1, 2 and for radix 8 also 3 and 4), each as
    /// `width` two's complement bits.
    fn multiples(
        &mut self,
        module: BModuleId,
        mcand: &[Lit],
        radix: usize,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Vec<Lit>>> {
        let len = mcand.len();
        let width = len + radix - 1;
        let shifted = |by: usize| -> Vec<Lit> {
            (0..width)
                .map(|pos| {
                    if pos < by {
                        Lit::FALSE
                    } else {
                        mcand[(pos - by).min(len - 1)]
                    }
                })
                .collect()
        };
        let mut mult = vec![shifted(0), shifted(1)];
        if radix == 3 {
            // 3a is a + 2a on `width` bits, the modulus of the multiples.
            let triple = self.adder(module, &mult[0], &mult[1], Lit::FALSE, dp)?;
            mult.push(triple);
            mult.push(shifted(2));
        }
        Ok(mult)
    }

    /// The Booth rows of `mcand * mplier` of radix `2^radix` (`radix` is 2 or 3) in `mat`, from
    /// the two's complement operands; the number of rows placed in the matrix. The rows sum to the product modulo
    /// `2^(columns of mat)`.
    pub(super) fn booth_rows(
        &mut self,
        module: BModuleId,
        mat: &mut Matrix,
        (mcand, mplier): (&[Lit], &[Lit]),
        radix: usize,
        dp: Option<DpRegionId>,
    ) -> R<usize> {
        let width = mcand.len() + radix - 1;
        let cols = mat.width();
        let mult = self.multiples(module, mcand, radix, dp)?;
        let top = mplier.len() - 1;
        let bit_at =
            |at: isize| -> Lit { usize::try_from(at).map_or(Lit::FALSE, |at| mplier[at.min(top)]) };
        let mut placed = 0;
        for row in 0..mplier.len().div_ceil(radix) {
            let base = radix * row;
            if base >= cols {
                break;
            }
            let first = isize::try_from(base).unwrap_or(isize::MAX) - 1;
            let window: Vec<Lit> = (0..=radix)
                .map(|pos| bit_at(first + isize::try_from(pos).unwrap_or(0)))
                .collect();
            let digit = self.digit(module, radix, &window, dp)?;
            for pos in 0..width {
                let col = base + pos;
                if col >= cols {
                    break;
                }
                let mut pick = Lit::FALSE;
                for (select, multiple) in digit.sel.iter().zip(&mult) {
                    let term = self.and(module, *select, multiple[pos], dp)?;
                    pick = self.or(module, pick, term, dp)?;
                }
                let value = self.xor(module, pick, digit.neg, dp)?;
                if pos + 1 == width {
                    mat.push(col, value.not());
                    mat.sub_pow(col);
                } else {
                    mat.push(col, value);
                }
            }
            mat.push(base, digit.neg);
            placed += 1;
        }
        Ok(placed)
    }
}
