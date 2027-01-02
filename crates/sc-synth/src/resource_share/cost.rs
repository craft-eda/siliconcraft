//! The area estimate that decides whether a share pays, in AND nodes of the lowered circuit
//! (an xor counts 3).
//!
//! The numbers follow the structures that the stage `lower` builds and depend on what the operands
//! are, because the lowering folds constants and constant bits:
//!
//! - the effective width of an operand is the width of what is not a constant bit: a
//!   zero extension counts its inner value (a sign extension repeats a variable bit and counts
//!   its full width), a constant its bit length. An op costs by
//!   the widest operand that is no constant; the bits above are folded;
//! - `add`: 7 ANDs a bit for each operand that is no constant but one (a sum, a carry and a
//!   propagate), and a half adder chain (4 a bit, from the lowest set bit of the constant, the
//!   first bit free) for all constants together;
//! - `sub`: 7 a bit, or a half adder chain for a constant subtrahend;
//! - `mul`: the low half of the partial products (`4 w^2`), or the shifted copies of the other
//!   factor at the digits of a constant (about `14 w`);
//! - the divisions: `w` rows of a subtract and a select (`10 w^2`; the signed forms add the sign
//!   handling, `14 w`);
//! - a shifter: `ceil(log2 w)` stages of a mux (3) a bit, and nothing for a constant amount (a
//!   move of wires);
//! - `icmp`: an equality is an xor and an and tree (4 a bit, 1 against a constant); an order
//!   compare a borrow chain (4 a bit, 2 against a constant).
//!
//! An operand mux is 3 ANDs a bit of the wider arm, or 1 when one arm is a constant. These are
//! estimates for a decision, not a measure: the area that counts is measured after the map.

use craft_word::{OpKind, Pred};

/// What the estimate knows of an operand.
#[derive(Clone, Copy, Debug)]
pub(super) struct Operand {
    /// The number of low zero bits, for a constant.
    pub(super) konst: Option<u32>,
    /// The effective width.
    pub(super) eff: u32,
}

/// The AND nodes of an op of this kind with result and operand width `w`.
pub(super) fn op_cost(kind: OpKind, pred: Option<Pred>, w: u32, ops: &[Operand]) -> i64 {
    let nconst = i64::try_from(ops.iter().filter(|o| o.konst.is_some()).count()).unwrap_or(0);
    let nvar = i64::try_from(ops.len()).unwrap_or(0) - nconst;
    let ew = ops
        .iter()
        .filter(|o| o.konst.is_none())
        .map(|o| o.eff)
        .max()
        .map_or(0, |e| e.min(w));
    let ew = i64::from(ew);
    let wf = i64::from(w);
    let chain = |tz: u32| 4 * (ew - i64::from(tz) - 1).max(0);
    let tz_min = ops.iter().filter_map(|o| o.konst).min().unwrap_or(0);
    match kind {
        OpKind::Add => {
            if nvar == 0 {
                0
            } else {
                7 * ew * (nvar - 1)
                    + if nconst == 0 {
                        0
                    } else if nvar == 1 {
                        chain(tz_min)
                    } else {
                        4 * ew
                    }
            }
        }
        OpKind::Sub => match (
            ops.first().and_then(|o| o.konst),
            ops.get(1).and_then(|o| o.konst),
        ) {
            (Some(_), Some(_)) => 0,
            (_, Some(tz)) => chain(tz),
            _ => 7 * ew,
        },
        OpKind::Mul => {
            if nvar == 0 {
                0
            } else if nconst > 0 {
                (4 * ew * ew).min(14 * ew)
            } else {
                4 * ew * ew
            }
        }
        OpKind::DivU | OpKind::ModU => 10 * wf * wf,
        OpKind::DivS | OpKind::ModS => 10 * wf * wf + 14 * wf,
        OpKind::Shl | OpKind::ShrU | OpKind::ShrS => {
            if ops.get(1).is_some_and(|o| o.konst.is_some()) {
                0
            } else {
                3 * wf * i64::from(ceil_log2(wf))
            }
        }
        OpKind::Icmp => {
            let eq = matches!(pred, Some(Pred::Eq | Pred::Ne));
            match (nvar, eq) {
                (0, _) => 0,
                (1, true) => ew,
                (1, false) => 2 * ew,
                _ => 4 * ew,
            }
        }
        _ => 0,
    }
}

fn ceil_log2(w: i64) -> u32 {
    if w <= 1 {
        0
    } else {
        u32::try_from(w - 1).unwrap_or(u32::MAX).bit_width()
    }
}

/// The AND nodes of one operand mux over `eff` bits.
pub(super) fn mux_cost(eff: u32, has_const: bool) -> i64 {
    i64::from(eff) * if has_const { 1 } else { 3 }
}
