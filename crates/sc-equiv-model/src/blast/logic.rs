//! Bit-blasting of logic operators.
//!
//! Values are 0, 1 and x on two rails (a value rail and an x rail per bit), no z rail: the
//! synthesis reading of IEEE 1364.1-2002 clause 5.5 (p. 14) with the operator semantics of
//! IEEE 1800-2023: bitwise operators (11.4.8, Tables 11-13 to 11-17), reductions (11.4.9),
//! logical operators (11.4.7), equality operators (11.4.5 and 11.4.6), shifts (11.4.10), the
//! conditional operator (11.4.11, Table 11-20) and bit and part selects (11.5.1). `===` and
//! `!==` are `==` and `!=` (a run-time value is never a real x). The value rail of a bit whose
//! x rail is 1 is not meaningful. A constant z never reaches this blaster as a value: `comb`
//! refuses a z that reaches real logic, and a z in a wildcard is in a mask or a pattern.
//!
//! [`Encoding::Two`] runs the same rules on operands whose x rail is `Lit::FALSE`; every result
//! bit that keeps a non-constant x rail (a constant with an x or z bit, a dynamic slice part
//! outside the value) becomes a fresh free input, so the implementation side is two-valued.
//!
//! A `case`, `casez`, `casex` or `case inside` ([`Op::Select`], wildcards as per-label masks, IEEE
//! 1364.1-2002 B.8 and B.9) is one n-way select. With a defined selector the first item whose
//! label equals the selector wins. With an x bit in the selector the result merges the values
//! of the items that some value of the x bits takes (an item shadowed by an earlier identical
//! label is never taken), and the default value only if some value of the x bits matches no
//! label. This is the gold rule of spec section 3.5 (an x condition merges every branch it can
//! select), not the `===` matching of IEEE 1800-2023 12.5 (which takes the default).

#![allow(
    clippy::many_single_char_names,
    reason = "bits a, b, s, t, e, v, x are the names of the rules"
)]

use std::collections::{BTreeMap, HashMap};

use super::{Encoding, Refusal, XLit};
use crate::aig::{AigBuilder, Lit};
use crate::ir::{Base, Bit4, Op, SelectForm};
use crate::rules::Rules;

/// A graph builder with constant folding and structural sharing.
struct G<'a> {
    aig: &'a mut AigBuilder,
    ands: HashMap<(u32, u32), Lit>,
}

impl G<'_> {
    fn and(&mut self, a: Lit, b: Lit) -> Lit {
        if a == Lit::FALSE || b == Lit::FALSE || a == !b {
            return Lit::FALSE;
        }
        if a == Lit::TRUE || a == b {
            return b;
        }
        if b == Lit::TRUE {
            return a;
        }
        let key = (a.raw().min(b.raw()), a.raw().max(b.raw()));
        if let Some(&l) = self.ands.get(&key) {
            return l;
        }
        let l = self.aig.and(a, b);
        self.ands.insert(key, l);
        l
    }

    fn or(&mut self, a: Lit, b: Lit) -> Lit {
        !self.and(!a, !b)
    }

    fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        let l = self.and(a, !b);
        let r = self.and(!a, b);
        self.or(l, r)
    }

    fn mux(&mut self, s: Lit, t: Lit, e: Lit) -> Lit {
        if s == Lit::TRUE || t == e {
            return t;
        }
        if s == Lit::FALSE {
            return e;
        }
        let l = self.and(s, t);
        let r = self.and(!s, e);
        self.or(l, r)
    }

    fn and_all(&mut self, bits: impl IntoIterator<Item = Lit>) -> Lit {
        bits.into_iter().fold(Lit::TRUE, |acc, b| self.and(acc, b))
    }

    fn or_all(&mut self, bits: impl IntoIterator<Item = Lit>) -> Lit {
        bits.into_iter().fold(Lit::FALSE, |acc, b| self.or(acc, b))
    }

    fn xor_all(&mut self, bits: impl IntoIterator<Item = Lit>) -> Lit {
        bits.into_iter().fold(Lit::FALSE, |acc, b| self.xor(acc, b))
    }

    fn free(&mut self) -> Lit {
        let n = self.aig.num_inputs();
        self.aig.input(format!("free{n}"))
    }

    fn is1(&mut self, b: XLit) -> Lit {
        self.and(b.v, !b.x)
    }

    fn is0(&mut self, b: XLit) -> Lit {
        self.and(!b.v, !b.x)
    }

    /// Bitwise choice between two bits on a defined select.
    fn mux_bit(&mut self, s: Lit, t: XLit, e: XLit) -> XLit {
        XLit {
            v: self.mux(s, t.v, e.v),
            x: self.mux(s, t.x, e.x),
        }
    }

    /// The truth of a vector as `(true, false)`: true when a bit is 1, false when all bits are
    /// 0, neither otherwise (11.4.7).
    fn truth(&mut self, bits: &[XLit]) -> (Lit, Lit) {
        let ones: Vec<Lit> = bits.iter().map(|b| self.is1(*b)).collect();
        let t = self.or_all(ones);
        if bits.iter().all(|b| b.x == Lit::FALSE) {
            return (t, !t);
        }
        let zeros: Vec<Lit> = bits.iter().map(|b| self.is0(*b)).collect();
        let f = self.and_all(zeros);
        (t, f)
    }

    fn any_x(&mut self, bits: &[XLit]) -> Lit {
        self.or_all(bits.iter().map(|b| b.x))
    }

    /// The bit of a result in the two-valued encoding: a bit with a non-constant x rail is
    /// free where the rule makes it x.
    fn defined(&mut self, b: XLit) -> XLit {
        if b.x == Lit::FALSE {
            return b;
        }
        let f = self.free();
        XLit::defined(self.mux(b.x, f, b.v))
    }
}

fn internal(message: impl Into<String>) -> Refusal {
    Refusal::internal("logic", message)
}

fn arg<'a>(op: &Op, args: &[&'a [XLit]], i: usize) -> Result<&'a [XLit], Refusal> {
    args.get(i)
        .copied()
        .ok_or_else(|| internal(format!("{op:?} has no operand {i}")))
}

fn same_width(op: &Op, a: &[XLit], b: &[XLit]) -> Result<(), Refusal> {
    if a.len() == b.len() {
        Ok(())
    } else {
        Err(internal(format!(
            "{op:?} has operands of width {} and {}",
            a.len(),
            b.len()
        )))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Hook {
    IfOnX,
    CondOnX,
    CaseOnX,
    DefaultAlwaysReachable,
    AndIgnoresDefinite0,
    ShiftXAmount,
    DynSliceXIndex,
}

#[cfg(feature = "mutation-controls")]
fn mutated(rules: Rules, hook: Hook) -> bool {
    use crate::rules::Mutation;
    rules.mutation()
        == Some(match hook {
            Hook::IfOnX => Mutation::IfOnXTakesElse,
            Hook::CondOnX => Mutation::CondOnXTakesFalse,
            Hook::CaseOnX => Mutation::CaseOnXNoMatch,
            Hook::DefaultAlwaysReachable => Mutation::CaseOnXDefaultAlwaysReachable,
            Hook::AndIgnoresDefinite0 => Mutation::AndIgnoresDefinite0,
            Hook::ShiftXAmount => Mutation::ShiftXAmountIsZero,
            Hook::DynSliceXIndex => Mutation::DynSliceXIndexIsZero,
        })
}

#[cfg(not(feature = "mutation-controls"))]
fn mutated(_rules: Rules, _hook: Hook) -> bool {
    false
}

/// Blasts one node of this class: the operand bits, bit 0 first, and the result width.
///
/// # Errors
///
/// An internal refusal when the operands do not fit the op (the verifier rules this out).
pub fn blast(
    op: &Op,
    args: &[&[XLit]],
    width: u32,
    enc: Encoding,
    rules: &Rules,
    aig: &mut AigBuilder,
) -> Result<Vec<XLit>, Refusal> {
    let rules = *rules;
    let mut g = G {
        aig,
        ands: HashMap::new(),
    };
    let out = dual(&mut g, op, args, width, rules)?;
    if out.len() != width as usize {
        return Err(internal(format!(
            "{op:?} gives {} bits, but the result has width {width}",
            out.len()
        )));
    }
    Ok(match enc {
        Encoding::Dual => out,
        Encoding::Two => out.into_iter().map(|b| g.defined(b)).collect(),
    })
}

#[allow(clippy::too_many_lines, reason = "one arm per op")]
fn dual(
    g: &mut G<'_>,
    op: &Op,
    args: &[&[XLit]],
    width: u32,
    rules: Rules,
) -> Result<Vec<XLit>, Refusal> {
    match op {
        Op::Const(c) => Ok(c
            .bits()
            .iter()
            .map(|b| match b {
                Bit4::Zero => XLit::defined(Lit::FALSE),
                Bit4::One => XLit::defined(Lit::TRUE),
                Bit4::X | Bit4::Z => XLit {
                    v: Lit::FALSE,
                    x: Lit::TRUE,
                },
            })
            .collect()),
        Op::Free => Ok((0..width).map(|_| XLit::defined(g.free())).collect()),
        Op::Not => Ok(arg(op, args, 0)?
            .iter()
            .map(|b| XLit { v: !b.v, x: b.x })
            .collect()),
        Op::And | Op::Or | Op::Xor | Op::Xnor => {
            let (a, b) = (arg(op, args, 0)?, arg(op, args, 1)?);
            same_width(op, a, b)?;
            Ok(a.iter()
                .zip(b)
                .map(|(a, b)| bitwise(g, op, *a, *b, rules))
                .collect())
        }
        Op::RedAnd | Op::RedNand => {
            let a = arg(op, args, 0)?;
            let any_x = g.any_x(a);
            let zeros: Vec<Lit> = a.iter().map(|b| g.is0(*b)).collect();
            let any0 = g.or_all(zeros);
            let x = g.and(any_x, !any0);
            let v = g.and_all(a.iter().map(|b| b.v));
            Ok(vec![XLit {
                v: if matches!(op, Op::RedNand) { !v } else { v },
                x,
            }])
        }
        Op::RedOr | Op::RedNor => {
            let a = arg(op, args, 0)?;
            let any_x = g.any_x(a);
            let ones: Vec<Lit> = a.iter().map(|b| g.is1(*b)).collect();
            let any1 = g.or_all(ones);
            let x = g.and(any_x, !any1);
            let v = g.or_all(a.iter().map(|b| b.v));
            Ok(vec![XLit {
                v: if matches!(op, Op::RedNor) { !v } else { v },
                x,
            }])
        }
        Op::RedXor | Op::RedXnor => {
            let a = arg(op, args, 0)?;
            let x = g.any_x(a);
            let v = g.xor_all(a.iter().map(|b| b.v));
            Ok(vec![XLit {
                v: if matches!(op, Op::RedXnor) { !v } else { v },
                x,
            }])
        }
        Op::LogNot => {
            let (t, f) = g.truth(arg(op, args, 0)?);
            let x = g.and(!t, !f);
            Ok(vec![XLit { v: !t, x }])
        }
        Op::LogAnd | Op::LogOr => {
            let (ta, fa) = g.truth(arg(op, args, 0)?);
            let (tb, fb) = g.truth(arg(op, args, 1)?);
            let (one, zero) = if matches!(op, Op::LogAnd) {
                (g.and(ta, tb), g.or(fa, fb))
            } else {
                (g.or(ta, tb), g.and(fa, fb))
            };
            let x = g.and(!one, !zero);
            Ok(vec![XLit { v: one, x }])
        }
        // `===` and `!==` are `==` and `!=`: a run-time value is never a real x (IEEE 1364.1-2002
        // 5.5, owner decision).
        Op::Eq | Op::Ne | Op::CaseEq | Op::CaseNe => {
            let (a, b) = (arg(op, args, 0)?, arg(op, args, 1)?);
            same_width(op, a, b)?;
            Ok(vec![equality(g, op, a, b)])
        }
        Op::WildEq { pattern } | Op::WildNe { pattern } => {
            let a = arg(op, args, 0)?;
            if a.len() != pattern.bits().len() {
                return Err(internal(format!(
                    "{op:?} compares {} bits with a pattern of {}",
                    a.len(),
                    pattern.bits().len()
                )));
            }
            Ok(vec![wild_equality(
                g,
                matches!(op, Op::WildEq { .. }),
                a,
                pattern.bits(),
            )])
        }
        Op::Shl | Op::Shr | Op::AShr => {
            Ok(shift(g, op, arg(op, args, 0)?, arg(op, args, 1)?, rules))
        }
        Op::Concat => Ok(args.iter().rev().flat_map(|a| a.iter().copied()).collect()),
        Op::Repl(k) => {
            let a = arg(op, args, 0)?;
            Ok((0..*k).flat_map(|_| a.iter().copied()).collect())
        }
        Op::Slice { lo, width } => {
            let a = arg(op, args, 0)?;
            let lo = *lo as usize;
            a.get(lo..lo + *width as usize)
                .map(<[XLit]>::to_vec)
                .ok_or_else(|| internal(format!("{op:?} reads outside an operand of {}", a.len())))
        }
        Op::DynSlice { width, base } => Ok(dyn_slice(
            g,
            arg(op, args, 0)?,
            arg(op, args, 1)?,
            *width,
            *base,
            rules,
        )),
        Op::Ext { signed, width } => {
            let a = arg(op, args, 0)?;
            let fill = if *signed {
                a.last().copied().unwrap_or(XLit::defined(Lit::FALSE))
            } else {
                XLit::defined(Lit::FALSE)
            };
            Ok((0..*width as usize)
                .map(|i| a.get(i).copied().unwrap_or(fill))
                .collect())
        }
        Op::Mux { form } => {
            let (s, t, e) = (arg(op, args, 0)?, arg(op, args, 1)?, arg(op, args, 2)?);
            same_width(op, t, e)?;
            Ok(cond_mux(g, *form, s, t, e, rules))
        }
        Op::Select { form, wild } => select(g, op, *form, wild, args, rules),
        _ => Err(internal(format!(
            "the logic blaster does not handle {op:?}"
        ))),
    }
}

/// 11.4.8, Tables 11-13 to 11-17.
fn bitwise(g: &mut G<'_>, op: &Op, a: XLit, b: XLit, rules: Rules) -> XLit {
    match op {
        Op::And => {
            let (a0, b0) = (g.is0(a), g.is0(b));
            let any_x = g.or(a.x, b.x);
            let definite0 = g.or(a0, b0);
            XLit {
                v: g.and(a.v, b.v),
                x: if mutated(rules, Hook::AndIgnoresDefinite0) {
                    any_x
                } else {
                    g.and(any_x, !definite0)
                },
            }
        }
        Op::Or => {
            let (a1, b1) = (g.is1(a), g.is1(b));
            let any_x = g.or(a.x, b.x);
            let definite1 = g.or(a1, b1);
            XLit {
                v: g.or(a.v, b.v),
                x: g.and(any_x, !definite1),
            }
        }
        Op::Xor => XLit {
            v: g.xor(a.v, b.v),
            x: g.or(a.x, b.x),
        },
        _ => XLit {
            v: !g.xor(a.v, b.v),
            x: g.or(a.x, b.x),
        },
    }
}

/// 11.4.5 (`==`, `!=`); `===` and `!==` are the same (IEEE 1364.1-2002 5.5).
fn equality(g: &mut G<'_>, op: &Op, a: &[XLit], b: &[XLit]) -> XLit {
    let mut mism = Vec::new();
    let mut any_x = Vec::new();
    for (a, b) in a.iter().zip(b) {
        let vdiff = g.xor(a.v, b.v);
        let known = g.and(!a.x, !b.x);
        mism.push(g.and(known, vdiff));
        any_x.push(g.or(a.x, b.x));
    }
    let mism = g.or_all(mism);
    let any_x = g.or_all(any_x);
    let x = g.and(any_x, !mism);
    XLit {
        v: if matches!(op, Op::Eq | Op::CaseEq) {
            !mism
        } else {
            mism
        },
        x,
    }
}

/// 11.4.6: `==?` and `!=?` with a constant right operand; an x or z bit of the pattern is a
/// wildcard. A defined mismatch gives 0; otherwise an x bit of the left operand against a
/// non-wildcard bit gives x; else 1.
fn wild_equality(g: &mut G<'_>, equal: bool, a: &[XLit], pattern: &[Bit4]) -> XLit {
    let mut mism = Vec::new();
    let mut amb = Vec::new();
    for (a, p) in a.iter().zip(pattern) {
        let want = match p {
            Bit4::Zero => false,
            Bit4::One => true,
            Bit4::X | Bit4::Z => continue,
        };
        let differs = if want { !a.v } else { a.v };
        mism.push(g.and(!a.x, differs));
        amb.push(a.x);
    }
    let mism = g.or_all(mism);
    let amb = g.or_all(amb);
    let x = g.and(amb, !mism);
    XLit {
        v: if equal { !mism } else { mism },
        x,
    }
}

/// 11.4.10: an amount with an x or z bit gives all x; the fill is 0, or the sign bit for the
/// arithmetic shift right.
fn shift(g: &mut G<'_>, op: &Op, value: &[XLit], amount: &[XLit], rules: Rules) -> Vec<XLit> {
    let w = value.len();
    let amount_x = g.any_x(amount);
    let ignore_x = mutated(rules, Hook::ShiftXAmount);
    let zero = XLit::defined(Lit::FALSE);
    let fill = match op {
        Op::AShr => value.last().copied().unwrap_or(zero),
        _ => zero,
    };
    let mut cur = value.to_vec();
    let mut overflow = Lit::FALSE;
    for (k, a) in amount.iter().enumerate() {
        let s = if ignore_x { g.and(a.v, !amount_x) } else { a.v };
        let step = if k < 32 { 1usize << k } else { usize::MAX };
        if step >= w {
            overflow = g.or(overflow, s);
            continue;
        }
        let shifted: Vec<XLit> = (0..w)
            .map(|i| match op {
                Op::Shl => {
                    if i >= step {
                        cur[i - step]
                    } else {
                        zero
                    }
                }
                _ => cur.get(i + step).copied().unwrap_or(fill),
            })
            .collect();
        cur = shifted
            .iter()
            .zip(&cur)
            .map(|(sh, c)| g.mux_bit(s, *sh, *c))
            .collect();
    }
    cur.iter()
        .map(|c| {
            let r = g.mux_bit(overflow, fill, *c);
            XLit {
                v: r.v,
                x: if ignore_x { r.x } else { g.or(r.x, amount_x) },
            }
        })
        .collect()
}

/// 11.5.1: a part of the slice outside the value reads x, and so does every bit with an x or z
/// index. The index counts from 0 as an unsigned number.
fn dyn_slice(
    g: &mut G<'_>,
    value: &[XLit],
    index: &[XLit],
    width: u32,
    base: Base,
    rules: Rules,
) -> Vec<XLit> {
    let idx_x = g.any_x(index);
    let zero_x = mutated(rules, Hook::DynSliceXIndex);
    let idx: Vec<Lit> = index
        .iter()
        .map(|b| if zero_x { g.and(b.v, !idx_x) } else { b.v })
        .collect();
    let idx_x = if zero_x { Lit::FALSE } else { idx_x };
    let span = u64::from(width);
    let mut decode: BTreeMap<u64, Lit> = BTreeMap::new();
    let mut dec = |g: &mut G<'_>, c: u64| -> Lit {
        if let Some(&l) = decode.get(&c) {
            return l;
        }
        let l = if idx.len() < 64 && c >> idx.len() != 0 {
            Lit::FALSE
        } else {
            let lits: Vec<Lit> = idx
                .iter()
                .enumerate()
                .map(|(i, b)| if i < 64 && c >> i & 1 == 1 { *b } else { !*b })
                .collect();
            g.and_all(lits)
        };
        decode.insert(c, l);
        l
    };
    (0..span)
        .map(|k| {
            let mut v = Vec::new();
            let mut x = Vec::new();
            let mut hit = Vec::new();
            for (j, bit) in value.iter().enumerate() {
                let j = j as u64;
                // The index that puts value bit j at result bit k.
                let c = match base {
                    Base::Up => j.checked_sub(k),
                    Base::Down => (j + span - 1).checked_sub(k),
                };
                let Some(c) = c else { continue };
                let d = dec(g, c);
                v.push(g.and(d, bit.v));
                x.push(g.and(d, bit.x));
                hit.push(d);
            }
            let inside = g.or_all(hit);
            let value_x = g.or_all(x);
            let outside = g.or(idx_x, !inside);
            XLit {
                v: g.or_all(v),
                x: g.or(outside, value_x),
            }
        })
        .collect()
}

/// 11.4.11, Table 11-20: a true condition takes the first value, a false one the second, an
/// x condition merges per bit (equal defined bits stay, every other pair is x).
fn cond_mux(
    g: &mut G<'_>,
    form: SelectForm,
    sel: &[XLit],
    t: &[XLit],
    e: &[XLit],
    rules: Rules,
) -> Vec<XLit> {
    let (st, sf) = g.truth(sel);
    let takes_else = match form {
        SelectForm::If => mutated(rules, Hook::IfOnX),
        SelectForm::Cond => mutated(rules, Hook::CondOnX),
        _ => false,
    };
    t.iter()
        .zip(e)
        .map(|(a, b)| {
            if takes_else || sel.iter().all(|s| s.x == Lit::FALSE) {
                return g.mux_bit(st, *a, *b);
            }
            let m = merge2(g, *a, *b);
            let rest = g.mux_bit(sf, *b, m);
            g.mux_bit(st, *a, rest)
        })
        .collect()
}

/// Table 11-20 for two bits: equal defined bits stay, every other pair is x.
fn merge2(g: &mut G<'_>, a: XLit, b: XLit) -> XLit {
    let any_x = g.or(a.x, b.x);
    let diff = g.xor(a.v, b.v);
    XLit {
        v: a.v,
        x: g.or(any_x, diff),
    }
}

/// The n-way select, see the module documentation.
#[allow(clippy::too_many_lines, reason = "one rule, three stages")]
fn select(
    g: &mut G<'_>,
    op: &Op,
    form: SelectForm,
    wild: &[Vec<bool>],
    args: &[&[XLit]],
    rules: Rules,
) -> Result<Vec<XLit>, Refusal> {
    if args.len() < 4 || !args.len().is_multiple_of(2) {
        return Err(internal(format!("{op:?} has {} operands", args.len())));
    }
    let sel = args[0];
    let default = args[args.len() - 1];
    let items: Vec<(&[XLit], &[XLit])> = args[1..args.len() - 1]
        .chunks(2)
        .map(|p| (p[0], p[1]))
        .collect();
    for (l, v) in &items {
        if l.len() != sel.len() || v.len() != default.len() {
            return Err(internal(format!("{op:?} has items of the wrong width")));
        }
    }
    if !wild.is_empty() && (wild.len() != items.len() || wild.iter().any(|w| w.len() != sel.len()))
    {
        return Err(internal(format!("{op:?} has masks of the wrong shape")));
    }
    let masked = wild.iter().any(|w| w.iter().any(|b| *b));
    let is_wild = |i: usize, j: usize| wild.get(i).is_some_and(|w| w[j]);
    let sel_x = g.any_x(sel);
    // can[i]: the label i matches some value of the x bits of the selector. For a defined
    // selector this is plain equality; a label with an x bit matches nothing.
    let mut can = Vec::new();
    for (i, (label, _)) in items.iter().enumerate() {
        let mut bits: Vec<Lit> = Vec::new();
        for (j, (s, l)) in sel.iter().zip(*label).enumerate() {
            if is_wild(i, j) {
                continue;
            }
            let eq = !g.xor(s.v, l.v);
            let m = g.or(s.x, eq);
            bits.push(g.and(!l.x, m));
        }
        can.push(g.and_all(bits));
    }
    let width = default.len();
    // A defined selector: the first matching item wins.
    let mut chain: Vec<XLit> = default.to_vec();
    for (i, (_, value)) in items.iter().enumerate().rev() {
        chain = value
            .iter()
            .zip(&chain)
            .map(|(v, c)| g.mux_bit(can[i], *v, *c))
            .collect();
    }
    if sel_x == Lit::FALSE {
        return Ok(chain);
    }
    if mutated(rules, Hook::CaseOnX) && matches!(form, SelectForm::Case) {
        return Ok(chain_on_x(g, sel_x, &chain, default));
    }
    let (reach, default_reachable) = if masked {
        let (reach, default_reachable) = masked_reach(g, sel, &items, wild)?;
        if mutated(rules, Hook::DefaultAlwaysReachable) {
            (reach, Lit::TRUE)
        } else {
            (reach, default_reachable)
        }
    } else {
        unmasked_reach(g, sel, &items, &can, rules)
    };
    // The merge of the reachable values.
    let mut members: Vec<(Lit, &[XLit])> = items
        .iter()
        .enumerate()
        .map(|(i, (_, v))| (reach[i], *v))
        .collect();
    members.push((default_reachable, default));
    let merged: Vec<XLit> = (0..width)
        .map(|k| {
            let mut ones = Vec::new();
            let mut zeros = Vec::new();
            let mut xs = Vec::new();
            for (r, v) in &members {
                let b = v[k];
                let (b1, b0) = (g.is1(b), g.is0(b));
                ones.push(g.and(*r, b1));
                zeros.push(g.and(*r, b0));
                xs.push(g.and(*r, b.x));
            }
            let any1 = g.or_all(ones);
            let any0 = g.or_all(zeros);
            let any_x = g.or_all(xs);
            let both = g.and(any1, any0);
            XLit {
                v: any1,
                x: g.or(any_x, both),
            }
        })
        .collect();
    Ok(chain
        .iter()
        .zip(&merged)
        .map(|(c, m)| g.mux_bit(sel_x, *m, *c))
        .collect())
}

/// The number of set bits as a binary number, bit 0 first.
fn popcount(g: &mut G<'_>, bits: &[Lit]) -> Vec<Lit> {
    let mut count: Vec<Lit> = Vec::new();
    for (n, b) in bits.iter().enumerate() {
        let mut carry = *b;
        for c in &mut count {
            let sum = g.xor(*c, carry);
            carry = g.and(*c, carry);
            *c = sum;
        }
        // n + 1 bits set at most: the counter needs this many bits.
        let needed = (n + 1).bit_width() as usize;
        if count.len() < needed {
            count.push(carry);
        }
    }
    count
}

/// Whether the number `bits` (bit 0 first) equals `value`.
fn equals_const(g: &mut G<'_>, bits: &[Lit], value: usize) -> Lit {
    if bits.len() < usize::BITS as usize && value >> bits.len() != 0 {
        return Lit::FALSE;
    }
    let eq: Vec<Lit> = bits
        .iter()
        .enumerate()
        .map(|(t, b)| if value >> t & 1 == 1 { *b } else { !*b })
        .collect();
    g.and_all(eq)
}

fn chain_on_x(g: &mut G<'_>, sel_x: Lit, chain: &[XLit], default: &[XLit]) -> Vec<XLit> {
    chain
        .iter()
        .zip(default)
        .map(|(c, d)| g.mux_bit(sel_x, *d, *c))
        .collect()
}

/// Reachability of the items and of the default for an x selector, labels without wildcards:
/// the labels are points, so this needs no enumeration (see the module documentation).
fn unmasked_reach(
    g: &mut G<'_>,
    sel: &[XLit],
    items: &[(&[XLit], &[XLit])],
    can: &[Lit],
    rules: Rules,
) -> (Vec<Lit>, Lit) {
    // reach[i]: the label i is the first label that equals some value of the x bits of the
    // selector, so an item that an earlier identical defined label shadows is never taken.
    let mut reach = Vec::new();
    for (i, (label, _)) in items.iter().enumerate() {
        let mut same = Vec::new();
        for (earlier, _) in &items[..i] {
            let bits: Vec<Lit> = earlier
                .iter()
                .zip(*label)
                .map(|(e, l)| {
                    let eq = !g.xor(e.v, l.v);
                    let known = g.and(!e.x, !l.x);
                    g.and(known, eq)
                })
                .collect();
            same.push(g.and_all(bits));
        }
        let shadowed = g.or_all(same);
        reach.push(g.and(can[i], !shadowed));
    }
    // The labels are points, so N = the number of reach bits that are set is the number of
    // distinct selector values some item takes inside the cube of the x bits, which has 2^k
    // values for k x bits. Some value takes the default exactly when N < 2^k.
    let default_reachable = if mutated(rules, Hook::DefaultAlwaysReachable) {
        Lit::TRUE
    } else {
        let taken = popcount(g, &reach);
        let xs: Vec<Lit> = sel.iter().map(|b| b.x).collect();
        let k = popcount(g, &xs);
        let mut any = Vec::new();
        for j in 0..=sel.len() {
            let is_k = equals_const(g, &k, j);
            let below = if j >= taken.len() {
                Lit::TRUE
            } else {
                let high = g.or_all(taken[j..].iter().copied());
                !high
            };
            any.push(g.and(is_k, below));
        }
        g.or_all(any)
    };
    (reach, default_reachable)
}

/// The widest selector part that a select with wildcard labels enumerates.
const MAX_MASKED_ENUMERATION: usize = 12;

/// Reachability for labels with wildcard masks. The labels are cubes, so the union of earlier
/// labels can cover part of a cube and no counting rule is exact; the values of the possibly-x
/// selector bits that some label tests are enumerated instead. A selector bit whose x rail is
/// constant 0, or that every label masks, does not count.
fn masked_reach(
    g: &mut G<'_>,
    sel: &[XLit],
    items: &[(&[XLit], &[XLit])],
    wild: &[Vec<bool>],
) -> Result<(Vec<Lit>, Lit), Refusal> {
    let tested: Vec<usize> = (0..sel.len())
        .filter(|j| sel[*j].x != Lit::FALSE && wild.iter().any(|w| !w[*j]))
        .collect();
    if tested.len() > MAX_MASKED_ENUMERATION {
        return Err(internal(format!(
            "a select with wildcard labels and {} possibly-x selector bits is wider than \
             {MAX_MASKED_ENUMERATION}",
            tested.len()
        )));
    }
    let mut reach: Vec<Vec<Lit>> = vec![Vec::new(); items.len()];
    let mut default_reach = Vec::new();
    for t in 0usize..1 << tested.len() {
        // The selector bit j as a literal under the assignment t.
        let cons: Vec<Lit> = tested
            .iter()
            .enumerate()
            .map(|(k, j)| {
                let eq = if t >> k & 1 == 1 {
                    sel[*j].v
                } else {
                    !sel[*j].v
                };
                g.or(sel[*j].x, eq)
            })
            .collect();
        let cons = g.and_all(cons);
        let mut earlier = Lit::FALSE;
        for (i, (label, _)) in items.iter().enumerate() {
            let mut bits = Vec::new();
            for (j, (s, l)) in sel.iter().zip(*label).enumerate() {
                if wild[i][j] {
                    continue;
                }
                let sv = match tested.iter().position(|p| *p == j) {
                    Some(k) => {
                        if t >> k & 1 == 1 {
                            Lit::TRUE
                        } else {
                            Lit::FALSE
                        }
                    }
                    None => s.v,
                };
                let eq = !g.xor(sv, l.v);
                bits.push(g.and(!l.x, eq));
            }
            let hit = g.and_all(bits);
            let first = g.and(hit, !earlier);
            let here = g.and(cons, first);
            reach[i].push(here);
            earlier = g.or(earlier, hit);
        }
        default_reach.push(g.and(cons, !earlier));
    }
    let reach: Vec<Lit> = reach.into_iter().map(|r| g.or_all(r)).collect();
    let default_reachable = g.or_all(default_reach);
    Ok((reach, default_reachable))
}
