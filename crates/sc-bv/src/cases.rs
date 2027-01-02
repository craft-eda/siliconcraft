//! An equality decided by cases of the conditions of its if-then-else terms.
//!
//! The conditions of the if-then-else terms under `x` and `y` are split into their leaves through
//! the 1-bit `and`, `xor` and `not`. For each of the `2^k` values of the `k` leaves, `x` and `y`
//! are rebuilt with the leaves replaced by those constants; the rewriter then keeps one branch of
//! each if-then-else whose condition it decides. Where the leaves have those values, the rebuilt
//! terms are equal to `x` and `y`, so `x = y` holds for all values when the rebuilt terms are
//! equal in every case, and fails for all values when they differ by a constant in every case.
//!
//! This is `apply_ite` of the normalisation of Lean 4 `bv_decide`
//! (`Lean/Meta/Tactic/BVDecide/Normalize/ApplyControlFlow.lean`, Apache-2.0) and `EQUAL_ITE` with
//! `ITE_THEN_ITE1` and `ITE_ELSE_ITE1` of Bitwuzla 0.9.1 (`rewrites_core.cpp`, MIT, see
//! `LICENSE-BITWUZLA`) carried to the end: an equality of two terms over the same conditions
//! becomes one equality per case. The signed division and remainder are the case of the signs of
//! the operands, as in the proofs of `sdiv_eq` and `srem_eq` of Lean 4
//! (`Init/Data/BitVec/Lemmas.lean`: `rcases x.msb <;> rcases y.msb`).

use rustc_hash::{FxHashMap, FxHashSet};

use crate::normalize::{MAX_TERMS, MAX_WORK, Normalizer};
use crate::term::{Arena, Op, TermId};

/// The most leaves of the conditions that are split.
const MAX_LEAVES: usize = 3;
/// The most terms under the two sides.
const MAX_CONE: usize = 4096;

/// The leaves of the conditions of the if-then-else terms under `x` and `y`, in the order of a
/// walk, or `None` past the limits or without an if-then-else.
fn conditions(a: &Arena, x: TermId, y: TermId, work: &mut u64) -> Option<Vec<TermId>> {
    let (mut seen, mut split) = (FxHashSet::default(), FxHashSet::default());
    let mut stack = vec![y, x];
    let mut leaves: Vec<TermId> = Vec::new();
    while let Some(t) = stack.pop() {
        if !seen.insert(t) {
            continue;
        }
        *work += 1;
        if seen.len() > MAX_CONE {
            return None;
        }
        let n = a.node(t);
        if n.op == Op::Ite {
            let mut inner = vec![TermId(n.args[0])];
            while let Some(c) = inner.pop() {
                if !split.insert(c) {
                    continue;
                }
                *work += 1;
                if split.len() > MAX_CONE {
                    return None;
                }
                let m = a.node(c);
                if matches!(m.op, Op::And | Op::Xor | Op::Not) {
                    inner.extend(m.children());
                } else if a.value(c).is_none() && !leaves.contains(&c) {
                    leaves.push(c);
                    if leaves.len() > MAX_LEAVES {
                        return None;
                    }
                }
            }
        }
        stack.extend(n.children());
    }
    (!leaves.is_empty()).then_some(leaves)
}

/// `t` rebuilt with the terms of `map` replaced.
fn rebuild(a: &mut Arena, t: TermId, map: &mut FxHashMap<TermId, TermId>) -> (TermId, u64) {
    let mut stack = vec![t];
    let mut work = 0u64;
    while let Some(&u) = stack.last() {
        if map.contains_key(&u) {
            stack.pop();
            continue;
        }
        let n = a.node(u);
        if n.op.arity() == 0 {
            map.insert(u, u);
            stack.pop();
            continue;
        }
        let open = stack.len();
        stack.extend(n.children().filter(|c| !map.contains_key(c)));
        if stack.len() > open {
            continue;
        }
        stack.pop();
        work += 1;
        let kids: Vec<TermId> = n.children().map(|c| map[&c]).collect();
        let r = a.mk(n.op, n.width, n.args[1], &kids);
        map.insert(u, r);
    }
    (map[&t], work)
}

/// The value of `x = y` for all values, when every case of the conditions decides it the same.
pub(crate) fn by_cases(n: &mut Normalizer, a: &mut Arena, x: TermId, y: TermId) -> Option<bool> {
    if n.work > MAX_WORK || n.full(a) {
        return None;
    }
    let leaves = conditions(a, x, y, &mut n.work)?;
    let mut answer = None;
    for case in 0..1u32 << leaves.len() {
        let mut map = FxHashMap::default();
        for (i, &l) in leaves.iter().enumerate() {
            map.insert(l, a.truth(case >> i & 1 == 1));
        }
        let (p, w1) = rebuild(a, x, &mut map);
        let (q, w2) = rebuild(a, y, &mut map);
        n.work += w1 + w2;
        let equal = if p == q {
            true
        } else {
            let rows = n.difference(a, p, q, MAX_TERMS)?;
            if rows.is_empty() {
                true
            } else if rows.len() == 1 && rows[0].0.is_empty() {
                false
            } else {
                return None;
            }
        };
        if answer.is_some_and(|b| b != equal) {
            return None;
        }
        answer = Some(equal);
    }
    answer
}
