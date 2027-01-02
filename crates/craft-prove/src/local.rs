//! Local matching of a node of the second side to a node of the first by its function over
//! points that are already merged, without SAT.
//!
//! The logic of node `n` of the second side is followed down to nodes that stand for a literal
//! of the first side (merged gates and leaves), the cut. With at most [`MAX_LEAVES`] cut points,
//! the function of `n` over them is a truth table. The nodes of the first side whose logic
//! closes on the same points are found from those points through their fanouts, each with its
//! truth table. A node of the first side with the same table (or its complement) is equal to `n`
//! for every input, because each cut point of the second side is proved equal to its point of
//! the first. This is sweeping by canonical functions of the nodes over cut points, with a size
//! limit (Kuehlmann et al. 2002; the BDD sweeping that Mishchenko et al. 2005 describe on
//! p. 3), with truth tables in place of BDDs for the few variables of a cut.
//!
//! The work of one call is bounded by [`MAX_NODES`] nodes of the second side and
//! [`MAX_EDGES`] fanout edges of the first, so a call is cheap whatever the size of the cone.

use std::collections::{BTreeMap, BTreeSet};

use craft_kernel::Csr;

use crate::cone::{Cone, Lit};

/// The most cut points of a local match: a truth table of 64 rows.
pub const MAX_LEAVES: usize = 6;

/// The most gates of the second side that a local match follows from the node down to its cut.
pub const MAX_NODES: usize = 32;

/// The most fanout edges of the first side that a local match follows from the cut up.
pub const MAX_EDGES: usize = 512;

/// The most gates of the first side that `table_equal` follows from the hinted literal
/// down to the cut. A cover cut of up to 6 leaves has a cone of a few dozen gates; the bound
/// only limits the work of one call.
pub const MAX_HINT_NODES: usize = 256;

/// What a match rests on. The tables of the gates of a list, one after the other, are functions of
/// the points: a fanin is a gate of the list before, or stands for a point or for what such a gate
/// stands for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cut {
    /// The points: at most [`MAX_LEAVES`] nodes that are not replaced, ascending.
    pub points: Vec<u32>,
    /// The gates that give the two literals; none for a literal that is a point.
    pub gates: [Vec<u32>; 2],
}

/// The merges as local matching reads them.
pub(crate) trait Merges {
    /// The literal that `l` of the first side stands for, for its function and its fanouts.
    fn first(&self, l: Lit) -> Lit;

    /// The literal of the first side (the constant and the leaves are of it) that node `n`
    /// stands for, if it is not a gate of the second side.
    fn in_first(&self, n: u32) -> Option<Lit>;

    /// Whether gate `n` of the second side was merged by structural hashing, not by a proof of
    /// its own function.
    fn hashed(&self, n: u32) -> bool;
}

/// The fanouts of the gates of the first side, by node.
#[derive(Debug)]
pub(crate) struct Fanouts(Option<Csr<u32>>);

impl Fanouts {
    /// The fanouts of the gates of the first side that `mark` holds, by the node that each fanin
    /// stands for ([`Merges::first`]): a node replaced by an earlier one lends its fanouts to it.
    pub(crate) fn new(cone: &Cone, mark: &[bool], enc: &impl Merges) -> Fanouts {
        let gates = || (1..cone.split()).filter(|&n| mark[n as usize] && cone.is_gate(n));
        let reads = |n: u32| cone.fanins(n).map(|x| (enc.first(x).node() as usize, n));
        Fanouts(Some(Csr::from_pairs(cone.split() as usize, || {
            gates().flat_map(reads)
        })))
    }

    /// No fanouts, for a proof that does not match locally.
    pub(crate) fn empty() -> Fanouts {
        Fanouts(None)
    }

    /// Whether there are fanouts to follow.
    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_none()
    }

    fn of(&self, n: u32) -> &[u32] {
        self.0.as_ref().map_or(&[], |f| f.row(n as usize))
    }
}

/// The rows of a table of `k` variables.
fn mask(k: usize) -> u64 {
    if k >= 6 {
        u64::MAX
    } else {
        (1u64 << (1u32 << k)) - 1
    }
}

/// The projection of variable `i`.
fn var(i: usize) -> u64 {
    const P: [u64; 6] = [
        0xAAAA_AAAA_AAAA_AAAA,
        0xCCCC_CCCC_CCCC_CCCC,
        0xF0F0_F0F0_F0F0_F0F0,
        0xFF00_FF00_FF00_FF00,
        0xFFFF_0000_FFFF_0000,
        0xFFFF_FFFF_0000_0000,
    ];
    P[i]
}

fn edge(t: u64, l: Lit) -> u64 {
    if l.is_compl() { !t } else { t }
}

/// The tables of the nodes met so far.
type Tables = BTreeMap<u32, u64>;

/// The table of gate `n` from the table that `of` gives for each fanin.
fn gate(cone: &Cone, n: u32, of: impl Fn(Lit) -> Option<u64>) -> Option<u64> {
    let [x, y] = cone.fanins(n);
    let (x, y) = (of(x)?, of(y)?);
    Some(if cone.is_xor(n) { x ^ y } else { x & y })
}

/// The table of `l` of the first side from the tables of the nodes that are not replaced.
fn table_of(tables: &Tables, enc: &impl Merges, l: Lit) -> Option<u64> {
    let c = enc.first(l);
    tables.get(&c.node()).map(|&t| edge(t, c))
}

/// A literal of the first side that node `n` of the second side equals, found by its function
/// over the merged points of its logic, with the points, or `None`.
pub(crate) fn local_match(
    cone: &Cone,
    enc: &impl Merges,
    fanouts: &Fanouts,
    n: u32,
) -> Option<(Lit, Cut)> {
    // The cut at every merged point first. A gate merged by structural hashing can be a
    // function of the other points; when the first cut meets one and finds no match, the cut
    // through the hashed gates is tried.
    let met = std::cell::Cell::new(false);
    let at_merged = |v: u32| {
        let r = enc.in_first(v).is_some();
        met.set(met.get() || (r && enc.hashed(v)));
        r
    };
    if let Some((points, own, want)) = cut_table(cone, enc, n, &at_merged)
        && let Some((l, first)) = find_in_first(cone, enc, fanouts, &points, want)
    {
        let gates = [own, first];
        return Some((l, Cut { points, gates }));
    }
    if !met.get() {
        return None;
    }
    let (points, own, want) = cut_table(cone, enc, n, &|v| {
        enc.in_first(v).is_some() && !enc.hashed(v)
    })?;
    let (l, first) = find_in_first(cone, enc, fanouts, &points, want)?;
    let gates = [own, first];
    Some((l, Cut { points, gates }))
}

/// The table of node `a` over `leaves` (sorted): the projection of the leaf, 0 for the constant.
fn leaf_table(leaves: &[u32], a: u32) -> u64 {
    if a == 0 {
        0
    } else {
        leaves.binary_search(&a).map_or(0, var)
    }
}

/// The tables of the leaves and of the constant.
fn leaf_tables(leaves: &[u32]) -> Tables {
    let mut t: Tables = leaves.iter().map(|&a| (a, leaf_table(leaves, a))).collect();
    t.insert(0, 0);
    t
}

/// The cut of node `n` of the second side (the nodes of the first side that the points of its
/// logic stand for, sorted), the gates down to it, fanins first, and the truth table of `n` over it. A point is a node other than `n`
/// for which `point` holds; it must stand for a literal of the first side.
fn cut_table(
    cone: &Cone,
    enc: &impl Merges,
    n: u32,
    point: &dyn Fn(u32) -> bool,
) -> Option<(Vec<u32>, Vec<u32>, u64)> {
    // The logic of `n` down to the cut, fanins first.
    let mut leaves: Vec<u32> = Vec::new();
    let mut inner: Vec<u32> = Vec::new();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut stack = vec![(n, false)];
    while let Some((v, done)) = stack.pop() {
        if done {
            inner.push(v);
            continue;
        }
        if !seen.insert(v) {
            continue;
        }
        if v != n && (v == 0 || point(v)) {
            let a = enc.in_first(v)?.node();
            if a != 0 && !leaves.contains(&a) {
                leaves.push(a);
                if leaves.len() > MAX_LEAVES {
                    return None;
                }
            }
            continue;
        }
        if !cone.is_gate(v) || inner.len() + stack.len() > MAX_NODES {
            return None;
        }
        stack.push((v, true));
        for f in cone.fanins(v) {
            stack.push((f.node(), false));
        }
    }
    leaves.sort_unstable();
    let mut tb = Tables::new();
    for &v in &inner {
        let t = gate(cone, v, |l| {
            let t = if let Some(&t) = tb.get(&l.node()) {
                t
            } else {
                let r = enc.in_first(l.node())?;
                edge(leaf_table(&leaves, r.node()), r)
            };
            Some(edge(t, l))
        })?;
        tb.insert(v, t);
    }
    let want = tb.get(&n)? & mask(leaves.len());
    Some((leaves, inner, want))
}

/// A literal of the first side with the truth table `want` over `leaves`: a leaf, or a node
/// whose logic closes on the leaves, found from the leaves through the fanouts. A node replaced
/// by an earlier one stands for it ([`Merges::first`]), so the leaves and every table are of
/// nodes that are not replaced. With the gates that give the table, fanins first.
fn find_in_first(
    cone: &Cone,
    enc: &impl Merges,
    fanouts: &Fanouts,
    leaves: &[u32],
    want: u64,
) -> Option<(Lit, Vec<u32>)> {
    let m = mask(leaves.len());
    let found = |l: Lit, t: u64| {
        if t == want {
            Some(l)
        } else if t == !want & m {
            Some(!l)
        } else {
            None
        }
    };
    let mut ta = leaf_tables(leaves);
    for &a in leaves {
        if let Some(l) = found(Lit::new(a, false), ta[&a] & m) {
            return Some((l, Vec::new()));
        }
    }
    let mut queue: Vec<u32> = leaves.to_vec();
    // The gate that gave the table of each node after the leaves in the queue.
    let mut by: Vec<u32> = Vec::new();
    let mut edges = 0usize;
    let mut head = 0;
    while head < queue.len() {
        let u = queue[head];
        head += 1;
        for &g in fanouts.of(u) {
            edges += 1;
            if edges > MAX_EDGES {
                return None;
            }
            // A gate stands for the node it is replaced by; its table is that of its fanins'
            // nodes.
            let cg = enc.first(Lit::new(g, false));
            if ta.contains_key(&cg.node()) {
                continue;
            }
            let Some(t) = gate(cone, g, |l| table_of(&ta, enc, l)) else {
                continue;
            };
            // `g` equals `cg`, so the node of `cg` has the table of `g` complemented by `cg`.
            ta.insert(cg.node(), edge(t, cg) & m);
            queue.push(cg.node());
            by.push(g);
            if let Some(l) = found(cg, t & m) {
                return Some((l, behind(cone, enc, &queue[leaves.len()..], &by)));
            }
        }
    }
    None
}

/// The gates among `by` that the last one reads, itself included, in their order: `by[i]` gave the
/// table of `nodes[i]`.
fn behind(cone: &Cone, enc: &impl Merges, nodes: &[u32], by: &[u32]) -> Vec<u32> {
    let mut read: BTreeSet<u32> = nodes.last().copied().into_iter().collect();
    let mut out = Vec::new();
    for (n, &g) in nodes.iter().zip(by).rev() {
        if read.contains(n) {
            out.push(g);
            read.extend(cone.fanins(g).map(|f| enc.first(f).node()));
        }
    }
    out.reverse();
    out
}

/// Whether node `n` of the second side equals literal `l` of the first, by their truth
/// tables over the points of the logic of `n`: `Some(true)` when the tables are equal, which
/// proves `n` equal to `l` for every input because each point of the second side is proved
/// equal to its node of the first; `Some(false)` when they differ, which proves nothing (the
/// points can depend on each other); `None` when either logic does not close on at most
/// [`MAX_LEAVES`] points within the bounds; with the points. `l` must not be replaced ([`Merges::first`] of it
/// is itself). The points are the leaves and the merged gates for which `boundary` holds (for a
/// hint: the outputs of other cells). A merged gate inside the cell is followed through, so the
/// points are the inputs of the cell and not a node that the sweep merged inside it, which can
/// be a function of the others.
pub(crate) fn table_equal(
    cone: &Cone,
    enc: &impl Merges,
    n: u32,
    l: Lit,
    boundary: &dyn Fn(u32) -> bool,
) -> Option<(bool, Cut)> {
    let point = |v: u32| enc.in_first(v).is_some() && (!cone.is_gate(v) || boundary(v));
    let (points, own, want) = cut_table(cone, enc, n, &point)?;
    let (have, first) = first_table(cone, enc, &points, l)?;
    let gates = [own, first];
    Some((have == want, Cut { points, gates }))
}

/// The truth table of literal `l` of the first side over `leaves` (sorted nodes that are not
/// replaced), following its logic through [`Merges::first`] down to the leaves, or `None` when
/// the logic reads another point or has more than [`MAX_HINT_NODES`] gates. With the gates, fanins
/// first.
fn first_table(cone: &Cone, enc: &impl Merges, leaves: &[u32], l: Lit) -> Option<(u64, Vec<u32>)> {
    let mut tab = leaf_tables(leaves);
    let mut gates = Vec::new();
    let root = l.node();
    let mut stack = vec![root];
    let mut pushed = 0usize;
    while let Some(&u) = stack.last() {
        if tab.contains_key(&u) {
            stack.pop();
            continue;
        }
        if !cone.is_gate(u) {
            return None;
        }
        if let Some(t) = gate(cone, u, |f| table_of(&tab, enc, f)) {
            tab.insert(u, t);
            gates.push(u);
            stack.pop();
            continue;
        }
        for c in cone.fanins(u).map(|f| enc.first(f).node()) {
            if !tab.contains_key(&c) {
                pushed += 1;
                if pushed > MAX_HINT_NODES {
                    return None;
                }
                stack.push(c);
            }
        }
    }
    Some((edge(*tab.get(&root)?, l) & mask(leaves.len()), gates))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "tests")]

    use super::*;
    use crate::cnf::Encoder;

    /// First side over `x0`, `x1`: `y = x0 & x1`, `z = !x0 & x1`, `v = y & x2`. Second side:
    /// `w = !(x1 -> !x0)` built as `x1 & x0`.
    #[test]
    fn equal_tables_prove_and_different_ones_do_not() {
        let mut c = Cone::new(3, 8);
        let [x0, x1, x2] = [0, 1, 2].map(|i| c.leaf(i).unwrap());
        let y = c.and(x0, x1).unwrap();
        let z = c.and(!x0, x1).unwrap();
        let v = c.and(y, x2).unwrap();
        c.second_side();
        let w = c.and(x1, x0).unwrap();
        let enc = Encoder::new(&c);
        let ask = |l: Lit| table_equal(&c, &enc, w.node(), l, &|_| false).map(|t| t.0);
        assert_eq!(ask(y), Some(true));
        assert_eq!(ask(!y), Some(false), "the polarity counts");
        assert_eq!(ask(z), Some(false), "another gate");
        assert_eq!(ask(x0), Some(false), "an input");
        assert_eq!(ask(v), None, "`v` reads a point that `w` does not");
    }
}
