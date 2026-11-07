//! 3D maze routing of one net inside a box: A* (P. E. Hart, N. J. Nilsson, B. Raphael, "A
//! Formal Basis for the Heuristic Determination of Minimum Cost Paths", IEEE TSSC 1968, doi
//! 10.1109/TSSC.1968.300136) over integer costs with a bucket queue (R. B. Dial, "Algorithm
//! 360: Shortest-Path Forest with Topological Ordering", CACM 1969, doi 10.1145/363269.363610).
//!
//! **Graph.** The nodes are the `GCell`s of the box on every routing layer; no graph is built,
//! the neighbours of a node come from its index. A wire step goes from the centre of a `GCell`
//! to the centre of its neighbour along the layer's direction and costs the length it puts
//! into each of the two `GCell`s times their multiplier of the [`CostModel`]; a via goes one
//! layer up or down in the same `GCell` and costs [`CostModel::via`]. Costs are the costs of
//! the pattern router shifted right by [`MazeUnits::shift`] bits, so that a wire step through
//! an empty `GCell` costs about 16. The queue is a ring of buckets over the keys from the
//! current one (a power of two above twice the largest step, at most 4096) plus a heap for the
//! keys beyond the ring, so the order stays exact whatever the step.
//!
//! **Multi-source, multi-sink.** The tree grows one pin at a time, as the adaptive maze of
//! NTHU-Route 2.0 (Y.-J. Chang, Y.-T. Lee, J.-R. Gao, P.-C. Wu, T.-C. Wang, "NTHU-Route 2.0: A
//! Robust Global Router for Modern Designs", IEEE TCAD 2010, doi 10.1109/TCAD.2010.2061590).
//! The first search starts at the `GCell` of pin 0 on every layer, at the cost of the via
//! stack from the pin layer. Each later search starts from the nodes of the tree whose
//! heuristic is within 8 cheapest steps of the least, at cost 0. A search aims at the
//! unconnected pin nearest to the pin connected last (above 1024 pins, at the first in column,
//! row order) and stops at the first `GCell` of any unconnected pin it reaches, where the via
//! stack down to the pin layer is added before it may stop. A pin `GCell` that a path crosses
//! is connected. The stack of every pin from the lowest routing layer up to the route is
//! stored as vias.
//!
//! **Search area.** Each search of a net stays inside the box of its start nodes and its aimed
//! pin grown by a margin, so a net of many pins costs the searches between neighbouring pins and
//! not its whole box per pin: a bound per connection like NCTU-GR's maze (W.-H. Liu, W.-C. Kao,
//! Y.-L. Li, K.-Y. Chao, DAC 2010), which bounds the length of a two-pin path. A search area always holds a path, because every `GCell` connects to its neighbours through
//! the layers.
//!
//! **Heuristic.** The distance to the aimed pin `GCell`, as the sum of the cheapest step costs
//! along each axis from prefix sums over the `GCell` centres ([`MazeUnits`]), never a constant
//! pitch. Every step costs at least its cheapest form, so the heuristic is admissible and
//! consistent and a two-pin search returns a least-cost path (tested against Dijkstra).
//!
//! **Ties.** Among equal costs a node keeps the parent with the smaller node index; the queue
//! pops the last pushed node of a bucket first. The route is a pure function of the net, the
//! box and the costs.
//!
//! **Memory.** Per node of the box 24 bytes (cost, parent, two epochs, tree mark) plus 8 per
//! `GCell` of the box for the pin marks, kept per task and reused by epoch counters, never
//! cleared; the ring of the queue (at most 4096 buckets, a reset clears only the buckets it
//! used) and the queue entries of the search.

#![allow(
    clippy::many_single_char_names,
    reason = "the notation of the search: nodes, layers, costs and the work"
)]

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use crate::cost::{CostModel, UNIT};
use crate::grid::{GIdx, Leg, RouteGrid};
use crate::pattern::{DpCtx, GridRun, LengthWork, NetLengths, push_splits, union_runs};

/// A via of a route between routing layers: from `layer` to `layer + 1` in `GCell` `(x, y)`.
/// 6 bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GVia {
    /// The lower layer.
    pub layer: u8,
    /// The column.
    pub x: GIdx,
    /// The row.
    pub y: GIdx,
}

/// A box of `GCell`s, corners included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MazeBox {
    /// The lowest column and row.
    pub lo: (GIdx, GIdx),
    /// The highest column and row.
    pub hi: (GIdx, GIdx),
}

impl MazeBox {
    /// The box of `cells` grown by `margin` `GCell`s on every side, inside the grid.
    #[must_use]
    pub fn around(cells: &[(GIdx, GIdx)], margin: GIdx, grid: &RouteGrid) -> MazeBox {
        let mut lo = (GIdx::MAX, GIdx::MAX);
        let mut hi = (0, 0);
        for &(i, j) in cells {
            lo = (lo.0.min(i), lo.1.min(j));
            hi = (hi.0.max(i), hi.1.max(j));
        }
        if cells.is_empty() {
            lo = (0, 0);
        }
        let g = grid.tiles();
        let top = |n: usize| GIdx::try_from(n.saturating_sub(1)).unwrap_or(GIdx::MAX);
        MazeBox {
            lo: (lo.0.saturating_sub(margin), lo.1.saturating_sub(margin)),
            hi: (
                hi.0.saturating_add(margin).min(top(g.nx())),
                hi.1.saturating_add(margin).min(top(g.ny())),
            ),
        }
    }

    /// The columns and rows.
    #[must_use]
    pub fn size(&self) -> (usize, usize) {
        (
            usize::from(self.hi.0 - self.lo.0) + 1,
            usize::from(self.hi.1 - self.lo.1) + 1,
        )
    }

    /// The nodes of the box on `layers` layers.
    #[must_use]
    pub fn nodes(&self, layers: usize) -> u64 {
        let (w, h) = self.size();
        (w * h * layers) as u64
    }
}

/// The units of the maze on one grid and cost: the shift from pattern costs to maze costs,
/// the via cost, the ring size of the queue and the prefix sums of the cheapest step per axis.
#[derive(Clone, Debug)]
pub struct MazeUnits {
    shift: u32,
    via: u64,
    ring: usize,
    /// Per axis: the cheapest cost of the steps from `GCell` 0 to `GCell` `k`, and the halves
    /// of each `GCell` below and above its centre.
    pre: [Vec<u64>; 2],
    below: [Vec<i64>; 2],
    above: [Vec<i64>; 2],
    max_unit: u32,
}

/// The aim of the shift: an empty `GCell` step costs about this much.
const STEP_UNITS: u64 = 16;

/// The most buckets of the queue's ring.
const RING_MAX: u64 = 1 << 12;

/// The pins of a net up to which each search aims at the unconnected pin nearest to the pin
/// connected last; above it, at the first unconnected pin in column, row order (the cost of the
/// choice is the square of the pins).
const NEAREST_MAX: usize = 1024;

/// The tree nodes that start a search are those whose heuristic is within this many cheapest
/// steps of the least one.
const SOURCE_SLACK: u64 = 8;

impl MazeUnits {
    /// The units of `grid` under `cost`.
    #[must_use]
    pub fn new(grid: &RouteGrid, cost: &dyn CostModel) -> MazeUnits {
        let g = grid.tiles();
        let n = [g.nx(), g.ny()];
        let centre = |a: usize, c: usize| {
            let c = GIdx::try_from(c).unwrap_or(GIdx::MAX);
            if a == 0 {
                grid.centre_x(c)
            } else {
                grid.centre_y(c)
            }
        };
        let mut below: [Vec<i64>; 2] = [Vec::new(), Vec::new()];
        let mut above: [Vec<i64>; 2] = [Vec::new(), Vec::new()];
        let mut min_step = i64::MAX;
        let mut max_step = 1_i64;
        for a in 0..2 {
            let ax = g.axis()[a];
            for c in 0..n[a] {
                let m = centre(a, c);
                below[a].push(m - ax.start(c));
                above[a].push(ax.start(c) + ax.len(c) - m);
            }
            for c in 1..n[a] {
                let d = centre(a, c) - centre(a, c - 1);
                min_step = min_step.min(d);
                max_step = max_step.max(d);
            }
        }
        if min_step == i64::MAX {
            min_step = 1;
        }
        let base = min_step.max(1).unsigned_abs() * u64::from(UNIT);
        let shift = if base >= 2 * STEP_UNITS {
            (base / STEP_UNITS).ilog2()
        } else {
            0
        };
        let pre = [0, 1].map(|a| {
            let mut v = vec![0_u64; n[a]];
            for c in 1..n[a] {
                let d = (centre(a, c) - centre(a, c - 1)).max(0).unsigned_abs();
                v[c] = v[c - 1] + ((d * u64::from(UNIT)) >> shift);
            }
            v
        });
        let via = cost.via() >> shift;
        // The ring covers the largest step up to RING_MAX buckets; a key beyond the ring waits
        // in the heap of the queue, so the order stays exact whatever the step.
        let step = (cost.max_step(max_step) >> shift) + 1;
        let layers = grid.layers() as u64;
        let span = (2 * step.max(via) + layers * via + 2).min(RING_MAX);
        let ring = usize::try_from(span.next_power_of_two()).unwrap_or(usize::MAX);
        MazeUnits {
            shift,
            via,
            ring,
            pre,
            below,
            above,
            max_unit: cost.max_unit(),
        }
    }

    /// The right shift from pattern costs to maze costs.
    #[must_use]
    pub fn shift(&self) -> u32 {
        self.shift
    }

    /// The cost of one via level in maze units.
    #[must_use]
    pub fn via(&self) -> u64 {
        self.via
    }

    /// The buckets of the queue's ring.
    #[must_use]
    pub fn ring(&self) -> usize {
        self.ring
    }

    /// The mean cheapest wire step, in maze units.
    fn step(&self) -> u64 {
        let p = &self.pre[0];
        let n = p.len().saturating_sub(1).max(1) as u64;
        (p.last().copied().unwrap_or(0) / n).max(1)
    }

    /// The heuristic from column `x`, row `y` to the box `t`.
    fn h(&self, x: usize, y: usize, t: MazeBox) -> u64 {
        let d = |a: usize, v: usize, lo: GIdx, hi: GIdx| {
            let (lo, hi) = (usize::from(lo), usize::from(hi));
            let p = &self.pre[a];
            if v < lo {
                p[lo] - p[v]
            } else if v > hi {
                p[v] - p[hi]
            } else {
                0
            }
        };
        d(0, x, t.lo.0, t.hi.0) + d(1, y, t.lo.1, t.hi.1)
    }
}

/// What one maze route cost.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MazeStats {
    /// Nodes taken from the queue.
    pub pops: u64,
    /// Wire steps whose multiplier was held at the cost model's largest.
    pub saturated: u64,
}

/// The bucket queue: a ring of `ring` buckets over the keys `cur .. cur + ring`, and a heap
/// for the keys beyond it (the start nodes of a search, which may lie far apart).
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

    fn slot(&self, f: u64) -> usize {
        // The ring size is a power of two.
        usize::try_from(f % self.ring.len() as u64).unwrap_or(0)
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

/// The working memory of [`route_net`], kept per thread: see the module docs for its size.
#[derive(Debug, Default)]
pub struct MazeWork {
    g: Vec<u64>,
    parent: Vec<u32>,
    seen: Vec<u32>,
    closed: Vec<u32>,
    tree: Vec<u32>,
    /// Per `GCell` of the box: the epoch at which it is an unconnected pin, and its pin.
    target: Vec<u32>,
    pin: Vec<u32>,
    epoch: u32,
    net: u32,
    queue: Dial,
    nodes: Vec<u32>,
    path: Vec<u32>,
    pins: Vec<(GIdx, GIdx)>,
    done: Vec<bool>,
}

impl MazeWork {
    fn grow(&mut self, n: usize, cells: usize) {
        if self.g.len() < n {
            self.g.resize(n, 0);
            self.parent.resize(n, NONE);
            self.seen.resize(n, 0);
            self.closed.resize(n, 0);
            self.tree.resize(n, 0);
        }
        if self.target.len() < cells {
            self.target.resize(cells, 0);
            self.pin.resize(cells, 0);
        }
    }

    fn next_epoch(&mut self) -> u32 {
        if self.epoch == u32::MAX {
            self.seen.iter_mut().for_each(|x| *x = 0);
            self.closed.iter_mut().for_each(|x| *x = 0);
            self.target.iter_mut().for_each(|x| *x = 0);
            self.epoch = 0;
        }
        self.epoch += 1;
        self.epoch
    }

    fn next_net(&mut self) -> u32 {
        if self.net == u32::MAX {
            self.tree.iter_mut().for_each(|x| *x = 0);
            self.net = 0;
        }
        self.net += 1;
        self.net
    }
}

/// Routes one net by the module docs: its pin `GCell`s `pins` (pin 0 first, repeats allowed)
/// inside the box of `area`, each search within the margin of `area` around its start nodes and
/// its aim, with the costs of `ctx` (demand and history included) in `units`. Writes the route to `runs` (merged per layer and row or column) and `vias`, both sorted, cleared
/// first. A net whose pins share one `GCell` has an empty route.
///
/// # Panics
/// Never for a box with fewer than 2^31 nodes; the caller bounds boxes by
/// `route.maze.max_nodes`.
#[allow(
    clippy::too_many_lines,
    reason = "the searches, the tree and the conversion of one net in one place"
)]
pub fn route_net(
    ctx: &DpCtx<'_>,
    units: &MazeUnits,
    area: (MazeBox, GIdx),
    pins: &[(GIdx, GIdx)],
    w: &mut MazeWork,
    runs: &mut Vec<GridRun>,
    vias: &mut Vec<GVia>,
) -> MazeStats {
    let (bx, search_margin) = area;
    let margin = usize::from(search_margin);
    runs.clear();
    vias.clear();
    let mut stats = MazeStats::default();
    let grid = ctx.grid;
    let nl = grid.layers();
    let (bw, bh) = bx.size();
    let cells = bw * bh;
    let n = cells * nl;
    w.grow(n, cells);
    w.pins.clear();
    w.pins.extend_from_slice(pins);
    let Some(&root) = pins.first() else {
        return stats;
    };
    w.pins.sort_unstable();
    w.pins.dedup();
    if w.pins.len() < 2 {
        return stats;
    }
    w.done.clear();
    w.done.resize(w.pins.len(), false);
    if let Ok(k) = w.pins.binary_search(&root) {
        w.done[k] = true;
    }
    let net = w.next_net();
    w.nodes.clear();
    w.path.clear();
    let (x0, y0) = (usize::from(bx.lo.0), usize::from(bx.lo.1));
    let cell_of = |v: usize| (v % cells % bw, v % cells / bw, v / cells);
    let tg = grid.tiles();
    let tile = |x: usize, y: usize| tg.index(x0 + x, y0 + y);
    let stack = |l: usize| {
        let d = i64::try_from(l).unwrap_or(i64::MAX) - i64::from(ctx.pin_layer);
        d.max(0).unsigned_abs() * units.via
    };
    let unit = |l: usize, t: usize, stats: &mut MazeStats| {
        let u = ctx.unit(l, t);
        if u >= units.max_unit {
            stats.saturated += 1;
        }
        u64::from(u)
    };
    let mut first = true;
    // The pin connected last; the next search aims at the unconnected pin nearest to it.
    let mut last = root;
    let reach = SOURCE_SLACK * units.step();
    loop {
        // The pins left: every one stops a search; the nearest to the last one is the aim.
        let epoch = w.next_epoch();
        let mut aim: Option<((GIdx, GIdx), u32)> = None;
        let near = w.pins.len() <= NEAREST_MAX;
        for (k, &(i, j)) in w.pins.iter().enumerate() {
            if w.done[k] {
                continue;
            }
            let c = (usize::from(j) - y0) * bw + (usize::from(i) - x0);
            w.target[c] = epoch;
            w.pin[c] = u32::try_from(k).unwrap_or(u32::MAX);
            let d = if near {
                u32::from(i.abs_diff(last.0)) + u32::from(j.abs_diff(last.1))
            } else {
                0
            };
            if aim.is_none_or(|(_, best)| d < best) {
                aim = Some(((i, j), d));
            }
        }
        let Some((aim, _)) = aim else {
            break;
        };
        let tbox = MazeBox { lo: aim, hi: aim };
        w.queue.reset(units.ring);
        let h = |x: usize, y: usize| units.h(x0 + x, y0 + y, tbox);
        // The area of this search, in columns and rows of the box.
        let (ax, ay) = (usize::from(aim.0) - x0, usize::from(aim.1) - y0);
        let mut lim = (ax, ay, ax, ay);
        let mut hold = |x: usize, y: usize| {
            lim = (lim.0.min(x), lim.1.min(y), lim.2.max(x), lim.3.max(y));
        };
        if first {
            let (x, y) = (usize::from(root.0) - x0, usize::from(root.1) - y0);
            hold(x, y);
            for l in 0..nl {
                let v = l * cells + y * bw + x;
                w.g[v] = stack(l);
                w.parent[v] = NONE;
                w.seen[v] = epoch;
                w.queue
                    .push(w.g[v] + h(x, y), u32::try_from(v).unwrap_or(0));
            }
        } else {
            // The tree nodes near the aim start the search: those within `reach` of the
            // nearest. A start node far away would take a longer path to the aim.
            let hmin = w
                .nodes
                .iter()
                .map(|&v| {
                    let (x, y, _) = cell_of(v as usize);
                    h(x, y)
                })
                .min()
                .unwrap_or(0);
            for &v in &w.nodes {
                let vu = v as usize;
                let (x, y, _) = cell_of(vu);
                let hv = h(x, y);
                if hv > hmin + reach {
                    continue;
                }
                hold(x, y);
                w.g[vu] = 0;
                w.parent[vu] = NONE;
                w.seen[vu] = epoch;
                w.queue.push(hv, v);
            }
        }
        first = false;
        let lim = (
            lim.0.saturating_sub(margin),
            lim.1.saturating_sub(margin),
            lim.2.saturating_add(margin).min(bw - 1),
            lim.3.saturating_add(margin).min(bh - 1),
        );
        let mut found = None;
        while let Some((_, e)) = w.queue.pop() {
            if e & STOP != 0 {
                found = Some((e & !STOP) as usize);
                break;
            }
            let v = e as usize;
            if w.closed[v] == epoch {
                continue;
            }
            w.closed[v] = epoch;
            stats.pops += 1;
            let g = w.g[v];
            let (x, y, l) = cell_of(v);
            if w.target[y * bw + x] == epoch {
                w.queue.push(g + stack(l), e | STOP);
            }
            let relax = |w: &mut MazeWork, u: usize, ng: u64, hu: u64| {
                if w.closed[u] == epoch {
                    return;
                }
                let fresh = w.seen[u] != epoch || ng < w.g[u];
                if fresh || (ng == w.g[u] && e < w.parent[u]) {
                    w.seen[u] = epoch;
                    w.g[u] = ng;
                    w.parent[u] = e;
                    if fresh {
                        w.queue.push(ng + hu, u32::try_from(u).unwrap_or(0));
                    }
                }
            };
            // Wire steps along the layer's direction.
            let hz = grid.horizontal(l);
            let (a, pos, min, max) = if hz {
                (0, x, lim.0, lim.2)
            } else {
                (1, y, lim.1, lim.3)
            };
            let here = if hz { x0 + x } else { y0 + y };
            let t0 = tile(x, y);
            for up in [false, true] {
                if (!up && pos <= min) || (up && pos >= max) {
                    continue;
                }
                let (nx, ny) = match (hz, up) {
                    (true, false) => (x - 1, y),
                    (true, true) => (x + 1, y),
                    (false, false) => (x, y - 1),
                    (false, true) => (x, y + 1),
                };
                let there = if up { here + 1 } else { here - 1 };
                let (da, db) = if up {
                    (units.above[a][here], units.below[a][there])
                } else {
                    (units.below[a][here], units.above[a][there])
                };
                let t1 = tile(nx, ny);
                let c = (da.max(0).unsigned_abs() * unit(l, t0, &mut stats)
                    + db.max(0).unsigned_abs() * unit(l, t1, &mut stats))
                    >> units.shift;
                let u = l * cells + ny * bw + nx;
                relax(w, u, g + c, h(nx, ny));
            }
            // Vias.
            if l + 1 < nl {
                relax(w, v + cells, g + units.via, h(x, y));
            }
            if l > 0 {
                relax(w, v - cells, g + units.via, h(x, y));
            }
        }
        let Some(t) = found else {
            // Unreachable: every node of the box connects to every other.
            break;
        };
        // The path back to the tree; it joins the tree and connects the pins it crosses.
        let mut v = t;
        loop {
            w.path.push(u32::try_from(v).unwrap_or(0));
            if w.tree[v] != net {
                w.tree[v] = net;
                w.nodes.push(u32::try_from(v).unwrap_or(0));
            }
            let (x, y, _) = cell_of(v);
            if w.target[y * bw + x] == epoch {
                let k = w.pin[y * bw + x] as usize;
                if !w.done[k] && v == t {
                    last = w.pins[k];
                }
                w.done[k] = true;
            }
            let p = w.parent[v];
            if p == NONE {
                break;
            }
            v = p as usize;
        }
        w.path.push(NONE);
    }
    // The steps of the paths into runs and vias.
    let gidx = |v: usize| GIdx::try_from(v).unwrap_or(GIdx::MAX);
    for k in 1..w.path.len() {
        let (a, b) = (w.path[k - 1], w.path[k]);
        if a == NONE || b == NONE {
            continue;
        }
        let (xa, ya, la) = cell_of(a as usize);
        let (xb, yb, lb) = cell_of(b as usize);
        let (xa, ya, xb, yb) = (x0 + xa, y0 + ya, x0 + xb, y0 + yb);
        let layer = u8::try_from(la.min(lb)).unwrap_or(u8::MAX);
        if la != lb {
            vias.push(GVia {
                layer,
                x: gidx(xa),
                y: gidx(ya),
            });
        } else if grid.horizontal(la) {
            runs.push(GridRun {
                layer,
                line: gidx(ya),
                lo: gidx(xa.min(xb)),
                hi: gidx(xa.max(xb)),
            });
        } else {
            runs.push(GridRun {
                layer,
                line: gidx(xa),
                lo: gidx(ya.min(yb)),
                hi: gidx(ya.max(yb)),
            });
        }
    }
    crate::pattern::merge_runs(runs);
    // The stack of each pin from the lowest routing layer up to the lowest layer of the route
    // in its GCell, as vias: a search may start or stop on any layer at the price of the
    // stack, so the stack is part of the route whatever layer it reached.
    for &c in &w.pins {
        if let Some(top) = lowest_at(grid, runs, vias, c) {
            for l in 0..top {
                vias.push(GVia {
                    layer: l,
                    x: c.0,
                    y: c.1,
                });
            }
        }
    }
    vias.sort_unstable();
    vias.dedup();
    stats
}

/// The leg of `run` from `GCell` centre to `GCell` centre.
#[must_use]
pub fn run_leg(grid: &RouteGrid, run: &GridRun) -> Leg {
    let (a, b) = if grid.horizontal(usize::from(run.layer)) {
        (grid.centre_x(run.lo), grid.centre_x(run.hi))
    } else {
        (grid.centre_y(run.lo), grid.centre_y(run.hi))
    };
    Leg::new(run.layer, run.line, a, b)
}

/// Calls `f(layer, tile, length)` for every piece of the demand of a route in wires and vias:
/// the length of each run inside each `GCell` it crosses, centre to centre. Vias put no demand.
pub fn for_wire_demand(grid: &RouteGrid, runs: &[GridRun], mut f: impl FnMut(usize, usize, i64)) {
    for r in runs {
        let leg = run_leg(grid, r);
        grid.walk(&leg, |t, len| f(usize::from(r.layer), t, len));
    }
}

/// The lowest layer of the route at `GCell` `(x, y)`: of the runs that cover it and the vias
/// in it.
fn lowest_at(
    grid: &RouteGrid,
    runs: &[GridRun],
    vias: &[GVia],
    (x, y): (GIdx, GIdx),
) -> Option<u8> {
    let mut lo: Option<u8> = None;
    let mut keep = |l: u8| lo = Some(lo.map_or(l, |m| m.min(l)));
    for r in runs {
        let (line, along) = if grid.horizontal(usize::from(r.layer)) {
            (y, x)
        } else {
            (x, y)
        };
        if r.line == line && r.lo <= along && along <= r.hi {
            keep(r.layer);
        }
    }
    for v in vias {
        if (v.x, v.y) == (x, y) {
            keep(v.layer);
        }
    }
    lo
}

/// The lengths of a route in wires and vias (a maze route) into `out`, by the rule of a stored
/// global route: every wire runs between `GCell` centres, so the wire length per layer equals
/// the length between `GCell` centres; the vias are the via levels of the route plus, at each
/// pin `GCell` of `pins`, the stack from the pin layer up to the lowest layer of the route
/// there; the straight runs are split where a via meets their layer inside them.
pub fn wire_lengths(
    grid: &RouteGrid,
    runs: &[GridRun],
    vias: &[GVia],
    pins: &[(GIdx, GIdx)],
    pin_layer: i32,
    out: &mut NetLengths,
    w: &mut LengthWork,
) {
    let nl = grid.layers();
    out.length.clear();
    out.length.resize(nl, 0);
    out.grid.clear();
    out.grid.resize(nl, 0);
    out.vias = vias.len() as u64;
    w.splits.clear();
    for v in vias {
        let l = i32::from(v.layer);
        push_splits(grid, &mut w.splits, (v.x, v.y), l, l + 1);
    }
    let mut seen: Vec<(GIdx, GIdx)> = pins.to_vec();
    seen.sort_unstable();
    seen.dedup();
    if !runs.is_empty() || !vias.is_empty() {
        for &c in &seen {
            if let Some(l) = lowest_at(grid, runs, vias, c) {
                let top = i32::from(l);
                if top > pin_layer {
                    out.vias += u64::from((top - pin_layer).unsigned_abs());
                    push_splits(grid, &mut w.splits, c, pin_layer, top);
                }
            }
        }
    }
    w.runs.clear();
    w.runs.extend_from_slice(runs);
    out.runs = union_runs(grid, &mut w.runs, &mut w.splits, &mut out.grid);
    out.length.copy_from_slice(&out.grid);
}
