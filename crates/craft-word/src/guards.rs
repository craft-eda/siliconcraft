//! The guards of a division: the range of a dividend that the conditions around its result give.
//!
//! A `divu` or `modu` whose dividend has a small value range wherever its result is seen can
//! divide on fewer bits (the range refinement at branch conditions of bitwidth analysis,
//! Stephenson, Babb and Amarasinghe, PLDI 2000). The range comes from the conditions that guard
//! the result:
//!
//! - From the division, the walk goes up the ops that read its result while each value on the
//!   way has exactly one use, so the walk is the only path by which the result is seen (the
//!   private path). A one-bit `and` on it adds the conjuncts of its other operands as facts; a
//!   `mux` that the path enters as its `1` arm adds the conjuncts of its select. A conjunct is
//!   an operand of a one-bit `and`, flattened. The walk stops at a value with another use, at a
//!   state op, an instance or an output, or after [`WALK`] ops.
//! - A fact is an unsigned `icmp` of a value with a constant of at most 64 bits: an upper
//!   bound (`ule`, `ult`, and their mirrors), a lower bound (`uge`, `ugt`) or both (`eq`).
//!   It bounds every value that reads the same bits: the same value or an `extract` of the same
//!   bits of the same source (the frontend makes one `extract` op per read of a field).
//! - The interval of the dividend under the facts: a constant is itself, a value with facts is
//!   their intersection, `sub` and `add` of two operands follow the intervals when they cannot
//!   wrap, `zext` keeps the interval of its operand; anything else is its whole width. Values
//!   above 64 bits are not narrowed.
//!
//! Each step is exact. Where all facts hold, the dividend is in the interval, so the narrow
//! value equals it and every value on the path is unchanged. Where a fact is 0, its `and` is 0
//! and its `mux` takes the other arm whatever the path carries, so every value above it is
//! unchanged; the values below it have no other use. With don't-care bits (the reference
//! evaluator): the interval rules read only `sub`, `add` and `zext`, whose result is fully
//! cared about only when their operands are, so a dividend that is fully cared about has facts
//! that are, and the argument above holds on cared values; where the dividend is not fully
//! cared about the division before the pass is all don't-care, so the path after it refines
//! the path before it. The use counts are made once per module before any edit, so a walk
//! reads the module as it was.

#![allow(
    clippy::many_single_char_names,
    reason = "d is the dividend, k its narrow width, r a range, w a width"
)]

use std::collections::BTreeMap;

use crate::bits::Bits;
use crate::ids::{NONE, OpId, ValueId};
use crate::ir::WordIr;
use crate::op::{OpKind, Pred};
use crate::rank::ValueRank;

/// The most ops that the walk from a division up its private path visits.
pub const WALK: usize = 16;
/// The most conjuncts read at one `and` (over all its operands) or one select.
const CONJUNCTS: usize = 64;
/// The deepest operand chain that the interval of a dividend follows.
const DEPTH: u32 = 8;

/// An interval of unsigned values, `lo <= hi`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Range {
    lo: u64,
    hi: u64,
}

/// A bound that a fact puts on a value.
#[derive(Clone, Copy, Debug)]
struct Fact {
    value: Key,
    range: Range,
}

/// A value up to the extracts it is taken through: the source, the lowest bit and the width.
/// The frontend makes one `extract` op per read of a field, so two reads of the same bits are
/// two values with one key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    pub base: ValueId,
    pub low: u32,
    pub width: u32,
}

/// The key of `v`.
#[must_use]
pub fn key(ir: &WordIr, v: ValueId) -> Key {
    let mut k = Key {
        base: v,
        low: 0,
        width: ir.value_width(v),
    };
    loop {
        let op = ir.value_op(k.base);
        if ir.op_kind(op) != OpKind::Extract {
            return k;
        }
        k.low += ir.op_attr(op)[0];
        k.base = ir.op_args(op)[0];
    }
}

/// The largest value of `w` bits, `w <= 64`.
fn max_of(w: u32) -> u64 {
    if w >= 64 { u64::MAX } else { (1u64 << w) - 1 }
}

/// The value of a constant of at most 64 bits.
#[must_use]
pub fn const_u64(bits: &Bits) -> Option<u64> {
    let words = bits.words();
    if words.iter().skip(2).any(|x| *x != 0) {
        return None;
    }
    let lo = u64::from(words.first().copied().unwrap_or(0));
    let hi = u64::from(words.get(1).copied().unwrap_or(0));
    Some(lo | hi << 32)
}

/// The per-module view: the single user of each value, by rank.
struct Users {
    rank: ValueRank,
    /// Number of uses of each value.
    uses: Vec<u32>,
    /// The op of the first use.
    user: Vec<Option<OpId>>,
}

impl Users {
    fn new(ir: &WordIr, ops: &[OpId]) -> Users {
        let rank = ValueRank::of_results(ir, ops);
        let mut uses = vec![0u32; rank.len()];
        let mut first = vec![None; rank.len()];
        for op in ops {
            for a in ir.op_args(*op) {
                if let Some(r) = rank.rank(a.raw()) {
                    let r = r as usize;
                    uses[r] = uses[r].saturating_add(1);
                    if first[r].is_none() {
                        first[r] = Some(*op);
                    }
                }
            }
        }
        Users {
            rank,
            uses,
            user: first,
        }
    }

    /// The op that reads `v`, when it is the only use of `v`.
    fn only_user(&self, v: ValueId) -> Option<OpId> {
        let r = self.rank.rank(v.raw())? as usize;
        if self.uses[r] == 1 {
            self.user[r]
        } else {
            None
        }
    }
}

#[must_use]
pub fn result(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// The constant of `v`, when `v` is the result of a `const` of at most 64 bits.
#[must_use]
pub fn constant(ir: &WordIr, v: ValueId) -> Option<u64> {
    let op = ir.value_op(v);
    (ir.op_kind(op) == OpKind::Const)
        .then(|| const_u64(&ir.const_bits(op)))
        .flatten()
}

/// The conjuncts of the one-bit value `v`: the operands of one-bit `and`s, flattened, while
/// `budget` lasts (one unit per value visited).
pub fn conjuncts(ir: &WordIr, v: ValueId, budget: &mut usize, out: &mut Vec<ValueId>) {
    let mut stack = vec![v];
    while let Some(x) = stack.pop() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let op = ir.value_op(x);
        if ir.op_kind(op) == OpKind::And && ir.value_width(x) == 1 {
            let room = *budget;
            stack.extend(ir.op_args(op).into_iter().rev().take(room));
        } else {
            out.push(x);
        }
    }
}

/// The fact that the one-bit value `cond` gives when it is 1, if it is one.
fn fact_of(ir: &WordIr, cond: ValueId) -> Option<Fact> {
    let op = ir.value_op(cond);
    if ir.op_kind(op) != OpKind::Icmp {
        return None;
    }
    let pred = ir.icmp_pred(op)?;
    let args = ir.op_args(op);
    let (lhs, rhs) = (args[0], args[1]);
    let width = ir.value_width(lhs);
    if width > 64 {
        return None;
    }
    let max = max_of(width);
    // `x pred k` with the constant on the right; a constant on the left mirrors the predicate.
    let (x, k, pred) = match (constant(ir, lhs), constant(ir, rhs)) {
        (None, Some(k)) => (lhs, k, pred),
        (Some(k), None) => (
            rhs,
            k,
            match pred {
                Pred::Ult => Pred::Ugt,
                Pred::Ule => Pred::Uge,
                Pred::Ugt => Pred::Ult,
                Pred::Uge => Pred::Ule,
                p => p,
            },
        ),
        _ => return None,
    };
    let range = match pred {
        Pred::Eq => Range { lo: k, hi: k },
        Pred::Ule => Range { lo: 0, hi: k },
        Pred::Ult => Range {
            lo: 0,
            hi: k.checked_sub(1)?,
        },
        Pred::Uge => Range { lo: k, hi: max },
        Pred::Ugt => Range {
            lo: k.checked_add(1).filter(|v| *v <= max)?,
            hi: max,
        },
        _ => return None,
    };
    Some(Fact {
        value: key(ir, x),
        range,
    })
}

/// The interval of `v` where every fact holds.
fn interval(ir: &WordIr, v: ValueId, facts: &[Fact], depth: u32) -> Range {
    let w = ir.value_width(v);
    let full = Range {
        lo: 0,
        hi: max_of(w),
    };
    let mut r = full;
    let kv = key(ir, v);
    for f in facts.iter().filter(|f| f.value == kv) {
        r.lo = r.lo.max(f.range.lo);
        r.hi = r.hi.min(f.range.hi);
    }
    if r.lo > r.hi {
        // The facts contradict each other: the path is never seen. Keep the whole width.
        return full;
    }
    if let Some(k) = constant(ir, v) {
        return Range { lo: k, hi: k };
    }
    if depth == 0 {
        return r;
    }
    let op = ir.value_op(v);
    let args = ir.op_args(op);
    let from_op = match ir.op_kind(op) {
        OpKind::Sub => {
            let a = interval(ir, args[0], facts, depth - 1);
            let b = interval(ir, args[1], facts, depth - 1);
            (a.lo >= b.hi).then(|| Range {
                lo: a.lo - b.hi,
                hi: a.hi - b.lo,
            })
        }
        OpKind::Add if args.len() == 2 => {
            let a = interval(ir, args[0], facts, depth - 1);
            let b = interval(ir, args[1], facts, depth - 1);
            a.hi.checked_add(b.hi)
                .filter(|h| *h <= full.hi)
                .map(|hi| Range {
                    lo: a.lo + b.lo,
                    hi,
                })
        }
        OpKind::Zext => Some(interval(ir, args[0], facts, depth - 1)),
        _ => None,
    };
    match from_op {
        Some(x) => Range {
            lo: r.lo.max(x.lo),
            hi: r.hi.min(x.hi),
        },
        None => r,
    }
    .or_if_empty(r)
}

impl Range {
    /// `self` when it holds a value, else `other`.
    fn or_if_empty(self, other: Range) -> Range {
        if self.lo <= self.hi { self } else { other }
    }
}

/// What an op on a path gives as a guard: the facts of its conjuncts, each with the operand
/// it came from, and for a `mux` its `1` arm. Made once per op ([`Guards`]).
#[derive(Debug, Default)]
struct Guard {
    /// The `1` arm of a `mux`; none for an `and`.
    arm: Option<ValueId>,
    /// The facts, with the operand (of the `and`, or the select of the `mux`) they came from.
    facts: Vec<(ValueId, Fact)>,
}

/// The guards of the ops that walks reached, so the operands of an op are read once for all
/// walks through it.
#[derive(Default)]
struct Guards {
    cache: BTreeMap<OpId, Guard>,
}

impl Guards {
    fn of(&mut self, ir: &WordIr, u: OpId) -> &Guard {
        self.cache.entry(u).or_insert_with(|| {
            let args = ir.op_args(u);
            let mut budget = CONJUNCTS;
            let mut g = Guard::default();
            let sources: &[ValueId] = match ir.op_kind(u) {
                OpKind::And if ir.value_width(result(ir, u)) == 1 => &args,
                OpKind::Mux => {
                    g.arm = Some(args[1]);
                    &args[..1]
                }
                _ => &[],
            };
            for a in sources {
                let mut cs = Vec::new();
                conjuncts(ir, *a, &mut budget, &mut cs);
                g.facts.extend(
                    cs.into_iter()
                        .filter_map(|c| fact_of(ir, c).map(|f| (*a, f))),
                );
            }
            g
        })
    }
}

/// The facts that guard the result of `op` along its private path.
fn guard_facts(ir: &WordIr, users: &Users, guards: &mut Guards, op: OpId) -> Vec<Fact> {
    let mut facts = Vec::new();
    let mut cur = result(ir, op);
    for _ in 0..WALK {
        let Some(u) = users.only_user(cur) else {
            break;
        };
        let kind = ir.op_kind(u);
        if matches!(
            kind,
            OpKind::Output
                | OpKind::Reg
                | OpKind::Latch
                | OpKind::ClockGate
                | OpKind::Inst
                | OpKind::Tristate
        ) || ir.op_results(u).len() != 1
        {
            break;
        }
        if matches!(kind, OpKind::And | OpKind::Mux) {
            let g = guards.of(ir, u);
            // An `and` guards through its other operands; a `mux` through its select when the
            // path is its `1` arm. `cur` has one use, so it is no other operand.
            if kind == OpKind::And || g.arm == Some(cur) {
                facts.extend(g.facts.iter().filter(|(a, _)| *a != cur).map(|(_, f)| *f));
            }
        }
        cur = result(ir, u);
    }
    facts
}

/// The width `k` that the dividend of each division can be narrowed to by its guards, by node
/// (the rank of the result in `rank`): `NONE` for a value that is no division or has no guard
/// that narrows it. `ops` are the ops of the module.
#[must_use]
pub fn dividend_widths(ir: &WordIr, ops: &[OpId], rank: &ValueRank) -> Vec<u32> {
    let mut out = vec![NONE; rank.len()];
    let divs: Vec<OpId> = ops
        .iter()
        .copied()
        .filter(|o| matches!(ir.op_kind(*o), OpKind::DivU | OpKind::ModU))
        .collect();
    if divs.is_empty() {
        return out;
    }
    let users = Users::new(ir, ops);
    let mut guards = Guards::default();
    for op in divs {
        let d = ir.op_args(op)[0];
        let w = ir.value_width(d);
        if w > 64 {
            continue;
        }
        let facts = guard_facts(ir, &users, &mut guards, op);
        if facts.is_empty() {
            continue;
        }
        let r = interval(ir, d, &facts, DEPTH);
        let k = 64 - r.hi.leading_zeros();
        if k < w
            && let Some(node) = rank.rank(result(ir, op).raw())
        {
            out[node as usize] = k;
        }
    }
    out
}
