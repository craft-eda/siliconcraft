//! The affine form of a computed start or offset: `v = c * x + d` with constants `c` and `d`,
//! exact for every value of `x`.
//!
//! A start such as `8*i + 3` is lowered as `add(mul(zext(i), 8), 3)`. The form follows the
//! ops from `v` down through extensions, low extracts, concatenations with constants, and sums,
//! differences, products, negations and left shifts with one computed operand, to the value `x`
//! at the bottom (`i`). Each op is modular in its width, so each step is checked: the values
//! that `c * x + d` takes for every `x` must be inside the range of the op's width, read signed
//! or unsigned as the user of the value reads it; a step that may wrap ends the form there,
//! and the value of that op is `x`.
//!
//! The values of `x` are then the only values the start can take, so a select needs one
//! candidate per value of `x` that puts a selected bit inside the variable, not one per bit
//! offset of the variable.

#![allow(
    clippy::many_single_char_names,
    reason = "the form is c * x + d over the values v, w, a, i, k of the ops"
)]

use crate::{OpKind, ValueId, WordIr};

/// The most ops that the form follows below a value.
const MAX_STEPS: usize = 64;

/// The widest value whose integer range is held: every bound below fits an `i128`.
const MAX_WIDTH: u32 = 120;

/// `v = c * x + d` for every value of `x`, with `x` read signed when `signed` and `v` read as
/// the caller asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Affine {
    pub x: ValueId,
    pub signed: bool,
    pub c: i128,
    pub d: i128,
}

/// The integers that `w` bits hold, read signed or unsigned; `None` above `MAX_WIDTH`.
#[must_use]
pub fn int_range(w: u32, signed: bool) -> Option<(i128, i128)> {
    if w == 0 || w > MAX_WIDTH {
        return None;
    }
    Some(if signed {
        (-(1i128 << (w - 1)), (1i128 << (w - 1)) - 1)
    } else {
        (0, (1i128 << w) - 1)
    })
}

impl Affine {
    /// The values of `x`, as integers.
    #[must_use]
    pub fn x_range(&self, ir: &WordIr) -> Option<(i128, i128)> {
        int_range(ir.value_width(self.x), self.signed)
    }

    /// The value of `c * x + d` over the values of `x`: the least and the greatest.
    fn range(&self, ir: &WordIr) -> Option<(i128, i128)> {
        let (lo, hi) = self.x_range(ir)?;
        let a = self.c.checked_mul(lo)?.checked_add(self.d)?;
        let b = self.c.checked_mul(hi)?.checked_add(self.d)?;
        Some((a.min(b), a.max(b)))
    }

    /// The bits of `x` for the integer `xv`, which is one of its values.
    #[must_use]
    pub fn x_bits(&self, ir: &WordIr, xv: i128) -> u128 {
        xv.cast_unsigned() & mask(ir.value_width(self.x))
    }

    /// The integer of the bits `u` of `x`.
    #[must_use]
    pub fn x_of_bits(&self, ir: &WordIr, u: u128) -> i128 {
        if self.signed {
            sx(u, ir.value_width(self.x))
        } else {
            u.cast_signed()
        }
    }
}

/// The affine form of `v` read signed or unsigned. It always exists: at worst `v` itself with
/// `c = 1` and `d = 0`.
#[must_use]
pub fn affine(ir: &WordIr, v: ValueId, signed: bool) -> Affine {
    // Down the ops with one computed operand, each with the reading its user needs.
    let mut chain: Vec<(ValueId, bool)> = Vec::new();
    let mut cur = (v, signed);
    while chain.len() < MAX_STEPS {
        let Some(next) = below(ir, cur) else {
            break;
        };
        chain.push(cur);
        cur = next;
    }
    let mut a = Affine {
        x: cur.0,
        signed: cur.1,
        c: 1,
        d: 0,
    };
    // Up again: each step that may wrap starts the form anew at its own value.
    for (val, s) in chain.iter().rev() {
        a = lift(ir, *val, *s, &a).unwrap_or(Affine {
            x: *val,
            signed: *s,
            c: 1,
            d: 0,
        });
    }
    a
}

/// The constant operands of `op` and the single computed one, by position; `None` when the
/// op has not exactly one computed operand.
fn one_computed(ir: &WordIr, args: &[ValueId]) -> Option<usize> {
    let mut found = None;
    for (i, a) in args.iter().enumerate() {
        if const_of(ir, *a).is_none() {
            if found.is_some() {
                return None;
            }
            found = Some(i);
        }
    }
    found
}

/// The operand below `v` that the form follows, with the reading it needs.
fn below(ir: &WordIr, (v, signed): (ValueId, bool)) -> Option<(ValueId, bool)> {
    let op = ir.value_op(v);
    let args = ir.op_args(op);
    let w = ir.value_width(v);
    match ir.op_kind(op) {
        OpKind::Zext => {
            let a = *args.first()?;
            Some((a, signed && ir.value_width(a) == w))
        }
        OpKind::Sext => {
            let a = *args.first()?;
            (signed || ir.value_width(a) == w).then_some((a, signed))
        }
        OpKind::Extract => {
            let a = *args.first()?;
            (ir.op_attr(op)[0] == 0).then_some((a, signed))
        }
        OpKind::Add => Some((args[one_computed(ir, &args)?], signed)),
        OpKind::Sub | OpKind::Mul if args.len() == 2 => {
            Some((args[one_computed(ir, &args)?], signed))
        }
        OpKind::Shl if args.len() == 2 => {
            (one_computed(ir, &args)? == 0).then_some((args[0], signed))
        }
        OpKind::Neg => Some((*args.first()?, signed)),
        OpKind::Concat => Some((args[one_computed(ir, &args)?], false)),
        _ => None,
    }
}

/// The form of `v` (read `signed`) from the form `a` of the operand that [`below`] picked;
/// `None` when the op may wrap or a number does not fit.
fn lift(ir: &WordIr, v: ValueId, signed: bool, a: &Affine) -> Option<Affine> {
    let op = ir.value_op(v);
    let args = ir.op_args(op);
    let w = ir.value_width(v);
    let (lo_v, hi_v) = int_range(w, signed)?;
    let fits = |n: Affine| -> Option<Affine> {
        let (lo, hi) = n.range(ir)?;
        (lo >= lo_v && hi <= hi_v).then_some(n)
    };
    let with = |c: i128, d: i128| Affine { c, d, ..*a };
    // A constant operand of `w` bits, as the two integers that its bits stand for modulo
    // `2^w`; the first one that keeps the form in range is taken.
    let consts = |k: u128| -> [i128; 2] { [sx(k, w), k.cast_signed()] };
    match ir.op_kind(op) {
        OpKind::Zext | OpKind::Sext | OpKind::Extract => fits(*a),
        OpKind::Neg => fits(with(a.c.checked_neg()?, a.d.checked_neg()?)),
        OpKind::Add => {
            let mut k: u128 = 0;
            for x in &args {
                if let Some((_, c)) = const_of(ir, *x) {
                    k = k.wrapping_add(c);
                }
            }
            let k = k & mask(w);
            consts(k)
                .into_iter()
                .find_map(|k| fits(with(a.c, a.d.checked_add(k)?)))
        }
        OpKind::Sub => {
            let i = one_computed(ir, &args)?;
            let (_, k) = const_of(ir, args[1 - i])?;
            consts(k).into_iter().find_map(|k| {
                if i == 0 {
                    fits(with(a.c, a.d.checked_sub(k)?))
                } else {
                    fits(with(a.c.checked_neg()?, k.checked_sub(a.d)?))
                }
            })
        }
        OpKind::Mul => {
            let i = one_computed(ir, &args)?;
            let (_, k) = const_of(ir, args[1 - i])?;
            consts(k)
                .into_iter()
                .find_map(|k| fits(with(a.c.checked_mul(k)?, a.d.checked_mul(k)?)))
        }
        OpKind::Shl => {
            let (_, k) = const_of(ir, args[1])?;
            if k >= u128::from(w) {
                return None;
            }
            let m = 1i128.checked_shl(u32::try_from(k).ok()?)?;
            fits(with(a.c.checked_mul(m)?, a.d.checked_mul(m)?))
        }
        OpKind::Concat => {
            // The first operand is the most significant.
            // Each operand sits at the bits of the operands after it; the value is
            // `x * 2^low + k` with `low` the position of the computed operand.
            let i = one_computed(ir, &args)?;
            let (mut pos, mut low) = (0u32, 0u32);
            let mut k: i128 = 0;
            for (j, x) in args.iter().enumerate().rev() {
                if j == i {
                    low = pos;
                } else {
                    let (_, c) = const_of(ir, *x)?;
                    let c = i128::try_from(c).ok()?;
                    k = k.checked_add(c.checked_mul(1i128.checked_shl(pos)?)?)?;
                }
                pos = pos.checked_add(ir.value_width(*x))?;
            }
            let m = 1i128.checked_shl(low)?;
            fits(with(
                a.c.checked_mul(m)?,
                a.d.checked_mul(m)?.checked_add(k)?,
            ))
        }
        _ => None,
    }
}

fn mask(w: u32) -> u128 {
    if w >= 128 {
        u128::MAX
    } else {
        (1u128 << w) - 1
    }
}

/// The constant that op `v` makes, when it is a `const` of at most 128 bits, with its width.
#[must_use]
pub fn const_of(ir: &WordIr, v: ValueId) -> Option<(u32, u128)> {
    let op = ir.value_op(v);
    if ir.op_kind(op) != OpKind::Const {
        return None;
    }
    let bits = ir.const_bits(op);
    if bits.width() > 128 {
        return None;
    }
    let mut v = 0u128;
    for (i, w) in bits.words().iter().enumerate() {
        v |= u128::from(*w) << (32 * i);
    }
    Some((bits.width(), v))
}

/// `v` of `w` bits as a signed number.
#[must_use]
pub fn sx(v: u128, w: u32) -> i128 {
    if w == 0 {
        0
    } else if w < 128 && v >> (w - 1) & 1 == 1 {
        (v | !mask(w)).cast_signed()
    } else {
        v.cast_signed()
    }
}
