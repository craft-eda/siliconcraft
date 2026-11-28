//! Cut enumeration over the waves of a [`Body`], into one [`Cuts`] store, generic over the
//! ranking of the cuts.
//!
//! A node's cuts depend only on the cut sets of its two fanins, so the nodes of a wave can be
//! made in any order and in parallel, and the result is the one of any topological walk. The
//! waves run through `sc_kernel::run_waves`: a wave is cut by cost into chunks (the cost of a
//! node is the number of merges, the product of the sizes of its fanins' sets), and chunk,
//! batch and wave are units of scheduling only. A chunk reads the one global store: a node
//! merges the full cut sets of its fanins wherever they were made, in any earlier chunk of the
//! same wave's predecessors or in any earlier wave, and the leaves of a cut may lie anywhere in
//! the body. Tables (`flow`, `fanout`, the per-node value of the ranking) are global.
//!
//! [`Ranking`] is what the enumeration asks of a ranking and nothing of what the ranking
//! stands for: the price of a function, the share of a leaf's value, and for a ranking by
//! arrival the arrival of a cut and of a node. Area flow ([`rank`]), a unit price
//! and the arrival ranking are its implementations; the calls are static (the enumeration is
//! generic over the ranking, no `dyn` in the loop over cuts).
//!
//! Memory: the sets of a batch are alive twice, in the outputs of its chunks and in the store,
//! so the scratch peak is `threads()` times one chunk (about `chunk_cost` merges of at most
//! `(2 * keep + 1)^2` candidates each, at 48 bytes a cut), not the widest wave. What is still
//! design-sized: the store itself (every node's cut set, 48 bytes a cut, kept for the cover
//! until its lifetime rule), the per-node tables (flow 8 bytes, value, slot 4, offset 8) and
//! the body (about 40 bytes a node).
//!
//! What is serial: the append of a batch (a copy of the sets of its chunks into the store, in
//! chunk order, linear in the cuts made and cheap next to merging them) and the walk over the
//! waves (one step per wave). Both are named in the page `technology-mapping`.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::expect_used,
    reason = "a cut has at most six leaves, a module has fewer than MAX_NODES nodes, and a, b, i, j, k are cuts, cursors and the leaf limit of a merge, and every node a lookup asks for is in the sorted ID list that was built from the same module"
)]

use std::sync::Mutex;

use sc_bit::{BitIr, Lit, NodeId};
use sc_kernel::{WaveStats, map_range, run_waves};

use super::body::{Body, Kind};
mod analysis;
mod api;
mod matcher;
mod rank;
mod store;

pub use analysis::{CutKnobs, CutStore};
pub use api::{
    enumerate, enumerate_nodes, enumerate_priced, enumerate_priced_nodes, enumerate_slot_nodes,
    enumerate_timed, enumerate_timed_slots,
};
pub(in crate::map) use api::{
    enumerate_priced_with, enumerate_timed_slots_with, priced, priced_in,
};
pub use matcher::{CutMatcher, cut_matches};
pub(in crate::map) use rank::Unit;
pub use rank::{CutRank, CutTimes};
use store::row_mask;
pub use store::{Cut, Cuts, MAX_LEAVES, MULTI_K};

/// What the enumeration asks of the ranking of cuts.
pub(in crate::map) trait Ranking: Sync {
    /// Scratch of a chunk (a memo of prices), made by [`Ranking::scratch`] once per chunk.
    type Scratch: Send;
    /// A value kept for every node besides its flow (the arrival; `()` for none).
    type Aux: Copy + Send + Sync;
    /// Whether cuts are ranked by arrival first.
    const BY_ARRIVAL: bool;

    /// A fresh scratch.
    fn scratch(&self) -> Self::Scratch;
    /// The value of the node at local index `local` (ID `raw`) before it is made, which is its
    /// value for good when it is a source.
    fn source(&self, local: usize, raw: u32) -> Self::Aux;
    /// The price of the function `tt` of `k` leaves.
    fn area(&self, s: &mut Self::Scratch, tt: u64, k: usize) -> f64;
    /// The share of a leaf's flow among its uses.
    fn share(&self, flow: f64, uses: f64) -> f64;
    /// The arrival of cut `c` of the node at local index `ni`, as a cut stores it; `aux` is
    /// the value table and `at` the local index of a leaf. Zero when not ranked by arrival.
    fn arrival<A: Fn(NodeId) -> usize>(
        &self,
        s: &mut Self::Scratch,
        ni: usize,
        c: &Cut,
        aux: &[Self::Aux],
        at: &A,
    ) -> i32;
    /// The value of the node at `ni` from its best cut (`None` for a node without one).
    fn settle(&self, s: &mut Self::Scratch, ni: usize, best: Option<&Cut>) -> Self::Aux;
    /// Whether the cut of the least area flow is always kept (ranking by arrival).
    fn area_slot(&self) -> bool {
        false
    }
}

/// The limits of an enumeration.
#[derive(Copy, Clone)]
pub(in crate::map) struct Limits {
    /// The most leaves of a cut, 2 to 6.
    pub(in crate::map) k: u8,
    /// The most ranked cuts kept per node, at least 1.
    pub(in crate::map) keep: u16,
    /// Keep the small cuts the ranking drops (the slot of multi-output matching).
    pub(in crate::map) slot: bool,
}

/// The state the chunks read.
struct State<'a, R: Ranking> {
    body: &'a Body<'a>,
    rank: &'a R,
    cuts: Cuts,
    aux: Vec<R::Aux>,
    k: usize,
    keep: usize,
    slot: bool,
    /// The scratch of the chunks that are done, taken again by the next chunk: a memo of prices
    /// then lives for the whole enumeration on a thread, not for one chunk. A scratch is a memo of
    /// pure functions, so which chunk gets which scratch does not change a result.
    pool: Mutex<Vec<R::Scratch>>,
}

/// What a chunk made, in the order of its nodes.
struct Out<A> {
    /// The cut sets, one after the other.
    cuts: Vec<Cut>,
    /// The size of the set of each node; `u32::MAX` for a node that gets none.
    len: Vec<u32>,
    flow: Vec<f64>,
    aux: Vec<A>,
}

/// The cuts of the nodes of `body`, over its waves.
pub(in crate::map) fn enumerate_ranked<R: Ranking>(
    body: &Body<'_>,
    rank: &R,
    limits: Limits,
    chunk_cost: u64,
) -> (Cuts, WaveStats) {
    let n = body.len();
    let mut st = State {
        body,
        rank,
        cuts: Cuts::new(body.ids.clone(), body.uses.clone()),
        aux: map_range(n, |i| rank.source(i, body.ids[i])),
        k: usize::from(limits.k.clamp(2, MAX_LEAVES as u8)),
        keep: usize::from(limits.keep.max(1)),
        slot: limits.slot,
        pool: Mutex::new(Vec::new()),
    };
    let stats = run_waves(
        &body.waves,
        &mut st,
        chunk_cost,
        |s, v| cost(s, v as usize),
        |s, chunk| make(s, chunk),
        |s, chunk, out| append(s, chunk, out),
    );
    let mut cuts = st.cuts;
    // The list grew by doubling; give back what it does not use.
    cuts.all.shrink_to_fit();
    (cuts, stats)
}

/// The cost of a node: its merges.
fn cost<R: Ranking>(st: &State<'_, R>, i: usize) -> u32 {
    if st.body.kind(i) == Kind::Source {
        return 0;
    }
    let [a, b] = st.body.fanin(i);
    let (a, b) = (st.cuts.set_len(a).max(1), st.cuts.set_len(b).max(1));
    u32::try_from(a.saturating_mul(b)).unwrap_or(u32::MAX)
}

fn trivial(raw: u32) -> Cut {
    // Node 0 is the constant 0: its only cut has no leaf.
    if raw == 0 {
        Cut::new(&[], 0)
    } else {
        Cut::new(&[NodeId::new(raw)], 0b10)
    }
}

fn make<R: Ranking>(st: &State<'_, R>, chunk: &[u32]) -> Out<R::Aux> {
    let mut sc = st
        .pool
        .lock()
        .ok()
        .and_then(|mut p| p.pop())
        .unwrap_or_else(|| st.rank.scratch());
    let mut out = Out {
        cuts: Vec::new(),
        len: Vec::with_capacity(chunk.len()),
        flow: Vec::with_capacity(chunk.len()),
        aux: Vec::with_capacity(chunk.len()),
    };
    // The candidates of one node, reused from node to node.
    let mut cand: Vec<Cut> = Vec::new();
    for &v in chunk {
        let i = v as usize;
        if st.body.kind(i) == Kind::Source {
            if st.body.listed(i) {
                out.cuts.push(trivial(st.body.ids[i]));
                out.len.push(1);
            } else {
                out.len.push(u32::MAX);
            }
            out.flow.push(0.0);
            out.aux.push(st.aux[i]);
            continue;
        }
        let before = out.cuts.len();
        let (flow, aux) = node_cuts(st, i, &mut sc, &mut cand);
        out.cuts.extend_from_slice(&cand);
        out.len.push((out.cuts.len() - before) as u32);
        out.flow.push(flow);
        out.aux.push(aux);
    }
    if let Ok(mut p) = st.pool.lock() {
        p.push(sc);
    }
    out
}

/// Adds the sets of a chunk to the store, in the order of its nodes.
#[allow(
    clippy::needless_pass_by_value,
    reason = "run_waves hands the output of a chunk over by value"
)]
fn append<R: Ranking>(st: &mut State<'_, R>, chunk: &[u32], out: Out<R::Aux>) {
    let mut at = 0_usize;
    for (k, &v) in chunk.iter().enumerate() {
        let i = v as usize;
        if out.len[k] != u32::MAX {
            let n = out.len[k] as usize;
            st.cuts.push_set(i, &out.cuts[at..at + n]);
            at += n;
        }
        st.cuts.flow[i] = out.flow[k];
        st.aux[i] = out.aux[k];
    }
}

/// The ranking: area flow, then leaf count, then leaf IDs.
fn rank_area(a: &Cut, b: &Cut) -> std::cmp::Ordering {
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

/// The arrival ranking: arrival, then the area ranking.
fn rank_arrival(a: &Cut, b: &Cut) -> std::cmp::Ordering {
    a.arr.cmp(&b.arr).then_with(|| rank_area(a, b))
}

/// The kept cuts of the node at local index `ni`, in `cand`, with its flow and value.
#[allow(
    clippy::too_many_lines,
    reason = "the merge, the filters, the ranking and the keep rules of one node, as one walk"
)]
fn node_cuts<R: Ranking>(
    st: &State<'_, R>,
    ni: usize,
    sc: &mut R::Scratch,
    cand: &mut Vec<Cut>,
) -> (f64, R::Aux) {
    let n = NodeId::new(st.body.ids[ni]);
    let ir: &BitIr = st.body.ir;
    let [fa, fb] = ir.fanins(n);
    let [ia, ib] = st.body.fanin(ni);
    let is_and = st.body.kind(ni) == Kind::And;
    let at = |x: NodeId| st.body.index(x).expect("a known node");
    // The cuts of a fanin, or its trivial cut when it has none.
    let (ta, tb) = (
        [Cut::new(&[fa.node()], 0b10)],
        [Cut::new(&[fb.node()], 0b10)],
    );
    let sa = match st.cuts.set(ia) {
        [] => &ta[..],
        s => s,
    };
    let sb = match st.cuts.set(ib) {
        [] => &tb[..],
        s => s,
    };
    cand.clear();
    for ca in sa {
        for cb in sb {
            if let Some(c) = merge(ca, fa, cb, fb, is_and, st.k) {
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
            .map(|l| {
                let li = at(*l);
                st.rank
                    .share(st.cuts.flow[li], f64::from(st.cuts.fanout[li].max(1)))
            })
            .sum();
        c.flow = st.rank.area(sc, c.tt, usize::from(c.len)) + spread;
        if R::BY_ARRIVAL {
            c.arr = st.rank.arrival(sc, ni, c, &st.aux, &at);
        }
    }
    if R::BY_ARRIVAL {
        cand.sort_by(rank_arrival);
    } else {
        cand.sort_by(rank_area);
    }
    if cand.len() > st.keep {
        // The cut of the fanins (or a cut inside it) is always kept, so that every node can be
        // covered from its fanins whatever the ranking says; with the area slot, the cut of
        // the least area flow too. They take the places of the worst kept cuts; the kept cuts
        // stay in ranked order.
        let inside = |c: &Cut| {
            c.leaves()
                .iter()
                .all(|l| *l == fa.node() || *l == fb.node())
        };
        let fanin = cand.iter().position(inside);
        let area = if st.rank.area_slot() {
            (0..cand.len()).min_by(|&i, &j| rank_area(&cand[i], &cand[j]))
        } else {
            None
        };
        // The small cuts the ranking drops, in ranked order, for the multi-output slot.
        let small: Vec<Cut> = if st.slot {
            cand.iter().filter(|c| c.len <= MULTI_K).copied().collect()
        } else {
            Vec::new()
        };
        keep_with(cand, st.keep, [fanin, area]);
        // At most `keep` of them, best ranked first, so a node has at most `2 * keep + 1`
        // cuts and a merge at most `(2 * keep + 1)^2` candidates.
        let mut extra = 0;
        for c in small {
            if extra < st.keep && !cand.contains(&c) {
                cand.push(c);
                extra += 1;
            }
        }
    }
    let flow = cand
        .iter()
        .map(|c| c.flow)
        .min_by(f64::total_cmp)
        .unwrap_or(0.0);
    let aux = st.rank.settle(sc, ni, cand.first());
    cand.push(Cut::new(&[n], 0b10));
    (flow, aux)
}

/// Keeps `keep` of the ranked cuts `cand`: the cuts of `must` (in that order, as many as fit)
/// and the best-ranked others, in ranked order.
fn keep_with(cand: &mut Vec<Cut>, keep: usize, must: [Option<usize>; 2]) {
    let mut kept_must = [usize::MAX; 2];
    let mut n_must = 0;
    for x in must.into_iter().flatten() {
        if n_must < keep && !kept_must[..n_must].contains(&x) {
            kept_must[n_must] = x;
            n_must += 1;
        }
    }
    let mut room = keep - n_must;
    let mut out = 0;
    for i in 0..cand.len() {
        let kept = kept_must[..n_must].contains(&i);
        if kept || room > 0 {
            if !kept {
                room -= 1;
            }
            cand.swap(out, i);
            out += 1;
        }
    }
    cand.truncate(out);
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
        arr: 0,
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
