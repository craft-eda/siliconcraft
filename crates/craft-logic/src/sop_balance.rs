//! Delay optimisation by SOP balancing.
//!
//! The balancing of [`mod@crate::balance`] orders the leaves of one AND supergate and stops at
//! every complemented edge, so a chain that alternates AND and OR (a chain of selects) keeps its
//! depth. This pass looks through such edges: each node has a few cuts of at most
//! [`SOP_LEAVES`] leaves, the function of a cut is written as an irredundant sum of products,
//! each product is an AND tree and the sum an OR tree, both built with the two earliest inputs
//! first. The delay of that form is known from the arrivals of the leaves before a gate is made,
//! so a node takes the cut that makes it earliest, and a node with slack keeps the two fanins
//! it has.
//!
//! Source: A. Mishchenko, R. Brayton, S. Jang and V. Kravets, "Delay optimization using SOP
//! balancing", ICCAD 2011 (`mishchenko11` in `docs/references.toml`): the cuts with their
//! functions, the cover of the function and of its complement, the two balanced trees and their
//! delay from the leaf arrivals, the choice of the cut of least arrival, and the recovery of
//! area under the required times.
//!
//! What is reused: the cuts and their tables are those of [`crate::cut::CutStore`] (the merge of
//! `Cut_NodeComputeCuts`), the cover is [`crate::isop::isop_between`], the AND tree is the
//! `build_and` of the balancing (`Abc_NodeBalance_rec` with the level rule, which pairs the two
//! leaves of least level and shares a gate that exists), and the rebuild in the one body is
//! [`Edit::begin_rebuild`] as the balancing runs it.
//!
//! The pass, in three steps over the nodes the outputs and the roles reach:
//! 1. Forward, fanins first: the cuts of a node from the cuts its fanins keep, and for each cut
//!    the delay and the gate count of both covers at the arrivals of its leaves. The arrival of
//!    a node is the least delay. A node keeps for its readers the [`SopBalanceParams::cuts`]
//!    cuts of least delay (then fewest gates, then the order of the enumeration).
//! 2. Backward, readers first: an output must be at its best arrival, or at the later level the
//!    caller gives for it. When an output cannot meet the level given for it, every output with
//!    a given level may be late by as much as the latest of them is: the depth of the network
//!    is what the source holds the outputs to, and here it is the lateness. A node takes the candidate of fewest gates that meets its required
//!    level (the cut of its two fanins before any other candidate of the same count), and gives
//!    each leaf a required level: the arrival of the leaf plus the slack of the candidate, or a
//!    common later level when the form still meets the required level of the node with every
//!    leaf that late.
//! 3. The gates are made from the outputs, above the old ones, each form from the levels its
//!    leaves have in the network that is made. The greedy tree is the tree of least depth for
//!    its leaves and its depth does not fall when a leaf is later, so a node is never above its
//!    required level and no output is later than in the network that is read.
//!
//! Boundaries, as the balancing has them: a cut does not cross a region tag (a fanin of another
//! tag is a leaf, [`crate::network::Network::cut_tag`]), a node that a role holds and a frozen
//! node are leaves, the gates made take the tag and the origin of their root, and the role of a
//! pinned node moves to its image. An XOR row is a leaf of every cut and is copied over the
//! images of its operands: the function of a cut is over AND gates only.
//!
//! Departures, each stated:
//! - Unit delay: a level is one AND gate, an arrival is the level of an input
//!   ([`crate::algo::AigOps::set_level`]), as in the balancing. The source can also read the delays of a
//!   library of AND gates.
//! - The cuts kept are ranked by the delay of their form, not by the order of the source's
//!   mapper.
//! - Area is counted in the gates of a form alone, without the gates its leaves need and without
//!   the sharing of the hashed network; the source recovers area with the area flow and the
//!   exact local area of its mapper. The rule for the required level of a leaf is ours.
//! - One pass. The source repeats the command; a caller that wants more runs it again.
//!
//! Cost: one walk forward and one back over the network. A node makes at most
//! `(cuts + 1)^2` cuts and two covers of at most six variables for each (a cover is kept by its
//! table, so a table is covered once). The arrays are of the size of the network and each node
//! keeps at most `cuts + 1` cuts and the candidates no other candidate beats. The pass is serial:
//! every node reads the arrivals and cuts of the nodes below it. It runs on the scratch Bit IR
//! of one region, and the regions run in parallel.

use std::collections::BTreeMap;

use crate::algo::{Edit, is_pinned};
use crate::balance::{BalanceParams, InPlace, NO_IMAGE, Rebuild, Run};
use crate::cut::{Cut, CutOrder, CutParams, CutStore, MAX_LEAVES};
use crate::isop::{Cube, isop_between, neg_bit, pos_bit};
use crate::net::Kind;
use crate::network::LocalLit;
use crate::storage::Storage;
use crate::tt::Tt;

/// The most leaves of a cut of the pass (the size of the source's experiments, and the most a
/// one-word table holds).
pub const SOP_LEAVES: u8 = 6;

/// The cuts a node keeps for its readers, without the cut of itself.
pub const SOP_CUTS: usize = 8;

/// A level that is never required: the node is not used.
const UNUSED: u32 = u32::MAX;

/// The latest level a caller can require; later ones are read as this one.
const MAX_REQUIRED: u32 = 1 << 30;

/// The parameters of [`sop_balance_in`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SopBalanceParams {
    /// The most leaves of a cut, 2 to [`SOP_LEAVES`].
    pub leaves: u8,
    /// The cuts a node keeps for its readers, at least 1.
    pub cuts: usize,
    /// The required level of each output, by output number: an output with `Some(level)` may
    /// be as late as that level when it is later than the best arrival of the output; `None`,
    /// or no entry, holds the output to its best arrival. When the best arrival of an output is
    /// above its level, every level is read as that much later (by the most over the outputs).
    pub required: Vec<Option<u32>>,
}

impl Default for SopBalanceParams {
    fn default() -> SopBalanceParams {
        SopBalanceParams {
            leaves: SOP_LEAVES,
            cuts: SOP_CUTS,
            required: Vec::new(),
        }
    }
}

/// What [`sop_balance_in`] did.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SopBalanceStats {
    /// The nodes built as the sum of products of a cut.
    pub sop: u32,
    /// The AND nodes built over the images of their two fanins.
    pub structural: u32,
}

/// The depth of the tree over leaves at `levels` that pairs the two earliest first, and leaves
/// the result in place of them; 0 for no leaf.
fn tree_level(levels: &mut Vec<u32>) -> u32 {
    levels.sort_unstable_by(|a, b| b.cmp(a));
    while levels.len() > 1 {
        let (Some(a), Some(b)) = (levels.pop(), levels.pop()) else {
            break;
        };
        let made = a.max(b).saturating_add(1);
        let at = levels.partition_point(|x| *x > made);
        levels.insert(at, made);
    }
    levels.first().copied().unwrap_or(0)
}

/// The level and the gate count of the cover `cubes` built as balanced trees over leaves at
/// `at`: each cube an AND tree, the cubes an OR tree.
fn cover_level(cubes: &[Cube], at: &[u32]) -> (u32, u32) {
    let mut gates = 0u32;
    let mut sums: Vec<u32> = Vec::with_capacity(cubes.len());
    let mut lits: Vec<u32> = Vec::with_capacity(MAX_LEAVES);
    for &c in cubes {
        lits.clear();
        for (v, &level) in at.iter().enumerate() {
            let v = u8::try_from(v).unwrap_or(0);
            if c & (neg_bit(v) | pos_bit(v)) != 0 {
                lits.push(level);
            }
        }
        gates += u32::try_from(lits.len().saturating_sub(1)).unwrap_or(0);
        sums.push(tree_level(&mut lits));
    }
    gates += u32::try_from(sums.len().saturating_sub(1)).unwrap_or(0);
    (tree_level(&mut sums), gates)
}

/// The variables the cover reads, one bit each.
fn support(cubes: &[Cube]) -> u8 {
    let mut s = 0u8;
    for &c in cubes {
        for v in 0..SOP_LEAVES {
            if c & (neg_bit(v) | pos_bit(v)) != 0 {
                s |= 1 << v;
            }
        }
    }
    s
}

/// The covers of a table: of the function and of its complement.
type Covers = [Vec<Cube>; 2];

/// One way to build a node.
#[derive(Clone, Debug)]
struct Cand {
    /// The level of the node at the best arrivals of the leaves.
    level: u32,
    /// The gates of the form.
    gates: u32,
    /// The leaves, by node number.
    leaves: [u32; MAX_LEAVES],
    len: u8,
    /// The table of the node over the leaves.
    tt: u64,
    /// Whether the form is the cover of the complement.
    compl: bool,
    /// The cut of the two fanins: the node as it is.
    structural: bool,
}

/// How a node of the network that is read is made again.
#[derive(Clone, Debug)]
enum Node {
    /// No gate: an input, the constant or a node that is gone.
    Leaf,
    /// An XOR row or a frozen gate: made again over the images of its operands.
    Copy(Kind, [LocalLit; 2]),
    /// An AND gate with its candidates, by rising level and falling gate count.
    And([LocalLit; 2], Vec<Cand>),
}

struct Plan {
    /// The nodes the roots reach, fanins first.
    order: Vec<u32>,
    node: Vec<Node>,
    /// The best arrival of each node.
    arrival: Vec<u32>,
    /// The required level of each node, [`UNUSED`] for a node nothing asks for.
    required: Vec<u32>,
    /// The candidate each used AND node takes.
    choice: Vec<u8>,
    /// The covers by `(leaves, table)`; only looked up, never walked.
    covers: BTreeMap<(u8, u64), Covers>,
    /// Whether no switch of the tests is on that lets a node end above its required level.
    rules_hold: bool,
}

/// The switches of the tests, read once.
#[derive(Copy, Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each rule is its own independent switch of the tests"
)]
struct Rules {
    arrivals: bool,
    complement: bool,
    structural: bool,
    required: bool,
    pins: bool,
    lateness: bool,
    frozen: bool,
}

impl Rules {
    fn of<S: Storage>(s: &S) -> Rules {
        let f = &s.aux().faults;
        Rules {
            arrivals: !f.sop_arrivals_ignored,
            complement: !f.sop_function_only,
            structural: !f.sop_no_structural,
            required: !f.sop_no_required,
            pins: !f.sop_pins_not_boundary,
            lateness: !f.sop_lateness_not_shared,
            frozen: !f.sop_frozen_not_boundary,
        }
    }
}

fn covers_of(n: u8, tt: u64) -> Option<Covers> {
    let f = Tt::from_u64(n, tt);
    let g = !f.clone();
    Some([isop_between(&f, &f)?.cubes, isop_between(&g, &g)?.cubes])
}

impl Plan {
    /// The nodes below `roots`, fanins first, on a stack of the size of the cone.
    fn order<S: Storage>(s: &S, first: u32, roots: &[u32]) -> Vec<u32> {
        let mut seen = vec![false; first as usize];
        let mut order = Vec::new();
        let mut stack: Vec<(u32, bool)> = roots.iter().rev().map(|&r| (r, false)).collect();
        while let Some((n, expanded)) = stack.pop() {
            if expanded {
                order.push(n);
                continue;
            }
            if std::mem::replace(&mut seen[n as usize], true) {
                continue;
            }
            stack.push((n, true));
            if let Some(g) = s.gate_of(n) {
                stack.push((g.fanins[1].node(), false));
                stack.push((g.fanins[0].node(), false));
            }
        }
        order
    }

    /// Step 1: the cuts, the candidates and the best arrival of every node of the order.
    fn forward<S: Storage>(
        s: &S,
        first: u32,
        roots: &[u32],
        params: &SopBalanceParams,
        rules: Rules,
    ) -> Plan {
        let n = first as usize;
        let leaves = params.leaves.clamp(2, SOP_LEAVES);
        let keep = params.cuts.max(1);
        let mut store = CutStore::new(CutParams {
            k: leaves,
            // every pair of kept cuts merges, so the limit of the store never cuts a node short
            limit: (keep + 1) * (keep + 1) + 2,
            order: CutOrder::Abc,
        });
        let mut plan = Plan {
            order: Plan::order(s, first, roots),
            node: vec![Node::Leaf; n],
            arrival: vec![0; n],
            required: vec![UNUSED; n],
            choice: vec![0; n],
            covers: BTreeMap::new(),
            rules_hold: rules.arrivals,
        };
        for at in 0..plan.order.len() {
            let v = plan.order[at];
            let Some(g) = s.gate_of(v) else {
                plan.arrival[v as usize] = s.level(v);
                if v != 0 {
                    store.set_input(v);
                }
                continue;
            };
            let after = g
                .fanins
                .iter()
                .map(|f| plan.arrival[f.node() as usize])
                .max()
                .unwrap_or(0)
                .saturating_add(1);
            let set = if g.kind == Kind::Xor || (rules.frozen && s.frozen(v)) {
                None
            } else {
                store.compute_set(s, v)
            };
            let Some((set, hits)) = set else {
                plan.arrival[v as usize] = after;
                plan.node[v as usize] = Node::Copy(g.kind, g.fanins);
                store.set_input(v);
                continue;
            };
            let (cands, kept) = plan.candidates(v, g.fanins, &set, keep, rules);
            plan.arrival[v as usize] = cands.first().map_or(after, |c| c.level);
            plan.node[v as usize] = Node::And(g.fanins, cands);
            if rules.pins && is_pinned(s, v) {
                store.set_input(v);
            } else {
                store.store(v, kept, hits);
            }
        }
        plan
    }

    /// The candidates of the AND node `v` from its cuts `set` (the cut of itself first), and
    /// the cuts it keeps for its readers, in the order of the set.
    fn candidates(
        &mut self,
        v: u32,
        fanins: [LocalLit; 2],
        set: &[Cut],
        keep: usize,
        rules: Rules,
    ) -> (Vec<Cand>, Vec<Cut>) {
        let mut pair = [fanins[0].node(), fanins[1].node()];
        pair.sort_unstable();
        let mut all: Vec<Cand> = Vec::new();
        // the least level and gate count of each cut, for the cuts that are kept
        let mut rank: Vec<(u32, u32, usize)> = Vec::new();
        for (i, cut) in set.iter().enumerate() {
            if cut.is_trivial(v) {
                continue;
            }
            let structural = cut.leaves() == pair.as_slice();
            let len = u8::try_from(cut.num_leaves()).unwrap_or(0);
            let at: Vec<u32> = cut
                .leaves()
                .iter()
                .map(|&l| {
                    if rules.arrivals {
                        self.arrival[l as usize]
                    } else {
                        0
                    }
                })
                .collect();
            let key = (len, cut.truth());
            if let std::collections::btree_map::Entry::Vacant(e) = self.covers.entry(key) {
                let Some(c) = covers_of(len, cut.truth()) else {
                    continue;
                };
                e.insert(c);
            }
            let Some(covers) = self.covers.get(&key) else {
                continue;
            };
            let mut best = (u32::MAX, u32::MAX);
            for (compl, cubes) in [false, true].into_iter().zip(covers) {
                if compl && !rules.complement {
                    continue;
                }
                let (level, gates) = cover_level(cubes, &at);
                best = best.min((level, gates));
                // the readers still get the cut of the two fanins when the fault of the tests
                // takes it from the candidates of the node
                if structural && !rules.structural {
                    continue;
                }
                let mut leaves = [0; MAX_LEAVES];
                leaves[..cut.num_leaves()].copy_from_slice(cut.leaves());
                all.push(Cand {
                    level,
                    gates,
                    leaves,
                    len,
                    tt: cut.truth(),
                    compl,
                    structural,
                });
            }
            rank.push((best.0, best.1, i));
        }
        rank.sort_unstable();
        rank.truncate(keep);
        let mut kept: Vec<usize> = rank.iter().map(|r| r.2).collect();
        kept.sort_unstable();
        let mut cuts: Vec<Cut> = set.iter().take(1).copied().collect();
        cuts.extend(kept.into_iter().map(|i| set[i]));
        // By level, then gates, then the structural cut, then the order of the cuts (the sort
        // is stable); a candidate stays only when it has fewer gates than every earlier one.
        all.sort_by_key(|c| (c.level, c.gates, !c.structural));
        let mut front: Vec<Cand> = Vec::new();
        for c in all {
            if front.last().is_none_or(|l| c.gates < l.gates) {
                front.push(c);
            }
        }
        (front, cuts)
    }

    /// The level of the form of `c` with its leaves at `at`.
    fn level_of(&self, c: &Cand, at: &[u32]) -> u32 {
        self.covers
            .get(&(c.len, c.tt))
            .map_or(u32::MAX, |k| cover_level(&k[usize::from(c.compl)], at).0)
    }

    /// The leaves the form of `c` reads, one bit each.
    fn support_of(&self, c: &Cand) -> u8 {
        self.covers
            .get(&(c.len, c.tt))
            .map_or(0, |k| support(&k[usize::from(c.compl)]))
    }

    fn require(&mut self, node: u32, level: u32) {
        let r = &mut self.required[node as usize];
        *r = (*r).min(level);
    }

    /// Step 2: the candidate of every node that is used, and the required levels of its leaves.
    fn backward(&mut self, rules: Rules) {
        for at in (0..self.order.len()).rev() {
            let v = self.order[at];
            let need = self.required[v as usize];
            if need == UNUSED {
                continue;
            }
            match &self.node[v as usize] {
                Node::Leaf => {}
                Node::Copy(_, f) => {
                    let f = *f;
                    for l in f {
                        self.require(l.node(), need.saturating_sub(1));
                    }
                }
                Node::And(_, cands) => {
                    // the candidates are by rising level and falling gate count: the last one
                    // that meets the required level has the fewest gates
                    let pick = if rules.required {
                        cands.iter().rposition(|c| c.level <= need).unwrap_or(0)
                    } else {
                        0
                    };
                    let Some(c) = cands.get(pick).cloned() else {
                        continue;
                    };
                    self.choice[v as usize] = u8::try_from(pick).unwrap_or(0);
                    for (leaf, level) in self.leaf_levels(&c, need) {
                        self.require(leaf, level);
                    }
                }
            }
        }
    }

    /// The required level of each leaf the form of `c` reads, for a node required at `need`:
    /// its best arrival plus the slack of the form, or the latest common level at which the
    /// form still meets `need` when that is later.
    fn leaf_levels(&self, c: &Cand, need: u32) -> Vec<(u32, u32)> {
        let len = usize::from(c.len);
        let slack = need.saturating_sub(c.level);
        let base: Vec<u32> = c.leaves[..len]
            .iter()
            .map(|&l| self.arrival[l as usize].saturating_add(slack))
            .collect();
        let raised = |floor: u32| -> Vec<u32> { base.iter().map(|b| (*b).max(floor)).collect() };
        // the form meets `need` at `lo` (its level moves with its leaves) and the test is
        // monotone in the floor
        let (mut lo, mut hi) = (base.iter().copied().min().unwrap_or(0), need);
        while lo < hi {
            let mid = lo + (hi - lo).div_ceil(2);
            if self.level_of(c, &raised(mid)) <= need {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let read = self.support_of(c);
        raised(lo)
            .into_iter()
            .enumerate()
            .filter(|(i, _)| read >> i & 1 == 1)
            .map(|(i, level)| (c.leaves[i], level))
            .collect()
    }

    /// The nodes whose images the making of `v` reads.
    fn reads(&self, v: u32) -> Vec<u32> {
        match &self.node[v as usize] {
            Node::Leaf => Vec::new(),
            Node::Copy(_, f) => f.iter().map(|l| l.node()).collect(),
            Node::And(f, cands) => match cands.get(usize::from(self.choice[v as usize])) {
                Some(c) if !c.structural => {
                    let read = self.support_of(c);
                    (0..usize::from(c.len))
                        .filter(|i| read >> i & 1 == 1)
                        .map(|i| c.leaves[i])
                        .collect()
                }
                _ => f.iter().map(|l| l.node()).collect(),
            },
        }
    }
}

/// Step 3 for the node `root`: its image and the images of what it reads, fanins first.
fn build<N: Rebuild>(run: &mut Run<'_, N>, plan: &Plan, root: u32, stats: &mut SopBalanceStats) {
    let mut stack = vec![root];
    while let Some(&v) = stack.last() {
        if run.copy[v as usize] != NO_IMAGE {
            stack.pop();
            continue;
        }
        let reads = plan.reads(v);
        let before = stack.len();
        stack.extend(
            reads
                .iter()
                .rev()
                .filter(|&&r| run.copy[r as usize] == NO_IMAGE),
        );
        if stack.len() > before {
            continue;
        }
        stack.pop();
        let image = |run: &Run<'_, N>, l: LocalLit| {
            LocalLit::from_raw(run.copy[l.node() as usize]).not_if(l.is_compl())
        };
        let made = match &plan.node[v as usize] {
            Node::Leaf => LocalLit::new(v, false),
            Node::Copy(kind, f) => {
                let (a, b, prov) = (image(run, f[0]), image(run, f[1]), run.net.prov(v));
                match kind {
                    Kind::And => run.net.and(a, b, prov),
                    Kind::Xor => run.net.xor(a, b, prov),
                }
            }
            Node::And(f, cands) => match cands.get(usize::from(plan.choice[v as usize])) {
                Some(c) if !c.structural => {
                    stats.sop += 1;
                    sum_of_products(run, plan, v, c)
                }
                _ => {
                    stats.structural += 1;
                    let (a, b, prov) = (image(run, f[0]), image(run, f[1]), run.net.prov(v));
                    run.net.and(a, b, prov)
                }
            },
        };
        debug_assert!(
            plan.required[v as usize] == UNUSED
                || !matches!(plan.node[v as usize], Node::And(..))
                || run.net.level(made) <= plan.required[v as usize]
                || !plan.rules_hold,
            "node {v} is above its required level"
        );
        run.copy[v as usize] = made.raw();
    }
}

/// The form of candidate `c` of node `v` over the images of its leaves: each cube an AND tree,
/// the cubes an OR tree, in the tag and with the origin of `v`.
fn sum_of_products<N: Rebuild>(run: &mut Run<'_, N>, plan: &Plan, v: u32, c: &Cand) -> LocalLit {
    let prov = run.net.prov(v);
    let Some(covers) = plan.covers.get(&(c.len, c.tt)) else {
        return LocalLit::FALSE;
    };
    let cubes = &covers[usize::from(c.compl)];
    let mut sums: Vec<LocalLit> = Vec::with_capacity(cubes.len());
    for &cube in cubes {
        let mut lits: Vec<LocalLit> = Vec::with_capacity(MAX_LEAVES);
        for i in 0..c.len {
            let leaf = LocalLit::from_raw(run.copy[c.leaves[usize::from(i)] as usize]);
            if cube & pos_bit(i) != 0 {
                lits.push(leaf);
            } else if cube & neg_bit(i) != 0 {
                lits.push(leaf.not());
            }
        }
        // the OR of the cubes is the complement of the AND of their complements
        sums.push(run.build_and(lits, prov).not());
    }
    let sum = if sums.is_empty() {
        LocalLit::FALSE
    } else {
        run.build_and(sums, prov).not()
    };
    sum.not_if(c.compl)
}

/// SOP balancing on any [`Storage`], in place, with the levels of the inputs as arrivals
/// ([`crate::algo::AigOps::set_level`]); the module says what it does. As [`crate::balance::balance_in`]: the
/// unread gates are deleted first, the network is made again in the one body from the outputs
/// and then from the nodes a role holds, and the ids that result are the gates in the order
/// they were made.
///
/// Serial; the arrays are of the size of the network that is read.
pub fn sop_balance_in<S: Storage>(s: &mut S, params: &SopBalanceParams) -> SopBalanceStats {
    s.cleanup();
    let pins: Vec<u32> = s
        .pinned_nodes()
        .into_iter()
        .filter(|&p| s.is_live(p))
        .collect();
    let rules = Rules::of(s);
    let pin_roots = !s.aux().faults.rebuild_pins_not_roots;
    let mut net = InPlace::start(s);
    let (first, outs) = (net.first, net.outputs());
    let mut roots: Vec<u32> = outs.iter().map(|o| o.node()).collect();
    if pin_roots {
        roots.extend(&pins);
    }
    let mut plan = Plan::forward(&*net.s, first, &roots, params, rules);
    let given = |k: usize| {
        let level = params.required.get(k).copied().flatten()?;
        Some(level.min(MAX_REQUIRED))
    };
    // The most an output is above the level given for it: the others may be that late too.
    let late = outs
        .iter()
        .enumerate()
        .filter(|_| rules.lateness)
        .filter_map(|(k, o)| Some(plan.arrival[o.node() as usize].saturating_sub(given(k)?)))
        .max()
        .unwrap_or(0);
    for (k, o) in outs.iter().enumerate() {
        let best = plan.arrival[o.node() as usize];
        let need = given(k).map_or(best, |g| best.max(g.saturating_add(late)));
        plan.require(o.node(), need);
    }
    if pin_roots {
        for &p in &pins {
            let best = plan.arrival[p as usize];
            plan.require(p, best);
        }
    }
    plan.backward(rules);
    let mut stats = SopBalanceStats::default();
    let image = {
        let mut run = Run::new(&mut net, BalanceParams::default());
        for &r in &roots {
            build(&mut run, &plan, r, &mut stats);
        }
        run.copy
    };
    drop(net);
    s.finish_rebuild_with(
        first,
        move |n| match image.get(n as usize) {
            Some(&c) if c != NO_IMAGE => Some(LocalLit::from_raw(c)),
            _ => None,
        },
        &pins,
        &[],
        true,
    );
    stats
}

/// [`sop_balance_in`] on a copy of a test network, every input at level 0.
#[cfg(any(test, feature = "testing"))]
#[must_use]
pub fn sop_balance_net(src: &crate::inc::IncAig, params: &SopBalanceParams) -> crate::inc::IncAig {
    let mut a = src.clone();
    sop_balance_in(&mut a, params);
    a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tree_pairs_the_two_earliest_leaves_first() {
        assert_eq!(tree_level(&mut vec![]), 0);
        assert_eq!(tree_level(&mut vec![7]), 7);
        assert_eq!(tree_level(&mut vec![0, 0, 0, 0]), 2);
        // three early leaves join before the late one: one gate above it
        assert_eq!(tree_level(&mut vec![9, 0, 0, 0]), 10);
        assert_eq!(tree_level(&mut vec![0, 1, 2, 3]), 4);
        // the three early leaves join at level 2, which pairs with one late leaf first
        assert_eq!(tree_level(&mut vec![3, 3, 0, 0, 0]), 5);
    }

    #[test]
    fn the_level_of_a_cover_is_the_or_tree_over_its_and_trees() {
        // a b + c d at equal arrivals: one AND level, one OR level, three gates
        let f = &(&Tt::var(4, 0) & &Tt::var(4, 1)) | &(&Tt::var(4, 2) & &Tt::var(4, 3));
        let c = covers_of(4, f.to_u64().unwrap()).unwrap();
        assert_eq!(cover_level(&c[0], &[0, 0, 0, 0]), (2, 3));
        // its complement (a' + b')(c' + d') as a cover has four cubes
        assert_eq!(cover_level(&c[1], &[0, 0, 0, 0]), (3, 7));
        // a late leaf is one AND and one OR above its arrival
        assert_eq!(cover_level(&c[0], &[5, 0, 0, 0]), (7, 3));
        assert_eq!(support(&c[0]), 0b1111);
    }

    #[test]
    fn a_constant_cover_has_no_gate_and_no_level() {
        let c = covers_of(2, 0).unwrap();
        assert_eq!(cover_level(&c[0], &[4, 4]), (0, 0));
        assert_eq!(cover_level(&c[1], &[4, 4]), (0, 0));
        assert_eq!(support(&c[0]), 0);
    }
}
