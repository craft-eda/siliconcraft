//! The prefix graph of few nodes at `ceil(log2 m)` logic levels and a bound on the fanout
//! \[@roy16adder\].
//!
//! The method is the polynomial algorithm of Roy, Choudhury, Puri and Pan (2016), `O(m^2 log m)`
//! for one graph. A node `N(x, l)` is the group of the `2^l` positions that end at `x`; a node
//! combines its trivial operand (the group with the same most significant position) with its
//! non-trivial one (the group below it). The graph is built in four steps:
//!
//! 1. the seed: the outputs of the odd positions with fanout 2 (the odd part of a Han-Carlson
//!    graph);
//! 2. the odd outputs again, top down, for the odd bound `fanout / 2`: each is cut back to its
//!    last fixed node (the highest node that a higher position reads as its non-trivial operand)
//!    and completed by the fewest slices (existing nodes of the positions below, of strictly
//!    rising level) that reach position 0 inside the level and fanout bounds, the search being
//!    exhaustive and the last of equal candidates winning;
//! 3. the even outputs (Algorithm 3), top down, each the leaf of its position completed by the
//!    fewest slices over the nodes of the odd positions; the paper's Algorithm 3 uses the same
//!    search as step 2 and relaxes only the order in which it visits the nodes, here the levels
//!    of the slices may not fall (not strictly rise) and the first of equal chains wins, a
//!    departure that gives the 16-bit graph of Fig. 6(a) its node count and that loses the
//!    `O(p 2^p)` bound of the paper's Lemma 4.2 on the search (the fewest-slices cut keeps it
//!    short in practice); at the first position that no chain reaches inside the bounds, the even
//!    positions from there down to 2 are the shifted seed (the paper's Algorithm 1 over the even
//!    positions, which is all the bounds 2 and 3 need); then the two local rewrites of
//!    Algorithm 4 for every chain of more than one node (the leaf with the odd output below, or
//!    the two leaves with the even output two below), the readers of a replaced output following
//!    the new one when each keeps its level;
//! 4. the cloning of the nodes that read more than the bound: a graph built for a larger bound
//!    is cut down to the wanted one by copies of its nodes, the readers handed out in order of
//!    position, the nearest ones staying with the original.
//!
//! The level bound is either `ceil(log2 m)` for every output ([`LevelRule::Fixed`]) or
//! `ceil(log2 (i + 1))` for the output of position `i` ([`LevelRule::BitWise`]). The fanout of a
//! node is the number of prefix nodes that read it, a leaf (an input) included; a leaf cannot be
//! copied, so a leaf keeps the readers the construction gives it, which is within the bound from
//! the bound 3 up; at the bound 2 an input may have more (the paper allows it, Sec. IV-C; up to 4
//! readers over 2 to 130 positions).
//!
//! [`min_size`] builds the graph at several larger bounds, cuts each down to the wanted one and
//! keeps the smallest graph that keeps the bounds, the builds running in parallel and the result
//! independent of the thread count.

use crate::prefix::PrefixGraph;
use craft_kernel::map_range;

/// The level bound of an output position.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LevelRule {
    /// `ceil(log2 m)` levels for every output.
    Fixed,
    /// `ceil(log2 (i + 1))` levels for the output of position `i`.
    BitWise,
}

impl LevelRule {
    /// The level bound of the output of position `i` of `n` positions.
    #[must_use]
    pub fn bound(self, n: usize, i: usize) -> u32 {
        match self {
            LevelRule::Fixed => clog2(n),
            LevelRule::BitWise => clog2(i + 1),
        }
    }
}

/// The least fanout bound that is built.
pub const MIN_FANOUT: u32 = 2;

/// `ceil(log2 m)`, 0 for `m <= 1`.
fn clog2(m: usize) -> u32 {
    let mut l = 0;
    while (1usize << l) < m {
        l += 1;
    }
    l
}

/// A node of the working graph: the group `[msb : lsb]` as `hi` (`[msb : k]`, the trivial
/// operand) combined with `lo` (`[k - 1 : lsb]`, the non-trivial operand).
#[derive(Clone, Copy, Debug)]
struct Node {
    msb: usize,
    lsb: usize,
    hi: usize,
    lo: usize,
    level: u32,
}

const NONE: usize = usize::MAX;

/// The working graph. Ids `0..n` are the leaves.
struct Net {
    n: usize,
    nodes: Vec<Node>,
    /// The live prefix nodes of each most significant position, in creation order.
    at: Vec<Vec<usize>>,
    /// The number of live nodes that read each node.
    fo: Vec<u32>,
    /// The number of live nodes that read each node as the non-trivial operand.
    lo_fo: Vec<u32>,
}

impl Net {
    fn new(n: usize) -> Net {
        Net {
            n,
            nodes: (0..n)
                .map(|i| Node {
                    msb: i,
                    lsb: i,
                    hi: NONE,
                    lo: NONE,
                    level: 0,
                })
                .collect(),
            at: vec![Vec::new(); n],
            fo: vec![0; n],
            lo_fo: vec![0; n],
        }
    }

    fn live(&self, id: usize) -> bool {
        id >= self.n && self.at[self.nodes[id].msb].contains(&id)
    }

    fn add(&mut self, hi: usize, lo: usize) -> usize {
        let (h, l) = (self.nodes[hi], self.nodes[lo]);
        debug_assert_eq!(h.lsb, l.msb + 1);
        let id = self.nodes.len();
        self.nodes.push(Node {
            msb: h.msb,
            lsb: l.lsb,
            hi,
            lo,
            level: 1 + h.level.max(l.level),
        });
        self.at[h.msb].push(id);
        self.fo[hi] += 1;
        self.fo[lo] += 1;
        self.lo_fo[lo] += 1;
        self.fo.push(0);
        self.lo_fo.push(0);
        id
    }

    /// Removes a node that nothing reads.
    fn kill(&mut self, id: usize) {
        let nd = self.nodes[id];
        debug_assert_eq!(self.fo[id], 0);
        self.at[nd.msb].retain(|&x| x != id);
        self.fo[nd.hi] -= 1;
        self.fo[nd.lo] -= 1;
        self.lo_fo[nd.lo] -= 1;
    }

    /// Removes the nodes of position `i` above `level`, the highest first.
    fn kill_above(&mut self, i: usize, level: u32) {
        let mut gone: Vec<usize> = self.at[i]
            .iter()
            .copied()
            .filter(|&x| self.nodes[x].level > level)
            .collect();
        gone.sort_by_key(|&x| std::cmp::Reverse(self.nodes[x].level));
        for x in gone {
            self.kill(x);
        }
    }

    /// The live node of position `msb` and level `level`, else the leaf.
    fn at_level(&self, msb: usize, level: u32) -> usize {
        self.at[msb]
            .iter()
            .copied()
            .find(|&x| self.nodes[x].level == level)
            .unwrap_or(msb)
    }

    /// The output of position `i`: the node that reaches position 0 (the leaf for `i = 0`).
    fn out(&self, i: usize) -> usize {
        self.at[i]
            .iter()
            .copied()
            .find(|&x| self.nodes[x].lsb == 0)
            .unwrap_or(i)
    }

    /// The last fixed node of position `i`: the highest node that a position above reads as its
    /// non-trivial operand, else the node of level 1.
    fn lfn(&self, i: usize) -> usize {
        self.at[i]
            .iter()
            .copied()
            .filter(|&x| self.lo_fo[x] > 0)
            .max_by_key(|&x| self.nodes[x].level)
            .unwrap_or_else(|| self.at_level(i, 1))
    }

    /// Appends the chain of `slices` to the node `start`.
    fn chain(&mut self, start: usize, slices: &[usize]) {
        let mut cur = start;
        for &s in slices {
            cur = self.add(cur, s);
        }
    }

    /// Removes the nodes that no output reaches, readers before operands.
    fn prune(&mut self) {
        let mut need = vec![false; self.nodes.len()];
        for i in 0..self.n {
            need[self.out(i)] = true;
        }
        for id in (self.n..self.nodes.len()).rev() {
            if need[id] {
                need[self.nodes[id].hi] = true;
                need[self.nodes[id].lo] = true;
            } else if self.live(id) {
                self.kill(id);
            }
        }
    }

    /// The live nodes that read `id` as the non-trivial operand.
    fn lo_readers(&self, id: usize) -> Vec<usize> {
        (self.n..self.nodes.len())
            .filter(|&r| self.live(r) && self.nodes[r].lo == id)
            .collect()
    }

    /// Whether a node of position `i` other than `keep` is read from another position.
    fn read_elsewhere(&self, i: usize, keep: usize) -> bool {
        self.at[i].iter().any(|&x| {
            x != keep
                && (self.n..self.nodes.len()).any(|r| {
                    self.live(r)
                        && self.nodes[r].msb != i
                        && (self.nodes[r].hi == x || self.nodes[r].lo == x)
                })
        })
    }

    /// Whether every reader keeps its level when its operand is at level `level`.
    fn keeps_levels(&self, readers: &[usize], level: u32) -> bool {
        readers
            .iter()
            .all(|&r| self.nodes[self.nodes[r].hi].level.max(level) < self.nodes[r].level)
    }

    /// Replaces the nodes of position `i` by the node `build` makes, the `readers` of the old
    /// output following it.
    fn replace_chain(
        &mut self,
        i: usize,
        readers: &[usize],
        build: impl FnOnce(&mut Net) -> usize,
    ) {
        let old = self.out(i);
        for &r in readers {
            self.repoint(r, old, i);
        }
        self.kill_above(i, 0);
        let new = build(self);
        for &r in readers {
            self.repoint(r, i, new);
            let hi = self.nodes[self.nodes[r].hi].level;
            self.nodes[r].level = 1 + hi.max(self.nodes[new].level);
        }
    }

    /// The node `r` reads `new` where it read `old`.
    fn repoint(&mut self, r: usize, old: usize, new: usize) {
        if self.nodes[r].hi == old {
            self.nodes[r].hi = new;
        } else {
            self.nodes[r].lo = new;
            self.lo_fo[old] -= 1;
            self.lo_fo[new] += 1;
        }
        self.fo[old] -= 1;
        self.fo[new] += 1;
    }

    /// The graph of the live nodes, operands first.
    fn to_graph(&self) -> PrefixGraph {
        let n = self.n;
        let mut live: Vec<usize> = (n..self.nodes.len()).filter(|&x| self.live(x)).collect();
        live.sort_by_key(|&x| (self.nodes[x].level, x));
        let mut map: Vec<usize> = (0..n).collect();
        map.resize(self.nodes.len(), NONE);
        let mut combs = Vec::with_capacity(live.len());
        for id in live {
            combs.push((map[self.nodes[id].hi], map[self.nodes[id].lo]));
            map[id] = n + combs.len() - 1;
        }
        PrefixGraph {
            combs,
            top: (0..n).map(|i| map[self.out(i)]).collect(),
        }
    }
}

/// The bounds a search keeps.
#[derive(Clone, Copy)]
struct Bounds {
    fanout: u32,
    level: u32,
}

/// How a search reads the levels of the slices and chooses among equal chains.
#[derive(Clone, Copy)]
struct Walk {
    /// The levels of the slices rise strictly (else they do not fall).
    strict: bool,
    /// Of chains of equal size the last found wins (else the first).
    last_wins: bool,
}

/// The search of the odd outputs: strict levels, the last of equal chains (the paper's own
/// restriction of Algorithm 2 and its tie rule).
const ODD_WALK: Walk = Walk {
    strict: true,
    last_wins: true,
};

/// The search of the even outputs (Algorithm 3): levels that do not fall, the first of equal
/// chains. The paper's Algorithm 3 calls the same `searchRecursive` as Algorithm 2 and relaxes
/// only the order of the traversal, so this is a departure of ours. It loses the `O(p 2^p)` bound
/// of the paper's Lemma 4.2 (equal levels in a chain are no longer cut); the cut at the fewest
/// slices found keeps the search short in practice.
const EVEN_WALK: Walk = Walk {
    strict: false,
    last_wins: false,
};

/// The search for the fewest slices that complete a chain.
struct Slices<'a> {
    net: &'a Net,
    bounds: Bounds,
    walk: Walk,
    list: Vec<usize>,
    best: Option<Vec<usize>>,
}

impl Slices<'_> {
    /// `lsb`: the position the chain has reached; `chain`: its level; `last`: the level of the
    /// last slice (the next must be higher).
    fn walk(&mut self, lsb: usize, chain: u32, last: Option<u32>) {
        if lsb == 0 {
            let last_wins = self.walk.last_wins;
            if self.best.as_ref().is_none_or(|b| {
                self.list.len() < b.len() || (last_wins && self.list.len() == b.len())
            }) {
                self.best = Some(self.list.clone());
            }
            return;
        }
        if self
            .best
            .as_ref()
            .is_some_and(|b| self.list.len() >= b.len())
        {
            return;
        }
        let net = self.net;
        let mut cands: Vec<usize> = net.at[lsb - 1].clone();
        cands.push(lsb - 1);
        cands.sort_by_key(|&x| std::cmp::Reverse(net.nodes[x].level));
        for c in cands {
            let lv = net.nodes[c].level;
            if last.is_some_and(|l| lv < l || (self.walk.strict && lv == l))
                || net.fo[c] + 1 > self.bounds.fanout
                || 1 + chain.max(lv) > self.bounds.level
            {
                continue;
            }
            self.list.push(c);
            self.walk(net.nodes[c].lsb, 1 + chain.max(lv), Some(lv));
            self.list.pop();
        }
    }
}

/// The fewest slices that carry the node `start` to position 0, `None` when no chain keeps the
/// bounds.
fn slices(net: &Net, start: usize, bounds: Bounds, walk: Walk) -> Option<Vec<usize>> {
    let nd = net.nodes[start];
    if nd.lsb != 0 && net.fo[start] + 1 > bounds.fanout {
        return None;
    }
    let mut s = Slices {
        net,
        bounds,
        walk,
        list: Vec::new(),
        best: None,
    };
    s.walk(nd.lsb, nd.level, None);
    s.best
}

/// The seed graph (fanout 2) of the odd positions up to `top`.
fn seed(net: &mut Net, top: usize) {
    for lv in 1..=clog2(net.n) {
        let from = if lv == 1 {
            3
        } else {
            (1 << lv) + (1 << (lv - 1)) + 1
        };
        let mut i = top;
        while i >= from {
            let hi = net.at_level(i, lv - 1);
            let lo = net.at_level(i - (1 << (lv - 1)), lv - 1);
            net.add(hi, lo);
            i -= 2;
        }
    }
    for i in (1..=top).step_by(2) {
        let hi = net.at[i]
            .iter()
            .copied()
            .max_by_key(|&x| net.nodes[x].level)
            .unwrap_or(i);
        let lo = net.out(net.nodes[hi].lsb - 1);
        net.add(hi, lo);
    }
}

/// The odd outputs rebuilt for the odd fanout bound `fanout`.
fn relax_odd(net: &mut Net, top: usize, fanout: u32, rule: LevelRule) -> Option<()> {
    for i in (1..=top).rev().step_by(2) {
        let lfn = net.lfn(i);
        net.kill_above(i, net.nodes[lfn].level);
        let bounds = Bounds {
            fanout,
            level: rule.bound(net.n, i),
        };
        let found = slices(net, lfn, bounds, ODD_WALK)?;
        net.chain(lfn, &found);
    }
    Some(())
}

/// The shifted seed (fanout 2) of the even positions `2..=top`, the paper's Algorithm 1 for the
/// positions that the search cannot reach: Step I from 2 for the first level and from
/// `2^l + 2^(l-1)` above it, Step II joining the top node of each position with the even output
/// below it.
fn seed_even(net: &mut Net, top: usize) {
    for lv in 1..=clog2(net.n) {
        let from = if lv == 1 {
            2
        } else {
            (1 << lv) + (1 << (lv - 1))
        };
        let mut i = top;
        while i >= from {
            let hi = net.at_level(i, lv - 1);
            let lo = net.at_level(i - (1 << (lv - 1)), lv - 1);
            net.add(hi, lo);
            i -= 2;
        }
    }
    for i in (2..=top).step_by(2) {
        let hi = net.at[i]
            .iter()
            .copied()
            .max_by_key(|&x| net.nodes[x].level)
            .unwrap_or(i);
        let lo = net.out(net.nodes[hi].lsb - 1);
        net.add(hi, lo);
    }
}

/// The even outputs (Algorithm 3), then the two local rewrites (Algorithm 4). At the first
/// position that no chain reaches inside the bounds, the positions from there down to 2 are the
/// shifted seed.
fn even_outputs(net: &mut Net, fanout: u32, rule: LevelRule) {
    let n = net.n;
    let top = 2 * (n.div_ceil(2) - 1);
    for i in (2..=top).rev().step_by(2) {
        let bounds = Bounds {
            fanout,
            level: rule.bound(n, i),
        };
        let Some(found) = slices(net, i, bounds, EVEN_WALK) else {
            seed_even(net, i);
            break;
        };
        net.chain(i, &found);
    }
    for i in (2..=top).rev().step_by(2) {
        rewrite_even(net, i, fanout, rule);
    }
}

/// Algorithm 4 for position `i` (Fig. 4): a chain of two or more nodes becomes the leaf with
/// the odd output below, or else the two leaves with the even output two below. The readers of
/// the old output follow the new one when each keeps its level; nodes of the position that
/// another position reads are never deleted.
fn rewrite_even(net: &mut Net, i: usize, fanout: u32, rule: LevelRule) {
    let old = net.out(i);
    if net.at[i].len() < 2 || net.read_elsewhere(i, old) {
        return;
    }
    let readers = net.lo_readers(old);
    let max = rule.bound(net.n, i);
    let odd = net.out(i - 1);
    if net.fo[odd] < fanout
        && net.nodes[odd].level < max
        && net.keeps_levels(&readers, 1 + net.nodes[odd].level)
    {
        net.replace_chain(i, &readers, |net| net.add(i, odd));
        return;
    }
    let even = net.out(i - 2);
    if net.nodes[even].level < max
        && net.fo[even] < fanout
        && net.keeps_levels(&readers, 1 + net.nodes[even].level.max(1))
    {
        net.replace_chain(i, &readers, |net| {
            let first = net.add(i, i - 1);
            net.add(first, even)
        });
    }
}

/// The graph for the fanout bound `fanout` before cloning.
fn build(n: usize, fanout: u32, rule: LevelRule) -> Option<Net> {
    let mut net = Net::new(n);
    if n >= 2 {
        let top = 2 * (n / 2) - 1;
        seed(&mut net, top);
        if fanout / 2 >= 2 {
            relax_odd(&mut net, top, fanout / 2, rule)?;
        }
        even_outputs(&mut net, fanout, rule);
    }
    net.prune();
    Some(net)
}

/// Copies the nodes that more than `bound` nodes read: the readers, in order of falling position,
/// go to the copies in groups of `bound`, the last group (the nearest positions) staying with
/// the original. The nodes are taken from the highest position and level down, so the operands
/// that a copy reads again come later.
fn clone_down(net: &mut Net, bound: u32) {
    let mut order: Vec<usize> = (net.n..net.nodes.len()).filter(|&x| net.live(x)).collect();
    order.sort_by_key(|&x| {
        (
            std::cmp::Reverse(net.nodes[x].msb),
            std::cmp::Reverse(net.nodes[x].level),
            x,
        )
    });
    let size = bound as usize;
    for node in order {
        if net.fo[node] <= bound {
            continue;
        }
        let mut readers: Vec<usize> = (net.n..net.nodes.len())
            .filter(|&r| net.live(r) && (net.nodes[r].hi == node || net.nodes[r].lo == node))
            .collect();
        readers.sort_by_key(|&r| {
            (
                std::cmp::Reverse(net.nodes[r].msb),
                std::cmp::Reverse(net.nodes[r].level),
                r,
            )
        });
        let (hi, lo) = (net.nodes[node].hi, net.nodes[node].lo);
        let parts = readers.len().div_ceil(size);
        for group in readers.chunks(size).take(parts - 1) {
            let copy = net.add(hi, lo);
            for &r in group {
                net.repoint(r, node, copy);
            }
        }
    }
}

/// The fanout bounds a graph of bound `fanout` is built for before it is cut down: the bound
/// itself, and the powers of two and three times a power of two above it up to `2 n`.
fn build_bounds(n: usize, fanout: u32) -> Vec<u32> {
    let mut v = vec![fanout];
    let mut p = 1u32;
    while (p as usize) <= 2 * n {
        for b in [p, 3 * p] {
            if b > fanout && (b as usize) <= 2 * n && !v.contains(&b) {
                v.push(b);
            }
        }
        p *= 2;
    }
    v.sort_unstable();
    v
}

/// The graph over `m` positions built for the fanout bound `fanout` as it is, before cloning
/// (the "without cloning" columns of the paper), `None` for a bound below [`MIN_FANOUT`] or one
/// that the construction cannot keep.
#[must_use]
pub fn min_size_uncloned(m: usize, fanout: u32, rule: LevelRule) -> Option<PrefixGraph> {
    if fanout < MIN_FANOUT {
        return None;
    }
    build(m, fanout, rule).map(|net| net.to_graph())
}

/// The readers an input may have at the bound `fanout`: the bound, except at the bound 2, where
/// the paper lets an input go beyond it (Sec. IV-C) and the copies of the cloning give an input
/// up to 4 readers (over 2 to 130 positions).
fn leaf_limit(fanout: u32) -> u32 {
    if fanout == 2 { 4 } else { fanout }
}

/// Whether the graph keeps the bounds: every output inside the level bound of the rule, no prefix
/// node read by more than `fanout` nodes and no input by more than `leaf_limit`.
fn meets(g: &PrefixGraph, fanout: u32, rule: LevelRule) -> bool {
    let m = g.positions();
    let mut readers = vec![0u32; m + g.combs.len()];
    for &(hi, lo) in &g.combs {
        readers[hi] += 1;
        readers[lo] += 1;
    }
    let levels = g.cell_levels();
    (0..m).all(|i| levels[g.top[i]] <= rule.bound(m, i))
        && readers[m..].iter().all(|&r| r <= fanout)
        && readers[..m].iter().all(|&r| r <= leaf_limit(fanout))
}

/// The graph over `m` positions with the fewest nodes among those built (see the module text)
/// that keep the bounds (`meets`: at most `ceil(log2 m)` levels, per output for
/// [`LevelRule::BitWise`], and no node read by more than `fanout` nodes, an input by more than
/// its limit). `None` for a bound below [`MIN_FANOUT`], or when no build keeps the bounds (none
/// of 2 to 130 positions and the bounds 2 to 64 does not).
#[must_use]
pub fn min_size(m: usize, fanout: u32, rule: LevelRule) -> Option<PrefixGraph> {
    if fanout < MIN_FANOUT {
        return None;
    }
    let bounds = build_bounds(m, fanout);
    // One task per build bound; the best is the least size, ties to the least bound.
    let builds = map_range(bounds.len(), |k| min_size_from(m, fanout, bounds[k], rule));
    builds
        .into_iter()
        .flatten()
        .filter(|g| meets(g, fanout, rule))
        .min_by_key(|g| g.combs.len())
}

/// The graph built for the bound `from` and cut down to `fanout` by cloning (the "after
/// cloning" columns of the paper), `None` for a bound below [`MIN_FANOUT`] or one that the
/// construction cannot keep.
#[must_use]
pub fn min_size_from(m: usize, fanout: u32, from: u32, rule: LevelRule) -> Option<PrefixGraph> {
    if fanout < MIN_FANOUT {
        return None;
    }
    let mut net = build(m, from.max(fanout), rule)?;
    clone_down(&mut net, fanout);
    Some(net.to_graph())
}
