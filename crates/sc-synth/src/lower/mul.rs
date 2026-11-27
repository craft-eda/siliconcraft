//! `mul`, and the counter tree that `mul` and `add` of three or more operands share.
//!
//! Every row of a sum is a list of bits at known weights, so the operands of a sum are kept as
//! a [`Matrix`]: one column per weight, `width` columns, everything at or above `2^width`
//! dropped. A bit that is the constant 0 is not kept, and the constant 1 bits are added up in
//! one integer that is placed in the columns at the end. The matrix is reduced to two rows by a
//! Dadda tree of full adders (3:2 counters) and half adders (2:2 counters) (Dadda 1965), and the
//! two rows go to the Brent-Kung adder of [`arith`](super::arith).
//!
//! A stage of the tree reduces every column to the next height of the series 2, 3, 4, 6, 9, 13,
//! ... (each is the floor of 1.5 times the one before) that is below the tallest column. The
//! carries of a stage enter the next column of the same stage but are not themselves counted
//! again in that stage. The bits that a stage takes are the oldest of the column, so the
//! sums and carries of a stage meet in the next one.
//!
//! `mul` has three forms:
//!
//! - an operand that is a constant: canonical signed digits (Reitwiesner 1960; Avizienis 1961), so
//!   that a constant `c` is a sum of `+-(x << k)` with no two adjacent digits. A power of two is
//!   a shift (Bernstein 1986). Two digits are one adder, more go to the counter tree;
//! - both operands are sign extensions (`sext` patterns: the top bits are one literal that is
//!   not 0): the Baugh-Wooley array (Baugh and Wooley 1973) on the `n` and `k` low bits, the sign
//!   bits being the top bit of each. The sign bit rows are complemented and a constant makes up
//!   the difference, so every row is added and none is subtracted. The product is `n + k` bits
//!   wide and the bits above are copies of the top one, at most `width` columns being made;
//! - otherwise the unsigned array of the `width`-bit operands, with only the columns below
//!   `width`.

#![allow(
    clippy::many_single_char_names,
    reason = "literals read best as a, b, c, p, x"
)]

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use sc_bit::{BModuleId, Lit};
use sc_core::id::DpRegionId;
use sc_word::OpId;

use super::{Lowerer, ModState, R};

/// The bits of a sum, by weight.
pub(crate) struct Matrix {
    cols: Vec<Vec<Lit>>,
    /// The sum of the constant 1 bits, modulo `2^width`, least significant bit first.
    konst: Vec<bool>,
}

impl Matrix {
    /// An empty matrix of `width` columns.
    pub(crate) fn new(width: usize) -> Matrix {
        Matrix {
            cols: vec![Vec::new(); width],
            konst: vec![false; width],
        }
    }

    /// Adds `2^col` to the constant. A carry past the top column is dropped.
    fn add_const(&mut self, col: usize) {
        let mut c = col;
        while c < self.konst.len() {
            if !self.konst[c] {
                self.konst[c] = true;
                return;
            }
            self.konst[c] = false;
            c += 1;
        }
    }

    /// Subtracts `2^col` from the constant, modulo `2^width`.
    pub(crate) fn sub_pow(&mut self, col: usize) {
        let mut c = col;
        while c < self.konst.len() {
            if self.konst[c] {
                self.konst[c] = false;
                return;
            }
            self.konst[c] = true;
            c += 1;
        }
    }

    /// Adds the bit `l` at weight `2^col`, or, with `neg`, subtracts it: `-l 2^col` is
    /// `!l 2^col - 2^col`, a complemented bit and a borrow in the constant. A constant bit
    /// goes straight into the constant.
    pub(crate) fn put(&mut self, col: usize, l: Lit, neg: bool) {
        if col >= self.cols.len() {
            return;
        }
        if !neg {
            self.push(col, l);
        } else if l == Lit::TRUE {
            self.sub_pow(col);
        } else if l != Lit::FALSE {
            self.cols[col].push(l.not());
            self.sub_pow(col);
        }
    }

    /// Adds the bit `l` at weight `2^col`. The constant 0 and a column past the top are
    /// dropped; the constant 1 joins the constant.
    pub(crate) fn push(&mut self, col: usize, l: Lit) {
        if col >= self.cols.len() || l == Lit::FALSE {
            return;
        }
        if l == Lit::TRUE {
            self.add_const(col);
        } else {
            self.cols[col].push(l);
        }
    }
}

/// The greatest height in the Dadda series that is below `h` (for `h > 2`).
fn target(h: usize) -> usize {
    let mut d = 2;
    loop {
        let next = d * 3 / 2;
        if next >= h {
            return d;
        }
        d = next;
    }
}

/// The digits of the canonical signed form of the unsigned number `bits` (least significant
/// bit first): `(position, negative)` for each non-zero digit, no two adjacent, and the digits
/// at or above `bits.len()` dropped.
pub(crate) fn csd(bits: &[bool]) -> Vec<(usize, bool)> {
    let mut digits = Vec::new();
    let mut carry = false;
    for i in 0..bits.len() {
        let t = u8::from(bits[i]) + u8::from(carry);
        let next = bits.get(i + 1).copied().unwrap_or(false);
        match t {
            0 => carry = false,
            2 => carry = true,
            _ => {
                if next {
                    digits.push((i, true));
                    carry = true;
                } else {
                    digits.push((i, false));
                    carry = false;
                }
            }
        }
    }
    digits
}

/// The value of `l` when every bit is a constant.
pub(crate) fn const_bits(l: &[Lit]) -> Option<Vec<bool>> {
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

/// `n` when `a` is the sign extension of its low `n` bits, `n < a.len()`, with a sign that is
/// not the constant 0.
pub(crate) fn sign_width(a: &[Lit]) -> Option<usize> {
    let top = *a.last()?;
    if top == Lit::FALSE {
        return None;
    }
    let run = a.iter().rev().take_while(|l| **l == top).count();
    (run >= 2).then(|| a.len() - run + 1)
}

impl Lowerer<'_> {
    /// A full adder: the sum and the carry of `a + b + c`.
    fn full_adder(
        &mut self,
        m: BModuleId,
        a: Lit,
        b: Lit,
        c: Lit,
        dp: Option<DpRegionId>,
    ) -> R<(Lit, Lit)> {
        if c == Lit::FALSE {
            return self.half_adder(m, a, b, dp);
        }
        if c == Lit::TRUE {
            let t = self.xor(m, a, b, dp)?;
            let carry = self.or(m, a, b, dp)?;
            return Ok((t.not(), carry));
        }
        let t = self.xor(m, a, b, dp)?;
        let sum = self.xor(m, t, c, dp)?;
        let g = self.and(m, a, b, dp)?;
        let p = self.and(m, t, c, dp)?;
        let carry = self.or(m, g, p, dp)?;
        Ok((sum, carry))
    }

    /// A half adder: the sum and the carry of `a + b`.
    fn half_adder(
        &mut self,
        m: BModuleId,
        a: Lit,
        b: Lit,
        dp: Option<DpRegionId>,
    ) -> R<(Lit, Lit)> {
        Ok((self.xor(m, a, b, dp)?, self.and(m, a, b, dp)?))
    }

    /// One stage of the Dadda tree: every column of `cols` reduced to at most `d` bits.
    fn dadda_stage(
        &mut self,
        m: BModuleId,
        cols: Vec<Vec<Lit>>,
        d: usize,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Vec<Lit>>> {
        let w = cols.len();
        let mut next: Vec<Vec<Lit>> = Vec::with_capacity(w);
        let mut carries: Vec<Lit> = Vec::new();
        for bits in cols {
            let incoming = std::mem::take(&mut carries);
            let mut n = bits.len() + incoming.len();
            let mut at = 0;
            let mut sums = Vec::new();
            while n > d && bits.len() - at >= 2 {
                if n == d + 1 || bits.len() - at < 3 {
                    let (s, c) = self.half_adder(m, bits[at], bits[at + 1], dp)?;
                    self.log_cell((bits[at], bits[at + 1], Lit::FALSE), (s, c));
                    at += 2;
                    n -= 1;
                    sums.push(s);
                    carries.push(c);
                } else {
                    let (s, c) = self.full_adder(m, bits[at], bits[at + 1], bits[at + 2], dp)?;
                    self.log_cell((bits[at], bits[at + 1], bits[at + 2]), (s, c));
                    at += 3;
                    n -= 2;
                    sums.push(s);
                    carries.push(c);
                }
            }
            let mut col = bits[at..].to_vec();
            col.extend(incoming);
            col.extend(sums);
            next.push(col);
        }
        Ok(next)
    }

    /// The counter tree by arrival (Oklobdzija, Villeger and Liu 1996): the columns from the
    /// least significant one, each reduced to at most two bits. A column holds its own bits
    /// and the carries of the column below, which are all made by then. While it has more than
    /// two bits, the counter takes the three earliest by [`Lowerer::level`], ties by the
    /// literal ID: a full adder, or a half adder on the two earliest when three are left. The
    /// sum goes back into the column and the carry into the next one, so a late bit meets
    /// few counters. The two bits that stay are in order of arrival.
    fn arrival_columns(
        &mut self,
        m: BModuleId,
        cols: Vec<Vec<Lit>>,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Vec<Lit>>> {
        let w = cols.len();
        let mut next: Vec<Vec<Lit>> = Vec::with_capacity(w);
        let mut carries: Vec<Lit> = Vec::new();
        for bits in cols {
            let mut heap: BinaryHeap<Reverse<(u32, u32)>> = bits
                .into_iter()
                .chain(std::mem::take(&mut carries))
                .map(|l| Reverse((self.level(l), l.raw())))
                .collect();
            let pop = |heap: &mut BinaryHeap<Reverse<(u32, u32)>>| {
                heap.pop().map(|Reverse((_, l))| Lit::from_raw(l))
            };
            while heap.len() > 2 {
                let (Some(a), Some(b)) = (pop(&mut heap), pop(&mut heap)) else {
                    break;
                };
                let (s, c) = if heap.len() == 1 {
                    // Three bits are left: a half adder leaves two.
                    let (s, c) = self.half_adder(m, a, b, dp)?;
                    self.log_cell((a, b, Lit::FALSE), (s, c));
                    (s, c)
                } else {
                    let Some(x) = pop(&mut heap) else { break };
                    let (s, c) = self.full_adder(m, a, b, x, dp)?;
                    self.log_cell((a, b, x), (s, c));
                    (s, c)
                };
                heap.push(Reverse((self.level(s), s.raw())));
                carries.push(c);
            }
            let mut col = Vec::with_capacity(2);
            while let Some(l) = pop(&mut heap) {
                col.push(l);
            }
            next.push(col);
        }
        Ok(next)
    }

    /// The `width` low bits of the sum of the matrix: the constant is placed, the Dadda tree
    /// reduces the columns to two rows, and the Brent-Kung adder adds them.
    pub(crate) fn sum_matrix(
        &mut self,
        m: BModuleId,
        mut mat: Matrix,
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        for c in 0..mat.cols.len() {
            if mat.konst[c] {
                mat.cols[c].push(Lit::TRUE);
            }
        }
        let mut cols = mat.cols;
        if self.arrival_order {
            cols = self.arrival_columns(m, cols, dp)?;
        } else {
            let mut h = cols.iter().map(Vec::len).max().unwrap_or(0);
            while h > 2 {
                cols = self.dadda_stage(m, cols, target(h), dp)?;
                h = cols.iter().map(Vec::len).max().unwrap_or(0);
            }
        }
        let row = |k: usize| -> Vec<Lit> {
            cols.iter()
                .map(|c| c.get(k).copied().unwrap_or(Lit::FALSE))
                .collect()
        };
        let (a, b) = (row(0), row(1));
        self.note_rows(&a, &b);
        self.adder(m, &a, &b, Lit::FALSE, dp)
    }

    /// `add` of three or more operands (or one): all the bits in one matrix.
    pub(crate) fn lower_add_n(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let mut ops = Vec::with_capacity(args.len());
        for a in &args {
            ops.push(self.operand(md, *a)?);
        }
        if ops.len() == 1 {
            return Ok(ops.remove(0));
        }
        if self.log_trees {
            // The golden side: a sum that is no planned tree (chained, or too short once its
            // shifts are collected) has no log and no proof, so it must not share the counter
            // tree of the flow. It is a fold of two-operand adders.
            let mut acc = ops.remove(0);
            for o in &ops {
                acc = self.adder(md.b, &acc, o, Lit::FALSE, dp)?;
            }
            return Ok(acc);
        }
        let mut mat = Matrix::new(ops[0].len());
        for o in &ops {
            for (c, l) in o.iter().enumerate() {
                mat.push(c, *l);
            }
        }
        self.sum_matrix(md.b, mat, dp)
    }

    /// `mul`.
    pub(crate) fn lower_mul(&mut self, md: &mut ModState, op: OpId) -> R<Vec<Lit>> {
        let dp = self.word.op_dp_region(op);
        let args = self.word.op_args(op);
        let a = self.operand(md, args[0])?;
        let b = self.operand(md, args[1])?;
        let m = md.b;
        if let Some(c) = const_bits(&b) {
            return self.mul_const(m, &a, &c, dp);
        }
        if let Some(c) = const_bits(&a) {
            return self.mul_const(m, &b, &c, dp);
        }
        let w = a.len();
        if let (Some(n), Some(k)) = (sign_width(&a), sign_width(&b)) {
            return self.mul_signed(m, &a, &b, (n, k), dp);
        }
        let mut mat = Matrix::new(w);
        for (i, x) in a.iter().enumerate() {
            for (j, y) in b.iter().enumerate().take(w - i) {
                let pp = self.and(m, *x, *y, dp)?;
                mat.push(i + j, pp);
            }
        }
        self.sum_matrix(m, mat, dp)
    }

    /// The product of two sign extensions: `a` is the sign extension of its `n` low bits, `b`
    /// of its `k` low bits. The Baugh-Wooley rows are the products `a_i b_j`, with the ones
    /// that have exactly one sign bit complemented; the constant `2^(k-1) + 2^(n-1) +
    /// 2^(n+k-1)` makes up for it, modulo `2^(n+k)`. The product has `n + k` bits.
    fn mul_signed(
        &mut self,
        m: BModuleId,
        a: &[Lit],
        b: &[Lit],
        (n, k): (usize, usize),
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        let w = a.len();
        let cols = w.min(n + k);
        let mut mat = Matrix::new(cols);
        for (i, x) in a.iter().enumerate().take(n) {
            for (j, y) in b.iter().enumerate().take(k) {
                if i + j >= cols {
                    continue;
                }
                let pp = self.and(m, *x, *y, dp)?;
                let negative = (i == n - 1) != (j == k - 1);
                mat.push(i + j, if negative { pp.not() } else { pp });
            }
        }
        for c in [k - 1, n - 1, n + k - 1] {
            if c < cols {
                mat.add_const(c);
            }
        }
        let mut out = self.sum_matrix(m, mat, dp)?;
        let sign = out[cols - 1];
        out.resize(w, sign);
        Ok(out)
    }

    /// `x * c` for the constant `c`.
    fn mul_const(
        &mut self,
        m: BModuleId,
        x: &[Lit],
        c: &[bool],
        dp: Option<DpRegionId>,
    ) -> R<Vec<Lit>> {
        let w = x.len();
        let digits = csd(c);
        // `x << k`, with zeros below.
        let shifted = |k: usize| -> Vec<Lit> {
            (0..w)
                .map(|i| if i >= k { x[i - k] } else { Lit::FALSE })
                .collect()
        };
        let complement = |v: Vec<Lit>| -> Vec<Lit> { v.iter().map(|l| l.not()).collect() };
        match digits.as_slice() {
            [] => Ok(vec![Lit::FALSE; w]),
            [(k, false)] => Ok(shifted(*k)),
            [(k, true)] => {
                let zero = vec![Lit::FALSE; w];
                self.adder(m, &zero, &complement(shifted(*k)), Lit::TRUE, dp)
            }
            [(k1, false), (k2, false)] => {
                self.adder(m, &shifted(*k1), &shifted(*k2), Lit::FALSE, dp)
            }
            [(k1, false), (k2, true)] | [(k2, true), (k1, false)] => {
                self.adder(m, &shifted(*k1), &complement(shifted(*k2)), Lit::TRUE, dp)
            }
            _ => {
                let mut mat = Matrix::new(w);
                for (k, negative) in &digits {
                    let row = shifted(*k);
                    for (i, l) in row.iter().enumerate() {
                        mat.push(i, if *negative { l.not() } else { *l });
                    }
                    if *negative {
                        mat.add_const(0);
                    }
                }
                self.sum_matrix(m, mat, dp)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{csd, target};

    fn value(digits: &[(usize, bool)]) -> i128 {
        digits
            .iter()
            .map(|(k, neg)| if *neg { -(1i128 << k) } else { 1i128 << k })
            .sum()
    }

    #[test]
    fn csd_is_non_adjacent_and_exact_modulo_the_width() {
        for w in 1..=10usize {
            for c in 0..(1u32 << w) {
                let bits: Vec<bool> = (0..w).map(|i| c >> i & 1 == 1).collect();
                let d = csd(&bits);
                let modulus = 1i128 << w;
                assert_eq!(
                    value(&d).rem_euclid(modulus),
                    i128::from(c),
                    "{c:#b} at {w} bits"
                );
                for pair in d.windows(2) {
                    assert!(pair[1].0 > pair[0].0 + 1, "adjacent digits in {c:#b}");
                }
                let popcount = c.count_ones() as usize;
                assert!(d.len() <= popcount, "{c:#b}: {d:?}");
            }
        }
        // 7 is 8 - 1.
        let d = csd(&[true, true, true, false, false]);
        assert_eq!(d, [(0, true), (3, false)]);
    }

    #[test]
    fn dadda_series() {
        // The target is the largest height of the series 2, 3, 4, 6, 9, 13, 19, 28, 42, 63 below the
        // tallest column.
        let want = [
            (3, 2),
            (4, 3),
            (5, 4),
            (6, 4),
            (7, 6),
            (9, 6),
            (10, 9),
            (14, 13),
        ];
        for (h, d) in want {
            assert_eq!(target(h), d, "height {h}");
        }
        assert_eq!(target(64), 63);
        assert_eq!(target(63), 42);
    }
}
