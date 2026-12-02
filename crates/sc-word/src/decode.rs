//! The decode of a select: whether the one-bit parts of a `concat` test values against
//! constants, so that at most one is set (exclusive) and at least one is set (total).
//!
//! The verifier proves a `onehot_mux` select with it (`verify/onehot.rs`), `ff_extract` splits a
//! hold entry off a `onehot_mux` with it, and the rule `onehot_same` of the canonicalization asks
//! it before it joins entries (`fold.rs`). All read their graph through [`Graph`], with a value
//! (or node) as the key, so two results of one `inst` are two values, never one.
//!
//! A part is a set of cubes. A cube is a conjunction of tests `eq(x, k)` of values `x` against
//! constants `k`: `eq(x, k)` is one cube, an `and` is the product of the cubes of its operands
//! (one test of a value against two constants is no cube), an `or` is their union, and the `not`
//! of such a part is its complement. A zero or sign extension of `x` is looked through
//! (`eq(zext(y), k)` is `eq(y, low bits of k)`, and never true when `k` is no extension of those
//! bits). `eq` of a concatenation, which `canonicalize` splits into an `and` of one `eq` for each
//! part, is a cube of several tests, so the select of a `case` over a concatenation is a decode.
//!
//! Two parts are exclusive when every cube of one and every cube of the other test one value
//! against two constants. A part that is the `not` of other parts (the else of a `case`) is
//! exclusive of them when each of their cubes implies a cube that it excludes, and the parts
//! are total with it when each cube that it excludes implies one of theirs. Without such a part
//! the parts are total when they test one value and hold every constant of it.
//!
//! Under assumptions. [`decode_under`] answers for the points where some one-bit values are
//! known (assumed true or false), which is what a consumer knows when the select only matters on
//! a path. A value assumed false takes its cubes out of the space (each is a set of points that
//! cannot occur), a value assumed true confines the space to its cubes, an `and` assumed true
//! assumes each operand, an `or` assumed false each operand and a `not` flips the assumption. A
//! value that is no decode of constants is dropped, which only loses precision. The parts are
//! total under the assumptions when every point that no part holds is a point that cannot
//! occur: a cube of the else that is inside a cube assumed false, or that no cube of an assumed
//! true value meets. `exclusive` does not read the assumptions.
//!
//! Cost. The walk visits each node once (`NODE_LIMIT` nodes in all, `CUBE_LIMIT` cubes: a
//! precision bound, a select above it is no decode), and the exclusion test is the pairs of
//! cubes.

use std::collections::BTreeSet;

use crate::bits::Bits;
use crate::op::{OpKind, Pred};

/// The most nodes of the trees of the parts of one select that the walk visits.
const NODE_LIMIT: usize = 1 << 16;
/// The most cubes of the parts of one select.
const CUBE_LIMIT: usize = 2048;
/// The deepest nesting of `and` and `or` that the walk follows.
const DEPTH_LIMIT: u32 = 24;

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

/// One test `eq(x, k)`: the value and the constant, as its words.
type Test = (u32, Vec<u32>);
/// A conjunction of tests of different values, ordered by value.
type Cube = Vec<Test>;

/// What one part is: a set of cubes, or, with `negated`, every other point.
struct Hit {
    negated: bool,
    cubes: BTreeSet<Cube>,
}

/// The state of one walk.
struct Walk<'a, G: Graph> {
    g: &'a G,
    nodes: usize,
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

/// The cube of both, or `None` when they test one value against two constants.
fn meet(a: &Cube, b: &Cube) -> Option<Cube> {
    let mut out = a.clone();
    for t in b {
        match out.binary_search_by_key(&t.0, |x| x.0) {
            Ok(i) if out[i].1 != t.1 => return None,
            Ok(_) => {}
            Err(i) => out.insert(i, t.clone()),
        }
    }
    Some(out)
}

impl<G: Graph> Walk<'_, G> {
    /// The cubes of the one-bit value `n`, or `None` when it is no test of constants.
    fn cubes(&mut self, n: u32, depth: u32) -> Option<BTreeSet<Cube>> {
        if depth > DEPTH_LIMIT {
            return None;
        }
        match self.g.kind(n)? {
            OpKind::Or => {
                let mut out = BTreeSet::new();
                for c in self.operands(n, OpKind::Or)? {
                    out.extend(self.cubes(c, depth + 1)?);
                    (out.len() <= CUBE_LIMIT).then_some(())?;
                }
                Some(out)
            }
            OpKind::And => {
                let mut acc: BTreeSet<Cube> = BTreeSet::from([Cube::new()]);
                for c in self.operands(n, OpKind::And)? {
                    let next = self.cubes(c, depth + 1)?;
                    let mut prod = BTreeSet::new();
                    for a in &acc {
                        for b in &next {
                            prod.extend(meet(a, b));
                        }
                    }
                    (prod.len() <= CUBE_LIMIT).then_some(())?;
                    acc = prod;
                }
                Some(acc)
            }
            OpKind::Icmp if self.g.pred(n) == Some(Pred::Eq) => {
                let [lhs, rhs] = self.g.args(n)?[..] else {
                    return None;
                };
                let (var, k) = match (self.g.constant(lhs), self.g.constant(rhs)) {
                    (None, Some(k)) => (lhs, k),
                    (Some(k), None) => (rhs, k),
                    // Two constants, or none: no test of one value.
                    _ => return None,
                };
                let (var, key) = narrowed(self.g, var, &k)?;
                Some(key.map(|k| vec![(var, k)]).into_iter().collect())
            }
            _ => None,
        }
    }

    /// The operands of the tree of `kind` ops at `n`, flattened, each node once.
    fn operands(&mut self, n: u32, kind: OpKind) -> Option<Vec<u32>> {
        let mut seen = BTreeSet::new();
        let mut stack = vec![n];
        let mut out = Vec::new();
        while let Some(x) = stack.pop() {
            if !seen.insert(x) {
                continue;
            }
            self.nodes += 1;
            (self.nodes <= NODE_LIMIT).then_some(())?;
            if self.g.kind(x)? == kind {
                stack.extend(self.g.args(x)?);
            } else {
                out.push(x);
            }
        }
        Some(out)
    }

    fn hit(&mut self, part: u32) -> Option<Hit> {
        let mut negated = false;
        let mut at = part;
        while self.g.kind(at)? == OpKind::Not {
            negated = !negated;
            at = *self.g.args(at)?.first()?;
        }
        Some(Hit {
            negated,
            cubes: self.cubes(at, 0)?,
        })
    }
}

/// Whether no point is in both cubes: they test one value against two constants.
fn apart(a: &Cube, b: &Cube) -> bool {
    a.iter().any(|t| {
        b.binary_search_by_key(&t.0, |x| x.0)
            .is_ok_and(|i| b[i].1 != t.1)
    })
}

/// Whether every point of `inner` is in `outer`: `inner` has all the tests of `outer`.
fn within(inner: &Cube, outer: &Cube) -> bool {
    outer.iter().all(|t| inner.contains(t))
}

/// The decode of the select made by `concat`, whose operands are its parts. Anything that is not
/// a decode of constants is `Decode::default()`: neither exclusive nor total.
pub(crate) fn decode<G: Graph>(g: &G, concat: u32) -> Decode {
    decode_under(g, concat, &[])
}

/// What is known of the points that matter: sets of cubes that cannot occur and sets of cubes
/// that contain every point that can.
#[derive(Default)]
struct Facts {
    /// Cubes that are never set.
    off: Vec<Cube>,
    /// Unions of cubes; every point that can occur is in each of them.
    on: Vec<BTreeSet<Cube>>,
}

impl<G: Graph> Walk<'_, G> {
    /// Takes the assumption that the one-bit value `n` is `truth` into `facts`. A value that is
    /// no decode of constants adds nothing.
    fn assume(&mut self, n: u32, truth: bool, depth: u32, facts: &mut Facts) -> Option<()> {
        if depth > DEPTH_LIMIT || self.g.width(n)? != 1 {
            return None;
        }
        self.nodes += 1;
        (self.nodes <= NODE_LIMIT).then_some(())?;
        match self.g.kind(n)? {
            OpKind::Not => {
                let x = *self.g.args(n)?.first()?;
                self.assume(x, !truth, depth + 1, facts)
            }
            OpKind::And if truth => {
                for c in self.operands(n, OpKind::And)? {
                    // Each operand on its own; one that is no decode loses only itself.
                    let _ = self.assume(c, true, depth + 1, facts);
                }
                Some(())
            }
            OpKind::Or if !truth => {
                for c in self.operands(n, OpKind::Or)? {
                    let _ = self.assume(c, false, depth + 1, facts);
                }
                Some(())
            }
            _ => {
                let cubes = self.cubes(n, 0)?;
                if truth {
                    facts.on.push(cubes);
                } else {
                    facts.off.extend(cubes);
                }
                (facts.off.len() <= CUBE_LIMIT).then_some(())
            }
        }
    }
}

/// [`decode`] for the points where each value of `assumed` (a one-bit value and the value it is
/// known to have) holds. The select is `exclusive` as without the assumptions, and `total` when
/// no point that can occur sets no part. An assumption that is no decode of constants is dropped.
pub(crate) fn decode_under<G: Graph>(g: &G, concat: u32, assumed: &[(u32, bool)]) -> Decode {
    decode_parts(g, concat, assumed).unwrap_or_default()
}

fn decode_parts<G: Graph>(g: &G, concat: u32, assumed: &[(u32, bool)]) -> Option<Decode> {
    if g.kind(concat)? != OpKind::Concat {
        return None;
    }
    let mut walk = Walk { g, nodes: 0 };
    let mut hits = Vec::new();
    let mut total_cubes = 0;
    for p in g.args(concat)? {
        if g.width(p)? != 1 {
            return None;
        }
        let h = walk.hit(p)?;
        total_cubes += h.cubes.len();
        (total_cubes <= CUBE_LIMIT).then_some(())?;
        hits.push(h);
    }
    let mut facts = Facts::default();
    for (n, truth) in assumed {
        let _ = walk.assume(*n, *truth, 0, &mut facts);
    }
    let pos: Vec<&Hit> = hits.iter().filter(|h| !h.negated).collect();
    let neg: Vec<&Hit> = hits.iter().filter(|h| h.negated).collect();
    let mut exclusive = neg.len() <= 1;
    // The cubes that two parts hold together.
    for (i, a) in pos.iter().enumerate() {
        for b in &pos[i + 1..] {
            exclusive &= a
                .cubes
                .iter()
                .all(|ca| b.cubes.iter().all(|cb| apart(ca, cb)));
        }
    }
    let total = if let [other] = neg[..] {
        // Every cube of a positive part is one that the part excludes.
        exclusive &= pos.iter().all(|h| {
            h.cubes
                .iter()
                .all(|c| other.cubes.iter().any(|s| within(c, s)))
        });
        // A point of the else that no part holds must be a point that cannot occur.
        other.cubes.iter().all(|s| {
            pos.iter().any(|h| h.cubes.iter().any(|c| within(s, c)))
                || facts.off.iter().any(|a| within(s, a))
                || facts.on.iter().any(|set| set.iter().all(|t| apart(s, t)))
        })
    } else {
        // Without an else: one value tested by every cube, every constant of it held.
        let mut x = None;
        let mut union: BTreeSet<&Vec<u32>> = BTreeSet::new();
        let single = pos.iter().flat_map(|h| h.cubes.iter()).all(|c| {
            let [(v, k)] = &c[..] else {
                return false;
            };
            union.insert(k);
            *x.get_or_insert(*v) == *v
        });
        for c in &facts.off {
            if let [(v, k)] = &c[..]
                && Some(*v) == x
            {
                union.insert(k);
            }
        }
        match x {
            Some(v) if single => {
                let w = g.width(v)?;
                w < 64 && u64::try_from(union.len()) == Ok(1u64 << w)
            }
            _ => false,
        }
    };
    Some(Decode { exclusive, total })
}
