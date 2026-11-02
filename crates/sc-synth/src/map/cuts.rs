//! Priority cut enumeration and the matching of a cut to library cells.
//!
//! A cut of a node is a set of at most `k` leaves such that the node is a function of the
//! leaves alone. The leaves are cut points (`sc_bit::is_cut_point`) or inner nodes. Per node
//! the enumeration keeps the best `keep` cuts and the trivial cut (Mishchenko et al., ICCAD 2007). Cuts are
//! ranked by area flow, then leaf count, then leaf IDs.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::expect_used,
    reason = "a cut has at most six leaves, a module has fewer than MAX_NODES nodes, and a, b, i, j, k are cuts, cursors and the leaf limit of a merge, and every node a lookup asks for is in the sorted ID list that was built from the same module"
)]

use std::collections::BTreeMap;

use sc_bit::{BModuleId, BitIr, BitPortDir, Lit, NodeId, NodeKind, is_cut_point};

use crate::matchlib::{Match, MatchLib};

/// The most leaves of a cut: the largest function that a `u64` truth table holds.
pub const MAX_LEAVES: usize = 6;

/// A cut: leaves in ascending node ID order and the function of the node over them.
///
/// Row `r` of `tt` is the value of the node when leaf `i` has the value of bit `i` of `r`.
/// The function is the one of the node itself, not of a complemented edge to it. Only the low
/// `2^len` bits of `tt` are set.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Cut {
    leaves: [NodeId; MAX_LEAVES],
    len: u8,
    tt: u64,
    flow: f64,
}

impl Cut {
    /// A cut from its leaves, which must be ascending and at most six, and its truth table.
    ///
    /// # Panics
    /// Panics when there are more than six leaves or they are not strictly ascending.
    #[must_use]
    pub fn new(leaves: &[NodeId], tt: u64) -> Cut {
        assert!(leaves.len() <= MAX_LEAVES, "a cut has at most six leaves");
        assert!(
            leaves.windows(2).all(|w| w[0].raw() < w[1].raw()),
            "the leaves of a cut are strictly ascending"
        );
        let mut l = [NodeId::new(0); MAX_LEAVES];
        l[..leaves.len()].copy_from_slice(leaves);
        Cut {
            leaves: l,
            len: leaves.len() as u8,
            tt: tt & row_mask(leaves.len()),
            flow: 0.0,
        }
    }

    /// The leaves, ascending.
    #[must_use]
    pub fn leaves(&self) -> &[NodeId] {
        &self.leaves[..usize::from(self.len)]
    }

    /// The number of leaves.
    #[must_use]
    pub fn size(&self) -> u8 {
        self.len
    }

    /// The truth table over the leaves.
    #[must_use]
    pub fn tt(&self) -> u64 {
        self.tt
    }

    /// The area flow of the cut. Zero for a trivial cut.
    #[must_use]
    pub fn flow(&self) -> f64 {
        self.flow
    }
}

/// The mask of the `2^k` rows of a truth table of `k` leaves.
fn row_mask(k: usize) -> u64 {
    if k >= 6 {
        u64::MAX
    } else {
        (1u64 << (1 << k)) - 1
    }
}

/// The cuts of the logic nodes of one module.
///
/// The tables are indexed by a dense local index: the position of a node in `ids`, the
/// ascending IDs of the nodes that the module and its cuts know. A module costs memory in
/// proportion to its own size, not to the size of the design. The cut sets are stored one
/// after the other in one list, so a node costs its cuts and a few table entries, and no
/// list of its own.
#[derive(Clone, Debug)]
pub struct Cuts {
    /// The IDs of the known nodes, ascending: the nodes of the module, the constant and every
    /// node that a consumer or a cut reads.
    ids: Vec<u32>,
    /// Slot of a node (by local index), or `NO_SLOT`.
    slot: Vec<u32>,
    /// The cut sets of the slots, one after the other: the set of slot `s` is
    /// `all[start[s]..start[s + 1]]`.
    all: Vec<Cut>,
    /// Where the set of each slot starts in `all`, and the end of the last one.
    start: Vec<usize>,
    /// The area flow of the best cut of a node; zero for a cut point.
    flow: Vec<f64>,
    /// The uses of each node that divide its area flow, at least 1.
    fanout: Vec<u32>,
}

const NO_SLOT: u32 = u32::MAX;

impl Cuts {
    /// The local index of `n`, or `None` when the cuts do not know it.
    #[must_use]
    pub fn index(&self, n: NodeId) -> Option<usize> {
        self.ids.binary_search(&n.raw()).ok()
    }

    /// The nodes that the cuts know, ascending: the local index `i` of [`Cuts::index`] is the
    /// position in this list.
    #[must_use]
    pub fn known(&self) -> &[u32] {
        &self.ids
    }

    /// The cuts of node `n`: the ranked cuts first, the trivial cut `{n}` last. A cut point
    /// has the trivial cut only. A node that is not in the module has no cuts.
    #[must_use]
    pub fn of(&self, n: NodeId) -> &[Cut] {
        match self.index(n).map(|i| self.slot[i]) {
            Some(s) if s != NO_SLOT => {
                let s = s as usize;
                &self.all[self.start[s]..self.start[s + 1]]
            }
            _ => &[],
        }
    }

    /// Where the cuts of node `n` start in the list of all cuts ([`Cuts::at`]), or `None` when
    /// it has none: the cut `i` of [`Cuts::of`] is `at(first + i)`.
    #[must_use]
    pub(crate) fn first(&self, n: NodeId) -> Option<usize> {
        match self.index(n).map(|i| self.slot[i]) {
            Some(s) if s != NO_SLOT => Some(self.start[s as usize]),
            _ => None,
        }
    }

    /// The cut at position `i` of the list of all cuts (see [`Cuts::first`]).
    #[must_use]
    pub(crate) fn at(&self, i: usize) -> &Cut {
        &self.all[i]
    }

    /// The cuts of node `n` that can be mapped: all but the trivial cut. Empty for a cut point.
    #[must_use]
    pub fn mappable(&self, n: NodeId) -> &[Cut] {
        let all = self.of(n);
        &all[..all.len().saturating_sub(1)]
    }

    /// The area flow of the best cut of `n`, zero for a cut point or an unknown node.
    #[must_use]
    pub fn flow(&self, n: NodeId) -> f64 {
        self.index(n).map_or(0.0, |i| self.flow[i])
    }

    /// The uses of `n` that the area flow divides by: fanins of logic nodes and every other
    /// consumer of a literal in the module, at least 1.
    #[must_use]
    pub fn fanout(&self, n: NodeId) -> u32 {
        self.index(n).map_or(1, |i| self.fanout[i]).max(1)
    }

    /// The nodes that have cuts, ascending.
    #[must_use]
    pub fn nodes(&self) -> Vec<NodeId> {
        (0..self.ids.len())
            .filter(|&i| self.slot[i] != NO_SLOT)
            .map(|i| NodeId::new(self.ids[i]))
            .collect()
    }

    /// The number of cuts over all nodes, trivial cuts included.
    #[must_use]
    pub fn total(&self) -> usize {
        self.all.len()
    }

    /// Adds the set of the next slot to the end of the list and gives the local node `i` that
    /// slot.
    fn push_set(&mut self, i: usize, set: &[Cut]) {
        self.slot[i] = (self.start.len() - 1) as u32;
        self.all.extend_from_slice(set);
        self.start.push(self.all.len());
    }
}

/// How a cut is priced: the area of the cell that implements its function.
trait Price {
    fn area(&mut self, tt: u64, k: usize) -> f64;
}

/// Every cut costs one unit, as for a LUT mapper.
struct Unit;

impl Price for Unit {
    fn area(&mut self, _tt: u64, _k: usize) -> f64 {
        1.0
    }
}

/// The smallest area of a match of the function, cached by truth table. A function without a
/// cell costs `k - 1` two-input gates.
struct Priced<'a> {
    lib: &'a MatchLib,
    cache: BTreeMap<(u8, u64), f64>,
    gate: f64,
}

impl Price for Priced<'_> {
    fn area(&mut self, tt: u64, k: usize) -> f64 {
        let (lib, gate) = (self.lib, self.gate);
        *self.cache.entry((k as u8, tt)).or_insert_with(|| {
            lib.matches(tt, k as u8)
                .first()
                .map_or(gate * k.saturating_sub(1).max(1) as f64, |m| m.area)
        })
    }
}

/// The priority cuts of the logic of module `m`, each cut priced at one unit.
///
/// Per AND or XOR node, at most `keep` cuts of at most `k` leaves and the trivial cut. `k` is
/// clamped to 2 to 6 and `keep` to at least 1.
#[must_use]
pub fn enumerate(ir: &BitIr, m: BModuleId, k: u8, keep: u16) -> Cuts {
    run(ir, m, &ir.nodes_of(m), k, keep, &mut Unit)
}

/// As [`enumerate`], with each cut priced at the smallest cell that implements its function
/// (a function with no cell at the price of `k - 1` of the larger two-input gate).
#[must_use]
pub fn enumerate_priced(ir: &BitIr, m: BModuleId, k: u8, keep: u16, lib: &MatchLib) -> Cuts {
    enumerate_priced_nodes(ir, m, &ir.nodes_of(m), k, keep, lib)
}

/// As [`enumerate_priced`], with the nodes of `m` given (`ir.nodes_of(m)`, ascending).
#[must_use]
pub fn enumerate_priced_nodes(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    k: u8,
    keep: u16,
    lib: &MatchLib,
) -> Cuts {
    let est = lib.estimate();
    let gate = est
        .and2_um2
        .into_iter()
        .chain(est.xor2_um2)
        .fold(lib.inverter().1, f64::max);
    run(
        ir,
        m,
        nodes,
        k,
        keep,
        &mut Priced {
            lib,
            cache: BTreeMap::new(),
            gate,
        },
    )
}

/// The cells that implement the function of a cut, for both output phases: a match with
/// `out_neg` unset implements the node, one with `out_neg` set implements its complement. The
/// list is in the order of [`MatchLib::matches`]. A cut with no leaves has none.
#[must_use]
pub fn cut_matches(c: &Cut, lib: &MatchLib) -> Vec<Match> {
    lib.matches(c.tt, c.len)
}

/// [`cut_matches`] with the result kept per truth table: the canonical form of six inputs is
/// expensive, and a design has few distinct functions.
#[derive(Debug, Default)]
pub struct CutMatcher {
    cache: BTreeMap<(u8, u64), Vec<Match>>,
}

impl CutMatcher {
    /// An empty cache.
    #[must_use]
    pub fn new() -> CutMatcher {
        CutMatcher::default()
    }

    /// The matches of a cut, as [`cut_matches`] gives them.
    pub fn matches(&mut self, c: &Cut, lib: &MatchLib) -> &[Match] {
        self.cache
            .entry((c.len, c.tt))
            .or_insert_with(|| cut_matches(c, lib))
    }

    /// The number of distinct functions seen.
    #[must_use]
    pub fn len(&self) -> usize {
        self.cache.len()
    }

    /// Whether no function was seen.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }
}

fn run(
    ir: &BitIr,
    m: BModuleId,
    nodes: &[NodeId],
    k: u8,
    keep: u16,
    price: &mut dyn Price,
) -> Cuts {
    let k = usize::from(k.clamp(2, MAX_LEAVES as u8));
    let keep = usize::from(keep.max(1));
    let (ids, fanout) = fanouts(ir, m, nodes);
    let n_ids = ids.len();
    let at = |n: NodeId| ids.binary_search(&n.raw()).expect("a known node");
    let mut cuts = Cuts {
        ids: ids.clone(),
        slot: vec![NO_SLOT; n_ids],
        all: Vec::new(),
        start: vec![0],
        flow: vec![0.0; n_ids],
        fanout,
    };
    // 0 = new, 1 = on the stack, 2 = done; by local index.
    let mut state = vec![0u8; n_ids];
    // The candidates of one node, reused from node to node.
    let mut cand: Vec<Cut> = Vec::new();
    for &root in nodes {
        if is_cut_point(ir, root) {
            give_trivial(&mut cuts, at(root), root);
            state[at(root)] = 2;
        }
    }
    for &root in nodes {
        if state[at(root)] != 0 {
            continue;
        }
        let mut stack = vec![root];
        state[at(root)] = 1;
        while let Some(&n) = stack.last() {
            let mut pending = false;
            for f in ir.fanins(n) {
                let c = f.node();
                let ci = at(c);
                if state[ci] != 0 {
                    continue;
                }
                if c.raw() == 0 || ir.node_module(c) != Some(m) || is_cut_point(ir, c) {
                    // A constant or a node outside the module is a leaf.
                    give_trivial(&mut cuts, ci, c);
                    state[ci] = 2;
                    continue;
                }
                state[ci] = 1;
                stack.push(c);
                pending = true;
            }
            if pending {
                continue;
            }
            stack.pop();
            node_cuts(ir, n, at(n), k, keep, price, &mut cuts, &mut cand);
            state[at(n)] = 2;
        }
    }
    // The list grew by doubling; give back what it does not use.
    cuts.all.shrink_to_fit();
    cuts
}

fn give_trivial(cuts: &mut Cuts, i: usize, n: NodeId) {
    if cuts.slot[i] != NO_SLOT {
        return;
    }
    // Node 0 is the constant 0: its only cut has no leaf.
    let trivial = if n.raw() == 0 {
        Cut::new(&[], 0)
    } else {
        Cut::new(&[n], 0b10)
    };
    cuts.push_set(i, &[trivial]);
}

/// The known nodes of a module, ascending (its own nodes, the constant and every node that a
/// consumer reads), and the number of uses of each: fanins of logic nodes and every other
/// consumer of a literal in the module. At least one, for the area-flow division.
fn fanouts(ir: &BitIr, m: BModuleId, nodes: &[NodeId]) -> (Vec<u32>, Vec<u32>) {
    let mut used: Vec<u32> = Vec::new();
    let mut use_lit = |l: Lit| used.push(l.node().raw());
    for &x in nodes {
        if matches!(ir.node_kind(x), NodeKind::And | NodeKind::Xor) {
            ir.fanins(x).into_iter().for_each(&mut use_lit);
        }
        if let Some(s) = ir.seq_of(x) {
            let i = ir.seq_info(s);
            for l in i.clk.into_iter().chain(i.en).chain([i.data]) {
                use_lit(l);
            }
            for (l, _) in i.async_ctrl.into_iter().chain(i.sync_ctrl) {
                use_lit(l);
            }
        }
    }
    for p in ir.ports_of(m) {
        let info = ir.port_info(p);
        if info.dir == BitPortDir::Out {
            use_lit(Lit::from_raw(info.driver));
        }
    }
    for c in ir.cells_of(m) {
        ir.cell_inputs(c).into_iter().for_each(&mut use_lit);
    }
    for i in ir.insts_of(m) {
        ir.inst_inputs(i).into_iter().for_each(&mut use_lit);
    }
    for t in ir.tris_of(m) {
        use_lit(ir.tri_en(t));
        use_lit(ir.tri_data(t));
    }
    let mut ids: Vec<u32> = nodes.iter().map(|n| n.raw()).collect();
    ids.push(0);
    ids.extend_from_slice(&used);
    ids.sort_unstable();
    ids.dedup();
    let mut fo = vec![0u32; ids.len()];
    for u in used {
        if let Ok(i) = ids.binary_search(&u) {
            fo[i] += 1;
        }
    }
    for c in &mut fo {
        *c = (*c).max(1);
    }
    (ids, fo)
}

/// The ranking: area flow, then leaf count, then leaf IDs.
fn rank(a: &Cut, b: &Cut) -> std::cmp::Ordering {
    a.flow
        .total_cmp(&b.flow)
        .then(a.len.cmp(&b.len))
        .then_with(|| {
            a.leaves()
                .iter()
                .map(|l| l.raw())
                .cmp(b.leaves().iter().map(|l| l.raw()))
        })
}

#[allow(
    clippy::too_many_arguments,
    reason = "the node, its local index, the two limits, the price, the cuts and the scratch list"
)]
fn node_cuts(
    ir: &BitIr,
    n: NodeId,
    ni: usize,
    k: usize,
    keep: usize,
    price: &mut dyn Price,
    cuts: &mut Cuts,
    cand: &mut Vec<Cut>,
) {
    let [fa, fb] = ir.fanins(n);
    let is_and = ir.node_kind(n) == NodeKind::And;
    // The cuts of a fanin, or its trivial cut when it has none.
    let (ta, tb) = (
        [Cut::new(&[fa.node()], 0b10)],
        [Cut::new(&[fb.node()], 0b10)],
    );
    let sa = match cuts.of(fa.node()) {
        [] => &ta[..],
        s => s,
    };
    let sb = match cuts.of(fb.node()) {
        [] => &tb[..],
        s => s,
    };
    cand.clear();
    for ca in sa {
        for cb in sb {
            if let Some(c) = merge(ca, fa, cb, fb, is_and, k) {
                cand.push(c);
            }
        }
    }
    // One cut per leaf set: the function over a leaf set is fixed.
    cand.sort_by(|a, b| {
        a.leaves()
            .iter()
            .map(|l| l.raw())
            .cmp(b.leaves().iter().map(|l| l.raw()))
    });
    cand.dedup_by(|a, b| a.leaves() == b.leaves());
    // Drop a cut whose leaves contain the leaves of another cut.
    let alive: Vec<bool> = (0..cand.len())
        .map(|i| {
            !(0..cand.len()).any(|j| {
                cand[j].len < cand[i].len
                    && cand[j]
                        .leaves()
                        .iter()
                        .all(|l| cand[i].leaves().contains(l))
            })
        })
        .collect();
    let mut i = 0;
    cand.retain(|_| {
        i += 1;
        alive[i - 1]
    });
    for c in cand.iter_mut() {
        let spread: f64 = c
            .leaves()
            .iter()
            .map(|l| cuts.flow(*l) / f64::from(cuts.fanout(*l)))
            .sum();
        c.flow = price.area(c.tt, usize::from(c.len)) + spread;
    }
    cand.sort_by(rank);
    // The cut of the fanins (or a cut inside it) is always kept, so that every node can be
    // covered from its fanins whatever the ranking says. It replaces the worst kept cut.
    let inside = |c: &Cut| {
        c.leaves()
            .iter()
            .all(|l| *l == fa.node() || *l == fb.node())
    };
    if cand.iter().take(keep).all(|c| !inside(c))
        && let Some(p) = cand.iter().skip(keep).position(inside)
    {
        let c = cand.swap_remove(keep + p);
        cand.truncate(keep);
        cand[keep - 1] = c;
        cand.sort_by(rank);
    }
    cand.truncate(keep);
    cuts.flow[ni] = cand.first().map_or(0.0, |c| c.flow);
    cand.push(Cut::new(&[n], 0b10));
    cuts.push_set(ni, cand);
}

/// The cut of `AND` or `XOR` of two fanin edges from a cut of each, or `None` when the union
/// of the leaves is above `k`.
fn merge(a: &Cut, fa: Lit, b: &Cut, fb: Lit, is_and: bool, k: usize) -> Option<Cut> {
    let mut leaves = [NodeId::new(0); MAX_LEAVES];
    let mut len = 0usize;
    let (mut i, mut j) = (0, 0);
    let (la, lb) = (a.leaves(), b.leaves());
    while i < la.len() || j < lb.len() {
        let next = match (la.get(i), lb.get(j)) {
            (Some(x), Some(y)) if x.raw() == y.raw() => {
                i += 1;
                j += 1;
                *x
            }
            (Some(x), Some(y)) if x.raw() < y.raw() => {
                i += 1;
                *x
            }
            (Some(_) | None, Some(y)) => {
                j += 1;
                *y
            }
            (Some(x), None) => {
                i += 1;
                *x
            }
            (None, None) => break,
        };
        if len == k {
            return None;
        }
        leaves[len] = next;
        len += 1;
    }
    let ta = stretch(a, &leaves[..len]) ^ if fa.is_compl() { u64::MAX } else { 0 };
    let tb = stretch(b, &leaves[..len]) ^ if fb.is_compl() { u64::MAX } else { 0 };
    let t = if is_and { ta & tb } else { ta ^ tb };
    Some(Cut {
        leaves,
        len: len as u8,
        tt: t & row_mask(len),
        flow: 0.0,
    })
}

/// The truth table of `c` as a function of the larger leaf set `all`, which contains the
/// leaves of `c`.
fn stretch(c: &Cut, all: &[NodeId]) -> u64 {
    let mut pos = [0usize; MAX_LEAVES];
    for (i, l) in c.leaves().iter().enumerate() {
        pos[i] = all.iter().position(|x| x == l).unwrap_or(0);
    }
    let mut t = 0u64;
    for r in 0..(1usize << all.len()) {
        let mut row = 0usize;
        for (i, p) in pos.iter().enumerate().take(c.leaves().len()) {
            row |= ((r >> p) & 1) << i;
        }
        t |= ((c.tt >> row) & 1) << r;
    }
    t
}
