//! Folding of `array_get` through `array_create` and `array_inject`, for constant indices only.
//!
//! The rule reads one module and names, for each `array_get` whose index is a constant below the
//! number of elements, the value that the element is:
//!
//! - `array_get(array_create(e0, ..., en), k)` is `ek`;
//! - `array_get(array_inject(a, j, v), k)` is `v` when `j` is the constant `k`, and
//!   `array_get(a, k)` when `j` is another constant (below the number of elements or not: an
//!   index that is not below it changes nothing);
//! - an element that is a `dontcare` is never taken: the answer would be a second reader of one
//!   free value (`WRD0141`, one free value for each use);
//! - an `array_inject` with an index that is not a constant stops the walk, and so does any
//!   other op, a `mux` or a `reg` included. An index that is not below the number of elements
//!   is a free value and stays an `array_get`.
//!
//! Every answer is an existing value, so the rule adds no op. Each step is an equality on the
//! Word semantics. [`array_get_folds`] reads the module and changes nothing; the pass
//! `canonicalize` applies the result ([`ArrayFolds`]).

use std::collections::BTreeMap;

use crate::bits::Bits;
use crate::ids::{OpId, ValueId, WModuleId};
use crate::ir::WordIr;
use crate::op::OpKind;

use super::FoldMutation;

/// What the rule found in one module.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArrayFolds {
    /// `(result of an array_get, the value of the element)`. A value on the right is never itself
    /// on the left.
    pub replace: BTreeMap<ValueId, ValueId>,
    /// The `array_get` ops that fold and the `array_create` and `array_inject` ops that they
    /// read, which are dead when nothing else reads them.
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

/// The element `k` of the array value `a`, by the walk of the module doc. `None` when the walk
/// stops. The ops it passed through are pushed to `seen`.
fn element(
    ir: &WordIr,
    mut a: ValueId,
    mut k: u64,
    fault: Option<FoldMutation>,
    seen: &mut Vec<OpId>,
) -> Option<ValueId> {
    // Each step reads an earlier op, so the walk ends; the bound is the number of ops anyway.
    let free = |v: ValueId, keep: FoldMutation| {
        ir.op_kind(ir.value_op(v)) == OpKind::DontCare && fault != Some(keep)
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
                    .filter(|e| !free(*e, FoldMutation::ArrayGetKeepsDontcare));
            }
            OpKind::ArrayInject => {
                seen.push(op);
                let j = const_index(ir, args[1])?;
                if j == k || fault == Some(FoldMutation::ArrayGetInjectAlwaysHit) {
                    return Some(args[2])
                        .filter(|e| !free(*e, FoldMutation::ArrayGetInjectKeepsDontcare));
                }
                a = args[0];
            }
            _ => return None,
        }
    }
    None
}

/// The `array_get` ops of module `m` that fold. Read only.
#[must_use]
pub fn array_get_folds(ir: &WordIr, m: WModuleId, fault: Option<FoldMutation>) -> ArrayFolds {
    let mut found: Vec<(ValueId, ValueId, OpId, Vec<OpId>)> = Vec::new();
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
        if let Some(e) = element(ir, args[0], k, fault, &mut seen) {
            found.push((ValueId::new(ir.op_results(op).start), e, op, seen));
        }
    }
    // A value on the right that is itself a folded result takes its own answer, so that no key
    // is also a value of the map.
    let first: BTreeMap<ValueId, ValueId> = found.iter().map(|(r, e, _, _)| (*r, *e)).collect();
    let mut out = ArrayFolds::default();
    for (r, mut e, op, seen) in found {
        while let Some(next) = first.get(&e) {
            e = *next;
        }
        out.replace.insert(r, e);
        out.candidates.push(op);
        out.candidates.extend(seen);
    }
    out.candidates.sort_unstable();
    out.candidates.dedup();
    out
}
