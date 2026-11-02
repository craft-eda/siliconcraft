//! Local matching of a node of the second circuit to a node of the first by its function over
//! points that are already merged, without SAT.
//!
//! The cone of node `n` of the second circuit is followed down to nodes that are replaced by
//! a literal of the first circuit (merged gates and paired inputs), the cut. With at most
//! [`MAX_LEAVES`] cut points, the function of `n` over them is a truth table. The nodes of the
//! first circuit whose cones close on the same points are found from those points through
//! their fanouts, each with its truth table. A node of the first circuit with the same table
//! (or its complement) is equal to `n` for every input, because each cut point of the second
//! circuit is proved equal to its point of the first. This is sweeping by canonical functions
//! of the nodes over cut points, with a size limit (Kuehlmann et al. 2002; the BDD sweeping
//! that Mishchenko et al. 2005 describe on p. 3), with truth tables in place of BDDs for the
//! few variables of a cut.
//!
//! The work of one call is bounded by [`MAX_NODES`] nodes of the second circuit and
//! [`MAX_EDGES`] fanout edges of the first, so a call is cheap whatever the size of the
//! circuits.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and nodes read best as a, b, n, x, y"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_bit::{BitIr, Lit, NodeId, NodeKind};

use crate::cnf::{Encoder, Side};

/// The most cut points of a local match: a truth table of 64 rows.
pub const MAX_LEAVES: usize = 6;

/// The most gates of the second circuit that a local match follows from the node down to
/// its cut.
pub const MAX_NODES: usize = 32;

/// The most fanout edges of the first circuit that a local match follows from the cut up.
pub const MAX_EDGES: usize = 512;

/// The fanouts of the gates of the first circuit, by the local number of the node in the
/// index of the first side of the encoder ([`Encoder::local_index`]), so sized by the module.
pub struct Fanouts(Vec<Vec<NodeId>>);

impl Fanouts {
    /// The fanouts of the AND and XOR gates of `ir` in `order` that `mark` holds (by local
    /// number of the first side), by the node that each fanin stands for
    /// ([`Encoder::canon`]): a node replaced by an earlier one lends its fanouts to it.
    #[must_use]
    pub fn new(ir: &BitIr, order: &[NodeId], mark: &[bool], enc: &Encoder) -> Fanouts {
        let ix = enc.local_index(Side::A);
        let mut f = vec![Vec::new(); ix.len()];
        for &n in order {
            if ix.get(n).is_some_and(|k| mark[k]) && is_gate(ir, n) {
                for x in ir.fanins(n) {
                    if let Some(k) = ix.get(enc.canon(x.node()).node()) {
                        f[k].push(n);
                    }
                }
            }
        }
        Fanouts(f)
    }

    /// No fanouts, for a check that does not match locally.
    #[must_use]
    pub fn empty() -> Fanouts {
        Fanouts(Vec::new())
    }
}

fn is_gate(ir: &BitIr, n: NodeId) -> bool {
    matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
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

fn gate(kind: NodeKind, a: u64, b: u64) -> u64 {
    if kind == NodeKind::Xor { a ^ b } else { a & b }
}

fn edge(t: u64, l: Lit) -> u64 {
    if l.is_compl() { !t } else { t }
}

/// A literal of the first circuit that node `n` of the second circuit equals, found by its
/// function over the replaced points of its cone, or `None`.
#[must_use]
pub fn local_match(
    (ira, irb): (&BitIr, &BitIr),
    enc: &Encoder,
    fanouts: &Fanouts,
    n: NodeId,
) -> Option<Lit> {
    // The cut at every replaced point first. A gate merged by structural hashing can be a
    // function of the other points; when the first cut meets one and finds no match, the cut
    // through the hashed gates is tried.
    let met = std::cell::Cell::new(false);
    let at_merged = |v: NodeId| {
        let r = enc.replaced(v);
        met.set(met.get() || (r && enc.hashed(v)));
        r
    };
    if let Some((leaves, want)) = cut_table(irb, enc, n, &at_merged)
        && let Some(l) = find_in_first(ira, enc, fanouts, &leaves, want)
    {
        return Some(l);
    }
    if !met.get() {
        return None;
    }
    let (leaves, want) = cut_table(irb, enc, n, &|v| enc.replaced(v) && !enc.hashed(v))?;
    find_in_first(ira, enc, fanouts, &leaves, want)
}

/// The table of `t` over `leaves` (sorted): the projection of the leaf, 0 for the constant.
fn leaf_table(leaves: &[NodeId], a: NodeId) -> u64 {
    if a.raw() == 0 {
        0
    } else {
        leaves.binary_search(&a).map_or(0, var)
    }
}

/// The cut of node `n` of the second circuit (the nodes of the first circuit that the
/// points of its cone stand for, sorted) and the truth table of `n` over it. A point is a
/// node other than `n` for which `point` holds; it must be replaced.
fn cut_table(
    irb: &BitIr,
    enc: &Encoder,
    n: NodeId,
    point: &dyn Fn(NodeId) -> bool,
) -> Option<(Vec<NodeId>, u64)> {
    // The cone of `n` down to the cut, fanins first.
    let mut leaves: Vec<NodeId> = Vec::new();
    let mut inner: Vec<NodeId> = Vec::new();
    let mut seen: BTreeSet<NodeId> = BTreeSet::new();
    let mut stack = vec![(n, false)];
    while let Some((v, done)) = stack.pop() {
        if done {
            inner.push(v);
            continue;
        }
        if !seen.insert(v) {
            continue;
        }
        if v != n && (point(v) || v.raw() == 0) {
            let a = if v.raw() == 0 {
                NodeId::new(0)
            } else {
                enc.replacement(v)?.node()
            };
            if a.raw() != 0 && !leaves.contains(&a) {
                leaves.push(a);
                if leaves.len() > MAX_LEAVES {
                    return None;
                }
            }
            continue;
        }
        if !is_gate(irb, v) || inner.len() + stack.len() > MAX_NODES {
            return None;
        }
        stack.push((v, true));
        for f in irb.fanins(v) {
            stack.push((f.node(), false));
        }
    }
    leaves.sort_unstable();
    let mut tb: BTreeMap<NodeId, u64> = BTreeMap::new();
    let table = |tb: &BTreeMap<NodeId, u64>, l: Lit| -> Option<u64> {
        let v = l.node();
        let t = if let Some(&t) = tb.get(&v) {
            t
        } else if v.raw() == 0 {
            0
        } else {
            let r = enc.replacement(v)?;
            edge(leaf_table(&leaves, r.node()), r)
        };
        Some(edge(t, l))
    };
    for &v in &inner {
        let [x, y] = irb.fanins(v);
        let t = gate(irb.node_kind(v), table(&tb, x)?, table(&tb, y)?);
        tb.insert(v, t);
    }
    let want = tb.get(&n)? & mask(leaves.len());
    Some((leaves, want))
}

/// A literal of the first circuit with the truth table `want` over `leaves`: a leaf, or a
/// node whose cone closes on the leaves, found from the leaves through the fanouts. A node
/// replaced by an earlier one stands for it ([`Encoder::canon`]), so the leaves and every
/// table are of nodes that are not replaced.
fn find_in_first(
    ira: &BitIr,
    enc: &Encoder,
    fanouts: &Fanouts,
    leaves: &[NodeId],
    want: u64,
) -> Option<Lit> {
    let m = mask(leaves.len());
    let found = |g: NodeId, t: u64| {
        if t == want {
            Some(Lit::new(g, false))
        } else if t == !want & m {
            Some(Lit::new(g, true))
        } else {
            None
        }
    };
    for &a in leaves {
        if let Some(l) = found(a, leaf_table(leaves, a) & m) {
            return Some(l);
        }
    }
    let mut ta: BTreeMap<NodeId, u64> =
        leaves.iter().map(|&a| (a, leaf_table(leaves, a))).collect();
    ta.insert(NodeId::new(0), 0);
    let mut queue: Vec<NodeId> = leaves.to_vec();
    let mut edges = 0usize;
    let mut head = 0;
    while head < queue.len() {
        let u = queue[head];
        head += 1;
        let Some(out) = enc
            .local_index(Side::A)
            .get(u)
            .and_then(|k| fanouts.0.get(k))
        else {
            continue;
        };
        for &g in out {
            edges += 1;
            if edges > MAX_EDGES {
                return None;
            }
            if ta.contains_key(&g) {
                continue;
            }
            // A gate stands for the node it is replaced by; its table is that of its fanins'
            // nodes.
            let cg = enc.canon(g);
            if ta.contains_key(&cg.node()) {
                continue;
            }
            let [x, y] = ira.fanins(g);
            let (cx, cy) = (enc.canon(x.node()), enc.canon(y.node()));
            let (Some(&tx), Some(&ty)) = (ta.get(&cx.node()), ta.get(&cy.node())) else {
                continue;
            };
            let t = gate(
                ira.node_kind(g),
                edge(edge(tx, cx), x),
                edge(edge(ty, cy), y),
            ) & m;
            // `g` equals `cg`, so the node of `cg` has the table of `g` complemented by `cg`.
            ta.insert(cg.node(), edge(t, cg) & m);
            if t == want {
                return Some(cg);
            }
            if t == !want & m {
                return Some(cg.not());
            }
            queue.push(cg.node());
        }
    }
    None
}

/// The most gates of the first circuit that [`table_equal`] follows from the hinted literal
/// down to the cut. A cover cut of up to 6 leaves has a cone of a few dozen gates; the bound
/// only limits the work of one call.
pub const MAX_HINT_NODES: usize = 256;

/// Whether node `n` of the second circuit equals literal `l` of the first, by their truth
/// tables over the points of the cone of `n`: `Some(true)` when the tables are equal, which
/// proves `n` equal to `l` for every input because each point of the second circuit is proved
/// equal to its node of the first; `Some(false)` when they differ, which proves nothing (the
/// points can depend on each other); `None` when either cone does not close on at most
/// [`MAX_LEAVES`] points within the bounds. `l` must not be replaced ([`Encoder::canon`] of
/// its node is itself). The points are the replaced nodes that are not
/// gates (paired inputs) and the replaced gates for which `boundary` holds (for a hint: the
/// outputs of other cells). A replaced gate inside the cell is followed through, so the
/// points are the inputs of the cell and not a node that the sweep merged inside it, which
/// can be a function of the others.
#[must_use]
pub fn table_equal(
    (ira, irb): (&BitIr, &BitIr),
    enc: &Encoder,
    n: NodeId,
    l: Lit,
    boundary: &dyn Fn(NodeId) -> bool,
) -> Option<bool> {
    let point = |v: NodeId| enc.replaced(v) && (!is_gate(irb, v) || boundary(v));
    let (leaves, want) = cut_table(irb, enc, n, &point)?;
    let have = first_table(ira, enc, &leaves, l)?;
    Some(have == want)
}

/// The truth table of literal `l` of the first circuit over `leaves` (sorted nodes that are
/// not replaced), following its cone through [`Encoder::canon`] down to the leaves, or `None`
/// when the cone reads another point or has more than [`MAX_HINT_NODES`] gates.
fn first_table(ira: &BitIr, enc: &Encoder, leaves: &[NodeId], l: Lit) -> Option<u64> {
    let m = mask(leaves.len());
    let mut tab: BTreeMap<NodeId, u64> =
        leaves.iter().map(|&a| (a, leaf_table(leaves, a))).collect();
    tab.insert(NodeId::new(0), 0);
    let root = l.node();
    let mut stack = vec![root];
    let mut pushed = 0usize;
    while let Some(&u) = stack.last() {
        if tab.contains_key(&u) {
            stack.pop();
            continue;
        }
        if !is_gate(ira, u) {
            return None;
        }
        let [x, y] = ira.fanins(u);
        let (cx, cy) = (enc.canon(x.node()), enc.canon(y.node()));
        if let (Some(&tx), Some(&ty)) = (tab.get(&cx.node()), tab.get(&cy.node())) {
            let t = gate(
                ira.node_kind(u),
                edge(edge(tx, cx), x),
                edge(edge(ty, cy), y),
            );
            tab.insert(u, t);
            stack.pop();
            continue;
        }
        for c in [cx.node(), cy.node()] {
            if !tab.contains_key(&c) {
                pushed += 1;
                if pushed > MAX_HINT_NODES {
                    return None;
                }
                stack.push(c);
            }
        }
    }
    Some(edge(*tab.get(&root)?, l) & m)
}
