//! Bit-blasting of logic operators.
//!
//! Values are 0, 1 and x on two rails (a value rail and an x rail per bit), no z rail: the
//! synthesis reading of IEEE 1364.1-2002 clause 5.5 (p. 13) with the operator semantics of
//! IEEE 1800-2023: bitwise operators (11.4.8, Tables 11-11 to 11-15), reductions (11.4.9),
//! logical operators (11.4.7), equality operators (11.4.5 and 11.4.6), shifts (11.4.10), the
//! conditional operator (11.4.11, Table 11-20) and bit and part selects (11.5.1). `===` and
//! `!==` are `==` and `!=` (a run-time value is never a real x). A constant z never reaches this
//! blaster as a value: `comb` refuses a z that reaches real logic, and a z in a wildcard is in a
//! mask or a pattern.
//!
//! The x rail of a result follows the tables. The value rail is the two-valued operator on the
//! value rails of the operands, whatever their x rails say, and a bit that an op makes x itself
//! (an x constant, a slice part outside the value) is 0 on it. The value rail of a bit whose x
//! rail is 1 has no meaning. This is right because of two properties:
//!
//! - (a) no x rail depends on the value rail of an operand bit that is x;
//! - (b) where the x rail of a result bit is 0, the two-valued operator gives the same bit for
//!   every value of the operand bits that are x, so also for the one on their value rails.
//!
//! [`Op::TwoState`] is the exception to (b): it is the identity on two values, but its result is
//! 0 and never x for an x bit, so its value rail reads the x rail.
//!
//! [`Encoding::Two`] runs the same rules on operands whose x rail is `Lit::FALSE`; every result
//! bit that keeps a non-constant x rail (a constant with an x or z bit, a dynamic slice part
//! outside the value) becomes a fresh free input, so the implementation side is two-valued.
//!
//! A `case`, `casez`, `casex` or `case inside` ([`Op::Select`], wildcards as per-label masks, IEEE
//! 1364.1-2002 B.8 and B.9) is one n-way select. With a defined selector and defined labels
//! the first item whose label matches the selector wins. An x bit of the selector, or of a label
//! bit that no wildcard covers, is an unknown 0 or 1 (IEEE 1364.1-2002 5.5); each such bit takes
//! both values, independently. The result merges (IEEE 1800-2023 11.4.11, Table 11-20) the
//! values of the items that some of these values take (an item shadowed by an earlier label
//! that surely matches is never taken), and the default value only if some of these values
//! match no label. This is not the `===` matching of IEEE 1800-2023 12.5, which would take the
//! default.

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
pub(crate) struct G<'a> {
    pub(crate) aig: &'a mut AigBuilder,
    ands: HashMap<(u32, u32), Lit>,
}

/// The value of `a & b` where it needs no gate: `0 & b = 0`, `1 & b = b`, `a & a = a` and `a & !a = 0`.
pub(super) fn folded(a: Lit, b: Lit) -> Option<Lit> {
    if a == Lit::FALSE || b == Lit::FALSE || a == !b {
        Some(Lit::FALSE)
    } else if a == Lit::TRUE || a == b {
        Some(b)
    } else {
        (b == Lit::TRUE).then_some(a)
    }
}

impl<'a> G<'a> {
    pub(crate) fn new(aig: &'a mut AigBuilder) -> G<'a> {
        G {
            aig,
            ands: HashMap::new(),
        }
    }

    pub(crate) fn and(&mut self, a: Lit, b: Lit) -> Lit {
        if let Some(l) = folded(a, b) {
            return l;
        }
        let key = (a.raw().min(b.raw()), a.raw().max(b.raw()));
        if let Some(&l) = self.ands.get(&key) {
            return l;
        }
        let l = self.aig.and(a, b);
        self.ands.insert(key, l);
        l
    }

    pub(crate) fn or(&mut self, a: Lit, b: Lit) -> Lit {
        !self.and(!a, !b)
    }

    pub(crate) fn xor(&mut self, a: Lit, b: Lit) -> Lit {
        let l = self.and(a, !b);
        let r = self.and(!a, b);
        self.or(l, r)
    }

    pub(crate) fn mux(&mut self, s: Lit, t: Lit, e: Lit) -> Lit {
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

    pub(crate) fn and_all(&mut self, bits: impl IntoIterator<Item = Lit>) -> Lit {
        bits.into_iter().fold(Lit::TRUE, |acc, b| self.and(acc, b))
    }

    pub(crate) fn or_all(&mut self, bits: impl IntoIterator<Item = Lit>) -> Lit {
        bits.into_iter().fold(Lit::FALSE, |acc, b| self.or(acc, b))
    }

    fn xor_all(&mut self, bits: impl IntoIterator<Item = Lit>) -> Lit {
        bits.into_iter().fold(Lit::FALSE, |acc, b| self.xor(acc, b))
    }

    pub(crate) fn free(&mut self) -> Lit {
        let n = self.aig.num_inputs();
        self.aig.input(format!("free{n}"))
    }

    fn is1(&mut self, b: XLit) -> Lit {
        self.and(b.v, !b.x)
    }

    fn is0(&mut self, b: XLit) -> Lit {
        self.and(!b.v, !b.x)
    }

    /// `a & b`, IEEE 1800-2023 11.4.8, Table 11-11: a definite 0 dominates an x.
    pub(crate) fn and_x(&mut self, a: XLit, b: XLit) -> XLit {
        let (a0, b0) = (self.is0(a), self.is0(b));
        let any_x = self.or(a.x, b.x);
        let definite0 = self.or(a0, b0);
        XLit {
            v: self.and(a.v, b.v),
            x: self.and(any_x, !definite0),
        }
    }

    /// `a | b`, IEEE 1800-2023 11.4.8, Table 11-12: a definite 1 dominates an x.
    pub(crate) fn or_x(&mut self, a: XLit, b: XLit) -> XLit {
        let (a1, b1) = (self.is1(a), self.is1(b));
        let any_x = self.or(a.x, b.x);
        let definite1 = self.or(a1, b1);
        XLit {
            v: self.or(a.v, b.v),
            x: self.and(any_x, !definite1),
        }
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

    /// Whether some value rail is 1: the truth of a vector on its value rails.
    fn any_v(&mut self, bits: &[XLit]) -> Lit {
        self.or_all(bits.iter().map(|b| b.v))
    }

    fn any_x(&mut self, bits: &[XLit]) -> Lit {
        self.or_all(bits.iter().map(|b| b.x))
    }

    /// The bit of a result in the two-valued encoding: a bit with a non-constant x rail is
    /// free where the rule makes it x.
    pub(crate) fn defined(&mut self, b: XLit) -> XLit {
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
pub(crate) enum Hook {
    IfOnX,
    CondOnX,
    CaseOnX,
    DefaultAlwaysReachable,
    AndIgnoresDefinite0,
    ReconvergentXCancels,
    ShiftXAmount,
    DynSliceXIndex,
    TwoStateKeepsX,
    TwoStateReadsValueRail,
    EqMismatchReadsX,
    EqValueSkipsX,
    CondOnXIgnoresArms,
    FillInsideTheValue,
    FillOnDefinedArith,
}

#[cfg(feature = "mutation-controls")]
pub(crate) fn mutated(rules: Rules, hook: Hook) -> bool {
    use crate::rules::Mutation;
    rules.mutation()
        == Some(match hook {
            Hook::IfOnX => Mutation::IfOnXTakesElse,
            Hook::CondOnX => Mutation::CondOnXTakesFalse,
            Hook::CaseOnX => Mutation::CaseOnXNoMatch,
            Hook::DefaultAlwaysReachable => Mutation::CaseOnXDefaultAlwaysReachable,
            Hook::AndIgnoresDefinite0 => Mutation::AndIgnoresDefinite0,
            Hook::ReconvergentXCancels => Mutation::ReconvergentXCancels,
            Hook::ShiftXAmount => Mutation::ShiftXAmountIsZero,
            Hook::DynSliceXIndex => Mutation::DynSliceXIndexIsZero,
            Hook::TwoStateKeepsX => Mutation::TwoStateKeepsX,
            Hook::TwoStateReadsValueRail => Mutation::TwoStateReadsValueRail,
            Hook::EqMismatchReadsX => Mutation::EqMismatchReadsX,
            Hook::EqValueSkipsX => Mutation::EqValueSkipsX,
            Hook::CondOnXIgnoresArms => Mutation::CondOnXIgnoresArms,
            Hook::FillInsideTheValue => Mutation::FillInsideTheValue,
            Hook::FillOnDefinedArith => Mutation::FillOnDefinedArith,
        })
}

#[cfg(not(feature = "mutation-controls"))]
pub(crate) fn mutated(_rules: Rules, _hook: Hook) -> bool {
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
        // x and z read 0 (6.11.2), so the value rail reads the x rail (the exception to property
        // (b)); the x rail is structurally 0, so the property that an x rail is 0 when the x
        // rails it reads are holds trivially.
        Op::TwoState => {
            let a = arg(op, args, 0)?;
            if mutated(rules, Hook::TwoStateKeepsX) {
                return Ok(a.to_vec());
            }
            if mutated(rules, Hook::TwoStateReadsValueRail) {
                return Ok(a.iter().map(|b| XLit::defined(b.v)).collect());
            }
            Ok(a.iter().map(|b| XLit::defined(g.and(b.v, !b.x))).collect())
        }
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
        // `!` is the reduction nor: true when every bit is 0, x when no bit is 1 and one is x
        // (11.4.7).
        Op::RedOr | Op::RedNor | Op::LogNot => {
            let a = arg(op, args, 0)?;
            let any_x = g.any_x(a);
            let ones: Vec<Lit> = a.iter().map(|b| g.is1(*b)).collect();
            let any1 = g.or_all(ones);
            let x = g.and(any_x, !any1);
            let v = g.any_v(a);
            Ok(vec![XLit {
                v: if matches!(op, Op::RedOr) { v } else { !v },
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
        // The x rail is gated by "some operand bit is x": without one, each operand is surely
        // true or surely false, so the gate changes no value, and a structural constant
        // propagation that knows the x rails are 0 sees the result x rail as 0.
        Op::LogAnd | Op::LogOr => {
            let (a, b) = (arg(op, args, 0)?, arg(op, args, 1)?);
            let (ta, fa) = g.truth(a);
            let (tb, fb) = g.truth(b);
            let (va, vb) = (g.any_v(a), g.any_v(b));
            let (one, zero, v) = if matches!(op, Op::LogAnd) {
                (g.and(ta, tb), g.or(fa, fb), g.and(va, vb))
            } else {
                (g.or(ta, tb), g.and(fa, fb), g.or(va, vb))
            };
            let (xa, xb) = (g.any_x(a), g.any_x(b));
            let some_x = g.or(xa, xb);
            let neither = g.and(!one, !zero);
            let x = g.and(some_x, neither);
            Ok(vec![XLit { v, x }])
        }
        // `===` and `!==` are `==` and `!=`: a run-time value is never a real x (IEEE 1364.1-2002
        // 5.5, owner decision).
        Op::Eq | Op::Ne | Op::CaseEq | Op::CaseNe => {
            let (a, b) = (arg(op, args, 0)?, arg(op, args, 1)?);
            same_width(op, a, b)?;
            Ok(vec![equality(g, op, a, b, rules)])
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

/// 11.4.8, Tables 11-11 to 11-15.
fn bitwise(g: &mut G<'_>, op: &Op, a: XLit, b: XLit, rules: Rules) -> XLit {
    match op {
        Op::And if mutated(rules, Hook::AndIgnoresDefinite0) => XLit {
            v: g.and(a.v, b.v),
            x: g.or(a.x, b.x),
        },
        Op::And => g.and_x(a, b),
        Op::Or => g.or_x(a, b),
        Op::Xor if mutated(rules, Hook::ReconvergentXCancels) && a.v == b.v && a.x == b.x => XLit {
            v: Lit::FALSE,
            x: Lit::FALSE,
        },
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

/// 11.4.5 (`==`, `!=`); `===` and `!==` are the same (IEEE 1364.1-2002 5.5). The value is the
/// comparison of the value rails; the x rail asks for a mismatch of two defined bits.
fn equality(g: &mut G<'_>, op: &Op, a: &[XLit], b: &[XLit], rules: Rules) -> XLit {
    let mut diff = Vec::new();
    let mut mism = Vec::new();
    let mut any_x = Vec::new();
    for (a, b) in a.iter().zip(b) {
        let vdiff = g.xor(a.v, b.v);
        let known = if mutated(rules, Hook::EqMismatchReadsX) {
            Lit::TRUE
        } else {
            g.and(!a.x, !b.x)
        };
        diff.push(vdiff);
        mism.push(g.and(known, vdiff));
        any_x.push(g.or(a.x, b.x));
    }
    let mism = g.or_all(mism);
    let any_x = g.or_all(any_x);
    let differ = if mutated(rules, Hook::EqValueSkipsX) {
        mism
    } else {
        g.or_all(diff)
    };
    XLit {
        v: if matches!(op, Op::Eq | Op::CaseEq) {
            !differ
        } else {
            differ
        },
        x: g.and(any_x, !mism),
    }
}

/// 11.4.6: `==?` and `!=?` with a constant right operand; an x or z bit of the pattern is a
/// wildcard. A defined mismatch gives 0; otherwise an x bit of the left operand against a
/// non-wildcard bit gives x; else 1. The value is the comparison of the value rail.
fn wild_equality(g: &mut G<'_>, equal: bool, a: &[XLit], pattern: &[Bit4]) -> XLit {
    let mut diff = Vec::new();
    let mut mism = Vec::new();
    let mut amb = Vec::new();
    for (a, p) in a.iter().zip(pattern) {
        let want = match p {
            Bit4::Zero => false,
            Bit4::One => true,
            Bit4::X | Bit4::Z => continue,
        };
        let differs = if want { !a.v } else { a.v };
        diff.push(differs);
        mism.push(g.and(!a.x, differs));
        amb.push(a.x);
    }
    let mism = g.or_all(mism);
    let differ = g.or_all(diff);
    let amb = g.or_all(amb);
    XLit {
        v: if equal { !differ } else { differ },
        x: g.and(amb, !mism),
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
            // Whether every value of the index puts some value bit at result bit k (only an
            // index of at most 20 bits is checked).
            let mut seen = (idx.len() <= 20).then(|| vec![false; 1usize << idx.len()]);
            for (j, bit) in value.iter().enumerate() {
                let j = j as u64;
                // The index that puts value bit j at result bit k.
                let c = match base {
                    Base::Up => j.checked_sub(k),
                    Base::Down => (j + span - 1).checked_sub(k),
                };
                let Some(c) = c else { continue };
                if let Some(slot) = seen
                    .as_mut()
                    .and_then(|s| usize::try_from(c).ok().and_then(|c| s.get_mut(c)))
                {
                    *slot = true;
                }
                let d = dec(g, c);
                v.push(g.and(d, bit.v));
                x.push(g.and(d, bit.x));
                hit.push(d);
            }
            let inside = g.or_all(hit);
            let value_x = g.or_all(x);
            // With every index value inside, a defined index is inside: `outside` is the x of
            // the index alone, the same function, and structurally 0 when the index x rails are.
            let covered = seen.is_some_and(|s| s.iter().all(|b| *b));
            let outside = if covered { idx_x } else { g.or(idx_x, !inside) };
            XLit {
                v: g.or_all(v),
                x: g.or(outside, value_x),
            }
        })
        .collect()
}

/// 11.4.11, Table 11-20: a true condition takes the first value, a false one the second, an
/// x condition merges per bit (equal defined bits stay, every other pair is x).
///
/// The value is one mux on the truth of the value rails. With `st` and `sf` the selector surely
/// true and surely false (never both), the x is `sf ? b.x : a.x | (!st & (b.x | a.v ^ b.v))`.
fn cond_mux(
    g: &mut G<'_>,
    form: SelectForm,
    sel: &[XLit],
    t: &[XLit],
    e: &[XLit],
    rules: Rules,
) -> Vec<XLit> {
    let (st, sf) = g.truth(sel);
    let sv = g.any_v(sel);
    let sel_x = g.any_x(sel);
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
            // Two arms with one bit give it for every selector: `diff` is 0, and the x is
            // `sf ? a.x : a.x | (.. & a.x)`. A write of one element of an array is such a choice for every
            // other element.
            if a == b {
                return *a;
            }
            let diff = if mutated(rules, Hook::CondOnXIgnoresArms) {
                Lit::FALSE
            } else {
                g.xor(a.v, b.v)
            };
            let other = g.or(b.x, diff);
            // Gated by "some selector bit is x", which changes no value (a defined selector is
            // surely true or surely false) and lets a structural constant propagation that knows
            // the x rails are 0 see the x rail as 0.
            let open = g.and(sel_x, !st);
            let unsure = g.and(open, other);
            let keep = g.or(a.x, unsure);
            XLit {
                v: g.mux(sv, a.v, b.v),
                x: g.mux(sf, b.x, keep),
            }
        })
        .collect()
}

/// The n-way select, see the module documentation. The value is the first item whose label
/// matches on the value rails; the x is that of the merge of the reachable values.
#[allow(clippy::too_many_lines, reason = "one rule, two rails")]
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
    // lx[i]: a bit of label i that no wildcard covers is x.
    let mut lx = Vec::new();
    // hit[i]: the label i matches on the value rails.
    let mut hit = Vec::new();
    // can[i]: the label i matches some value of the x bits of the selector and of the label.
    // For a defined selector and label this is `hit[i]`.
    let mut can = Vec::new();
    for (i, (label, _)) in items.iter().enumerate() {
        let mut eqs: Vec<Lit> = Vec::new();
        let mut bits: Vec<Lit> = Vec::new();
        let mut xs: Vec<Lit> = Vec::new();
        for (j, (s, l)) in sel.iter().zip(*label).enumerate() {
            if is_wild(i, j) {
                continue;
            }
            let eq = !g.xor(s.v, l.v);
            let unknown = g.or(s.x, l.x);
            eqs.push(eq);
            bits.push(g.or(unknown, eq));
            xs.push(l.x);
        }
        hit.push(g.and_all(eqs));
        can.push(g.and_all(bits));
        lx.push(g.or_all(xs));
    }
    let any_label_x = g.or_all(lx.iter().copied());
    let any_x = g.or(sel_x, any_label_x);
    let width = default.len();
    let on_x_takes_default = mutated(rules, Hook::CaseOnX) && matches!(form, SelectForm::Case);
    // The first item with a hit on the value rails. With a defined selector and defined labels
    // this is the result, so its x is kept too; otherwise only its value is used.
    let keep_x = any_x == Lit::FALSE || on_x_takes_default;
    let bit = |b: &XLit| if keep_x { *b } else { XLit::defined(b.v) };
    let mut first: Vec<XLit> = default.iter().map(bit).collect();
    for (i, (_, value)) in items.iter().enumerate().rev() {
        first = value
            .iter()
            .zip(&first)
            .map(|(v, c)| g.mux_bit(hit[i], bit(v), *c))
            .collect();
    }
    if any_x == Lit::FALSE {
        return Ok(first);
    }
    if on_x_takes_default {
        return Ok(first
            .iter()
            .zip(default)
            .map(|(c, d)| g.mux_bit(any_x, *d, *c))
            .collect());
    }
    let (reach, mut default_reachable) = if masked {
        let m = Masked {
            sel,
            items: &items,
            wild,
            can: &can,
            lx: &lx,
        };
        masked_reach(g, &m)?
    } else {
        unmasked_reach(g, sel, &items, &can, &lx)
    };
    if mutated(rules, Hook::DefaultAlwaysReachable) {
        default_reachable = g.or(default_reachable, any_x);
    }
    // The merge of the reachable values. With everything defined the reach is the first matching
    // item alone, or the default when no item matches, so the x is the x of that value.
    let mut members: Vec<(Lit, &[XLit])> = items
        .iter()
        .enumerate()
        .map(|(i, (_, v))| (reach[i], *v))
        .collect();
    members.push((default_reachable, default));
    Ok((0..width)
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
            let some_x = g.or_all(xs);
            // Both a 1 and a 0 reachable needs an x selector or label: gated by `any_x`, which
            // changes no value and keeps the x rail structurally 0 without one.
            let both = g.and(any1, any0);
            let both = g.and(any_x, both);
            XLit {
                v: first[k].v,
                x: g.or(some_x, both),
            }
        })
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

/// Whether the number `n` (bit 0 first) is below 2^k, for the number `k` (bit 0 first) of at
/// most `max_k`.
fn below_pow2(g: &mut G<'_>, n: &[Lit], k: &[Lit], max_k: usize) -> Lit {
    let mut any = Vec::new();
    for j in 0..=max_k {
        let is_k = equals_const(g, k, j);
        let below = if j >= n.len() {
            Lit::TRUE
        } else {
            let high = g.or_all(n[j..].iter().copied());
            !high
        };
        any.push(g.and(is_k, below));
    }
    g.or_all(any)
}

/// `a + b`, bit 0 first, cut to `width` bits.
fn add(g: &mut G<'_>, a: &[Lit], b: &[Lit], width: usize) -> Vec<Lit> {
    let mut carry = Lit::FALSE;
    (0..width)
        .map(|i| {
            let x = a.get(i).copied().unwrap_or(Lit::FALSE);
            let y = b.get(i).copied().unwrap_or(Lit::FALSE);
            let h = g.xor(x, y);
            let sum = g.xor(h, carry);
            let c1 = g.and(x, y);
            let c2 = g.and(h, carry);
            carry = g.or(c1, c2);
            sum
        })
        .collect()
}

/// `n << m` for the number `m` (bit 0 first), cut to `width` bits.
fn shl(g: &mut G<'_>, n: &[Lit], m: &[Lit], width: usize) -> Vec<Lit> {
    let mut cur: Vec<Lit> = (0..width)
        .map(|i| n.get(i).copied().unwrap_or(Lit::FALSE))
        .collect();
    for (t, s) in m.iter().enumerate() {
        let step = if t < 32 { 1usize << t } else { usize::MAX };
        cur = (0..width)
            .map(|i| {
                let moved = if i >= step { cur[i - step] } else { Lit::FALSE };
                g.mux(*s, moved, cur[i])
            })
            .collect();
    }
    cur
}

/// Whether bit `b` of label `e` is defined and equal to bit `b` of `l`.
fn same_defined(g: &mut G<'_>, e: XLit, l: XLit) -> Lit {
    let eq = !g.xor(e.v, l.v);
    let known = g.and(!e.x, !l.x);
    g.and(known, eq)
}

/// Reachability of the items and of the default for labels without wildcards (see the module
/// documentation), without enumeration. For a value `s` of the selector (its x bits take both
/// values) an x bit of a label takes both values too, independently of the other labels: item
/// `i` is taken for some value iff some `s` in the selector cube `S` lies in the cube `P_i` of
/// label `i` (its x bits free) and equals no earlier defined label. The defined labels are
/// points, so this holds iff fewer than `|S & P_i| = 2^k_i` distinct earlier defined labels lie
/// in `S & P_i`, where `k_i` counts the bits that are x in both the selector and label `i`. The
/// default is taken for some value iff fewer than `2^k` distinct defined labels lie in `S`.
fn unmasked_reach(
    g: &mut G<'_>,
    sel: &[XLit],
    items: &[(&[XLit], &[XLit])],
    can: &[Lit],
    lx: &[Lit],
) -> (Vec<Lit>, Lit) {
    let n = items.len();
    // first[j]: label j is defined and no earlier defined label equals it.
    let mut first = Vec::new();
    // in_s[j]: label j lies in the selector cube.
    let mut in_s = Vec::new();
    for (j, (label, _)) in items.iter().enumerate() {
        let mut same = Vec::new();
        for (earlier, _) in &items[..j] {
            let bits: Vec<Lit> = earlier
                .iter()
                .zip(*label)
                .map(|(e, l)| same_defined(g, *e, *l))
                .collect();
            same.push(g.and_all(bits));
        }
        let shadowed = g.or_all(same);
        first.push(g.and(!lx[j], !shadowed));
        let bits: Vec<Lit> = sel
            .iter()
            .zip(*label)
            .map(|(s, l)| {
                let eq = !g.xor(s.v, l.v);
                g.or(s.x, eq)
            })
            .collect();
        in_s.push(g.and_all(bits));
    }
    let mut reach = Vec::new();
    for (i, (label, _)) in items.iter().enumerate() {
        if label.iter().all(|l| l.x == Lit::FALSE) {
            // A defined label: taken unless an earlier defined label equals it.
            reach.push(g.and(can[i], first[i]));
            continue;
        }
        // Count the distinct earlier defined labels in S n P_i.
        let mut inside = Vec::new();
        for (j, (earlier, _)) in items[..i].iter().enumerate() {
            let bits: Vec<Lit> = earlier
                .iter()
                .zip(*label)
                .map(|(e, l)| {
                    let es = !g.xor(e.v, l.v);
                    g.or(l.x, es)
                })
                .collect();
            let in_p = g.and_all(bits);
            let t = g.and(in_s[j], in_p);
            inside.push(g.and(first[j], t));
        }
        let count = popcount(g, &inside);
        let both: Vec<Lit> = sel
            .iter()
            .zip(*label)
            .map(|(s, l)| g.and(s.x, l.x))
            .collect();
        let k_i = popcount(g, &both);
        let below = below_pow2(g, &count, &k_i, sel.len());
        reach.push(g.and(can[i], below));
    }
    let covered: Vec<Lit> = (0..n).map(|j| g.and(first[j], in_s[j])).collect();
    let taken = popcount(g, &covered);
    let xs: Vec<Lit> = sel.iter().map(|b| b.x).collect();
    let k = popcount(g, &xs);
    let default_reachable = below_pow2(g, &taken, &k, sel.len());
    (reach, default_reachable)
}

/// The most possibly-x selector bits that a group of overlapping wildcard labels enumerates.
const MAX_MASKED_ENUMERATION: usize = 12;

/// The most sets of overlapping labels that a group counts by ([`group_by_sets`]).
const MAX_LABEL_SETS: usize = 1 << 10;

/// Whether two labels may overlap: no bit that both test has constant, different values.
fn may_overlap(a: &[XLit], b: &[XLit], wa: &[bool], wb: &[bool]) -> bool {
    let constant = |l: XLit| l.x == Lit::FALSE && (l.v == Lit::TRUE || l.v == Lit::FALSE);
    !(0..a.len()).any(|j| !wa[j] && !wb[j] && constant(a[j]) && constant(b[j]) && a[j].v != b[j].v)
}

/// The representative of `i` in a union-find forest.
fn root(parent: &mut [usize], mut i: usize) -> usize {
    while parent[i] != i {
        parent[i] = parent[parent[i]];
        i = parent[i];
    }
    i
}

/// The groups of labels that may overlap (the connected parts of the overlap relation), each
/// in item order, the groups ordered by their first item.
fn overlap_groups(items: &[(&[XLit], &[XLit])], wild: &[Vec<bool>]) -> Vec<Vec<usize>> {
    let n = items.len();
    let mut parent: Vec<usize> = (0..n).collect();
    for i in 0..n {
        for j in i + 1..n {
            if may_overlap(items[i].0, items[j].0, &wild[i], &wild[j]) {
                let (a, b) = (root(&mut parent, i), root(&mut parent, j));
                if a != b {
                    parent[a.max(b)] = a.min(b);
                }
            }
        }
    }
    let mut groups: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for i in 0..n {
        let r = root(&mut parent, i);
        groups.entry(r).or_default().push(i);
    }
    groups.into_values().collect()
}

/// What a group of labels does: whether each label is taken for some value of the selector, in the
/// order of the group, and the number of values of the selector that surely match a label.
type Group = (Vec<Lit>, Vec<Lit>);

/// The labels of a select with wildcard masks, as `select` has them.
struct Masked<'a> {
    sel: &'a [XLit],
    items: &'a [(&'a [XLit], &'a [XLit])],
    wild: &'a [Vec<bool>],
    /// Whether a label matches some value of the x bits of the selector and of the label.
    can: &'a [Lit],
    /// Whether a label has an x bit that no wildcard covers.
    lx: &'a [Lit],
}

/// Reachability for labels with wildcard masks. A label is a cube (its wildcard bits free);
/// a label with an x bit that no wildcard covers can match but never surely matches. Labels
/// that cannot overlap (a bit that both test has constant, different values) are decided
/// without enumeration: item `i` is reachable iff it can match, and it covers
/// `2^m` values of the selector cube `S` when it is defined, for the `m` selector x bits that
/// it masks. A group of labels that may overlap enumerates the values of the possibly-x selector bits
/// that it tests (up to [`MAX_MASKED_ENUMERATION`], [`group_by_values`]), and with more bits it
/// counts by the sets of labels that overlap (up to [`MAX_LABEL_SETS`], [`group_by_sets`]); the
/// two are the same function. The default is
/// reachable iff the covered values, summed over the disjoint groups, are fewer than
/// `|S| = 2^k`.
fn masked_reach(g: &mut G<'_>, m: &Masked<'_>) -> Result<(Vec<Lit>, Lit), Refusal> {
    let Masked { sel, items, .. } = *m;
    let width = sel.len() + 1;
    let mut reach = vec![Lit::FALSE; items.len()];
    let mut total: Vec<Lit> = Vec::new();
    for group in overlap_groups(items, m.wild) {
        let (taken, covered) = if let [i] = group[..] {
            let covers = g.and(m.can[i], !m.lx[i]);
            let free: Vec<Lit> = sel
                .iter()
                .zip(&m.wild[i])
                .map(|(s, w)| if *w { s.x } else { Lit::FALSE })
                .collect();
            let exp = popcount(g, &free);
            (vec![m.can[i]], shl(g, &[covers], &exp, width))
        } else {
            let tested = m.tested(&group);
            if tested.len() <= MAX_MASKED_ENUMERATION {
                group_by_values(g, m, &group, &tested)
            } else {
                let Some(sets) = label_sets(m, &group) else {
                    return Err(Refusal::SelectTooWide {
                        node: 0,
                        labels: group.len(),
                        bits: tested.len(),
                        limit: MAX_MASKED_ENUMERATION,
                        sets: MAX_LABEL_SETS,
                    });
                };
                group_by_sets(g, m, &group, &sets)
            }
        };
        for (i, r) in group.iter().zip(taken) {
            reach[*i] = r;
        }
        total = add(g, &total, &covered, width);
    }
    let xs: Vec<Lit> = sel.iter().map(|b| b.x).collect();
    let k = popcount(g, &xs);
    let default_reachable = below_pow2(g, &total, &k, sel.len());
    Ok((reach, default_reachable))
}

impl Masked<'_> {
    /// The possibly-x selector bits that a label of `group` tests.
    fn tested(&self, group: &[usize]) -> Vec<usize> {
        (0..self.sel.len())
            .filter(|j| self.sel[*j].x != Lit::FALSE && group.iter().any(|i| !self.wild[*i][*j]))
            .collect()
    }
}

/// A group decided for each value of the selector bits `tested`.
fn group_by_values(
    g: &mut G<'_>,
    &Masked {
        sel,
        items,
        wild,
        lx,
        ..
    }: &Masked<'_>,
    group: &[usize],
    tested: &[usize],
) -> Group {
    let mut here: Vec<Vec<Lit>> = vec![Vec::new(); group.len()];
    let mut covered = Vec::new();
    for t in 0usize..1 << tested.len() {
        // The selector bit j under the assignment t.
        let fixed = |j: usize| {
            tested.iter().position(|p| *p == j).map(|k| {
                if t >> k & 1 == 1 {
                    Lit::TRUE
                } else {
                    Lit::FALSE
                }
            })
        };
        // The assignment t is a value of the selector cube.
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
        for (gi, i) in group.iter().enumerate() {
            let mut bits = Vec::new();
            for (j, l) in items[*i].0.iter().enumerate() {
                if wild[*i][j] {
                    continue;
                }
                let sv = fixed(j).unwrap_or(sel[j].v);
                let eq = !g.xor(sv, l.v);
                bits.push(g.or(l.x, eq));
            }
            let possible = g.and_all(bits);
            let sure = g.and(possible, !lx[*i]);
            let first = g.and(possible, !earlier);
            here[gi].push(g.and(cons, first));
            earlier = g.or(earlier, sure);
        }
        covered.push(g.and(cons, earlier));
    }
    let reach = here.into_iter().map(|h| g.or_all(h)).collect();
    let count = popcount(g, &covered);
    let free: Vec<Lit> = (0..sel.len())
        .filter(|j| !tested.contains(j))
        .map(|j| sel[j].x)
        .collect();
    let m = popcount(g, &free);
    (reach, shl(g, &count, &m, sel.len() + 1))
}

/// The sets of labels of `group` of which each two may overlap, as positions in the group in
/// ascending order, a set after its first labels alone. `None` for more than [`MAX_LABEL_SETS`].
fn label_sets(m: &Masked<'_>, group: &[usize]) -> Option<Vec<Vec<usize>>> {
    let meet = |a: usize, b: usize| {
        let (a, b) = (group[a], group[b]);
        may_overlap(m.items[a].0, m.items[b].0, &m.wild[a], &m.wild[b])
    };
    let mut sets: Vec<Vec<usize>> = (0..group.len()).map(|k| vec![k]).collect();
    let mut at = 0;
    while let Some(set) = sets.get(at).cloned() {
        for k in set.last().map_or(0, |l| l + 1)..group.len() {
            if set.iter().all(|a| meet(*a, k)) {
                if sets.len() >= MAX_LABEL_SETS {
                    return None;
                }
                sets.push(set.iter().copied().chain([k]).collect());
            }
        }
        at += 1;
    }
    (sets.len() <= MAX_LABEL_SETS).then_some(sets)
}

/// A group decided by counting, without a value of the selector: the same function as
/// [`group_by_values`], for any number of selector bits.
///
/// The selector cube `S` is every value of the selector (its x bits free). A label is a cube too: `P_i` has the
/// values that it can match (its x bits and wildcards free), and one without an x matches them surely.
/// The cut of cubes is empty or a cube, and then it has `2^f` values for its `f` free bits. It is
/// empty exactly when two of the cubes test a bit with different values. So the size of a cut is
/// a function of pairs of labels and of a count of bits, and the size of a union follows by inclusion and
/// exclusion: the sum over the sets of sure labels, those of an odd number added and those of an
/// even number taken off, of the size of the cut with `S`. A set with two labels that cannot
/// overlap adds 0 and is left out ([`label_sets`]).
///
/// - The covered values are the union of the sure labels in `S`.
/// - Item `i` is taken for some value iff `S & P_i` has a value that no earlier sure label has: the
///   union of these labels inside `S & P_i` is smaller than `S & P_i`.
///
/// All sums are taken modulo `2^(n + 1)` for `n` selector bits. Every size is at most `2^n`, so
/// a size is its remainder and two sizes are equal exactly when their remainders are.
fn group_by_sets(
    g: &mut G<'_>,
    &Masked {
        sel,
        items,
        wild,
        can,
        lx,
    }: &Masked<'_>,
    group: &[usize],
    sets: &[Vec<usize>],
) -> Group {
    let width = sel.len() + 1;
    // Whether bit `j` has both values in the cut of `S` and the cube of label `i`.
    let free_bit = |g: &mut G<'_>, i: usize, j: usize| {
        if wild[i][j] {
            sel[j].x
        } else {
            g.and(sel[j].x, items[i].0[j].x)
        }
    };
    // The sum of the sizes with a plus sign and of those with a minus sign: of the union of the
    // sure labels, and of the earlier sure labels inside the cube of each label.
    let mut union: [Vec<Lit>; 2] = Default::default();
    let mut inside: Vec<[Vec<Lit>; 2]> = vec![Default::default(); group.len()];
    // Whether no bit that both labels test shows a difference. An x bit of the second is free.
    let mut meet = vec![vec![Lit::TRUE; group.len()]; group.len()];
    for (b, ib) in group.iter().enumerate() {
        for (a, ia) in group[..b].iter().enumerate() {
            let same: Vec<Lit> = (0..sel.len())
                .filter(|j| !wild[*ia][*j] && !wild[*ib][*j])
                .map(|j| {
                    let (la, lb) = (items[*ia].0[j], items[*ib].0[j]);
                    let eq = !g.xor(la.v, lb.v);
                    g.or(lb.x, eq)
                })
                .collect();
            meet[a][b] = g.and_all(same);
        }
    }
    // Whether the labels of each set are sure and have a common value in `S`.
    let mut common: BTreeMap<&[usize], Lit> = BTreeMap::new();
    common.insert(&[], Lit::TRUE);
    for set in sets {
        let Some((last, front)) = set.split_last() else {
            continue;
        };
        let i = group[*last];
        let earlier = common.get(front).copied().unwrap_or(Lit::FALSE);
        let meets = g.and_all(front.iter().map(|a| meet[*a][*last]).collect::<Vec<_>>());
        // `S` and each label have a common value (`can`), and so have each two of the labels.
        let nonempty = {
            let first = g.and(earlier, meets);
            g.and(first, can[i])
        };
        if !front.is_empty() {
            // The sure labels of `front` inside the cube of the last one, whose x bits are free.
            let free: Vec<Lit> = (0..sel.len())
                .filter(|j| front.iter().all(|a| wild[group[*a]][*j]))
                .map(|j| free_bit(g, i, j))
                .collect();
            let size = cube_size(g, nonempty, &free, width);
            let sum = &mut inside[*last][usize::from(front.len().is_multiple_of(2))];
            *sum = add(g, sum, &size, width);
        }
        let sure = g.and(nonempty, !lx[i]);
        common.insert(set, sure);
        let free: Vec<Lit> = (0..sel.len())
            .filter(|j| set.iter().all(|a| wild[group[*a]][*j]))
            .map(|j| sel[j].x)
            .collect();
        let size = cube_size(g, sure, &free, width);
        let sum = &mut union[usize::from(set.len().is_multiple_of(2))];
        *sum = add(g, sum, &size, width);
    }
    let mut reach = Vec::with_capacity(group.len());
    for (i, [plus, minus]) in group.iter().zip(&inside) {
        // `S & P_i` is larger than `plus - minus`, the part of it that is taken before.
        let free: Vec<Lit> = (0..sel.len()).map(|j| free_bit(g, *i, j)).collect();
        let whole = cube_size(g, can[*i], &free, width);
        let whole = add(g, minus, &whole, width);
        let differs: Vec<Lit> = (0..width)
            .map(|b| g.xor(whole[b], plus.get(b).copied().unwrap_or(Lit::FALSE)))
            .collect();
        let larger = g.or_all(differs);
        reach.push(g.and(can[*i], larger));
    }
    // `plus - minus` is `!(!plus + minus)`.
    let [plus, minus] = &union;
    let not_plus: Vec<Lit> = (0..width)
        .map(|b| !plus.get(b).copied().unwrap_or(Lit::FALSE))
        .collect();
    let covered = add(g, &not_plus, minus, width);
    (reach, covered.into_iter().map(|b| !b).collect())
}

/// `2^f` for the number `f` of bits of `free` that are 1 where `nonempty` is 1, else 0.
fn cube_size(g: &mut G<'_>, nonempty: Lit, free: &[Lit], width: usize) -> Vec<Lit> {
    let f = popcount(g, free);
    shl(g, &[nonempty], &f, width)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The input bits of a select of `n` bits with `labels` labels: the two rails of the selector,
    /// then those of each label.
    struct Case {
        n: usize,
        labels: usize,
        wild: Vec<Vec<bool>>,
        /// For a label bit that is constant its rails, else `None`: two inputs.
        konst: Vec<Vec<Option<(bool, bool)>>>,
    }

    /// The input values of `count` patterns, 64 to a word. The first inputs go through all
    /// their values, so `2^inputs` patterns are all of them.
    fn all_patterns(inputs: usize) -> Vec<Vec<u64>> {
        let words = 1usize << inputs.saturating_sub(6);
        (0..inputs)
            .map(|i| {
                (0..words)
                    .map(|w| {
                        if i < 6 {
                            const BASE: [u64; 6] = [
                                0xaaaa_aaaa_aaaa_aaaa,
                                0xcccc_cccc_cccc_cccc,
                                0xf0f0_f0f0_f0f0_f0f0,
                                0xff00_ff00_ff00_ff00,
                                0xffff_0000_ffff_0000,
                                0xffff_ffff_0000_0000,
                            ];
                            BASE[i]
                        } else if w >> (i - 6) & 1 == 1 {
                            u64::MAX
                        } else {
                            0
                        }
                    })
                    .collect()
            })
            .collect()
    }

    /// Whether the two forms of the group of all labels of `case` differ for some pattern. The group is
    /// taken as one whether its labels overlap or not, so the two forms are compared outside
    /// what [`masked_reach`] asks of them too. `patterns` makes the values of the inputs from their number.
    fn differs(case: &Case, patterns: impl Fn(usize) -> Vec<Vec<u64>>) -> bool {
        let mut aig = AigBuilder::new();
        let mut inputs = 0;
        let mut bit = |aig: &mut AigBuilder, konst: Option<(bool, bool)>| {
            let mut rail = |k: Option<bool>| match k {
                Some(true) => Lit::TRUE,
                Some(false) => Lit::FALSE,
                None => {
                    inputs += 1;
                    aig.input(format!("i{inputs}"))
                }
            };
            XLit {
                v: rail(konst.map(|k| k.0)),
                x: rail(konst.map(|k| k.1)),
            }
        };
        let sel: Vec<XLit> = (0..case.n).map(|_| bit(&mut aig, None)).collect();
        let labels: Vec<Vec<XLit>> = (0..case.labels)
            .map(|i| {
                (0..case.n)
                    .map(|j| bit(&mut aig, case.konst[i][j]))
                    .collect()
            })
            .collect();
        let items: Vec<(&[XLit], &[XLit])> = labels.iter().map(|l| (&l[..], &[][..])).collect();
        let mut g = G::new(&mut aig);
        let (mut can, mut lx) = (Vec::new(), Vec::new());
        for (l, w) in labels.iter().zip(&case.wild) {
            let (mut bits, mut xs) = (Vec::new(), Vec::new());
            for j in (0..case.n).filter(|j| !w[*j]) {
                let eq = !g.xor(sel[j].v, l[j].v);
                let unknown = g.or(sel[j].x, l[j].x);
                bits.push(g.or(unknown, eq));
                xs.push(l[j].x);
            }
            can.push(g.and_all(bits));
            lx.push(g.or_all(xs));
        }
        let m = Masked {
            sel: &sel,
            items: &items,
            wild: &case.wild,
            can: &can,
            lx: &lx,
        };
        let group: Vec<usize> = (0..case.labels).collect();
        let tested = m.tested(&group);
        let (r0, c0) = group_by_values(&mut g, &m, &group, &tested);
        let sets = label_sets(&m, &group).expect("few labels");
        let (r1, c1) = group_by_sets(&mut g, &m, &group, &sets);
        assert_eq!((c0.len(), c1.len()), (case.n + 1, case.n + 1));
        let diff: Vec<Lit> = (r0.iter().chain(&c0))
            .zip(r1.iter().chain(&c1))
            .map(|(a, b)| g.xor(*a, *b))
            .collect();
        let bad = g.or_all(diff);
        aig.bad("differs".to_owned(), bad);
        let aig = aig.finish().expect("the graph is complete");
        let values = patterns(inputs);
        let words = values.first().map_or(1, Vec::len);
        let vars = usize::try_from(aig.num_vars()).expect("small") + 1;
        let mut row = vec![0u64; vars];
        let of = |row: &[u64], l: Lit| {
            let v = row[l.var() as usize];
            if l.is_negated() { !v } else { v }
        };
        (0..words).any(|w| {
            for ((_, var), v) in aig.inputs().zip(&values) {
                row[var as usize] = v[w];
            }
            for (var, a, b) in aig.ands() {
                row[var as usize] = of(&row, a) & of(&row, b);
            }
            of(&row, bad) != 0
        })
    }

    /// Every mask of `labels` labels of `n` bits.
    fn masks(n: usize, labels: usize) -> impl Iterator<Item = Vec<Vec<bool>>> {
        (0..1u32 << (n * labels)).map(move |m| {
            (0..labels)
                .map(|i| (0..n).map(|j| m >> (i * n + j) & 1 == 1).collect())
                .collect()
        })
    }

    #[test]
    fn a_group_by_sets_is_the_group_by_values_for_all_small_cases() {
        // Every value of both rails of the selector and of the labels, for every mask.
        for (n, labels) in [(1, 2), (1, 3), (1, 4), (2, 2), (2, 3), (3, 2)] {
            for wild in masks(n, labels) {
                let konst = vec![vec![None; n]; labels];
                let case = Case {
                    n,
                    labels,
                    wild,
                    konst,
                };
                assert!(!differs(&case, all_patterns), "{:?}", case.wild);
            }
        }
    }

    #[test]
    fn a_group_by_sets_is_the_group_by_values_for_constant_labels() {
        // Up to 6 constant labels of up to 6 bits with every value of the selector. A label bit that no
        // wildcard covers is an x now and then.
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut below = |n: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            usize::try_from((state >> 33) % n).expect("small")
        };
        for round in 0..600 {
            let (n, labels) = (1 + below(6), 2 + below(5));
            let table = |f: &mut dyn FnMut() -> bool| -> Vec<Vec<bool>> {
                (0..labels).map(|_| (0..n).map(|_| f()).collect()).collect()
            };
            let wild = table(&mut || below(2) == 0);
            let (v, x) = (table(&mut || below(2) == 0), table(&mut || below(12) == 0));
            let konst = v
                .iter()
                .zip(&x)
                .map(|(v, x)| v.iter().zip(x).map(|(v, x)| Some((*v, *x))).collect())
                .collect();
            let case = Case {
                n,
                labels,
                wild,
                konst,
            };
            assert!(!differs(&case, all_patterns), "{round}");
        }
    }
}
