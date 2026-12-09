//! Folding of `array_get` through `array_create` and `array_inject`, for constant indices only.
//!
//! The rule reads one module and names, for each `array_get` whose index is a constant below the
//! number of elements, the value that the element is:
//!
//! - `array_get(array_create(e0, ..., en), k)` is `ek`;
//! - `array_get(array_inject(a, j, v), k)` is `v` when `j` is the constant `k` (and the pure
//!   array-producing ops reachable below `a` are offered as candidates so an overwritten base array
//!   such as a `bitcast`, `const`, `array_create`, or earlier `array_inject` goes when unread), and
//!   `array_get(a, k)` when `j` is another constant (below the number of elements or not: an
//!   index that is not below it changes nothing);
//! - an element that is an `undef` is never taken: the answer would be a second reader of one
//!   free value (`WRD0141`, one free value for each use);
//! - an `array_inject` with an index that is not a constant stops the walk, and so does any
//!   other op, a `mux` or a `reg` included. An index that is not below the number of elements
//!   is a free value and stays an `array_get`.
//!
//! Every answer is an existing value, so the rule adds no op. Each step is an equality on the
//! Word semantics. [`array_get_folds`] reads the module and changes nothing; the pass
//! `canonicalize` applies the result ([`ArrayFolds`]).

use std::collections::{BTreeMap, BTreeSet};

use crate::bits::Bits;
use crate::ids::{OpId, ValueId, WModuleId};
use crate::ir::WordIr;
use crate::numbering::is_numbered;
use crate::op::OpKind;

use super::FoldMutation;

/// What the rule found in one module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArrayFolds {
    /// `(result of an array_get, the value of the element)`. A value on the right is never itself
    /// on the left.
    pub replace: BTreeMap<ValueId, ValueId>,
    /// The `array_get` ops that fold and the array-producing ops below them (visited along the
    /// index walk or reachable beneath an `array_inject` hit), which are dead when nothing else
    /// reads them.
    pub candidates: Vec<OpId>,
}

/// The constant value of `v`, if a `const` op makes it and it fits `u64`; `u64::MAX` for a
/// constant that does not fit (no array has so many elements).
fn const_index(ir: &WordIr, v: ValueId) -> Option<u64> {
    let op = ir.value_op(v);
    if ir.op_kind(op) != OpKind::Const || ir.op_dp_region(op).is_some() {
        return None;
    }
    let bits: Bits = ir.const_bits(op);
    let words = bits.words();
    if words.iter().skip(2).any(|w| *w != 0) {
        return Some(u64::MAX);
    }
    let lo = u64::from(words.first().copied().unwrap_or(0));
    let hi = u64::from(words.get(1).copied().unwrap_or(0));
    Some(lo | (hi << 32))
}

/// The element `k` of the array value `a`, by the walk of the module doc, and the base array skipped
/// when an `array_inject` hits. `None` when the walk stops. The ops it passed through are pushed to
/// `seen`.
fn element(
    ir: &WordIr,
    mut a: ValueId,
    mut k: u64,
    fault: Option<FoldMutation>,
    seen: &mut Vec<OpId>,
) -> Option<(ValueId, Option<ValueId>)> {
    // Each step reads an earlier op, so the walk ends; the bound is the number of ops anyway.
    let free = |v: ValueId, keep: FoldMutation| {
        ir.op_kind(ir.value_op(v)) == OpKind::Undef && fault != Some(keep)
    };
    for _ in 0..=ir.op_count() {
        let op = ir.value_op(a);
        let args = ir.op_args(op);
        match ir.op_kind(op) {
            OpKind::ArrayCreate => {
                seen.push(op);
                if fault == Some(FoldMutation::ArrayGetCreateOffByOne) {
                    k += 1;
                }
                if fault == Some(FoldMutation::ArrayGetWrapsIndex) {
                    k %= args.len() as u64;
                }
                return usize::try_from(k)
                    .ok()
                    .and_then(|k| args.get(k).copied())
                    .filter(|e| !free(*e, FoldMutation::ArrayGetKeepsUndef))
                    .map(|e| (e, None));
            }
            OpKind::ArrayInject => {
                seen.push(op);
                let j = const_index(ir, args[1])?;
                if j == k || fault == Some(FoldMutation::ArrayGetInjectAlwaysHit) {
                    return Some((args[2], Some(args[0])))
                        .filter(|(e, _)| !free(*e, FoldMutation::ArrayGetInjectKeepsUndef));
                }
                a = args[0];
            }
            _ => return None,
        }
    }
    None
}

/// Collects pure, untagged array-producing ops reachable through array operands from `bases` into
/// `candidates`, visiting each op at most once across the module. Integer index constants and scalar
/// operands are left alone.
fn collect_array_bases(ir: &WordIr, bases: Vec<ValueId>, candidates: &mut Vec<OpId>) {
    let mut visited: BTreeSet<OpId> = BTreeSet::new();
    let mut stack = bases;
    while let Some(v) = stack.pop() {
        let op = ir.value_op(v);
        let kind = ir.op_kind(op);
        if ir.op_dp_region(op).is_some()
            || !is_numbered(kind)
            || !ir
                .op_results(op)
                .any(|r| ir.value_ty(ValueId::new(r)).is_array())
            || !visited.insert(op)
        {
            continue;
        }
        candidates.push(op);
        for a in ir.op_args(op) {
            if ir.value_ty(a).is_array() {
                stack.push(a);
            }
        }
    }
}

struct FoldHit {
    result: ValueId,
    value: ValueId,
    op: OpId,
    seen: Vec<OpId>,
    hit_base: Option<ValueId>,
}

/// The `array_get` ops of module `m` that fold. Read only.
#[must_use]
pub fn array_get_folds(ir: &WordIr, m: WModuleId, fault: Option<FoldMutation>) -> ArrayFolds {
    let mut found: Vec<FoldHit> = Vec::new();
    for op in ir.ops_of(m) {
        if ir.op_kind(op) != OpKind::ArrayGet || ir.op_dp_region(op).is_some() {
            continue;
        }
        let args = ir.op_args(op);
        let Some(k) = const_index(ir, args[1]) else {
            continue;
        };
        let len = u64::from(
            ir.value_width(args[0]) / ir.value_width(ValueId::new(ir.op_results(op).start)).max(1),
        );
        if k >= len && fault != Some(FoldMutation::ArrayGetWrapsIndex) {
            continue;
        }
        let mut seen = Vec::new();
        if let Some((value, hit_base)) = element(ir, args[0], k, fault, &mut seen) {
            found.push(FoldHit {
                result: ValueId::new(ir.op_results(op).start),
                value,
                op,
                seen,
                hit_base,
            });
        }
    }
    // A value on the right that is itself a folded result takes its own answer, so that no key
    // is also a value of the map.
    let first: BTreeMap<ValueId, ValueId> = found.iter().map(|f| (f.result, f.value)).collect();
    let mut out = ArrayFolds::default();
    let mut hit_bases: Vec<ValueId> = Vec::new();
    for f in found {
        let mut e = f.value;
        while let Some(next) = first.get(&e) {
            e = *next;
        }
        out.replace.insert(f.result, e);
        out.candidates.push(f.op);
        out.candidates.extend(f.seen);
        if let Some(base) = f.hit_base {
            hit_bases.push(base);
        }
    }
    if fault != Some(FoldMutation::ArrayGetHitSkipsBase) && !hit_bases.is_empty() {
        collect_array_bases(ir, hit_bases, &mut out.candidates);
    }
    // Offer direct untagged `undef` operands of candidate array ops so removing an overwritten
    // `array_create` or `array_inject` does not leave a zero-use `word.undef` behind.
    let n_array_cands = out.candidates.len();
    for i in 0..n_array_cands {
        let cand = out.candidates[i];
        for a in ir.op_args(cand) {
            let arg_op = ir.value_op(a);
            if ir.op_kind(arg_op) == OpKind::Undef && ir.op_dp_region(arg_op).is_none() {
                out.candidates.push(arg_op);
            }
        }
    }
    out.candidates.sort_unstable();
    out.candidates.dedup();
    out
}
