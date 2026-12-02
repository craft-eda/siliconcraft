//! The decode of a select: whether the one-bit parts of a `concat` test one value against
//! constants, so that at most one is set (exclusive) and at least one is set (total).
//!
//! The verifier proves a `onehot_mux` select with it (`verify/onehot.rs`) and the rule
//! `onehot_same` of the canonicalization asks it before it joins entries (`fold.rs`). Both read
//! their graph through [`Graph`], with a value (or node) as the key, so two results of one `inst`
//! are two values, never one.
//!
//! A part is one of: `eq(x, k)` for a constant `k`; an `or` of such tests of one `x`; the `not`
//! of one of them. A zero or sign extension of `x` is looked through (`eq(zext(y), k)` is
//! `eq(y, low bits of k)`, and never true when `k` is no extension of those bits). The walk
//! visits each node once, so the cost is the size of the trees of the parts plus a set of the
//! constants.

use std::collections::BTreeSet;

use crate::bits::Bits;
use crate::op::{OpKind, Pred};

/// The read access to a graph of ops that the decode needs. A key is a value of the Word IR or a
/// node of the fold graph; an answer of `None` is "not known", never a panic.
pub(crate) trait Graph {
    /// The kind of the op that makes `n`.
    fn kind(&self, n: u32) -> Option<OpKind>;
    /// The operands of the op that makes `n`.
    fn args(&self, n: u32) -> Option<Vec<u32>>;
    /// The bits of `n` when it is a constant.
    fn constant(&self, n: u32) -> Option<Bits>;
    /// The width of `n`.
    fn width(&self, n: u32) -> Option<u32>;
    /// The predicate of `n` when it is an `icmp`.
    fn pred(&self, n: u32) -> Option<Pred>;
}

/// What the parts of a select say together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Decode {
    /// No two parts are set together.
    pub exclusive: bool,
    /// One part is set for every value.
    pub total: bool,
}

/// What one part tests: the value `x` against a set of constants, or, with `negated`, against
/// every other value.
struct Hit {
    x: u32,
    negated: bool,
    consts: BTreeSet<Vec<u32>>,
}

/// The value that `eq(var, k)` tests and the constant it tests it against (`None` for the
/// constant when the test is never true).
fn narrowed<G: Graph>(g: &G, var: u32, k: &Bits) -> Option<(u32, Option<Vec<u32>>)> {
    let signed = match g.kind(var)? {
        OpKind::Zext => false,
        OpKind::Sext => true,
        _ => return Some((var, Some(k.words().to_vec()))),
    };
    let inner = *g.args(var)?.first()?;
    let w = g.width(inner)?;
    if w == 0 || w > k.width() {
        return None;
    }
    let fill = signed && k.bit(w - 1);
    if (w..k.width()).any(|i| k.bit(i) != fill) {
        return Some((inner, None));
    }
    let mut words = vec![0u32; usize::try_from(w.div_ceil(32)).ok()?];
    for i in (0..w).filter(|i| k.bit(*i)) {
        words[usize::try_from(i / 32).ok()?] |= 1 << (i % 32);
    }
    Some((inner, Some(words)))
}

fn hit_of<G: Graph>(graph: &G, part: u32) -> Option<Hit> {
    let mut negated = false;
    let mut at = part;
    while graph.kind(at)? == OpKind::Not {
        negated = !negated;
        at = *graph.args(at)?.first()?;
    }
    let mut seen = BTreeSet::new();
    let mut stack = vec![at];
    let mut tested = None;
    let mut consts = BTreeSet::new();
    while let Some(n) = stack.pop() {
        if !seen.insert(n) {
            continue;
        }
        match graph.kind(n)? {
            OpKind::Or => stack.extend(graph.args(n)?),
            OpKind::Icmp if graph.pred(n) == Some(Pred::Eq) => {
                let [lhs, rhs] = graph.args(n)?[..] else {
                    return None;
                };
                let (var, k) = match (graph.constant(lhs), graph.constant(rhs)) {
                    (None, Some(k)) => (lhs, k),
                    (Some(k), None) => (rhs, k),
                    // Two constants, or none: no test of one value.
                    _ => return None,
                };
                let (var, key) = narrowed(graph, var, &k)?;
                if *tested.get_or_insert(var) != var {
                    return None;
                }
                if let Some(key) = key {
                    consts.insert(key);
                }
            }
            _ => return None,
        }
    }
    Some(Hit {
        x: tested?,
        negated,
        consts,
    })
}

/// The decode of the select made by `concat`, whose operands are its parts. Anything that is not
/// a decode of one value is `Decode::default()`: neither exclusive nor total.
pub(crate) fn decode<G: Graph>(g: &G, concat: u32) -> Decode {
    decode_parts(g, concat).unwrap_or_default()
}

fn decode_parts<G: Graph>(g: &G, concat: u32) -> Option<Decode> {
    if g.kind(concat)? != OpKind::Concat {
        return None;
    }
    let mut hits = Vec::new();
    for p in g.args(concat)? {
        if g.width(p)? != 1 {
            return None;
        }
        hits.push(hit_of(g, p)?);
    }
    let x = hits.first()?.x;
    if hits.iter().any(|h| h.x != x) {
        return None;
    }
    let mut union: BTreeSet<&Vec<u32>> = BTreeSet::new();
    let mut other: Option<&Hit> = None;
    let mut exclusive = true;
    for h in &hits {
        if h.negated {
            if other.replace(h).is_some() {
                // Two complements overlap.
                exclusive = false;
            }
            continue;
        }
        for k in &h.consts {
            exclusive &= union.insert(k);
        }
    }
    let total = if let Some(neg) = other {
        exclusive &= union.iter().all(|k| neg.consts.contains(*k));
        neg.consts.iter().all(|k| union.contains(k))
    } else {
        let w = g.width(x)?;
        w < 64 && u64::try_from(union.len()) == Ok(1u64 << w)
    };
    Some(Decode { exclusive, total })
}
