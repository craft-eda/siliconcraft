//! The path search over any graph: A* (P. E. Hart, N. J. Nilsson, B. Raphael, "A Formal Basis
//! for the Heuristic Determination of Minimum Cost Paths", IEEE TSSC 1968, doi
//! 10.1109/TSSC.1968.300136) over integer costs with a bucket queue (R. B. Dial, "Algorithm
//! 360: Shortest-Path Forest with Topological Ordering", CACM 1969, doi 10.1145/363269.363610).
//!
//! A [`SearchGraph`] gives the nodes as a dense index, the edges of a node, a heuristic and the
//! nodes where a search may stop; [`SearchWork`] holds the working memory and runs one search
//! from any number of start nodes to the first stop it can prove least-cost, or a search that
//! grows on demand and answers the least cost of the nodes asked for ([`SearchWork::begin`],
//! [`SearchWork::settle`]). No graph is built here and no node is named: what a node means
//! belongs to the graph.
//!
//! **Queue.** A ring of buckets over the keys from the current one, the size the graph names, at
//! most [`RING_MAX`] by [`ring_for`], plus a heap for the keys beyond the ring, so the order stays
//! exact whatever the step.
//!
//! **Ties.** Among equal costs a node keeps the parent with the smaller index; the queue pops
//! the last pushed node of a bucket first. The result is a pure function of the graph and the
//! start nodes.
//!
//! **Memory.** Per node 16 bytes (cost, parent, epoch with the closed flag), sized by the largest graph this
//! [`SearchWork`] saw and reused by epoch counters, never cleared; the ring of the queue (a
//! reset clears only the buckets it used) and the queue entries of the search.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

/// The most buckets of the queue's ring.
pub const RING_MAX: u64 = 1 << 12;

/// The buckets of a ring for steps up to `step`: a power of two above twice it, at most
/// [`RING_MAX`].
#[must_use]
pub fn ring_for(step: u64) -> usize {
    let span = (2 * step + 2).clamp(2, RING_MAX);
    usize::try_from(span.next_power_of_two()).unwrap_or(1 << 12)
}

/// A graph the search runs on. Node indexes are below [`SearchGraph::nodes`] and below 2^31.
pub trait SearchGraph {
    /// The number of nodes.
    fn nodes(&self) -> usize;

    /// The buckets of the queue's ring, a power of two: a cost above it waits in the heap. The
    /// order of equal keys depends on it, so it is part of what makes a route the same.
    fn ring(&self) -> usize;

    /// A lower bound of the cost from `v` to the aim. It must never exceed the cost of any path
    /// to a stop for the result to be least-cost, and an edge must not lower it by more than
    /// the edge costs for the first pop of a node to be final.
    fn heuristic(&self, v: u32) -> u64;

    /// The cost of stopping at `v`, or `None` when the search may not stop there. `back` is as
    /// for [`SearchGraph::edges`]: the best path found to `v`, up to [`SearchGraph::lookback`]
    /// ancestors.
    fn stop(&self, v: u32, back: &[u32]) -> Option<u64>;

    /// How many ancestors of `v` `edges` reads, at most [`MAX_BACK`]. A graph with a price
    /// that depends on how a node was reached (not on the node alone) reads them; the search
    /// then prices the edges by the best path found to the node, and the heuristic stays a
    /// lower bound.
    #[inline]
    fn lookback(&self, _v: u32) -> usize {
        0
    }

    /// Calls `f(u, cost, h)` for each edge from `v`, with `h` the heuristic of `u` (the graph
    /// knows the position of every neighbour it names, so the search need not look it up again).
    /// `back` holds the parent of `v` on the best path
    /// found to it, then that node's parent and so on, up to [`SearchGraph::lookback`] of them.
    fn edges(&self, v: u32, back: &[u32], f: impl FnMut(u32, u64, u64));
}

/// The most ancestors a search hands to [`SearchGraph::edges`].
pub const MAX_BACK: usize = 6;

/// The bucket queue: a ring of `ring` buckets over the keys `cur .. cur + ring`, and a heap
/// for the keys beyond it.
#[derive(Debug, Default)]
struct Dial {
    ring: Vec<Vec<u32>>,
    cur: u64,
    len: usize,
    far: BinaryHeap<Reverse<(u64, u32)>>,
    /// The buckets that got an entry since the last reset, so a reset clears only them.
    touched: Vec<usize>,
}

impl Dial {
    fn reset(&mut self, size: usize) {
        // The ring size is a power of two, so a slot is a mask, not a division.
        assert!(
            size.is_power_of_two(),
            "the ring size {size} is not a power of two"
        );
        if self.ring.len() == size {
            for &s in &self.touched {
                self.ring[s].clear();
            }
        } else {
            self.ring = (0..size).map(|_| Vec::new()).collect();
        }
        self.touched.clear();
        self.len = 0;
        self.cur = 0;
        self.far.clear();
    }

    fn put(&mut self, s: usize, v: u32) {
        if self.ring[s].is_empty() {
            self.touched.push(s);
        }
        self.ring[s].push(v);
        self.len += 1;
    }

    #[inline]
    fn slot(&self, f: u64) -> usize {
        usize::try_from(f & (self.ring.len() as u64 - 1)).unwrap_or(0)
    }

    /// A key at or above the current one.
    fn push(&mut self, f: u64, v: u32) {
        let f = f.max(self.cur);
        if self.len > 0 && f - self.cur < self.ring.len() as u64 {
            let s = self.slot(f);
            self.put(s, v);
        } else {
            self.far.push(Reverse((f, v)));
        }
    }

    fn pop(&mut self) -> Option<(u64, u32)> {
        loop {
            if self.len == 0 {
                let Reverse((f, _)) = *self.far.peek()?;
                self.cur = f;
            }
            let end = self.cur + self.ring.len() as u64;
            while let Some(&Reverse((f, v))) = self.far.peek() {
                if f >= end {
                    break;
                }
                self.far.pop();
                let s = self.slot(f);
                self.put(s, v);
            }
            let s = self.slot(self.cur);
            if let Some(v) = self.ring[s].pop() {
                self.len -= 1;
                return Some((self.cur, v));
            }
            self.cur += 1;
        }
    }
}

/// No parent: a start node.
const NONE: u32 = u32::MAX;
/// The flag of a queue entry that ends the search at its node.
const STOP: u32 = 1 << 31;

/// What a search found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    /// The node it stopped at.
    pub node: u32,
    /// The cost of the path, the cost of stopping included.
    pub cost: u64,
}

/// The flag of a closed state in [`Rec::epoch`]; the other 31 bits are the search it was seen in.
const CLOSED: u32 = 1 << 31;
/// The searches before the epochs are cleared.
const EPOCH_MAX: u32 = CLOSED - 1;

/// What a search keeps of one state, in one place so that relaxing a neighbour touches one
/// cache line: the cost of the best path found, its parent, and the search that last saw the
/// state with a flag when the state is closed.
#[derive(Clone, Copy, Debug)]
#[repr(C)]
struct Rec {
    g: u64,
    parent: u32,
    epoch: u32,
}

const FRESH: Rec = Rec {
    g: 0,
    parent: NONE,
    epoch: 0,
};

/// The working memory of a search, kept per task: see the module docs for its size.
#[derive(Debug, Default)]
pub struct SearchWork {
    recs: Vec<Rec>,
    epoch: u32,
    queue: Dial,
    /// Nodes taken from the queue since the work was made.
    pub pops: u64,
    /// Nodes put in the queue since the work was made.
    pub pushes: u64,
    /// The job whose cancel ends a search ([`SearchWork::watch`]).
    cancel: Option<craft_kernel::Job>,
    /// Set when a cancel ended the last search; cleared by [`SearchWork::watch`].
    aborted: bool,
}

/// A search looks at its job's cancel every this many nodes taken from the queue, and before its
/// first node: one relaxed load per 1024 nodes, so a run that is not cancelled pays nothing
/// measurable, and a cancel is seen within this many nodes of the search it meets.
pub const CANCEL_POPS: u64 = 1024;

impl SearchWork {
    /// A work that holds records for `n` nodes, for tests of whoever keeps it.
    #[cfg(test)]
    pub(crate) fn sized(n: usize) -> SearchWork {
        SearchWork {
            recs: vec![FRESH; n],
            ..SearchWork::default()
        }
    }

    /// Makes the searches that follow end at once, with no answer, after `job` is cancelled (at
    /// most [`CANCEL_POPS`] nodes later); `None` stops watching. The cancel never reaches a
    /// result: the caller checks the job after the work and drops it.
    pub fn watch(&mut self, job: Option<craft_kernel::Job>) {
        self.cancel = job;
        self.aborted = false;
    }

    /// True when a cancel ended a search since [`SearchWork::watch`]: the answers since are not
    /// answers of the graph.
    #[must_use]
    pub fn aborted(&self) -> bool {
        self.aborted
    }

    /// The bytes of the records held.
    #[must_use]
    pub fn record_bytes(&self) -> u64 {
        (self.recs.len() * std::mem::size_of::<Rec>()) as u64
    }

    /// The records held.
    #[cfg(test)]
    pub(crate) fn held(&self) -> usize {
        self.recs.len()
    }

    /// A search over `graph` with the start nodes `sources` (node and start cost), then the
    /// path from the returned node back with [`SearchWork::parent`].
    pub fn run<G: SearchGraph>(
        &mut self,
        graph: &G,
        sources: impl IntoIterator<Item = (u32, u64)>,
    ) -> Option<Found> {
        self.run_within(graph, sources, u64::MAX).flatten()
    }

    /// [`SearchWork::run`] that gives up after `limit` nodes taken from the queue: `None` when
    /// it gave up, else what the search found.
    #[inline(never)]
    #[allow(
        clippy::many_single_char_names,
        clippy::option_option,
        reason = "the names of the paper: cost g, edge cost c, heuristic h, nodes e and u; \
                  given up and found nothing are two answers"
    )]
    pub fn run_within<G: SearchGraph>(
        &mut self,
        graph: &G,
        sources: impl IntoIterator<Item = (u32, u64)>,
        limit: u64,
    ) -> Option<Option<Found>> {
        let mut pushes = self.start(graph, sources);
        let closed = self.epoch | CLOSED;
        let mut pops = 0u64;
        let mut found = None;
        while let Some((_, e)) = self.queue.pop() {
            if e & STOP != 0 {
                // The key may be clamped up to the current bucket, so the cost is computed again
                // from the cost of the path and the price of stopping.
                let node = e & !STOP;
                let (back, nback) = self.ancestors(graph, node);
                found = Some(Found {
                    node,
                    cost: self.recs[node as usize].g
                        + graph.stop(node, &back[..nback]).unwrap_or(0),
                });
                break;
            }
            let v = e as usize;
            let r = &mut self.recs[v];
            if r.epoch == closed {
                continue;
            }
            if pops == limit {
                self.pops += pops;
                self.pushes += pushes;
                return None;
            }
            if pops.is_multiple_of(CANCEL_POPS)
                && self
                    .cancel
                    .as_ref()
                    .is_some_and(craft_kernel::Job::is_cancelled)
            {
                self.aborted = true;
                self.pops += pops;
                self.pushes += pushes;
                return None;
            }
            let r = &mut self.recs[v];
            r.epoch = closed;
            pops += 1;
            let g = r.g;
            let (back, nback) = self.ancestors(graph, e);
            if let Some(s) = graph.stop(e, &back[..nback]) {
                self.queue.push(g + s, e | STOP);
                pushes += 1;
            }
            pushes += self.expand(graph, e, g, &back[..nback]);
        }
        self.pops += pops;
        self.pushes += pushes;
        Some(found)
    }

    /// Starts a search over `graph` from `sources` that grows on demand: nothing is taken from
    /// the queue until [`SearchWork::settle`] asks for a node, and the graph's stops are not
    /// looked at. With a consistent heuristic a node is final when it is taken from the queue,
    /// whatever the heuristic aims at, so a search backward from the stops of another search
    /// that aims at its start nodes gives that search the exact cost to go of each node it asks
    /// for, and grows only as far as it asks (the reverse resumable A* of D. Silver,
    /// "Cooperative Pathfinding", AIIDE 2005).
    pub fn begin<G: SearchGraph>(
        &mut self,
        graph: &G,
        sources: impl IntoIterator<Item = (u32, u64)>,
    ) {
        let pushes = self.start(graph, sources);
        self.pushes += pushes;
    }

    /// The least cost from the sources of [`SearchWork::begin`] to `v`, growing that search until
    /// `v` is taken from the queue; `None` when the queue empties first (no path). `graph` is the
    /// graph of `begin`: the search is a pure function of it and the sources, whatever the order
    /// of the calls.
    pub fn settle<G: SearchGraph>(&mut self, graph: &G, v: u32) -> Option<u64> {
        let closed = self.epoch | CLOSED;
        loop {
            let r = self.recs[v as usize];
            if r.epoch == closed {
                return Some(r.g);
            }
            let (_, e) = self.queue.pop()?;
            let r = &mut self.recs[e as usize];
            if r.epoch == closed {
                continue;
            }
            r.epoch = closed;
            let g = r.g;
            self.pops += 1;
            let (back, nback) = self.ancestors(graph, e);
            let pushes = self.expand(graph, e, g, &back[..nback]);
            self.pushes += pushes;
        }
    }

    /// Makes the records ready for a search of `graph` and puts `sources` in the queue; the
    /// pushes.
    fn start<G: SearchGraph>(
        &mut self,
        graph: &G,
        sources: impl IntoIterator<Item = (u32, u64)>,
    ) -> u64 {
        let n = graph.nodes();
        if self.recs.len() < n {
            self.recs.resize(n, FRESH);
        }
        if self.epoch == EPOCH_MAX {
            self.recs.iter_mut().for_each(|r| r.epoch = 0);
            self.epoch = 0;
        }
        self.epoch += 1;
        let epoch = self.epoch;
        self.queue.reset(graph.ring());
        let mut pushes = 0u64;
        for (v, c) in sources {
            let r = &mut self.recs[v as usize];
            if r.epoch == epoch && r.g <= c {
                continue;
            }
            *r = Rec {
                g: c,
                parent: NONE,
                epoch,
            };
            self.queue.push(c + graph.heuristic(v), v);
            pushes += 1;
        }
        pushes
    }

    /// Relaxes the edges of `e`, just closed at cost `g`; the pushes.
    #[inline]
    #[allow(
        clippy::many_single_char_names,
        reason = "the names of the paper: cost g, edge cost c, heuristic h, nodes e and u"
    )]
    fn expand<G: SearchGraph>(&mut self, graph: &G, e: u32, g: u64, back: &[u32]) -> u64 {
        let epoch = self.epoch;
        let closed = epoch | CLOSED;
        let mut pushes = 0;
        let (recs, queue) = (&mut self.recs, &mut self.queue);
        graph.edges(e, back, |u, c, h| {
            debug_assert_eq!(h, graph.heuristic(u), "the heuristic handed with an edge");
            // Consistent: `h(e) <= c + h(u)` on every edge.
            debug_assert!(
                graph.heuristic(e) <= c.saturating_add(h),
                "the heuristic is not consistent on an edge: {} > {c} + {h}",
                graph.heuristic(e)
            );
            let r = &mut recs[u as usize];
            if r.epoch == closed {
                return;
            }
            let ng = g + c;
            let fresh = r.epoch != epoch || ng < r.g;
            if fresh || (ng == r.g && e < r.parent) {
                *r = Rec {
                    g: ng,
                    parent: e,
                    epoch,
                };
                if fresh {
                    pushes += 1;
                    queue.push(ng + h, u);
                }
            }
        });
        pushes
    }

    /// The ancestors of `v` on the best path found to it that `graph` reads, nearest first, and
    /// how many.
    #[inline]
    fn ancestors<G: SearchGraph>(&self, graph: &G, v: u32) -> ([u32; MAX_BACK], usize) {
        let mut back = [NONE; MAX_BACK];
        let mut nback = 0;
        let want = graph.lookback(v).min(MAX_BACK);
        if want > 0 {
            let mut q = self.recs[v as usize].parent;
            while q != NONE && nback < want {
                back[nback] = q;
                nback += 1;
                q = self.recs[q as usize].parent;
            }
        }
        (back, nback)
    }

    /// The node before `v` on the path of the last search, or `None` at a start node.
    #[must_use]
    pub fn parent(&self, v: u32) -> Option<u32> {
        let p = self.recs[v as usize].parent;
        (p != NONE).then_some(p)
    }
}

#[cfg(test)]
#[allow(clippy::many_single_char_names, reason = "test code")]
mod tests {
    use super::{CANCEL_POPS, CLOSED, EPOCH_MAX, Found, Rec, SearchGraph, SearchWork};

    /// A graph from an edge list with stops and a heuristic per node.
    struct List {
        adj: Vec<Vec<(u32, u64)>>,
        stops: Vec<(u32, u64)>,
        h: Vec<u64>,
    }

    impl SearchGraph for List {
        fn nodes(&self) -> usize {
            self.adj.len()
        }
        fn ring(&self) -> usize {
            16
        }
        fn heuristic(&self, v: u32) -> u64 {
            self.h[v as usize]
        }
        fn stop(&self, v: u32, _back: &[u32]) -> Option<u64> {
            self.stops.iter().find(|x| x.0 == v).map(|x| x.1)
        }
        fn edges(&self, v: u32, _back: &[u32], mut f: impl FnMut(u32, u64, u64)) {
            for &(u, c) in &self.adj[v as usize] {
                f(u, c, self.h[u as usize]);
            }
        }
    }

    /// A line of `n` nodes, each with an edge to the next at cost 1 and no stop, so a search
    /// takes every node from the queue; `job` is cancelled when the `at`-th node is expanded.
    struct Line<'a> {
        n: u32,
        seen: std::cell::Cell<u64>,
        at: u64,
        job: &'a craft_kernel::Job,
    }

    impl SearchGraph for Line<'_> {
        fn nodes(&self) -> usize {
            self.n as usize
        }
        fn ring(&self) -> usize {
            16
        }
        fn heuristic(&self, _v: u32) -> u64 {
            0
        }
        fn stop(&self, _v: u32, _back: &[u32]) -> Option<u64> {
            None
        }
        fn edges(&self, v: u32, _back: &[u32], mut f: impl FnMut(u32, u64, u64)) {
            self.seen.set(self.seen.get() + 1);
            if self.seen.get() == self.at {
                self.job.cancel();
            }
            if v + 1 < self.n {
                f(v + 1, 1, 0);
            }
        }
    }

    #[test]
    fn a_cancel_in_the_middle_of_a_search_ends_it_at_the_next_look_of_the_interval() {
        let job = craft_kernel::Job::new(None);
        let g = Line {
            n: 100_000,
            seen: std::cell::Cell::new(0),
            at: 3000,
            job: &job,
        };
        let mut w = SearchWork::default();
        w.watch(Some(job.clone()));
        assert_eq!(w.run(&g, [(0, 0)]), None);
        assert!(w.aborted());
        // The cancel came while the 3000th node was expanded: the next look is at 3 intervals.
        assert_eq!(w.pops, 3 * CANCEL_POPS);
        // A search that starts after the cancel takes no node.
        assert_eq!(w.run(&g, [(0, 0)]), None);
        assert_eq!(w.pops, 3 * CANCEL_POPS);
    }

    #[test]
    fn a_search_that_is_not_cancelled_takes_every_node_and_is_not_aborted() {
        let job = craft_kernel::Job::new(None);
        let g = Line {
            n: 5000,
            seen: std::cell::Cell::new(0),
            at: u64::MAX,
            job: &job,
        };
        let mut w = SearchWork::default();
        w.watch(Some(job.clone()));
        assert_eq!(w.run(&g, [(0, 0)]), None);
        assert!(!w.aborted());
        assert_eq!(w.pops, 5000);
    }

    /// The least cost from `src` to each node, by relaxing every edge until nothing changes:
    /// the oracle shares no code with the search.
    fn bellman_ford(adj: &[Vec<(u32, u64)>], src: &[(u32, u64)]) -> Vec<u64> {
        let mut d = vec![u64::MAX; adj.len()];
        for &(s, c) in src {
            d[s as usize] = d[s as usize].min(c);
        }
        loop {
            let mut changed = false;
            for v in 0..adj.len() {
                if d[v] == u64::MAX {
                    continue;
                }
                for &(u, c) in &adj[v] {
                    if d[v] + c < d[u as usize] {
                        d[u as usize] = d[v] + c;
                        changed = true;
                    }
                }
            }
            if !changed {
                return d;
            }
        }
    }

    /// A fixed stream (splitmix64), so the test is the same on every run.
    fn stream(seed: u64) -> impl FnMut(u64) -> u64 {
        let mut s = seed;
        move |m| craft_core::rng::step(&mut s) % m
    }

    fn random_adj(r: &mut impl FnMut(u64) -> u64, n: usize, big: u64) -> Vec<Vec<(u32, u64)>> {
        let mut adj: Vec<Vec<(u32, u64)>> = vec![Vec::new(); n];
        for a in &mut adj {
            for _ in 0..4 {
                let u = u32::try_from(r(n as u64)).unwrap();
                let c = if r(10) == 0 { r(big) } else { r(16) };
                a.push((u, c));
            }
        }
        adj
    }

    fn reversed(adj: &[Vec<(u32, u64)>]) -> Vec<Vec<(u32, u64)>> {
        let mut out = vec![Vec::new(); adj.len()];
        for (v, a) in adj.iter().enumerate() {
            for &(u, c) in a {
                out[u as usize].push((u32::try_from(v).unwrap(), c));
            }
        }
        out
    }

    #[test]
    fn the_search_finds_the_least_cost_of_an_independent_oracle() {
        let mut r = stream(7);
        let mut w = SearchWork::default();
        for case in 0..200 {
            let n = usize::try_from(r(200)).unwrap() + 2;
            // Edges far beyond the ring go through the heap of the queue.
            let adj = random_adj(&mut r, n, if case % 2 == 0 { 64 } else { 100_000 });
            let src: Vec<(u32, u64)> = (0..=r(3))
                .map(|_| (u32::try_from(r(n as u64)).unwrap(), r(5)))
                .collect();
            let stop = u32::try_from(r(n as u64)).unwrap();
            let exact = bellman_ford(&adj, &src);
            let to_stop = bellman_ford(&reversed(&adj), &[(stop, 0)]);
            // The true distance to the stop is the tightest admissible heuristic; half of it a
            // loose one, and it must not change the cost.
            let h: Vec<u64> = to_stop
                .iter()
                .map(|&d| match (d == u64::MAX, case % 3) {
                    (true, _) | (_, 0) => 0,
                    (_, 1) => d / 2,
                    _ => d,
                })
                .collect();
            let g = List {
                adj: adj.clone(),
                stops: vec![(stop, 0)],
                h,
            };
            let f = w.run(&g, src.iter().copied());
            if exact[stop as usize] == u64::MAX {
                assert_eq!(f, None, "case {case}");
                continue;
            }
            let f = f.expect("reachable");
            assert_eq!(f.node, stop, "case {case}");
            assert_eq!(f.cost, exact[stop as usize], "case {case}");
            // The parents give a path of that cost.
            let (mut v, mut cost) = (stop, 0u64);
            while let Some(p) = w.parent(v) {
                let c = adj[p as usize]
                    .iter()
                    .filter(|e| e.0 == v)
                    .map(|e| e.1)
                    .min()
                    .expect("an edge");
                cost += c;
                v = p;
            }
            let start = src
                .iter()
                .filter(|s| s.0 == v)
                .map(|s| s.1)
                .min()
                .expect("a start");
            assert_eq!(cost + start, f.cost, "case {case}");
        }
    }

    #[test]
    fn a_search_within_a_limit_gives_up_at_it_and_finds_what_a_full_search_finds_below_it() {
        // A chain of 10 nodes, stop at the end: 10 nodes are taken from the queue.
        let g = List {
            adj: (0..10)
                .map(|v| if v < 9 { vec![(v + 1, 1)] } else { vec![] })
                .collect(),
            stops: vec![(9, 0)],
            h: vec![0; 10],
        };
        let mut w = SearchWork::default();
        assert_eq!(w.run_within(&g, [(0, 0)], 9), None);
        assert_eq!(w.pops, 9);
        let full = Some(Found { node: 9, cost: 9 });
        assert_eq!(w.run_within(&g, [(0, 0)], 10), Some(full));
        assert_eq!(w.run(&g, [(0, 0)]), full);
    }

    #[test]
    fn a_search_grown_on_demand_settles_each_node_at_its_least_cost_in_any_order() {
        let mut r = stream(13);
        let mut w = SearchWork::default();
        for case in 0..200 {
            let n = usize::try_from(r(150)).unwrap() + 2;
            let adj = random_adj(&mut r, n, if case % 2 == 0 { 64 } else { 100_000 });
            let src: Vec<(u32, u64)> = (0..=r(3))
                .map(|_| (u32::try_from(r(n as u64)).unwrap(), r(5)))
                .collect();
            let exact = bellman_ford(&adj, &src);
            // A consistent heuristic: none, or the true distance to a node, with the largest
            // finite one for the nodes that cannot reach it (their successors cannot either).
            let aim = u32::try_from(r(n as u64)).unwrap();
            let to_aim = bellman_ford(&reversed(&adj), &[(aim, 0)]);
            let far = to_aim.iter().filter(|&&d| d != u64::MAX).max().copied();
            let h: Vec<u64> = to_aim
                .iter()
                .map(|&d| match (case % 2, d) {
                    (0, _) => 0,
                    (_, u64::MAX) => far.unwrap_or(0),
                    _ => d,
                })
                .collect();
            let g = List {
                adj,
                stops: Vec::new(),
                h,
            };
            w.begin(&g, src.iter().copied());
            // The nodes asked for in a random order, some twice.
            for _ in 0..2 * n {
                let v = u32::try_from(r(n as u64)).unwrap();
                let want = (exact[v as usize] != u64::MAX).then_some(exact[v as usize]);
                assert_eq!(w.settle(&g, v), want, "case {case}, node {v}");
            }
        }
    }

    /// A graph whose price of stopping at node 3 depends on the node before it: 10 more after
    /// node 1. The route by 1 is cheaper to reach, the route by 2 cheaper to stop.
    struct Back;

    impl SearchGraph for Back {
        fn nodes(&self) -> usize {
            4
        }
        fn ring(&self) -> usize {
            16
        }
        fn heuristic(&self, _v: u32) -> u64 {
            0
        }
        fn lookback(&self, v: u32) -> usize {
            usize::from(v == 3)
        }
        fn stop(&self, v: u32, back: &[u32]) -> Option<u64> {
            (v == 3).then(|| if back.first() == Some(&1) { 10 } else { 0 })
        }
        fn edges(&self, v: u32, _back: &[u32], mut f: impl FnMut(u32, u64, u64)) {
            let adj: [&[(u32, u64)]; 4] = [&[(1, 1), (2, 1)], &[(3, 5)], &[(3, 6)], &[]];
            for &(u, c) in adj[v as usize] {
                f(u, c, 0);
            }
        }
    }

    #[test]
    fn the_price_of_a_stop_reads_the_path_found_to_its_node() {
        let mut w = SearchWork::default();
        let found = w.run(&Back, [(0, 0)]).unwrap();
        // The node keeps the path by 1 (cost 6 against 7); its stop reads that path.
        assert_eq!(w.parent(found.node), Some(1));
        assert_eq!(found.cost, 6 + 10);
    }

    #[test]
    fn it_stops_at_the_cheapest_stop_with_its_stop_cost_counted() {
        // 0 -1-> 1 -1-> 2; stopping at 1 costs 5, at 2 nothing: 2 is cheaper though further.
        let g = List {
            adj: vec![vec![(1, 1)], vec![(2, 1)], vec![]],
            stops: vec![(1, 5), (2, 0)],
            h: vec![0; 3],
        };
        let mut w = SearchWork::default();
        assert_eq!(w.run(&g, [(0, 0)]), Some(Found { node: 2, cost: 2 }));
    }

    #[test]
    fn among_equal_costs_a_node_keeps_the_smaller_parent() {
        // Two paths of cost 2 into node 3, through 1 and through 2.
        let g = List {
            adj: vec![vec![(2, 1), (1, 1)], vec![(3, 1)], vec![(3, 1)], vec![]],
            stops: vec![(3, 0)],
            h: vec![0; 4],
        };
        let mut w = SearchWork::default();
        w.run(&g, [(0, 0)]).expect("found");
        assert_eq!(w.parent(3), Some(1));
    }

    #[test]
    fn a_state_is_sixteen_bytes() {
        assert_eq!(std::mem::size_of::<Rec>(), 16);
    }

    #[test]
    fn the_epochs_wrap_without_a_stale_state_surviving() {
        // 0 -1-> 1 -1-> 2 -1-> 3, stop at 3. Before the wrap the records hold what an old search
        // number 1 left: node 1 closed and node 2 open with a cost of zero, parent 3. The wrap
        // brings the number 1 again; if those records survived, node 1 would be skipped and node
        // 2 would keep its cost and parent.
        let g = List {
            adj: vec![vec![(1, 1)], vec![(2, 1)], vec![(3, 1)], vec![]],
            stops: vec![(3, 0)],
            h: vec![0; 4],
        };
        let mut w = SearchWork {
            epoch: EPOCH_MAX - 1,
            ..SearchWork::default()
        };
        assert_eq!(w.run(&g, [(0, 0)]), Some(Found { node: 3, cost: 3 }));
        assert_eq!(w.epoch, EPOCH_MAX);
        w.recs[1] = Rec {
            g: 0,
            parent: 0,
            epoch: 1 | CLOSED,
        };
        w.recs[2] = Rec {
            g: 0,
            parent: 3,
            epoch: 1,
        };
        assert_eq!(w.run(&g, [(0, 0)]), Some(Found { node: 3, cost: 3 }));
        assert_eq!(w.epoch, 1);
        assert_eq!(w.parent(3), Some(2));
        assert_eq!(w.parent(2), Some(1));
        assert_eq!(w.parent(1), Some(0));
    }

    #[test]
    fn a_work_kept_from_a_larger_graph_gives_the_result_of_a_new_one() {
        let mut r = stream(11);
        let mut kept = SearchWork::default();
        // A big graph first, so the kept records are longer and dirty.
        let big = List {
            adj: random_adj(&mut r, 300, 64),
            stops: vec![(5, 0)],
            h: vec![0; 300],
        };
        kept.run(&big, [(0, 0)]);
        for case in 0..50 {
            let n = usize::try_from(r(60)).unwrap() + 2;
            let adj = random_adj(&mut r, n, 64);
            let stop = u32::try_from(r(n as u64)).unwrap();
            let g = List {
                adj,
                stops: vec![(stop, 0)],
                h: vec![0; n],
            };
            let mut fresh = SearchWork::default();
            let (a, b) = (kept.run(&g, [(0, 0)]), fresh.run(&g, [(0, 0)]));
            assert_eq!(a, b, "case {case}");
            if let Some(f) = a {
                let (mut x, mut y) = (f.node, f.node);
                while let (Some(p), Some(q)) = (kept.parent(x), fresh.parent(y)) {
                    assert_eq!(p, q, "case {case}");
                    (x, y) = (p, q);
                }
            }
        }
    }

    #[test]
    fn a_second_search_on_the_same_work_does_not_see_the_first() {
        let g = List {
            adj: vec![vec![(1, 3)], vec![(0, 3)]],
            stops: vec![(1, 0)],
            h: vec![0; 2],
        };
        let mut w = SearchWork::default();
        assert_eq!(w.run(&g, [(0, 0)]), Some(Found { node: 1, cost: 3 }));
        assert_eq!(w.run(&g, [(1, 7)]), Some(Found { node: 1, cost: 7 }));
        assert_eq!(w.parent(1), None);
    }
}
