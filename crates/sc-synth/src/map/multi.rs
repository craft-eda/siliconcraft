//! Pair records and groups for multi-output matching.
//!
//! After the cuts of a module are enumerated ([`enumerate_slot_nodes`](super::cuts::enumerate_slot_nodes)
//! keeps the small cuts that the ranking would drop), every kept cut of 2 or 3 leaves of a logic
//! node becomes a [`PairRecord`] in one sorted vector. Records over one leaf set are found by
//! binary search. For every leaf set with two or more nodes, the library's multi-output cells
//! ([`MatchLib::multi_matches`]) say which nodes can be outputs of one cell on those leaves
//! (a [`Group`]), and [`select`] picks groups so that a node is a root of at most one of them.
//! The cover takes the chosen groups (`cover_groups`).
//!
//! Memory: one record of 20 bytes per kept cut of at most [`MULTI_K`] leaves of the module, and
//! a group of about 110 bytes per candidate pair (with its key); both are sized by the module's own cuts, and
//! the module's task drops them after counting. Finding the groups costs the square of the nodes over one leaf set, per leaf set. Nothing here is serial work beyond the module:
//! the mapper runs one task per module.

use std::collections::{BTreeMap, BTreeSet};

use sc_bit::{BitIr, NodeId, NodeKind};
use sc_core::id::LibCellId;

use super::cuts::{Cuts, MULTI_K};
use crate::matchlib::MatchLib;

/// A kept cut of a logic node with at most [`MULTI_K`] leaves.
///
/// The leaves are ascending; a cut of two leaves has the constant node 0 in front (a cut never
/// has the constant as a leaf), so the leaf set alone says the size.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct PairRecord {
    /// The leaf IDs, ascending, padded with 0 in front.
    pub leaves: [u32; 3],
    /// The node whose cut it is.
    pub node: u32,
    /// The truth table of the node over the leaves, `2^size` bits.
    pub tt: u8,
    /// The number of leaves, 2 or 3.
    pub size: u8,
}

/// The records of a module, sorted by leaves, then node.
#[derive(Clone, Debug, Default)]
pub struct PairRecords {
    recs: Vec<PairRecord>,
}

impl PairRecords {
    /// The records of the kept cuts of the logic nodes of `ir` known to `cuts`.
    #[must_use]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a cut of at most three leaves has a table of at most eight bits"
    )]
    pub fn build(ir: &BitIr, cuts: &Cuts) -> PairRecords {
        let mut recs = Vec::new();
        for n in cuts.nodes() {
            if !matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                continue;
            }
            for c in cuts.mappable(n) {
                if !(2..=MULTI_K).contains(&c.size()) {
                    continue;
                }
                let mut leaves = [0u32; 3];
                let pad = 3 - usize::from(c.size());
                for (i, l) in c.leaves().iter().enumerate() {
                    leaves[pad + i] = l.raw();
                }
                recs.push(PairRecord {
                    leaves,
                    node: n.raw(),
                    tt: c.tt() as u8,
                    size: c.size(),
                });
            }
        }
        recs.sort_unstable();
        PairRecords { recs }
    }

    /// The number of records.
    #[must_use]
    pub fn len(&self) -> usize {
        self.recs.len()
    }

    /// Whether there are no records.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.recs.is_empty()
    }

    /// All records, sorted.
    #[must_use]
    pub fn all(&self) -> &[PairRecord] {
        &self.recs
    }

    /// The records over the leaf set `leaves` (ascending, padded as [`PairRecord::leaves`]),
    /// sorted by node: two binary searches.
    #[must_use]
    pub fn over(&self, leaves: [u32; 3]) -> &[PairRecord] {
        let lo = self.recs.partition_point(|r| r.leaves < leaves);
        let hi = self.recs.partition_point(|r| r.leaves <= leaves);
        &self.recs[lo..hi]
    }
}

/// A root of a group: the node, the output pin of the cell and whether the node is the
/// complement of the output.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Root {
    /// The node.
    pub node: u32,
    /// The output pin in `Master::pins`.
    pub pin: u16,
    /// The node equals the output negated.
    pub compl: bool,
}

/// Two nodes with cuts over one leaf set that one library cell computes together.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// The cell.
    pub cell: LibCellId,
    /// The area of the cell.
    pub area: f64,
    /// The leaves, as [`PairRecord::leaves`].
    pub leaves: [u32; 3],
    /// The number of leaves.
    pub size: u8,
    /// The two roots, ascending by node.
    pub roots: [Root; 2],
    /// The negated cell inputs that read a leaf that is no gate (an input, a register output,
    /// a cell output): such a leaf has no complement for free, where the complement of a gate
    /// output is often the output of the inverting cell. Set by [`find`]; 0 from [`groups`].
    pub negated_sources: u8,
    /// The leaf that feeds each cell input.
    pub perm: [u8; 6],
    /// Bit `i` negates the leaf at input `i`.
    pub in_neg: u8,
}

/// Every group of the records, sorted by leaves, roots, then cell; one per (roots with phases,
/// leaves, cell). Cut points are never roots: only records of logic nodes exist. A cycle is
/// ruled out: every leaf is in the fanin of both roots, so neither root is in the fanin of the
/// other's leaves.
#[must_use]
pub fn groups(recs: &PairRecords, lib: &MatchLib) -> Vec<Group> {
    let mut cache: BTreeMap<(u8, u8), Vec<crate::matchlib::MultiMatch>> = BTreeMap::new();
    let mut out: BTreeMap<([Root; 2], [u32; 3], LibCellId), Group> = BTreeMap::new();
    let all = recs.all();
    let mut i = 0;
    while i < all.len() {
        let run = recs.over(all[i].leaves);
        i += run.len();
        if run.len() < 2 {
            continue;
        }
        let size = run[0].size;
        for a in run {
            let ms = cache
                .entry((size, a.tt))
                .or_insert_with(|| lib.multi_matches(u64::from(a.tt), size));
            for mm in ms.iter() {
                for b in run.iter().filter(|b| b.node != a.node) {
                    for j in 0..mm.outputs.len() {
                        if j == mm.queried {
                            continue;
                        }
                        let Some(compl) = mm.phase(j, u64::from(b.tt)) else {
                            continue;
                        };
                        let mut roots = [
                            Root {
                                node: a.node,
                                pin: mm.outputs[mm.queried].pin,
                                compl: mm.out_neg,
                            },
                            Root {
                                node: b.node,
                                pin: mm.outputs[j].pin,
                                compl,
                            },
                        ];
                        roots.sort_unstable();
                        out.entry((roots, a.leaves, mm.cell))
                            .or_insert_with(|| Group {
                                cell: mm.cell,
                                area: mm.area,
                                leaves: a.leaves,
                                size,
                                roots,
                                perm: mm.perm,
                                in_neg: mm.in_neg,
                                negated_sources: 0,
                            });
                    }
                }
            }
        }
    }
    out.into_values().collect()
}

/// The groups to use, so that each node is a root of at most one: three-leaf groups first, then
/// by cell area, leaves, roots and cell (the order of [`groups`] breaks the remaining ties). A
/// greedy choice in that order; it is deterministic and does not depend on the thread count.
///
/// A pair of nodes over a leaf set has several wirings (cells, input and output negations; a
/// full adder is its own dual, so one pair has a wiring with every input and both outputs
/// negated). The pair takes the wiring with the fewest negated source leaves
/// ([`Group::negated_sources`]), then the smallest area, then the order of [`groups`]. That
/// choice is made before the pairs compete, so a pair does not lose its roots to another pair
/// by the cost of its wiring.
///
/// Departures from the paper: (1) it keeps every wiring of a cut and decides in the covering,
/// here one wiring is chosen before the cover; (2) it removes the incompatible multi-output cuts
/// (roots that overlap without being equal), here a greedy order decides which pair keeps a
/// node; (3) the partially dangling cuts are found by fanout (see `without_inner_pairs`).
#[must_use]
pub fn select(groups: &[Group]) -> Vec<Group> {
    let mut best: BTreeMap<([u32; 2], [u32; 3]), &Group> = BTreeMap::new();
    for g in groups {
        let key = ([g.roots[0].node, g.roots[1].node], g.leaves);
        match best.get(&key) {
            Some(b)
                if (b.negated_sources, b.area.to_bits())
                    <= (g.negated_sources, g.area.to_bits()) => {}
            _ => {
                best.insert(key, g);
            }
        }
    }
    let mut order: Vec<&Group> = best.into_values().collect();
    order.sort_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then(a.area.total_cmp(&b.area))
            .then_with(|| a.leaves.cmp(&b.leaves))
            .then_with(|| a.roots.cmp(&b.roots))
            .then_with(|| a.cell.cmp(&b.cell))
    });
    let mut used = BTreeSet::new();
    let mut chosen = Vec::new();
    for g in order {
        if g.roots.iter().any(|r| used.contains(&r.node)) {
            continue;
        }
        used.extend(g.roots.iter().map(|r| r.node));
        chosen.push(g.clone());
    }
    chosen
}

/// What the pair search of a module found.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PairStats {
    /// The records.
    pub records: u64,
    /// The groups before the overlap rule.
    pub groups: u64,
    /// The groups chosen, three leaves.
    pub chosen3: u64,
    /// The groups chosen, two leaves.
    pub chosen2: u64,
    /// The cells with several outputs in the cover (one per cell, whatever outputs it connects).
    pub taken: u64,
    /// Of those, the cells with two connected outputs.
    pub taken_pairs: u64,
    /// The groups that cost exactly as much as their alternative in the last exact pass (the
    /// alternative is kept).
    pub ties: u64,
}

impl PairStats {
    /// The sum of two counts.
    pub fn add(&mut self, o: &PairStats) {
        self.records += o.records;
        self.groups += o.groups;
        self.chosen3 += o.chosen3;
        self.chosen2 += o.chosen2;
        self.taken += o.taken;
        self.taken_pairs += o.taken_pairs;
        self.ties += o.ties;
    }
}

/// How many fanin edges from the cone of `root` over `leaves` (the nodes reached from `root`
/// without passing a leaf, `root` included) read `other`; 0 when `other` is not in the cone.
/// The cone of a cut of at most three leaves is small, and a node is visited once.
fn edges_into(ir: &BitIr, root: u32, other: u32, leaves: &[u32]) -> u32 {
    let mut seen = BTreeSet::new();
    let mut stack = vec![root];
    let mut edges = 0;
    while let Some(n) = stack.pop() {
        if leaves.contains(&n) || !seen.insert(n) {
            continue;
        }
        if matches!(ir.node_kind(NodeId::new(n)), NodeKind::And | NodeKind::Xor) {
            for l in ir.fanins(NodeId::new(n)) {
                let f = l.node().raw();
                if f == other {
                    edges += 1;
                }
                stack.push(f);
            }
        }
    }
    edges
}

/// The groups of `all` without a root that only the other root reads over the leaves.
///
/// A node inside the cone of its partner pairs with it over the same leaves, but when nothing
/// else reads it, it is no output that the cover asks for: the partner reads it already. That
/// is the AND of `a` and `!b` inside an XOR of `a` and `b` built of three ANDs (the shape
/// `synth.logic_opt` returns). Keeping such a pair for [`select`] would take the root from the
/// pair that has a real second output. A node inside the cone that something else reads too (the
/// AND of `a` and `b` that a half adder shares between its sum and its carry) stays.
///
/// Departure from Tempia Calvino and De Micheli (ICCAD 2023), which removes a root that lies in
/// the maximum fanout-free cone of the other roots (a partially dangling cut): this compares the
/// fanout of the node with the edges that read it from the cone, so no cone of fanout-free nodes
/// is built.
fn without_inner_pairs(ir: &BitIr, cuts: &Cuts, all: Vec<Group>) -> Vec<Group> {
    let inner = |g: &Group, root: u32, other: u32| {
        let leaves = &g.leaves[3 - usize::from(g.size)..];
        let edges = edges_into(ir, root, other, leaves);
        edges > 0 && cuts.uses(NodeId::new(other)) <= edges
    };
    // A pair has a wiring for each cell, so the cone search runs once for each pair.
    let mut memo: BTreeMap<([u32; 2], [u32; 3]), bool> = BTreeMap::new();
    all.into_iter()
        .filter(|g| {
            let [a, b] = [g.roots[0].node, g.roots[1].node];
            let dangling = *memo
                .entry(([a, b], g.leaves))
                .or_insert_with(|| inner(g, a, b) || inner(g, b, a));
            !dangling
        })
        .collect()
}

/// Sets [`Group::negated_sources`] of every group.
fn mark_negated_sources(ir: &BitIr, all: &mut [Group]) {
    for g in all {
        let pad = 3 - usize::from(g.size);
        let mut n = 0u8;
        for i in 0..usize::from(g.size) {
            let leaf = g.leaves[pad + usize::from(g.perm[i])];
            let gate = matches!(
                ir.node_kind(NodeId::new(leaf)),
                NodeKind::And | NodeKind::Xor
            );
            n += u8::from(g.in_neg >> i & 1 == 1 && !gate);
        }
        g.negated_sources = n;
    }
}

/// The records, groups and chosen groups of the cuts of one module, and their counts.
#[must_use]
pub fn find(ir: &BitIr, cuts: &Cuts, lib: &MatchLib) -> (Vec<Group>, PairStats) {
    let recs = PairRecords::build(ir, cuts);
    let mut all = without_inner_pairs(ir, cuts, groups(&recs, lib));
    mark_negated_sources(ir, &mut all);
    let chosen = select(&all);
    let stats = PairStats {
        records: recs.len() as u64,
        groups: all.len() as u64,
        chosen3: chosen.iter().filter(|g| g.size == 3).count() as u64,
        chosen2: chosen.iter().filter(|g| g.size == 2).count() as u64,
        taken: 0,
        taken_pairs: 0,
        ties: 0,
    };
    (chosen, stats)
}
