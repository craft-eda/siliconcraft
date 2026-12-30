//! Bit-blasting of arithmetic and ordering operators.
//!
//! The semantics are IEEE 1800-2023 clause 11 on the values 0, 1 and x (there is no z rail):
//!
//! - `+`, `-`, unary `-`, `*`, `/` and `%`: when any operand bit is x, every bit of the result
//!   is x (11.4.3). A division or a modulus by zero is x in every bit (11.4.3).
//! - `<`, `<=`, `>`, `>=`: the one-bit result is x when any operand bit is x (11.4.4).
//! - A signed operator (`signed: true`) reads its operands as two's complement; the operands
//!   have the width of the context already (sign or zero extension per 11.6 and 11.8.2 is a
//!   separate `Ext` node), so `+`, `-` and `*` are the same circuit for both readings.
//!
//! In [`Encoding::Dual`] the result x rail is one literal shared by every result bit. In
//! [`Encoding::Two`] the same rule runs on the operands and every result bit that is x becomes
//! a fresh free input (a division or modulus by zero is the only source with x-free operands).
//!
//! The circuits are gate by gate, and a gate is folded only where it is a constant or one of its
//! operands: ripple-carry adders (`9w - 8` gates for `+`, `9w - 7` for `-`), `*` in the
//! architecture of [`Rules::mul`] (`super::mul`: by default the Dadda tree with Brent-Kung adder
//! of synthesis; the array keeps the low `w` bits in `5w^2 - 12w + 10` gates), a ripple
//! carry-chain comparator (`4w - 3`) and a restoring divider (`12w^2 - 5w + 1` unsigned including
//! the zero test, `12w^2 + 16w - 24` signed `/`). Signed division works on magnitudes and
//! negates the result as 1800-2023 11.4.3 asks (truncation toward zero, the remainder takes
//! the sign of the first operand). `w` is the operand width.
//!
//! A `/` and a `%` on the same operands share one divider through a [`DivCache`]; the second
//! op only adds its own sign handling and zero test.

#![allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "gate builders use the names of the schematic: a, b, c, p, q, r, s, t, x, y"
)]

use std::collections::BTreeMap;

use super::logic::folded;
use super::mul::MulArch;
use super::{Encoding, Refusal, XLit};
use crate::aig::{AigBuilder, Lit};
use crate::ir::Op;
#[cfg(feature = "mutation-controls")]
use crate::rules::Mutation;
use crate::rules::Rules;

/// The dividers built so far, so that `a / b` and `a % b` cost one divider. The key is the
/// operand literals and the signedness; the value is the quotient and remainder of the
/// magnitudes (of the operands themselves when unsigned).
#[derive(Default)]
pub struct DivCache {
    dividers: BTreeMap<DivKey, QuotRem>,
}

type DivKey = (Vec<Lit>, Vec<Lit>, bool);
type QuotRem = (Vec<Lit>, Vec<Lit>);

/// Gate helpers over a builder. A gate is folded where its value is a constant or one of its operands, so
/// the bits of a sum or of a quotient that are 0 by the width of the operands are the constant: a product
/// that reads them has no rows for them, as in a netlist whose words are narrower.
struct Gates<'a> {
    aig: &'a mut AigBuilder,
}

impl Gates<'_> {
    fn and(&mut self, a: Lit, b: Lit) -> Lit {
        folded(a, b).unwrap_or_else(|| self.aig.and(a, b))
    }

    /// 1 gate.
    fn or(&mut self, a: Lit, b: Lit) -> Lit {
        !self.and(!a, !b)
    }

    /// 3 gates.
    fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        let p = self.and(a, !b);
        let q = self.and(!a, b);
        self.or(p, q)
    }

    /// `s ? t : e`, 3 gates.
    fn mux(&mut self, s: Lit, t: Lit, e: Lit) -> Lit {
        if t == e {
            return t;
        }
        let p = self.and(s, t);
        let q = self.and(!s, e);
        self.or(p, q)
    }

    /// The or of all literals that are not constant false.
    fn or_all(&mut self, lits: impl IntoIterator<Item = Lit>) -> Lit {
        let mut acc: Option<Lit> = None;
        for l in lits {
            if l == Lit::FALSE {
                continue;
            }
            acc = Some(match acc {
                None => l,
                Some(a) => self.or(a, l),
            });
        }
        acc.unwrap_or(Lit::FALSE)
    }

    /// `a + b + cin` over equal widths: the sum bits and, when asked, the carry out.
    /// Bit 0 with no carry in is a half adder.
    fn add_chain(
        &mut self,
        a: &[Lit],
        b: &[Lit],
        cin: Option<Lit>,
        carry_out: bool,
    ) -> (Vec<Lit>, Option<Lit>) {
        let mut carry = cin;
        let mut sum = Vec::with_capacity(a.len());
        for (j, (&x, &y)) in a.iter().zip(b).enumerate() {
            let need = carry_out || j + 1 < a.len();
            let axb = self.xor(x, y);
            match carry {
                None => {
                    sum.push(axb);
                    carry = need.then(|| self.and(x, y));
                }
                Some(c) => {
                    sum.push(self.xor(axb, c));
                    carry = need.then(|| {
                        let p = self.and(x, y);
                        let q = self.and(c, axb);
                        self.or(p, q)
                    });
                }
            }
        }
        (sum, carry)
    }

    /// `-a` in two's complement, `4w - 5` gates for `w >= 2`, none for `w = 1`.
    fn neg(&mut self, a: &[Lit]) -> Vec<Lit> {
        let mut out = vec![a[0]];
        let mut carry = !a[0];
        for j in 1..a.len() {
            let na = !a[j];
            out.push(self.xor(na, carry));
            if j + 1 < a.len() {
                carry = self.and(na, carry);
            }
        }
        out
    }

    /// `a >= b` unsigned, the carry out of `a + !b + 1`: `4w - 3` gates.
    fn uge(&mut self, a: &[Lit], b: &[Lit]) -> Lit {
        let mut c = Lit::TRUE;
        for (j, (&x, &y)) in a.iter().zip(b).enumerate() {
            let ny = !y;
            let o = self.or(x, ny);
            c = if j == 0 {
                o
            } else {
                let p = self.and(x, ny);
                let q = self.and(c, o);
                self.or(p, q)
            };
        }
        c
    }

    /// `a * b` keeping the low `w` bits, `5w^2 - 12w + 10` gates for `w >= 2`.
    fn mul(&mut self, a: &[Lit], b: &[Lit]) -> Vec<Lit> {
        let w = a.len();
        let mut acc: Vec<Lit> = a.iter().map(|&x| self.and(x, b[0])).collect();
        for (i, &bi) in b.iter().enumerate().skip(1) {
            let row: Vec<Lit> = a[..w - i].iter().map(|&x| self.and(x, bi)).collect();
            let (s, _) = self.add_chain(&acc[i..], &row, None, false);
            acc[i..].copy_from_slice(&s);
        }
        acc
    }

    /// Restoring division of unsigned values: quotient and remainder, `12w^2 - 6w + 2` gates. With
    /// a zero divisor the result is all ones and `a`; the caller overrides it.
    fn udivmod(&mut self, a: &[Lit], b: &[Lit]) -> (Vec<Lit>, Vec<Lit>) {
        let w = a.len();
        let mut nb: Vec<Lit> = b.iter().map(|&l| !l).collect();
        nb.push(Lit::TRUE);
        let mut r = vec![Lit::FALSE; w];
        let mut q = vec![Lit::FALSE; w];
        for i in (0..w).rev() {
            let mut t = Vec::with_capacity(w + 1);
            t.push(a[i]);
            t.extend_from_slice(&r);
            let (diff, ge) = self.add_chain(&t, &nb, Some(Lit::TRUE), true);
            let ge = ge.unwrap_or(Lit::FALSE);
            q[i] = ge;
            r = (0..w).map(|j| self.mux(ge, diff[j], t[j])).collect();
        }
        (q, r)
    }

    /// `s ? -a : a`.
    fn abs_if(&mut self, s: Lit, a: &[Lit]) -> Vec<Lit> {
        let n = self.neg(a);
        a.iter().zip(&n).map(|(&p, &m)| self.mux(s, m, p)).collect()
    }
}

/// Whether the seeded fault "x only in the low bits" is on.
#[cfg(feature = "mutation-controls")]
fn low_bits_only(rules: Rules) -> bool {
    rules.mutation() == Some(Mutation::ArithXOnlyLowBits)
}

#[cfg(not(feature = "mutation-controls"))]
fn low_bits_only(_rules: Rules) -> bool {
    false
}

/// Whether the seeded fault "an ordering of equal operands is x" is on.
#[cfg(feature = "mutation-controls")]
fn equal_is_x(rules: Rules) -> bool {
    rules.mutation() == Some(Mutation::RelationalEqualIsX)
}

#[cfg(not(feature = "mutation-controls"))]
fn equal_is_x(_rules: Rules) -> bool {
    false
}

/// Blasts one node of this class: the operand bits, bit 0 first, and the result width.
///
/// # Errors
///
/// An internal refusal for an op this blaster does not handle (the shifts and the equality
/// family belong to [`super::logic`]) and for operands whose widths do not fit the op.
pub fn blast(
    op: &Op,
    args: &[&[XLit]],
    width: u32,
    enc: Encoding,
    rules: &Rules,
    aig: &mut AigBuilder,
) -> Result<Vec<XLit>, Refusal> {
    blast_shared(op, args, width, enc, rules, &mut DivCache::default(), aig)
}

/// [`blast`] with a divider cache that outlives the call, so that a `/` and a `%` on the same
/// operands share one divider.
///
/// # Errors
///
/// As [`blast`].
pub fn blast_shared(
    op: &Op,
    args: &[&[XLit]],
    width: u32,
    enc: Encoding,
    rules: &Rules,
    cache: &mut DivCache,
    aig: &mut AigBuilder,
) -> Result<Vec<XLit>, Refusal> {
    let bad = |m: String| Refusal::internal("arith", m);
    let unary = matches!(op, Op::Neg);
    let want = if unary { 1 } else { 2 };
    if !matches!(
        op,
        Op::Add
            | Op::Sub
            | Op::Neg
            | Op::Mul
            | Op::Div { .. }
            | Op::Mod { .. }
            | Op::Lt { .. }
            | Op::Le { .. }
            | Op::Gt { .. }
            | Op::Ge { .. }
    ) {
        return Err(bad(format!("the arith blaster does not handle {op:?} yet")));
    }
    if args.len() != want
        || args
            .iter()
            .any(|a| a.is_empty() || a.len() != args[0].len())
    {
        return Err(bad(format!(
            "{op:?} needs {want} operand(s) of one nonzero width"
        )));
    }
    let w = args[0].len();
    let relational = matches!(
        op,
        Op::Lt { .. } | Op::Le { .. } | Op::Gt { .. } | Op::Ge { .. }
    );
    let out_w = if relational { 1 } else { w };
    if usize::try_from(width).ok() != Some(out_w) {
        return Err(bad(format!(
            "{op:?} on {w} bit operands has a result of {out_w} bits, not {width}"
        )));
    }
    let mut g = Gates { aig };
    let v: Vec<Vec<Lit>> = args
        .iter()
        .map(|a| a.iter().map(|b| b.v).collect())
        .collect();
    let mut xall = g.or_all(args.iter().flat_map(|a| a.iter().map(|b| b.x)));
    let (a, b) = (&v[0], v.get(1));
    let res: Vec<Lit> = match (op, b) {
        (Op::Add, Some(b)) => g.add_chain(a, b, None, false).0,
        (Op::Sub, Some(b)) => {
            let nb: Vec<Lit> = b.iter().map(|&l| !l).collect();
            g.add_chain(a, &nb, Some(Lit::TRUE), false).0
        }
        (Op::Neg, _) => g.neg(a),
        (Op::Mul, Some(b)) => match rules.mul() {
            MulArch::Array => g.mul(a, b),
            MulArch::DaddaBk => super::mul::dadda_bk(g.aig, a, b),
        },
        (Op::Div { signed } | Op::Mod { signed }, Some(b)) => {
            let nonzero = g.or_all(b.iter().copied());
            xall = g.or(xall, !nonzero);
            let div = matches!(op, Op::Div { .. });
            let key = (a.clone(), b.clone(), *signed);
            let signs = (a[w - 1], b[w - 1]);
            let (q, r) = if let Some(qr) = cache.dividers.get(&key) {
                qr.clone()
            } else {
                let qr = if *signed {
                    let ma = g.abs_if(signs.0, a);
                    let mb = g.abs_if(signs.1, b);
                    g.udivmod(&ma, &mb)
                } else {
                    g.udivmod(a, b)
                };
                cache.dividers.insert(key, qr.clone());
                qr
            };
            match (*signed, div) {
                (true, true) => {
                    let sq = g.xor(signs.0, signs.1);
                    g.abs_if(sq, &q)
                }
                (true, false) => g.abs_if(signs.0, &r),
                (false, true) => q,
                (false, false) => r,
            }
        }
        (
            Op::Lt { signed } | Op::Le { signed } | Op::Gt { signed } | Op::Ge { signed },
            Some(b),
        ) => {
            let flip = |s: &[Lit]| -> Vec<Lit> {
                let mut s = s.to_vec();
                if *signed {
                    s[w - 1] = !s[w - 1];
                }
                s
            };
            let (fa, fb) = (flip(a), flip(b));
            let r = match op {
                Op::Lt { .. } => !g.uge(&fa, &fb),
                Op::Le { .. } => g.uge(&fb, &fa),
                Op::Gt { .. } => !g.uge(&fb, &fa),
                _ => g.uge(&fa, &fb),
            };
            if equal_is_x(*rules) {
                let mut same = Lit::TRUE;
                for (&p, &q) in a.iter().zip(b) {
                    let d = g.xor(p, q);
                    same = g.and(same, !d);
                }
                xall = g.or(xall, same);
            }
            vec![r]
        }
        _ => return Err(bad(format!("{op:?} has no operands"))),
    };
    let low_only = low_bits_only(*rules) && !relational;
    let mut out = Vec::with_capacity(out_w);
    for (i, &r) in res.iter().enumerate() {
        let x = if low_only && i >= w.div_ceil(2) {
            Lit::FALSE
        } else {
            xall
        };
        out.push(match enc {
            Encoding::Dual => XLit { v: r, x },
            Encoding::Two if x == Lit::FALSE => XLit::defined(r),
            Encoding::Two => {
                let free = g.aig.input(format!("arith_free_{}", g.aig.num_inputs()));
                XLit::defined(g.mux(x, free, r))
            }
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The value bits of `op` on `a` and `b`, 32 bits wide.
    fn value(aig: &mut AigBuilder, op: &Op, a: &[Lit], b: &[Lit]) -> Vec<Lit> {
        let [a, b] = [a, b].map(|v| {
            let mut v: Vec<XLit> = v.iter().copied().map(XLit::defined).collect();
            v.resize(32, XLit::defined(Lit::FALSE));
            v
        });
        let r = blast(op, &[&a, &b], 32, Encoding::Dual, &Rules::exact(), aig);
        r.unwrap().iter().map(|x| x.v).collect()
    }

    /// The bits that are 0 by the width of the operands are the constant, so a product that reads them has the
    /// rows of the narrow one.
    #[test]
    fn the_top_bits_of_narrow_operands_are_the_constant() {
        let mut aig = AigBuilder::new();
        let a: Vec<Lit> = (0..16).map(|i| aig.input(format!("a{i}"))).collect();
        let b: Vec<Lit> = (0..8).map(|i| aig.input(format!("b{i}"))).collect();
        let power: Vec<Lit> = (0..8).map(|i| Lit::from_raw(u32::from(i == 7))).collect();
        let q = value(&mut aig, &Op::Div { signed: false }, &a, &power);
        assert_eq!(q[..9], a[7..]);
        assert!(q[9..].iter().all(|l| *l == Lit::FALSE));
        let r = value(&mut aig, &Op::Mod { signed: false }, &a, &power);
        assert_eq!(r[..7], a[..7]);
        assert!(r[7..].iter().all(|l| *l == Lit::FALSE));
        for op in [Op::Add, Op::Mul] {
            let s = value(&mut aig, &op, &q, &b);
            let bits = if op == Op::Add { 10 } else { 17 };
            assert!(!s[..bits].contains(&Lit::FALSE), "{op:?}");
            assert!(s[bits..].iter().all(|l| *l == Lit::FALSE), "{op:?}");
        }
    }
}
