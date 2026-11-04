//! Bit-blasting of logic operators.
//!
//! Values are 0, 1 and x on two rails (a value rail and an x rail per bit), no z rail: the
//! synthesis reading of IEEE 1364.1-2002 clause 5.5 (p. 13) with the operator semantics of
//! IEEE 1800-2023: bitwise operators (11.4.8, Tables 11-11 to 11-15), reductions (11.4.9),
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
    aig: &'a mut AigBuilder,
    ands: HashMap<(u32, u32), Lit>,
}

impl<'a> G<'a> {
    pub(crate) fn new(aig: &'a mut AigBuilder) -> G<'a> {
        G {
            aig,
            ands: HashMap::new(),
        }
    }

    pub(crate) fn and(&mut self, a: Lit, b: Lit) -> Lit {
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
enum Hook {
    IfOnX,
    CondOnX,
    CaseOnX,
    DefaultAlwaysReachable,
    AndIgnoresDefinite0,
    ReconvergentXCancels,
    ShiftXAmount,
    DynSliceXIndex,
    TwoStateKeepsX,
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
            Hook::ReconvergentXCancels => Mutation::ReconvergentXCancels,
            Hook::ShiftXAmount => Mutation::ShiftXAmountIsZero,
            Hook::DynSliceXIndex => Mutation::DynSliceXIndexIsZero,
            Hook::TwoStateKeepsX => Mutation::TwoStateKeepsX,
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
    let out = dual(&mut g, op, args, width, rules, Form::Merged)?;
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
    form_of: Form,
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
        // x and z read 0 (6.11.2); the x rail is structurally 0, so the property that an x rail
        // is 0 when the x rails it reads are holds trivially.
        Op::TwoState => {
            let a = arg(op, args, 0)?;
            if mutated(rules, Hook::TwoStateKeepsX) {
                return Ok(a.to_vec());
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
        // The x rails below are gated by "some operand bit is x": without one, the operand is
        // surely true or surely false, so the gate changes no value, and a structural constant
        // propagation that knows the x rails are 0 sees the result x rail as 0.
        Op::LogNot => {
            let a = arg(op, args, 0)?;
            let (t, f) = g.truth(a);
            let some_x = g.any_x(a);
            let neither = g.and(!t, !f);
            let x = g.and(some_x, neither);
            Ok(vec![XLit { v: !t, x }])
        }
        Op::LogAnd | Op::LogOr => {
            let (a, b) = (arg(op, args, 0)?, arg(op, args, 1)?);
            let (ta, fa) = g.truth(a);
            let (tb, fb) = g.truth(b);
            let (one, zero) = if matches!(op, Op::LogAnd) {
                (g.and(ta, tb), g.or(fa, fb))
            } else {
                (g.or(ta, tb), g.and(fa, fb))
            };
            let (xa, xb) = (g.any_x(a), g.any_x(b));
            let some_x = g.or(xa, xb);
            let neither = g.and(!one, !zero);
            let x = g.and(some_x, neither);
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
            Ok(cond_mux(g, *form, s, t, e, rules, form_of))
        }
        Op::Select { form, wild } => select(g, op, *form, wild, args, rules, form_of),
        _ => Err(internal(format!(
            "the logic blaster does not handle {op:?}"
        ))),
    }
}

/// 11.4.8, Tables 11-11 to 11-15.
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

/// The gate form of a conditional or a select whose selector may be x. Both forms give the same
/// function on both rails of every result bit; [`Form::Merged`] is the one that ships, and
/// [`Form::Chain`] is the earlier form, kept for the test that compares the two.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Form {
    /// A conditional: the value rail is one mux on "not surely false". A select: the merge of the
    /// reachable values alone, whose reach is the first matching item when everything is defined.
    Merged,
    /// A conditional: two muxes on "surely true" and "surely false" around the merge. A select: a
    /// priority chain for the defined case, the merge for the x case, and a mux between them.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "the reference form of the tests")
    )]
    Chain,
}

/// 11.4.11, Table 11-20: a true condition takes the first value, a false one the second, an
/// x condition merges per bit (equal defined bits stay, every other pair is x).
///
/// With `st` and `sf` the selector surely true and surely false (never both), the
/// [`Form::Merged`] gates are: value `sf ? b.v : a.v` (the merge keeps the first value rail, so
/// "surely true" and "neither" agree), x `sf ? b.x : a.x | (!st & (b.x | a.v ^ b.v))`.
fn cond_mux(
    g: &mut G<'_>,
    form: SelectForm,
    sel: &[XLit],
    t: &[XLit],
    e: &[XLit],
    rules: Rules,
    form_of: Form,
) -> Vec<XLit> {
    let (st, sf) = g.truth(sel);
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
            if form_of == Form::Merged {
                let diff = g.xor(a.v, b.v);
                let other = g.or(b.x, diff);
                // Gated by "some selector bit is x", which changes no value (a defined selector
                // is surely true or surely false) and lets a structural constant propagation
                // that knows the x rails are 0 see the x rail as 0.
                let open = g.and(sel_x, !st);
                let unsure = g.and(open, other);
                let keep = g.or(a.x, unsure);
                return XLit {
                    v: g.mux(sf, b.v, a.v),
                    x: g.mux(sf, b.x, keep),
                };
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
    form_of: Form,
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
    // can[i]: the label i matches some value of the x bits of the selector and of the label.
    // For a defined selector and label this is plain equality.
    let mut can = Vec::new();
    for (i, (label, _)) in items.iter().enumerate() {
        let mut bits: Vec<Lit> = Vec::new();
        let mut xs: Vec<Lit> = Vec::new();
        for (j, (s, l)) in sel.iter().zip(*label).enumerate() {
            if is_wild(i, j) {
                continue;
            }
            let eq = !g.xor(s.v, l.v);
            let unknown = g.or(s.x, l.x);
            bits.push(g.or(unknown, eq));
            xs.push(l.x);
        }
        can.push(g.and_all(bits));
        lx.push(g.or_all(xs));
    }
    let any_label_x = g.or_all(lx.iter().copied());
    let any_x = g.or(sel_x, any_label_x);
    let width = default.len();
    // Everything defined: the first matching item wins.
    let chain = |g: &mut G<'_>| -> Vec<XLit> {
        let mut chain: Vec<XLit> = default.to_vec();
        for (i, (_, value)) in items.iter().enumerate().rev() {
            chain = value
                .iter()
                .zip(&chain)
                .map(|(v, c)| g.mux_bit(can[i], *v, *c))
                .collect();
        }
        chain
    };
    if any_x == Lit::FALSE {
        return Ok(chain(g));
    }
    if mutated(rules, Hook::CaseOnX) && matches!(form, SelectForm::Case) {
        let chain = chain(g);
        return Ok(chain_on_x(g, any_x, &chain, default));
    }
    let (reach, default_reachable) = if masked {
        masked_reach(g, sel, &items, wild, &can, &lx)?
    } else {
        unmasked_reach(g, sel, &items, &can, &lx)
    };
    // The merged form needs the reach of a defined selector and defined labels to be the first
    // matching item, which the mutation breaks; it keeps the chain.
    let form_of = if mutated(rules, Hook::DefaultAlwaysReachable) {
        Form::Chain
    } else {
        form_of
    };
    let default_reachable = if mutated(rules, Hook::DefaultAlwaysReachable) {
        Lit::TRUE
    } else {
        default_reachable
    };
    // The merge of the reachable values.
    let mut members: Vec<(Lit, &[XLit])> = items
        .iter()
        .enumerate()
        .map(|(i, (_, v))| (reach[i], *v))
        .collect();
    members.push((default_reachable, default));
    // With everything defined the reach is the first matching item alone, or the default when no
    // item matches, so the merge is that value: its x rail is the item's x rail, and the value
    // rail of the item is the "some reachable value rail is 1" term. The chain is not needed.
    if form_of == Form::Merged {
        return Ok((0..width)
            .map(|k| {
                let mut ones = Vec::new();
                let mut zeros = Vec::new();
                let mut xs = Vec::new();
                let mut vs = Vec::new();
                for (r, v) in &members {
                    let b = v[k];
                    let (b1, b0) = (g.is1(b), g.is0(b));
                    ones.push(g.and(*r, b1));
                    zeros.push(g.and(*r, b0));
                    xs.push(g.and(*r, b.x));
                    vs.push(g.and(*r, b.v));
                }
                let any1 = g.or_all(ones);
                let any0 = g.or_all(zeros);
                let some_x = g.or_all(xs);
                let some_v = g.or_all(vs);
                // Both a 1 and a 0 reachable needs an x selector or label: gated by `any_x`,
                // which changes no value and keeps the x rail structurally 0 without one.
                let both = g.and(any1, any0);
                let both = g.and(any_x, both);
                XLit {
                    v: g.mux(any_x, any1, some_v),
                    x: g.or(some_x, both),
                }
            })
            .collect());
    }
    let chain = chain(g);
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
        .map(|(c, m)| g.mux_bit(any_x, *m, *c))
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

fn chain_on_x(g: &mut G<'_>, any_x: Lit, chain: &[XLit], default: &[XLit]) -> Vec<XLit> {
    chain
        .iter()
        .zip(default)
        .map(|(c, d)| g.mux_bit(any_x, *d, *c))
        .collect()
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

/// Reachability for labels with wildcard masks. A label is a cube (its wildcard bits free);
/// a label with an x bit that no wildcard covers can match but never surely matches. Labels
/// that cannot overlap (a bit that both test has constant, different values) are decided
/// without enumeration: item `i` is reachable iff it can match, and it covers
/// `2^m` values of the selector cube `S` when it is defined, for the `m` selector x bits that
/// it masks. A group of labels that may overlap enumerates the values of the possibly-x selector bits that it
/// tests (up to [`MAX_MASKED_ENUMERATION`]) and counts the values it covers. The default is
/// reachable iff the covered values, summed over the disjoint groups, are fewer than
/// `|S| = 2^k`.
fn masked_reach(
    g: &mut G<'_>,
    sel: &[XLit],
    items: &[(&[XLit], &[XLit])],
    wild: &[Vec<bool>],
    can: &[Lit],
    lx: &[Lit],
) -> Result<(Vec<Lit>, Lit), Refusal> {
    let width = sel.len() + 1;
    let mut reach = vec![Lit::FALSE; items.len()];
    let mut total: Vec<Lit> = Vec::new();
    for group in overlap_groups(items, wild) {
        if let [i] = group[..] {
            reach[i] = can[i];
            let covers = g.and(can[i], !lx[i]);
            let free: Vec<Lit> = sel
                .iter()
                .zip(&wild[i])
                .map(|(s, w)| if *w { s.x } else { Lit::FALSE })
                .collect();
            let m = popcount(g, &free);
            let weight = shl(g, &[covers], &m, width);
            total = add(g, &total, &weight, width);
            continue;
        }
        let tested: Vec<usize> = (0..sel.len())
            .filter(|j| sel[*j].x != Lit::FALSE && group.iter().any(|i| !wild[*i][*j]))
            .collect();
        if tested.len() > MAX_MASKED_ENUMERATION {
            return Err(Refusal::SelectTooWide {
                node: 0,
                labels: group.len(),
                bits: tested.len(),
                limit: MAX_MASKED_ENUMERATION,
            });
        }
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
        for (gi, i) in group.iter().enumerate() {
            reach[*i] = g.or_all(here[gi].iter().copied());
        }
        let count = popcount(g, &covered);
        let free: Vec<Lit> = (0..sel.len())
            .filter(|j| !tested.contains(j))
            .map(|j| sel[j].x)
            .collect();
        let m = popcount(g, &free);
        let weight = shl(g, &count, &m, width);
        total = add(g, &total, &weight, width);
    }
    let xs: Vec<Lit> = sel.iter().map(|b| b.x).collect();
    let k = popcount(g, &xs);
    let default_reachable = below_pow2(g, &total, &k, sel.len());
    Ok((reach, default_reachable))
}

#[cfg(test)]
mod tests {
    //! The merged gate form of a conditional and a select gives the same function on both rails
    //! of every result bit as the chain form, on random operands with a fixed seed.

    use super::{Form, G, dual};
    use crate::aig::{AigBuilder, Lit};
    use crate::blast::XLit;
    use crate::ir::{Op, SelectForm};
    use crate::rules::Rules;

    /// The `SplitMix64` generator.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }

        fn pick(&mut self, n: usize) -> usize {
            usize::try_from(self.below(n as u64)).unwrap_or(0)
        }
    }

    /// A random operand bit: a constant 0, 1 or x, a defined input or a four-state input.
    fn bit(rng: &mut Rng, aig: &mut AigBuilder, constants: bool) -> XLit {
        let kind = rng.below(if constants { 6 } else { 2 });
        let input = |aig: &mut AigBuilder| {
            let n = aig.num_inputs();
            aig.input(format!("i{n}"))
        };
        match kind {
            1 => XLit::defined(input(aig)),
            2 => XLit::defined(Lit::FALSE),
            3 => XLit::defined(Lit::TRUE),
            4 => XLit {
                v: Lit::FALSE,
                x: Lit::TRUE,
            },
            _ => XLit {
                v: input(aig),
                x: input(aig),
            },
        }
    }

    fn word(rng: &mut Rng, aig: &mut AigBuilder, w: u64, constants: bool) -> Vec<XLit> {
        (0..w).map(|_| bit(rng, aig, constants)).collect()
    }

    /// A random conditional or select with its operands.
    fn case(rng: &mut Rng, aig: &mut AigBuilder) -> (Op, Vec<Vec<XLit>>) {
        let width = 1 + rng.below(3);
        if rng.below(3) == 0 {
            let sw = 1 + rng.below(2);
            let args = vec![
                word(rng, aig, sw, true),
                word(rng, aig, width, true),
                word(rng, aig, width, true),
            ];
            let form = [SelectForm::Cond, SelectForm::If][rng.pick(2)];
            return (Op::Mux { form }, args);
        }
        let sw = 1 + rng.below(3);
        let items = 1 + rng.below(5);
        let masked = rng.below(3) == 0;
        let mut args = vec![word(rng, aig, sw, false)];
        let mut wild = Vec::new();
        for _ in 0..items {
            // Labels are mostly constants, as the mapper makes them; some read inputs.
            let label = if rng.below(4) == 0 {
                word(rng, aig, sw, true)
            } else {
                (0..sw)
                    .map(|_| {
                        XLit::defined(if rng.below(2) == 1 {
                            Lit::TRUE
                        } else {
                            Lit::FALSE
                        })
                    })
                    .collect()
            };
            args.push(label);
            args.push(word(rng, aig, width, true));
            if masked {
                wild.push((0..sw).map(|_| rng.below(3) == 0).collect());
            }
        }
        args.push(word(rng, aig, width, true));
        let form = [SelectForm::Case, SelectForm::Unique, SelectForm::Priority][rng.pick(3)];
        (Op::Select { form, wild }, args)
    }

    fn eval(aig: &crate::aig::Aig, inputs: &[bool]) -> Vec<bool> {
        let mut val = vec![false; aig.num_vars() as usize + 1];
        for (k, (_, var)) in aig.inputs().enumerate() {
            val[var as usize] = inputs[k];
        }
        let lit = |val: &[bool], l: Lit| val[l.var() as usize] ^ l.is_negated();
        for (v, a, b) in aig.ands() {
            val[v as usize] = lit(&val, a) && lit(&val, b);
        }
        val
    }

    #[test]
    fn merged_form_equals_chain_form_on_both_rails() {
        let mut rng = Rng(20_261_101);
        let (mut cases, mut merged_ands, mut chain_ands) = (0usize, 0usize, 0usize);
        for _ in 0..4000 {
            let mut aig = AigBuilder::new();
            let (op, args) = case(&mut rng, &mut aig);
            let refs: Vec<&[XLit]> = args.iter().map(Vec::as_slice).collect();
            let width = u32::try_from(args.last().map_or(0, Vec::len)).unwrap_or(0);
            let before = aig.num_vars();
            let new = dual(
                &mut G::new(&mut aig),
                &op,
                &refs,
                width,
                Rules::exact(),
                Form::Merged,
            );
            let mid = aig.num_vars();
            let old = dual(
                &mut G::new(&mut aig),
                &op,
                &refs,
                width,
                Rules::exact(),
                Form::Chain,
            );
            let (new, old) = match (new, old) {
                (Ok(n), Ok(o)) => (n, o),
                (Err(a), Err(b)) => {
                    assert_eq!(a, b);
                    continue;
                }
                (n, o) => panic!("{op:?}: the forms disagree on a refusal: {n:?} {o:?}"),
            };
            cases += 1;
            merged_ands += (mid - before) as usize;
            chain_ands += (aig.num_vars() - mid) as usize;
            let n_in = aig.num_inputs();
            let aig = aig.finish().unwrap_or_else(|e| panic!("{e}"));
            let rounds = if n_in <= 10 { 1usize << n_in } else { 1024 };
            for r in 0..rounds {
                let inputs: Vec<bool> = (0..n_in)
                    .map(|k| {
                        if n_in <= 10 {
                            r >> k & 1 == 1
                        } else {
                            rng.below(2) == 1
                        }
                    })
                    .collect();
                let val = eval(&aig, &inputs);
                let lit = |l: Lit| val[l.var() as usize] ^ l.is_negated();
                for (k, (a, b)) in new.iter().zip(&old).enumerate() {
                    assert_eq!(
                        (lit(a.v), lit(a.x)),
                        (lit(b.v), lit(b.x)),
                        "{op:?}, bit {k}, inputs {inputs:?}"
                    );
                }
            }
        }
        assert!(cases > 3000, "only {cases} cases were not refused");
        assert!(
            merged_ands < chain_ands,
            "the merged form has {merged_ands} gates, the chain form {chain_ands}"
        );
    }
}
