//! The value of `*` in a named architecture.
//!
//! Every architecture computes the low `w` bits of the product of two `w`-bit operands, so the
//! choice never changes the function of the model, only its structure. The architectures:
//!
//! - [`MulArch::Array`]: one row `a & b_i` for each bit of `b`, added to the low bits by a
//!   ripple-carry adder, row by row (built in `blast::arith`).
//! - [`MulArch::DaddaBk`]: the architecture of the page "Multiplier architecture"
//!   (`design/frontend-and-synthesis/multiplier-architecture.md`), written from that page
//!   alone: partial products (Baugh-Wooley rows for two sign extensions, Baugh and Wooley
//!   1973; canonical signed digits for a constant, Reitwiesner 1960, Avizienis 1961), a Dadda
//!   counter tree (Dadda 1965) and a Brent-Kung prefix adder (Brent and Kung 1982). Synthesis
//!   builds `mul` the same way, so the two sides share every counter as an internal point.
//!
//! The section names in the comments below are those of the page.

#![allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "gate builders use the names and the index loops of the page: a, b, c, d, g, p, x"
)]

use crate::aig::{AigBuilder, Lit};

/// The architecture a `*` is built in.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum MulArch {
    /// The Dadda tree with Brent-Kung adder of the page "Multiplier architecture"; the
    /// architecture synthesis lowers `mul` in.
    #[default]
    DaddaBk,
    /// Rows of partial products added by ripple-carry adders.
    Array,
}

impl MulArch {
    /// The architecture names, as the knob `equiv.gold_mul` and the page write them.
    pub const NAMES: &'static [&'static str] = &["dadda_bk", "array"];

    /// The name of the architecture.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::DaddaBk => "dadda_bk",
            Self::Array => "array",
        }
    }

    /// The architecture of a name, `None` for an unknown name.
    #[must_use]
    pub fn from_name(name: &str) -> Option<MulArch> {
        match name {
            "dadda_bk" => Some(Self::DaddaBk),
            "array" => Some(Self::Array),
            _ => None,
        }
    }
}

/// The value bits of `a * b` (both `w` bits, `w >= 1`), `w` bits, in [`MulArch::DaddaBk`].
/// The array is built by `blast::arith`.
#[must_use]
pub fn dadda_bk(aig: &mut AigBuilder, a: &[Lit], b: &[Lit]) -> Vec<Lit> {
    Gates { aig }.dadda_bk(a, b)
}

struct Gates<'a> {
    aig: &'a mut AigBuilder,
}

/// The value of a literal that is a constant.
fn konst(l: Lit) -> Option<bool> {
    if l == Lit::FALSE {
        Some(false)
    } else if l == Lit::TRUE {
        Some(true)
    } else {
        None
    }
}

/// "The operator": `n` when `a` is a sign extension of its `n` low bits: the top bit is not
/// the constant 0 and the top `r >= 2` bits are that bit.
fn sign_width(a: &[Lit]) -> Option<usize> {
    let t = *a.last()?;
    if t == Lit::FALSE {
        return None;
    }
    let r = a.iter().rev().take_while(|l| **l == t).count();
    (r >= 2).then(|| a.len() - r + 1)
}

/// "The constant form": the canonical signed digits of `c`, `(position, negative)` in
/// ascending position.
fn digits(c: &[bool]) -> Vec<(usize, bool)> {
    let mut out = Vec::new();
    let mut y = 0u8;
    for i in 0..c.len() {
        let t = u8::from(c[i]) + y;
        let next = c.get(i + 1).copied().unwrap_or(false);
        match t {
            0 => y = 0,
            2 => y = 1,
            _ if next => {
                out.push((i, true));
                y = 1;
            }
            _ => {
                out.push((i, false));
                y = 0;
            }
        }
    }
    out
}

/// "The matrix": columns of bits in placement order and the constant `K` modulo `2^m`.
pub(super) struct Matrix {
    cols: Vec<Vec<Lit>>,
    k: Vec<bool>,
}

impl Matrix {
    pub(super) fn new(m: usize) -> Matrix {
        Matrix {
            cols: vec![Vec::new(); m],
            k: vec![false; m],
        }
    }

    /// `K = K + 2^c` modulo `2^m`.
    pub(super) fn add_const(&mut self, c: usize) {
        for bit in self.k.iter_mut().skip(c) {
            *bit = !*bit;
            if *bit {
                return;
            }
        }
    }

    /// Places the bit `l` at column `c`.
    pub(super) fn place(&mut self, c: usize, l: Lit) {
        if c >= self.cols.len() || l == Lit::FALSE {
            return;
        }
        if l == Lit::TRUE {
            self.add_const(c);
        } else {
            self.cols[c].push(l);
        }
    }

    /// `K = K - 2^c` modulo `2^m`.
    fn sub_pow(&mut self, c: usize) {
        for bit in self.k.iter_mut().skip(c) {
            if *bit {
                *bit = false;
                return;
            }
            *bit = true;
        }
    }

    /// Adds the bit `l` at column `c`, or with `neg` subtracts it: `-l 2^c` is `!l 2^c - 2^c`.
    pub(super) fn put(&mut self, c: usize, l: Lit, neg: bool) {
        if c >= self.cols.len() {
            return;
        }
        if !neg {
            self.place(c, l);
        } else if l == Lit::TRUE {
            self.sub_pow(c);
        } else if l != Lit::FALSE {
            self.cols[c].push(!l);
            self.sub_pow(c);
        }
    }
}

/// The `m` low bits of the sum of a matrix, as synthesis builds it.
pub(super) fn sum_matrix(aig: &mut AigBuilder, mat: Matrix) -> Vec<Lit> {
    Gates { aig }.sum(mat)
}

/// The partial product of two literals, folded.
pub(super) fn pp(aig: &mut AigBuilder, a: Lit, b: Lit) -> Lit {
    Gates { aig }.pp(a, b)
}

/// The canonical signed digits of a constant, `(position, negative)`.
pub(super) fn csd_digits(c: &[bool]) -> Vec<(usize, bool)> {
    digits(c)
}

/// The constant value of the bits, if all are constants.
pub(super) fn const_value(l: &[Lit]) -> Option<Vec<bool>> {
    l.iter().map(|x| konst(*x)).collect()
}

/// `n` when `a` is a sign extension of its `n` low bits (see the page).
pub(super) fn sign_w(a: &[Lit]) -> Option<usize> {
    sign_width(a)
}

impl Gates<'_> {
    fn and(&mut self, a: Lit, b: Lit) -> Lit {
        self.aig.and(a, b)
    }

    fn or(&mut self, a: Lit, b: Lit) -> Lit {
        !self.aig.and(!a, !b)
    }

    fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        let p = self.aig.and(a, !b);
        let q = self.aig.and(!a, b);
        self.or(p, q)
    }

    /// "Folding of a partial product".
    fn pp(&mut self, a: Lit, b: Lit) -> Lit {
        if a == Lit::FALSE || b == Lit::FALSE || a == !b {
            Lit::FALSE
        } else if a == Lit::TRUE || a == b {
            b
        } else if b == Lit::TRUE {
            a
        } else {
            self.and(a, b)
        }
    }

    /// "The operator": the form chosen from the literals of the operands.
    fn dadda_bk(&mut self, a: &[Lit], b: &[Lit]) -> Vec<Lit> {
        let w = a.len();
        let bits = |v: &[Lit]| -> Option<Vec<bool>> { v.iter().map(|l| konst(*l)).collect() };
        if let Some(c) = bits(b) {
            return self.const_form(a, &c);
        }
        if let Some(c) = bits(a) {
            return self.const_form(b, &c);
        }
        if let (Some(n), Some(k)) = (sign_width(a), sign_width(b)) {
            return self.baugh_wooley(a, b, n, k);
        }
        // "The unsigned form".
        let mut mat = Matrix::new(w);
        for i in 0..w {
            for j in 0..w - i {
                let p = self.pp(a[i], b[j]);
                mat.place(i + j, p);
            }
        }
        self.sum(mat)
    }

    /// "The Baugh-Wooley form".
    fn baugh_wooley(&mut self, a: &[Lit], b: &[Lit], n: usize, k: usize) -> Vec<Lit> {
        let w = a.len();
        let m = w.min(n + k);
        let mut mat = Matrix::new(m);
        for i in 0..n {
            for j in 0..k {
                if i + j >= m {
                    continue;
                }
                let p = self.pp(a[i], b[j]);
                let complement = (i == n - 1) != (j == k - 1);
                mat.place(i + j, if complement { !p } else { p });
            }
        }
        for c in [k - 1, n - 1, n + k - 1] {
            if c < m {
                mat.add_const(c);
            }
        }
        let mut out = self.sum(mat);
        let top = out[m - 1];
        out.resize(w, top);
        out
    }

    /// "The constant form": `x * c`.
    fn const_form(&mut self, x: &[Lit], c: &[bool]) -> Vec<Lit> {
        let w = x.len();
        let s = |k: usize| -> Vec<Lit> {
            (0..w)
                .map(|i| if i >= k { x[i - k] } else { Lit::FALSE })
                .collect()
        };
        let inv = |v: Vec<Lit>| -> Vec<Lit> { v.into_iter().map(|l| !l).collect() };
        let ds = digits(c);
        match ds.as_slice() {
            [] => vec![Lit::FALSE; w],
            [(k, false)] => s(*k),
            [(k, true)] => self.adder(&vec![Lit::FALSE; w], &inv(s(*k)), Lit::TRUE),
            [(k1, false), (k2, false)] => self.adder(&s(*k1), &s(*k2), Lit::FALSE),
            [(k1, false), (k2, true)] | [(k2, true), (k1, false)] => {
                self.adder(&s(*k1), &inv(s(*k2)), Lit::TRUE)
            }
            _ => {
                let mut mat = Matrix::new(w);
                for &(k, negative) in &ds {
                    for (i, l) in s(k).into_iter().enumerate() {
                        mat.place(i, if negative { !l } else { l });
                    }
                    if negative {
                        mat.add_const(0);
                    }
                }
                self.sum(mat)
            }
        }
    }

    /// "The sum of a matrix".
    fn sum(&mut self, mat: Matrix) -> Vec<Lit> {
        let Matrix { mut cols, k } = mat;
        for (col, set) in cols.iter_mut().zip(&k) {
            if *set {
                col.push(Lit::TRUE);
            }
        }
        loop {
            let h = cols.iter().map(Vec::len).max().unwrap_or(0);
            if h <= 2 {
                break;
            }
            cols = self.stage(cols, target(h));
        }
        let row = |r: usize| -> Vec<Lit> {
            cols.iter()
                .map(|c| c.get(r).copied().unwrap_or(Lit::FALSE))
                .collect()
        };
        let (r0, r1) = (row(0), row(1));
        self.adder(&r0, &r1, Lit::FALSE)
    }

    /// "One stage of the tree" with the target `d`.
    fn stage(&mut self, cols: Vec<Vec<Lit>>, d: usize) -> Vec<Vec<Lit>> {
        let mut next = Vec::with_capacity(cols.len());
        let mut carries: Vec<Lit> = Vec::new();
        for col in cols {
            let incoming = std::mem::take(&mut carries);
            let h = col.len();
            let mut n = h + incoming.len();
            let mut at = 0;
            let mut sums = Vec::new();
            while n > d && h - at >= 2 {
                if n == d + 1 || h - at < 3 {
                    let (s, c) = self.half(col[at], col[at + 1]);
                    sums.push(s);
                    carries.push(c);
                    at += 2;
                    n -= 1;
                } else {
                    let (s, c) = self.full(col[at], col[at + 1], col[at + 2]);
                    sums.push(s);
                    carries.push(c);
                    at += 3;
                    n -= 2;
                }
            }
            let mut out = col[at..].to_vec();
            out.extend(incoming);
            out.extend(sums);
            next.push(out);
        }
        next
    }

    /// A half adder: sum `x ^ y`, carry `x & y`.
    fn half(&mut self, x: Lit, y: Lit) -> (Lit, Lit) {
        (self.xor(x, y), self.and(x, y))
    }

    /// A full adder: sum `x ^ y ^ z`, carry `x & y | z & (x ^ y)`.
    fn full(&mut self, x: Lit, y: Lit, z: Lit) -> (Lit, Lit) {
        if z == Lit::TRUE {
            let t = self.xor(x, y);
            let c = self.or(x, y);
            return (!t, c);
        }
        let t = self.xor(x, y);
        let s = self.xor(t, z);
        let g = self.and(x, y);
        let p = self.and(z, t);
        (s, self.or(g, p))
    }

    /// "The adder": `a + b + cin`, `w` bits, Brent-Kung.
    fn adder(&mut self, a: &[Lit], b: &[Lit], cin: Lit) -> Vec<Lit> {
        let off = usize::from(cin != Lit::FALSE);
        let mut g: Vec<Lit> = Vec::with_capacity(a.len() + off);
        let mut p: Vec<Lit> = Vec::with_capacity(a.len() + off);
        if off == 1 {
            g.push(cin);
            p.push(Lit::FALSE);
        }
        for (&x, &y) in a.iter().zip(b) {
            g.push(self.and(x, y));
            p.push(self.xor(x, y));
        }
        let bit_p: Vec<Lit> = p[off..].to_vec();
        let m = g.len();
        let mut op = |g: &mut Vec<Lit>, p: &mut Vec<Lit>, i: usize, d: usize| {
            let t = self.and(p[i], g[i - d]);
            g[i] = self.or(g[i], t);
            p[i] = self.and(p[i], p[i - d]);
        };
        let mut d = 1;
        while d < m {
            let mut i = 2 * d - 1;
            while i < m {
                op(&mut g, &mut p, i, d);
                i += 2 * d;
            }
            d *= 2;
        }
        let mut d = 1;
        while 2 * d < m {
            d *= 2;
        }
        while d >= 1 {
            let mut i = 3 * d - 1;
            while i < m {
                op(&mut g, &mut p, i, d);
                i += 2 * d;
            }
            d /= 2;
        }
        (0..a.len())
            .map(|i| {
                let q = i + off;
                let carry = if q == 0 { Lit::FALSE } else { g[q - 1] };
                self.xor(bit_p[i], carry)
            })
            .collect()
    }
}

/// The largest number of the series 2, 3, 4, 6, 9, ... below `h` (`h > 2`).
fn target(h: usize) -> usize {
    let mut d = 2;
    while d * 3 / 2 < h {
        d = d * 3 / 2;
    }
    d
}

#[cfg(test)]
mod tests {
    use super::{digits, target};

    #[test]
    fn the_series_of_the_page() {
        let want = [
            (3, 2),
            (4, 3),
            (5, 4),
            (7, 6),
            (10, 9),
            (14, 13),
            (64, 63),
            (63, 42),
        ];
        for (h, d) in want {
            assert_eq!(target(h), d, "height {h}");
        }
    }

    #[test]
    fn signed_digits_are_exact_and_not_adjacent() {
        for w in 1..=8usize {
            for c in 0..(1u32 << w) {
                let bits: Vec<bool> = (0..w).map(|i| c >> i & 1 == 1).collect();
                let ds = digits(&bits);
                let v: i64 = ds
                    .iter()
                    .map(|&(k, neg)| if neg { -(1i64 << k) } else { 1i64 << k })
                    .sum();
                assert_eq!(v.rem_euclid(1 << w), i64::from(c), "{c:#b}");
                assert!(ds.windows(2).all(|p| p[1].0 > p[0].0 + 1), "{c:#b}");
            }
        }
        assert_eq!(digits(&[true, true, true, false]), [(0, true), (3, false)]);
    }
}
