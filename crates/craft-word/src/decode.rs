//! The decode of a select: whether the one-bit parts of a `concat` test values against
//! constants, so that at most one is set (exclusive) and at least one is set (total).
//!
//! The verifier proves a `onehot_mux` select with it (`verify/onehot.rs`), `ff_extract` splits a
//! hold entry off a `onehot_mux` with it, and the rule `onehot_same` of the canonicalization asks
//! it before it joins entries (`fold.rs`). All read their graph through [`Graph`], with a value
//! (or node) as the key, so two results of one `inst` are two values, never one.
//!
//! A part is a set of cubes. A cube is a conjunction of tests of values `x` against patterns,
//! `x & mask == value`: `eq(e, k)` is one cube, an `and` is the product of the cubes of its
//! operands (two tests of one value that differ on a bit both care for are no cube), an `or` is
//! their union, and the `not` of such a part is its complement. The value of a test is found by
//! following `e` down through the ops that keep bits in place: `extract(y, low)` tests the bits
//! of `y` from `low` up, `and(y, c)` with a constant `c` cares only for the ones of `c` (and is
//! never true when `k` has a one where `c` has a zero), a zero extension cares for the low bits
//! (never true when `k` has a one above them) and a sign extension for the low bits and the top
//! bit of `y`, which all the upper bits of `k` that are cared for must agree on. So the item
//! `5'b011??` of a `casez`, lowered as `eq(and(x, 11100), 01100)` or narrowed to
//! `eq(extract(x, 2, 3), 011)`, is one pattern of `x`, as `eq(x, k)` is. `eq` of a
//! concatenation, which `canonicalize` splits into an `and` of one `eq` for each part, is a cube
//! of several tests, so the select of a `case` over a concatenation is a decode.
//!
//! Two parts are exclusive when every cube of one and every cube of the other test one value on
//! a bit that both patterns care for, with two values (the patterns are disjoint). A part that
//! is the `not` of other parts (the else of a `case`) is exclusive of them when each of their
//! cubes is inside a cube that it excludes, and the parts are total with it when each cube that
//! it excludes is inside one of theirs. Without such a part the parts are total when they test
//! one value and their patterns cover every value of it: a split on the bits the patterns care
//! for, which ends at a part one pattern holds and fails at a part no pattern meets.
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
//! precision bound, a select above it is no decode), a test follows at most `DEPTH_LIMIT` ops
//! down to its value, the exclusion test is the pairs of cubes (each a compare of the words of
//! the patterns), and the cover test looks at no more than `COVER_LIMIT` patterns in all (each
//! part of the split looks at the patterns that meet it); past that bound the select is not
//! total. All bounds are per select.

use std::collections::BTreeSet;

use crate::bits::Bits;
use crate::op::{OpKind, Pred};

/// The most nodes of the trees of the parts of one select that the walk visits.
const NODE_LIMIT: usize = 1 << 16;
/// The most cubes of the parts of one select.
const CUBE_LIMIT: usize = 2048;
/// The deepest nesting of `and` and `or` that the walk follows, and the most ops between a test
/// and the value it masks.
const DEPTH_LIMIT: u32 = 24;
/// The most patterns the cover test of a select without an else looks at, over all its parts.
const COVER_LIMIT: usize = 1 << 16;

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
    /// The lowest bit that `n` takes when it is an `extract`.
    fn extract_low(&self, n: u32) -> Option<u32>;
}

/// What the parts of a select say together.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Decode {
    /// No two parts are set together.
    pub exclusive: bool,
    /// One part is set for every value.
    pub total: bool,
}

/// One test of a value `x` against a pattern: `x & mask == value`, the value, the mask and the
/// value as words of the width of `x` (`value` zero outside `mask`, `mask` never zero).
type Test = (u32, Vec<u32>, Vec<u32>);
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

/// What one test `eq(var, k)` is once its value is followed down to the value it masks.
enum Lit {
    /// Never true: `k` has a one where the value has a zero.
    Never,
    /// Always true: no bit of the value below is tested.
    Always,
    /// A pattern of one value.
    Test(Test),
}

fn get(w: &[u32], i: u32) -> bool {
    usize::try_from(i / 32)
        .ok()
        .and_then(|k| w.get(k))
        .is_some_and(|x| x >> (i % 32) & 1 == 1)
}

fn put(w: &mut [u32], i: u32, b: bool) {
    if let Some(x) = usize::try_from(i / 32).ok().and_then(|k| w.get_mut(k)) {
        if b {
            *x |= 1 << (i % 32);
        } else {
            *x &= !(1 << (i % 32));
        }
    }
}

fn words_of(w: u32) -> Option<Vec<u32>> {
    Some(vec![0u32; usize::try_from(w.div_ceil(32)).ok()?])
}

/// The bits `0..w` of `src` (of any width) moved up by `low`, in `width` bits.
fn moved(src: &[u32], w: u32, low: u32, width: u32) -> Option<Vec<u32>> {
    let mut out = words_of(width)?;
    for i in (0..w).filter(|i| get(src, *i)) {
        put(&mut out, low.checked_add(i)?, true);
    }
    Some(out)
}

/// The pattern that `eq(var, k)` tests: the value below `var` that it masks (through `extract`,
/// an `and` with a constant, `zext` and `sext`), the bits of it that it cares for and their
/// values. The walk follows at most `DEPTH_LIMIT` such ops.
#[allow(
    clippy::many_single_char_names,
    reason = "the graph, the width, the constant and the operand read best as g, w, k and y"
)]
fn test_of<G: Graph>(g: &G, var: u32, k: &Bits) -> Option<Lit> {
    let mut node = var;
    let mut w = k.width();
    (g.width(var)? == w).then_some(())?;
    let mut mask = words_of(w)?;
    for i in 0..w {
        put(&mut mask, i, true);
    }
    let mut val = k.words().to_vec();
    for _ in 0..DEPTH_LIMIT {
        match g.kind(node)? {
            OpKind::Extract => {
                let y = *g.args(node)?.first()?;
                let wy = g.width(y)?;
                let low = g.extract_low(node)?;
                (low.checked_add(w)? <= wy).then_some(())?;
                mask = moved(&mask, w, low, wy)?;
                val = moved(&val, w, low, wy)?;
                (node, w) = (y, wy);
            }
            OpKind::And => {
                let args = g.args(node)?;
                let consts: Vec<Bits> = args.iter().filter_map(|a| g.constant(*a)).collect();
                let rest: Vec<u32> = args
                    .iter()
                    .copied()
                    .filter(|a| g.constant(*a).is_none())
                    .collect();
                let ([c], [y]) = (&consts[..], &rest[..]) else {
                    break;
                };
                for i in 0..w {
                    if get(&mask, i) && !c.bit(i) {
                        if get(&val, i) {
                            return Some(Lit::Never);
                        }
                        put(&mut mask, i, false);
                    }
                }
                node = *y;
            }
            OpKind::Zext | OpKind::Sext => {
                let signed = g.kind(node)? == OpKind::Sext;
                let y = *g.args(node)?.first()?;
                let wy = g.width(y)?;
                if wy == 0 || wy > w {
                    return None;
                }
                // The bits that copy the top bit of `y` (only that bit for `zext`).
                let from = if signed { wy - 1 } else { wy };
                let mut fill = None;
                for i in from..w {
                    if !get(&mask, i) {
                        continue;
                    }
                    let b = get(&val, i);
                    if !signed && b {
                        return Some(Lit::Never);
                    }
                    if *fill.get_or_insert(b) != b {
                        return Some(Lit::Never);
                    }
                }
                let mut m = moved(&mask, wy, 0, wy)?;
                let mut v = moved(&val, wy, 0, wy)?;
                if let (true, Some(b)) = (signed, fill) {
                    put(&mut m, wy - 1, true);
                    put(&mut v, wy - 1, b);
                }
                (mask, val, node, w) = (m, v, y, wy);
            }
            _ => break,
        }
    }
    if mask.iter().all(|x| *x == 0) {
        return Some(Lit::Always);
    }
    for (v, m) in val.iter_mut().zip(&mask) {
        *v &= *m;
    }
    Some(Lit::Test((node, mask, val)))
}

/// The cube of both, or `None` when a bit that both care for differs.
fn meet(a: &Cube, b: &Cube) -> Option<Cube> {
    let mut out = a.clone();
    for t in b {
        match out.binary_search_by_key(&t.0, |x| x.0) {
            Ok(i) => {
                let o = &mut out[i];
                if clash(o, t) {
                    return None;
                }
                for (j, (m, v)) in t.1.iter().zip(&t.2).enumerate() {
                    o.1[j] |= *m;
                    o.2[j] |= *v;
                }
            }
            Err(i) => out.insert(i, t.clone()),
        }
    }
    Some(out)
}

/// Whether two tests of one value care for a bit and differ there.
fn clash(a: &Test, b: &Test) -> bool {
    a.1.iter()
        .zip(&b.1)
        .zip(a.2.iter().zip(&b.2))
        .any(|((ma, mb), (va, vb))| ma & mb & (va ^ vb) != 0)
}

/// Whether every point of `inner` (a test of the same value) is in `outer`: `inner` cares for
/// every bit `outer` cares for, with the same value.
fn inside(inner: &Test, outer: &Test) -> bool {
    inner
        .1
        .iter()
        .zip(&outer.1)
        .zip(inner.2.iter().zip(&outer.2))
        .all(|((mi, mo), (vi, vo))| mo & !mi == 0 && (vi ^ vo) & mo == 0)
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
                Some(match test_of(self.g, var, &k)? {
                    Lit::Never => BTreeSet::new(),
                    Lit::Always => BTreeSet::from([Cube::new()]),
                    Lit::Test(t) => BTreeSet::from([vec![t]]),
                })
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

/// Whether no point is in both cubes: they test one value on a bit that both care for, against
/// two values.
fn apart(a: &Cube, b: &Cube) -> bool {
    a.iter().any(|t| {
        b.binary_search_by_key(&t.0, |x| x.0)
            .is_ok_and(|i| clash(&b[i], t))
    })
}

/// Whether every point of `inner` is in `outer`: each test of `outer` holds a test of `inner`
/// on its value.
fn within(inner: &Cube, outer: &Cube) -> bool {
    outer.iter().all(|t| {
        inner
            .binary_search_by_key(&t.0, |x| x.0)
            .is_ok_and(|i| inside(&inner[i], t))
    })
}

/// Whether the patterns cover every value of their one value: a split on the bits they care for,
/// depth first, that stops at a part one pattern holds and fails at a part none meets. `None`
/// when the work (patterns looked at) passes `COVER_LIMIT`.
fn covers(pats: &[&Test]) -> Option<bool> {
    let Some(first) = pats.first() else {
        return Some(false);
    };
    let words = first.1.len();
    let mut work = 0usize;
    let mut stack: Vec<(Vec<u32>, Vec<u32>, Vec<usize>)> =
        vec![(vec![0; words], vec![0; words], (0..pats.len()).collect())];
    while let Some((m, v, live)) = stack.pop() {
        work += live.len();
        (work <= COVER_LIMIT).then_some(())?;
        let space: Test = (0, m, v);
        if live.iter().any(|p| inside(&space, pats[*p])) {
            continue;
        }
        // A pattern that meets the part and does not hold it cares for a bit the part does
        // not fix; split on the lowest such bit of the first such pattern.
        let bit = live.iter().find_map(|p| {
            let t = pats[*p];
            let (j, free) =
                t.1.iter()
                    .zip(&space.1)
                    .map(|(a, b)| a & !b)
                    .enumerate()
                    .find(|(_, f)| *f != 0)?;
            Some(u32::try_from(j).ok()? * 32 + free.trailing_zeros())
        });
        let Some(bit) = bit else {
            return Some(false);
        };
        for b in [false, true] {
            let (mut m, mut v) = (space.1.clone(), space.2.clone());
            put(&mut m, bit, true);
            put(&mut v, bit, b);
            let part: Test = (0, m, v);
            let next: Vec<usize> = live
                .iter()
                .copied()
                .filter(|p| !clash(pats[*p], &part))
                .collect();
            if next.is_empty() {
                return Some(false);
            }
            stack.push((part.1, part.2, next));
        }
    }
    Some(true)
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
        // Without an else: one value tested by every cube, its patterns (and the ones that
        // cannot occur) cover every value of it.
        let mut x = None;
        let mut pats: Vec<&Test> = Vec::new();
        let single = pos.iter().flat_map(|h| h.cubes.iter()).all(|c| {
            let [t] = &c[..] else {
                return false;
            };
            pats.push(t);
            *x.get_or_insert(t.0) == t.0
        });
        for c in &facts.off {
            if let [t] = &c[..]
                && Some(t.0) == x
            {
                pats.push(t);
            }
        }
        single && x.is_some() && covers(&pats) == Some(true)
    };
    Some(Decode { exclusive, total })
}
