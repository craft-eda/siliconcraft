//! Narrowing of guarded unsigned divisions: a Word IR pass.
//!
//! A `divu` or `modu` whose dividend has a small value range wherever its result is seen gets
//! that dividend as a narrow value, `zext(slice(d, 0, k))`, and the lowering then builds a
//! `k`-bit divider (`lower/div.rs`). The range comes from the conditions that guard the result,
//! the range refinement at branch conditions of bitwidth analysis (Stephenson, Babb and
//! Amarasinghe, PLDI 2000):
//!
//! - From the division, the pass walks up the ops that read its result while each value on the
//!   way has exactly one use, so the walk is the only path by which the result is seen (the
//!   private path). A one-bit `and` on it adds the conjuncts of its other operands as facts; a
//!   `mux` that the path enters as its `1` arm adds the conjuncts of its select. A conjunct is
//!   an operand of a one-bit `and`, flattened. The walk stops at a value with another use, at a
//!   state op, an instance or an output, or after [`WALK`] ops.
//! - A fact is an unsigned `icmp` of a value with a constant of at most 64 bits: an upper
//!   bound (`ule`, `ult`, and their mirrors), a lower bound (`uge`, `ugt`) or both (`eq`).
//!   It bounds every value that reads the same bits: the same value or a `slice` of the same
//!   bits of the same source (the frontend makes one `slice` op per read of a field).
//! - The interval of the dividend under the facts: a constant is itself, a value with facts is
//!   their intersection, `sub` and `add` of two operands follow the intervals when they cannot
//!   wrap, `zext` keeps the interval of its operand; anything else is its whole width. Values
//!   above 64 bits are not narrowed.
//! - When the interval ends below `2^k` with `k` under the width, the dividend becomes
//!   `zext(slice(d, 0, k))` (the constant 0 when `k` is 0).
//!
//! Each step is exact. Where all facts hold, the dividend is in the interval, so the narrow
//! value equals it and every value on the path is unchanged. Where a fact is 0, its `and` is 0
//! and its `mux` takes the other arm whatever the path carries, so every value above it is
//! unchanged; the values below it have no other use. With don't-care bits (the reference
//! evaluator): the interval rules read only `sub`, `add` and `zext`, whose result is fully
//! cared about only when their operands are, so a dividend that is fully cared about has facts
//! that are, and the argument above holds on cared values; where the dividend is not fully
//! cared about the division before the pass is all don't-care, so the path after it refines
//! the path before it. A step reads the Word IR as the steps before it left it, and the use
//! counts are made once per module and only ever too high (see `Users::add_use`), so the steps
//! compose. Each op on a path has its operands read once for all walks, with at most
//! `CONJUNCTS` (64) conjuncts.
//!
//! `synth.elaborate` runs the pass ([`NarrowDivisions`]) through the runner after the register
//! controls, before it freezes the Word IR.

#![allow(
    clippy::many_single_char_names,
    reason = "d is the dividend, k its narrow width, r a range, w a width"
)]

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_kernel::Env;
use sc_word::{Bits, OpId, OpKind, OpSpec, Pred, ValueId, ValueRank, WModuleId, WordIr};

use crate::word::WordSubject;
use sc_pass::{CheckKind, IrKind, OutputBy, Pass, PassMeta};

/// The most ops that the walk from a division up its private path visits.
pub const WALK: usize = 16;
/// The most conjuncts read at one `and` (over all its operands) or one select.
const CONJUNCTS: usize = 64;
/// The deepest operand chain that the interval of a dividend follows.
const DEPTH: u32 = 8;

/// What [`narrow_divisions`] did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NarrowCounts {
    /// Divisions (`divu`, `modu`) whose dividend was narrowed.
    pub divisions: u32,
    /// The dividend bits that became constant 0, summed over those divisions.
    pub bits: u64,
}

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

/// A value up to the slices it is taken through: the source, the lowest bit and the width.
/// The frontend makes one `slice` op per read of a field, so two reads of the same bits are
/// two values with one key.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Key {
    pub(crate) base: ValueId,
    pub(crate) low: u32,
    pub(crate) width: u32,
}

/// The key of `v`.
pub(crate) fn key(ir: &WordIr, v: ValueId) -> Key {
    let mut k = Key {
        base: v,
        low: 0,
        width: ir.value_width(v),
    };
    loop {
        let op = ir.value_op(k.base);
        if ir.op_kind(op) != OpKind::Slice {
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
pub(crate) fn const_u64(bits: &Bits) -> Option<u64> {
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

    /// Counts a new use of `v` (an op the pass adds). The counts are made once per module and
    /// never lowered: the use that a narrowed division drops stays counted, so a count is only
    /// ever too high and a walk stops early, never late. A dividend that a narrowing to the
    /// constant 0 leaves unread keeps the division as its user; a walk through it belongs to a
    /// division that nothing sees.
    fn add_use(&mut self, v: ValueId) {
        if let Some(r) = self.rank.rank(v.raw()) {
            let r = r as usize;
            self.uses[r] = self.uses[r].saturating_add(1);
        }
    }
}

pub(crate) fn result(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

/// The constant of `v`, when `v` is the result of a `const` of at most 64 bits.
pub(crate) fn constant(ir: &WordIr, v: ValueId) -> Option<u64> {
    let op = ir.value_op(v);
    (ir.op_kind(op) == OpKind::Const)
        .then(|| const_u64(&ir.const_bits(op)))
        .flatten()
}

/// The conjuncts of the one-bit value `v`: the operands of one-bit `and`s, flattened, while
/// `budget` lasts (one unit per value visited).
pub(crate) fn conjuncts(ir: &WordIr, v: ValueId, budget: &mut usize, out: &mut Vec<ValueId>) {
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

/// Narrows the dividends of the `divu` and `modu` ops of `m`.
fn narrow_module(
    ir: &mut WordIr,
    m: WModuleId,
    counts: &mut NarrowCounts,
) -> Result<(), Diagnostic> {
    let ops: Vec<OpId> = ir.ops_of(m);
    let divs: Vec<OpId> = ops
        .iter()
        .copied()
        .filter(|o| matches!(ir.op_kind(*o), OpKind::DivU | OpKind::ModU))
        .collect();
    if divs.is_empty() {
        return Ok(());
    }
    let mut users = Users::new(ir, &ops);
    let mut guards = Guards::default();
    for op in divs {
        let d = ir.op_args(op)[0];
        let w = ir.value_width(d);
        // A constant dividend is folded by the lowering already.
        if w > 64 || ir.op_kind(ir.value_op(d)) == OpKind::Const {
            continue;
        }
        let facts = guard_facts(ir, &users, &mut guards, op);
        if facts.is_empty() {
            continue;
        }
        let r = interval(ir, d, &facts, DEPTH);
        let k = 64 - r.hi.leading_zeros();
        if k >= w {
            continue;
        }
        // Already narrow: a zero extension of at most `k` bits.
        let dop = ir.value_op(d);
        if ir.op_kind(dop) == OpKind::Zext && ir.value_width(ir.op_args(dop)[0]) <= k {
            continue;
        }
        let region = ir.op_dp_region(op);
        let narrow = if k == 0 {
            let c = ir.add_op(m, OpSpec::Const(&Bits::zero(w)), region, None)?;
            result(ir, c)
        } else {
            let s = ir.add_op(
                m,
                OpSpec::Slice {
                    a: d,
                    low: 0,
                    width: k,
                },
                region,
                None,
            )?;
            users.add_use(d);
            let s = result(ir, s);
            let z = ir.add_op(
                m,
                OpSpec::Ext {
                    kind: OpKind::Zext,
                    a: s,
                    width: w,
                },
                region,
                None,
            )?;
            result(ir, z)
        };
        ir.set_arg(op, 0, narrow)?;
        counts.divisions += 1;
        counts.bits += u64::from(w - k);
    }
    Ok(())
}

/// Narrows the dividend of every guarded `divu` and `modu` of `word` (see the module
/// documentation) and returns the new Word IR with the counts.
///
/// # Errors
/// A diagnostic of the Word IR edits, which only a fault of the pass can cause.
pub fn narrow_divisions(word: &WordIr) -> Result<(WordIr, NarrowCounts), Diagnostic> {
    let mut ir = word.clone();
    let mut counts = NarrowCounts::default();
    for m in ir.modules() {
        if ir.is_library(m) {
            continue;
        }
        narrow_module(&mut ir, m, &mut counts)?;
    }
    Ok((ir, counts))
}

/// The pass of [`narrow_divisions`] for the runner.
#[derive(Debug, Default)]
pub struct NarrowDivisions {
    /// What the last run did.
    pub counts: NarrowCounts,
}

impl NarrowDivisions {
    /// The description of the pass.
    pub const META: PassMeta = PassMeta::new(
        "narrow_divisions",
        "Give a division that is only seen through a guard the dividend width its interval needs",
        IrKind::Word,
    )
    .with_parts(&[sc_api::fact::Fact::Word], &[sc_api::fact::Fact::Word])
    .with_knobs(&["synth"])
    .with_facts(&[sc_api::fact::Fact::Word], &[], &[])
    .with_after(&["take_controls"])
    .with_check(CheckKind::Output {
        by: OutputBy::Simulate {
            patterns: "synth.self_check_patterns",
        },
    });
}

impl Pass<WordSubject> for NarrowDivisions {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut WordSubject, _env: &mut Env) -> Result<(), Diagnostic> {
        let (ir, counts) = narrow_divisions(&subject.ir)?;
        subject.ir = ir;
        self.counts = counts;
        Ok(())
    }
}
