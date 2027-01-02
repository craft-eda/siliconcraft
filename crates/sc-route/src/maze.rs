//! 3D maze routing of one net inside a box, on the search of [`crate::search`].
//!
//! **Graph.** The nodes are the `GCell`s of the box on every routing layer; no graph is built,
//! the neighbours of a node come from its index. A wire step goes from the centre of a `GCell`
//! to the centre of its neighbour along the layer's direction and costs its length times the
//! multiplier of the edge it crosses ([`CostModel`]); a via goes one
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
//! heuristic is within 8 cheapest steps of the least, at cost 0, found by block of the tree
//! so that a search does not look at the whole tree. A search aims at the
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
//! pitch. A search that takes more nodes than its area has `GCell`s gives up and runs again with
//! the larger of that distance and the least cost to the `GCell` of any stop on the plane of
//! the area (`Plane`: one node per `GCell`, each edge the cheapest wire step between the two
//! `GCell`s on any layer, vias free), from a search backward from the stops that grows only as
//! far as the search asks ([`SearchWork::settle`]); it counts the overflowed edges a path must
//! cross, which the distance prices as free, so the search does not flood the plateau of free
//! steps below their price. Both are consistent, so the larger is; a two-pin search returns a
//! least-cost path (tested against Dijkstra), and a search of many stops ends at the stop of
//! least cost plus the larger of its stack and its distance to the aim, with either estimate.
//! The backward search reads multipliers as the search does, and records them as read.
//!
//! **Ties.** Among equal costs a node keeps the parent with the smaller node index; the queue
//! pops the last pushed node of a bucket first. The route is a pure function of the net, the
//! box and the costs.
//!
//! **Memory.** Per node of the box 24 bytes (20 in the search, tree mark) plus 28 per `GCell` of
//! the box for the pin marks (8) and the backward search of the estimate (20), kept per task
//! and reused by epoch counters, never cleared; the rings of the queues (at most 4096 buckets,
//! a reset clears only the buckets it used) and the queue entries of the searches.

#![allow(
    clippy::many_single_char_names,
    reason = "the notation of the search: nodes, layers, costs and the work"
)]

use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use craft_api::diag::Diagnostic;
use craft_kernel::try_map;
use rustc_hash::FxHashMap;

use crate::connection::Kept;
use crate::cost::CostModel;
use crate::grid::{GIdx, Leg, RouteGrid};
use crate::pattern::{
    DpCtx, GridRun, LengthWork, NetLengths, add_via_levels, push_splits, union_runs,
};
use crate::search::{RING_MAX, SearchGraph, SearchWork};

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

    /// The smallest box that holds both.
    #[must_use]
    pub fn union(self, o: MazeBox) -> MazeBox {
        MazeBox {
            lo: (self.lo.0.min(o.lo.0), self.lo.1.min(o.lo.1)),
            hi: (self.hi.0.max(o.hi.0), self.hi.1.max(o.hi.1)),
        }
    }

    /// The box grown by `margin` `GCell`s on every side, inside the grid.
    #[must_use]
    pub fn grown(self, margin: GIdx, grid: &RouteGrid) -> MazeBox {
        MazeBox::around(&[self.lo, self.hi], margin, grid)
    }

    /// Whether `GCell` `c` lies in the box.
    #[must_use]
    pub fn holds(&self, c: (GIdx, GIdx)) -> bool {
        (self.lo.0..=self.hi.0).contains(&c.0) && (self.lo.1..=self.hi.1).contains(&c.1)
    }

    /// How far the box reaches beyond `inner` on its farthest side, in `GCell`s; 0 when it does
    /// not.
    #[must_use]
    pub fn reach(&self, inner: MazeBox) -> GIdx {
        [
            inner.lo.0.saturating_sub(self.lo.0),
            inner.lo.1.saturating_sub(self.lo.1),
            self.hi.0.saturating_sub(inner.hi.0),
            self.hi.1.saturating_sub(inner.hi.1),
        ]
        .into_iter()
        .max()
        .unwrap_or(0)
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
    /// The horizontal layers, then the vertical ones.
    axis_layers: [Vec<usize>; 2],
    /// The multiplier of every tile and layer under the demand now, when the units were made
    /// with [`MazeUnits::with_cache`].
    cache: Option<Arc<UnitCache>>,
}

/// The tiles per task when the cache of multipliers is filled.
const CACHE_GRAIN: usize = 1 << 14;

/// The multiplier of each tile and layer, as `DpCtx::unit` gives it for the demand and history
/// of the iteration: a search reads a multiplier several times per node it takes from the
/// queue, and the demand changes only where a route is taken out or added, so the value is
/// kept and made again there ([`MazeUnits::refresh`]). With it the least multiplier of each tile
/// over the horizontal layers and over the vertical layers, which the estimate reads for a step
/// on the plane ([`Plane`]). 4 bytes per tile and layer and 8 per tile.
#[derive(Debug)]
struct UnitCache {
    tiles: usize,
    v: Vec<AtomicU32>,
    /// Per tile the least of `v` over the horizontal layers, then per tile over the vertical
    /// ones.
    least: Vec<AtomicU32>,
}

impl UnitCache {
    /// Makes the least multiplier of tile `t` over the layers `layers` (of axis `a`) again.
    fn refresh_least(&self, a: usize, layers: &[usize], t: usize) {
        let m = layers
            .iter()
            .map(|&l| self.v[l * self.tiles + t].load(Ordering::Relaxed))
            .min()
            .unwrap_or(u32::MAX);
        self.least[a * self.tiles + t].store(m, Ordering::Relaxed);
    }
}

/// The aim of the shift: an empty `GCell` step costs about this much.
const STEP_UNITS: u64 = 16;

/// The pins of a net up to which each search aims at the unconnected pin nearest to the pin
/// connected last; above it, at the first unconnected pin in column, row order (the cost of the
/// choice is the square of the pins).
const NEAREST_MAX: usize = 1024;

/// A search with the distance to the aim alone gives up after this many times the nodes of a
/// straight path to the aim on every layer, and runs again with the estimate of the plane.
const PATH_BUDGET: usize = 4;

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
        let least = u64::from(cost.min_unit().max(1));
        let base = min_step.max(1).unsigned_abs() * least;
        let shift = if base >= 2 * STEP_UNITS {
            (base / STEP_UNITS).ilog2()
        } else {
            0
        };
        let pre = [0, 1].map(|a| {
            let mut v = vec![0_u64; n[a]];
            for c in 1..n[a] {
                let d = (centre(a, c) - centre(a, c - 1)).max(0).unsigned_abs();
                v[c] = v[c - 1] + ((d * least) >> shift);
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
            axis_layers: [true, false].map(|hz| {
                (0..grid.layers())
                    .filter(|&l| grid.horizontal(l) == hz)
                    .collect()
            }),
            cache: None,
        }
    }

    /// These units with a cache of the multipliers of `ctx` (its demand and history as they are
    /// now). From then on every change of the demand of a tile and layer must be followed by
    /// [`MazeUnits::refresh`] of it, or a search reads the old multiplier. Parallel over
    /// blocks of tiles.
    ///
    /// # Errors
    /// Never: the parallel map is the fallible form only.
    pub fn with_cache(mut self, ctx: &DpCtx<'_>) -> Result<MazeUnits, Diagnostic> {
        let nl = ctx.grid.layers();
        let nt = ctx.grid.tiles().len();
        let blocks: Vec<(usize, usize)> = (0..nl)
            .flat_map(|l| (0..nt.div_ceil(CACHE_GRAIN)).map(move |b| (l, b)))
            .collect();
        let parts = try_map(&blocks, |_, &(l, b)| {
            let end = ((b + 1) * CACHE_GRAIN).min(nt);
            Ok((b * CACHE_GRAIN..end)
                .map(|t| ctx.unit(l, t))
                .collect::<Vec<u32>>())
        })?;
        let mut v = Vec::with_capacity(nl * nt);
        for p in parts {
            v.extend(p.into_iter().map(AtomicU32::new));
        }
        let cache = UnitCache {
            tiles: nt,
            v,
            least: (0..2 * nt).map(|_| AtomicU32::new(0)).collect(),
        };
        let blocks: Vec<usize> = (0..nt.div_ceil(CACHE_GRAIN)).collect();
        try_map(&blocks, |_, &b| {
            for t in b * CACHE_GRAIN..((b + 1) * CACHE_GRAIN).min(nt) {
                for a in 0..2 {
                    cache.refresh_least(a, &self.axis_layers[a], t);
                }
            }
            Ok(())
        })?;
        self.cache = Some(Arc::new(cache));
        Ok(self)
    }

    /// Makes the cached multiplier of tile `t` on layer `l` again from the demand `ctx` has now.
    /// Two tasks never refresh a tile at the same time: the routes of one task lie in its own
    /// box, and a bulk batch refreshes serially. Nothing to do without a cache.
    pub fn refresh(&self, ctx: &DpCtx<'_>, l: usize, t: usize) {
        if let Some(c) = &self.cache {
            c.v[l * c.tiles + t].store(ctx.unit(l, t), Ordering::Relaxed);
            let a = usize::from(!ctx.grid.horizontal(l));
            c.refresh_least(a, &self.axis_layers[a], t);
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
    /// Nodes taken from the queues: of the searches and of the estimates they read.
    pub pops: u64,
    /// The part of `pops` taken by the estimates (the searches backward on the plane).
    pub estimate_pops: u64,
    /// Wire steps whose multiplier was held at the cost model's largest.
    pub saturated: u64,
}

/// The end of a path in the list of paths.
const NONE: u32 = u32::MAX;

/// The working memory of [`route_net`], kept per thread: see the module docs for its size.
#[derive(Debug, Default)]
pub struct MazeWork {
    search: SearchWork,
    /// The search backward from the stops over the plane of a search area: the estimate.
    plane: SearchWork,
    /// The start cells of that search, as plane indexes.
    plane_src: Vec<u32>,
    tree: Vec<u32>,
    /// Per `GCell` of the box: the epoch at which it is an unconnected pin, and its pin.
    target: Vec<u32>,
    pin: Vec<u32>,
    epoch: u32,
    net: u32,
    nodes: Vec<u32>,
    path: Vec<u32>,
    pins: Vec<(GIdx, GIdx)>,
    done: Vec<bool>,
    sources: Vec<(u32, u64)>,
    /// Per node: the net it is a node of an unjoined kept part for, and that part.
    ctag: Vec<u32>,
    cid: Vec<u32>,
    /// The nodes of the kept parts, part after part, and the end of each, as node indexes.
    part_nodes: Vec<u32>,
    part_end: Vec<u32>,
    part_box: Vec<MazeBox>,
    part_left: Vec<bool>,
    /// Per pin: the kept part that holds it, or `NONE`.
    pin_part: Vec<u32>,
    /// The pins of the kept parts as (part, pin), sorted.
    part_pins: Vec<(u32, u32)>,
    /// The tree nodes by block of the box, for the start nodes of a search.
    index: TreeIndex,
    /// Whether the next route records the nodes whose multiplier its searches read.
    record: bool,
    /// The nodes read, as a bit per node of the box.
    reads: Vec<Cell<u64>>,
    /// The nodes of the box that have a multiplier of their own (a bit each) and its value.
    own_bits: Vec<u64>,
    own_vals: FxHashMap<u32, u32>,
}

impl MazeWork {
    /// Makes the next route record the nodes whose multiplier its searches read (a node is a
    /// `GCell` on a layer of the box), or not.
    pub fn record_reads(&mut self, on: bool) {
        self.record = on;
    }

    /// The nodes read by the last route, a bit per node of its box in node order (layer, row,
    /// column), and forgets them. Empty when the route did not record.
    pub fn take_reads(&mut self) -> Vec<u64> {
        let v = self.reads.iter().map(Cell::get).collect();
        self.reads.clear();
        v
    }

    /// For the next route in the box `bx`: the nodes `(layer, column, row, multiplier)` of
    /// `own` read that multiplier and not the one of the cache, which is how a route sees the
    /// demand of the others without its own old route. Cleared by [`MazeWork::clear_own`].
    pub fn set_own(&mut self, bx: MazeBox, layers: usize, own: &[(usize, GIdx, GIdx, u32)]) {
        let (bw, bh) = bx.size();
        let cells = bw * bh;
        self.own_bits.clear();
        self.own_bits.resize((cells * layers).div_ceil(64), 0);
        self.own_vals.clear();
        for &(l, x, y, m) in own {
            if !bx.holds((x, y)) || l >= layers {
                continue;
            }
            let v = l * cells
                + (usize::from(y) - usize::from(bx.lo.1)) * bw
                + (usize::from(x) - usize::from(bx.lo.0));
            self.own_bits[v >> 6] |= 1 << (v & 63);
            self.own_vals
                .insert(u32::try_from(v).unwrap_or(u32::MAX), m);
        }
    }

    /// Forgets the multipliers of [`MazeWork::set_own`].
    pub fn clear_own(&mut self) {
        self.own_bits.clear();
        self.own_vals.clear();
    }
}

/// The side of a block of the tree index, in `GCell`s.
const BLOCK: usize = 16;

/// The nodes of the tree of a net, by block of `BLOCK` by `BLOCK` `GCell`s of the box, so that
/// the start nodes of a search come from the blocks near its aim and not from the whole tree:
/// the cost of a search then does not grow with the nodes of the tree, which for a net of tens
/// of thousands of pins would make its searches the square of its pins. A block holds the
/// positions of its nodes in the list of tree nodes.
#[derive(Debug, Default)]
struct TreeIndex {
    blocks: Vec<Vec<u32>>,
    /// The blocks that hold a node.
    used: Vec<u32>,
    /// Block columns.
    nbx: usize,
    /// The lower bound of the heuristic of each used block, and the block.
    order: Vec<(u64, u32)>,
    /// The heuristic and the position of each node looked at for the least one.
    seen: Vec<(u64, u32)>,
    /// The positions picked for a search.
    hit: Vec<u32>,
}

impl TreeIndex {
    /// Empties the index for a box of `bw` columns and `bh` rows.
    fn reset(&mut self, bw: usize, bh: usize) {
        for &b in &self.used {
            self.blocks[b as usize].clear();
        }
        self.used.clear();
        self.nbx = bw.div_ceil(BLOCK);
        let need = self.nbx * bh.div_ceil(BLOCK);
        if self.blocks.len() < need {
            self.blocks.resize_with(need, Vec::new);
        }
    }

    /// Adds the node at position `pos` of the tree list, in column `x`, row `y`.
    fn add(&mut self, x: usize, y: usize, pos: u32) {
        let b = (y / BLOCK) * self.nbx + x / BLOCK;
        if self.blocks[b].is_empty() {
            self.used.push(u32::try_from(b).unwrap_or(0));
        }
        self.blocks[b].push(pos);
    }

    /// The positions of the nodes whose heuristic `h` is within `reach` of the least, in
    /// ascending order, in `self.hit`. `aim` is the columns and rows of the box the heuristic
    /// aims at (low x, low y, high x, high y), `xy` the column and row of a position. `h` falls
    /// with the distance to the aim on each axis, so a block is no nearer than its cell
    /// nearest to the aim; blocks are looked at by that bound and the rest are left.
    fn near(
        &mut self,
        h: impl Fn(usize, usize) -> u64,
        aim: (usize, usize, usize, usize),
        reach: u64,
        xy: impl Fn(u32) -> (usize, usize),
    ) {
        self.hit.clear();
        self.seen.clear();
        self.order.clear();
        let nbx = self.nbx;
        for &b in &self.used {
            let (bx, by) = (b as usize % nbx * BLOCK, b as usize / nbx * BLOCK);
            let near = |lo: usize, hi: usize, a0: usize, a1: usize| {
                if hi < a0 {
                    hi
                } else if lo > a1 {
                    lo
                } else {
                    lo.max(a0)
                }
            };
            let (cx, cy) = (
                near(bx, bx + BLOCK - 1, aim.0, aim.2),
                near(by, by + BLOCK - 1, aim.1, aim.3),
            );
            self.order.push((h(cx, cy), b));
        }
        self.order.sort_unstable();
        // The least heuristic of any node: blocks by their bound, until a bound passes it.
        let mut hmin = u64::MAX;
        let mut looked = 0;
        for &(lb, b) in &self.order {
            if lb > hmin {
                break;
            }
            looked += 1;
            for &p in &self.blocks[b as usize] {
                let (x, y) = xy(p);
                let v = h(x, y);
                hmin = hmin.min(v);
                self.seen.push((v, p));
            }
        }
        let limit = hmin.saturating_add(reach);
        // The blocks looked at have their values; the others within the limit follow.
        let picked = self.seen.iter().filter(|&&(v, _)| v <= limit);
        self.hit.extend(picked.map(|&(_, p)| p));
        for &(lb, b) in &self.order[looked..] {
            if lb > limit {
                break;
            }
            for &p in &self.blocks[b as usize] {
                let (x, y) = xy(p);
                if h(x, y) <= limit {
                    self.hit.push(p);
                }
            }
        }
        self.hit.sort_unstable();
    }
}

impl MazeWork {
    fn grow(&mut self, n: usize, cells: usize) {
        if self.tree.len() < n {
            self.tree.resize(n, 0);
        }
        if !self.ctag.is_empty() && self.ctag.len() < n {
            self.ctag.resize(n, 0);
            self.cid.resize(n, 0);
        }
        if self.target.len() < cells {
            self.target.resize(cells, 0);
            self.pin.resize(cells, 0);
        }
    }

    fn next_epoch(&mut self) -> u32 {
        if self.epoch == u32::MAX {
            self.target.iter_mut().for_each(|x| *x = 0);
            self.epoch = 0;
        }
        self.epoch += 1;
        self.epoch
    }

    /// Adds node `v` of the box (`cells` per layer, `bw` columns) to the tree.
    fn push_node(&mut self, v: usize, cells: usize, bw: usize) {
        let pos = u32::try_from(self.nodes.len()).unwrap_or(u32::MAX);
        self.nodes.push(u32::try_from(v).unwrap_or(0));
        self.index.add(v % cells % bw, v % cells / bw, pos);
    }

    fn next_net(&mut self) -> u32 {
        if self.net == u32::MAX {
            self.tree.iter_mut().for_each(|x| *x = 0);
            self.ctag.iter_mut().for_each(|x| *x = 0);
            self.net = 0;
        }
        self.net += 1;
        self.net
    }
}

/// A step between neighbouring `GCell`s of a box: the column and row it reaches, those of the
/// `GCell` that holds the edge it crosses, and its length.
type Step = ((usize, usize), (usize, usize), u64);

/// The nodes of a box as a graph of one search: `layer * cells + row * columns + column`.
struct BoxGraph<'a> {
    ctx: &'a DpCtx<'a>,
    units: &'a MazeUnits,
    origin: (usize, usize),
    /// Columns, rows, `GCell`s of the box.
    size: (usize, usize, usize),
    layers: usize,
    /// The area of this search in columns and rows of the box: low x, low y, high x, high y.
    lim: (usize, usize, usize, usize),
    aim: MazeBox,
    /// The box of the start nodes, which the search backward on the plane aims at.
    from: MazeBox,
    /// Per `GCell` of the box the epoch at which it is an unconnected pin.
    target: &'a [u32],
    epoch: u32,
    /// Per node the net it belongs to an unjoined kept part for; empty when there are none.
    ctag: &'a [u32],
    net: u32,
    /// Wire steps whose multiplier was held at the cost model's largest.
    saturated: Cell<u64>,
    /// The bit per node the search reads the multiplier of, when it records (else empty).
    reads: &'a [Cell<u64>],
    /// The nodes with a multiplier of their own, when there are any (else empty), and their
    /// values.
    own_bits: &'a [u64],
    own_vals: &'a FxHashMap<u32, u32>,
    /// The search backward from the stops over the plane of the area ([`Plane`]), grown as the
    /// estimate of a `GCell` is asked for.
    plane: RefCell<&'a mut SearchWork>,
    /// Whether the estimate reads the plane; else it is the distance to the aim alone.
    plane_on: Cell<bool>,
}

impl BoxGraph<'_> {
    #[inline]
    fn cell_of(&self, v: usize) -> (usize, usize, usize) {
        let (bw, _, cells) = self.size;
        (v % cells % bw, v % cells / bw, v / cells)
    }

    /// The multiplier of tile `t` on layer `l`, node `node` of the box, marked as read.
    #[inline]
    fn unit(&self, l: usize, t: usize, node: usize) -> u64 {
        if let Some(w) = self.reads.get(node >> 6) {
            w.set(w.get() | 1 << (node & 63));
        }
        let own = self
            .own_bits
            .get(node >> 6)
            .is_some_and(|w| w >> (node & 63) & 1 == 1);
        let u = if own {
            self.own_vals
                .get(&u32::try_from(node).unwrap_or(u32::MAX))
                .copied()
                .unwrap_or(0)
        } else {
            match &self.units.cache {
                Some(c) => c.v[l * c.tiles + t].load(Ordering::Relaxed),
                None => self.ctx.unit(l, t),
            }
        };
        u64::from(u)
    }

    /// A step along axis `a` (0: x) from column `x`, row `y` of the box one `GCell` down (`up`
    /// false) or up, inside the area: the neighbour's column and row, the column and row of the
    /// `GCell` that holds the edge it crosses (the one further along) and the length of the step.
    #[inline]
    fn step_at(&self, a: usize, (x, y): (usize, usize), up: bool) -> Option<Step> {
        let (x0, y0) = self.origin;
        let units = self.units;
        let lim = self.lim;
        let (pos, min, max) = if a == 0 {
            (x, lim.0, lim.2)
        } else {
            (y, lim.1, lim.3)
        };
        if (!up && pos <= min) || (up && pos >= max) {
            return None;
        }
        let (nx, ny) = match (a, up) {
            (0, false) => (x - 1, y),
            (0, true) => (x + 1, y),
            (_, false) => (x, y - 1),
            (_, true) => (x, y + 1),
        };
        let here = if a == 0 { x0 + x } else { y0 + y };
        let there = if up { here + 1 } else { here - 1 };
        let (da, db) = if up {
            (units.above[a][here], units.below[a][there])
        } else {
            (units.below[a][here], units.above[a][there])
        };
        let held = if up { (nx, ny) } else { (x, y) };
        let len = da.max(0).unsigned_abs() + db.max(0).unsigned_abs();
        Some(((nx, ny), held, len))
    }

    /// The wire step on layer `l` from column `x`, row `y` of the box to its neighbour one
    /// `GCell` down (`up` false) or up the layer's direction, inside the area: the neighbour's
    /// column and row and the cost of the step. With `count` a step at the largest multiplier
    /// counts as saturated.
    #[inline]
    fn wire_step(
        &self,
        l: usize,
        at: (usize, usize),
        up: bool,
        count: bool,
    ) -> Option<(usize, usize, u64)> {
        let (bw, _, cells) = self.size;
        let (x0, y0) = self.origin;
        let grid = self.ctx.grid;
        let a = usize::from(!grid.horizontal(l));
        let ((nx, ny), (ex, ey), len) = self.step_at(a, at, up)?;
        let m = self.unit(
            l,
            grid.tiles().index(x0 + ex, y0 + ey),
            l * cells + ey * bw + ex,
        );
        if count && m >= u64::from(self.units.max_unit) {
            self.saturated.set(self.saturated.get() + 1);
        }
        Some((nx, ny, (len * m) >> self.units.shift))
    }

    /// The cheapest wire step along axis `a` on any layer, as [`BoxGraph::wire_step`] gives
    /// it on each: from the least multiplier of the tile in the cache when no layer of the axis
    /// has a multiplier of its own there, else layer by layer. Every node it stands for is
    /// marked as read.
    #[inline]
    fn plane_step(&self, a: usize, at: (usize, usize), up: bool) -> Option<(usize, usize, u64)> {
        let layers = &self.units.axis_layers[a];
        if layers.is_empty() {
            return None;
        }
        let (bw, _, cells) = self.size;
        let (x0, y0) = self.origin;
        let ((nx, ny), (ex, ey), len) = self.step_at(a, at, up)?;
        let t = self.ctx.grid.tiles().index(x0 + ex, y0 + ey);
        let cell = ey * bw + ex;
        let own = |node: usize| {
            self.own_bits
                .get(node >> 6)
                .is_some_and(|w| w >> (node & 63) & 1 == 1)
        };
        let m = match &self.units.cache {
            Some(c) if !layers.iter().any(|&l| own(l * cells + cell)) => {
                for &l in layers {
                    let node = l * cells + cell;
                    if let Some(w) = self.reads.get(node >> 6) {
                        w.set(w.get() | 1 << (node & 63));
                    }
                }
                u64::from(c.least[a * c.tiles + t].load(Ordering::Relaxed))
            }
            _ => layers
                .iter()
                .map(|&l| self.unit(l, t, l * cells + cell))
                .min()
                .unwrap_or(u64::MAX),
        };
        Some((nx, ny, (len * m) >> self.units.shift))
    }

    /// The index on the plane of the area of column `x`, row `y` of the box.
    #[inline]
    fn plane_index(&self, x: usize, y: usize) -> u32 {
        let w = self.lim.2 - self.lim.0 + 1;
        u32::try_from((y - self.lim.1) * w + (x - self.lim.0)).unwrap_or(u32::MAX)
    }

    /// The estimate of the cost from column `x`, row `y` of the box to a stop: the larger of the
    /// distance to the aim at the cheapest step and the least cost on the plane of the area to
    /// the `GCell` of a stop.
    #[inline]
    fn h_at(&self, x: usize, y: usize) -> u64 {
        let (x0, y0) = self.origin;
        let near = self.units.h(x0 + x, y0 + y, self.aim);
        if !self.plane_on.get() {
            return near;
        }
        let i = self.plane_index(x, y);
        let plane = self
            .plane
            .borrow_mut()
            .settle(&Plane { g: self }, i)
            .unwrap_or(0);
        near.max(plane)
    }
}

/// The plane of the search area of a [`BoxGraph`]: one node per `GCell` of the area and an edge
/// between neighbours that costs the cheapest wire step between them on any layer; vias are
/// free. Every path of the box maps onto a path of the plane that costs no more, so the least
/// cost on the plane from a `GCell` to the `GCell` of a stop is a lower bound of the cost to a
/// stop, and a consistent one: the distance in an abstraction of the graph (R. C. Holte et al.,
/// "Hierarchical A*: Searching Abstraction Hierarchies Efficiently", AAAI 1996).
struct Plane<'g, 'a> {
    g: &'g BoxGraph<'a>,
}

impl Plane<'_, '_> {
    /// The column and row of the box of plane node `p`.
    #[inline]
    fn cell(&self, p: u32) -> (usize, usize) {
        let lim = self.g.lim;
        let w = lim.2 - lim.0 + 1;
        (lim.0 + p as usize % w, lim.1 + p as usize / w)
    }
}

impl SearchGraph for Plane<'_, '_> {
    fn nodes(&self) -> usize {
        let lim = self.g.lim;
        (lim.2 - lim.0 + 1) * (lim.3 - lim.1 + 1)
    }

    fn ring(&self) -> usize {
        self.g.units.ring
    }

    /// The distance to the box of the start nodes of the search the plane serves, at the
    /// cheapest step.
    #[inline]
    fn heuristic(&self, p: u32) -> u64 {
        let (x, y) = self.cell(p);
        let (x0, y0) = self.g.origin;
        self.g.units.h(x0 + x, y0 + y, self.g.from)
    }

    fn stop(&self, _p: u32, _back: &[u32]) -> Option<u64> {
        None
    }

    #[inline]
    fn edges(&self, p: u32, _back: &[u32], mut f: impl FnMut(u32, u64, u64)) {
        let at = self.cell(p);
        for a in 0..2 {
            for up in [false, true] {
                if let Some((nx, ny, c)) = self.g.plane_step(a, at, up) {
                    let q = self.g.plane_index(nx, ny);
                    f(q, c, self.heuristic(q));
                }
            }
        }
    }
}

/// The cost of the via stack from the pin layer up to layer `l`.
#[inline]
fn stack_cost(ctx: &DpCtx<'_>, units: &MazeUnits, l: usize) -> u64 {
    let d = i64::try_from(l).unwrap_or(i64::MAX) - i64::from(ctx.pin_layer);
    d.max(0).unsigned_abs() * units.via
}

impl SearchGraph for BoxGraph<'_> {
    fn nodes(&self) -> usize {
        self.size.2 * self.layers
    }

    fn ring(&self) -> usize {
        self.units.ring
    }

    #[inline]
    fn heuristic(&self, v: u32) -> u64 {
        let (x, y, _) = self.cell_of(v as usize);
        self.h_at(x, y)
    }

    #[inline]
    fn stop(&self, v: u32, _back: &[u32]) -> Option<u64> {
        let (x, y, l) = self.cell_of(v as usize);
        if self.target[y * self.size.0 + x] == self.epoch {
            return Some(stack_cost(self.ctx, self.units, l));
        }
        // A node of a kept part that is not joined yet: no stack to pay.
        (!self.ctag.is_empty() && self.ctag[v as usize] == self.net).then_some(0)
    }

    #[inline]
    fn edges(&self, v: u32, _back: &[u32], mut f: impl FnMut(u32, u64, u64)) {
        let e = v as usize;
        let (x, y, l) = self.cell_of(e);
        let (bw, _, cells) = self.size;
        // Wire steps along the layer's direction.
        for up in [false, true] {
            if let Some((nx, ny, c)) = self.wire_step(l, (x, y), up, true) {
                let u = l * cells + ny * bw + nx;
                f(u32::try_from(u).unwrap_or(0), c, self.h_at(nx, ny));
            }
        }
        // Vias.
        if l + 1 < self.layers || l > 0 {
            let h = self.h_at(x, y);
            if l + 1 < self.layers {
                f(u32::try_from(e + cells).unwrap_or(0), self.units.via, h);
            }
            if l > 0 {
                f(u32::try_from(e - cells).unwrap_or(0), self.units.via, h);
            }
        }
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
    route_net_kept(ctx, units, area, pins, None, w, runs, vias)
}

/// [`route_net`] that keeps the parts `kept` of an earlier route of the net (see
/// [`crate::connection::split`]) and joins them again: the tree starts as the part of pin 0, and
/// every search aims at the nearest pin that is in no part, or at the nearest part, and stops at
/// the first node of a part it reaches, which joins the tree whole. The route written is the
/// kept parts and the new paths. `kept` is ignored (the net is routed whole) when a node of it
/// lies outside the box.
///
/// # Panics
/// Never for a box with fewer than 2^31 nodes; the caller bounds boxes by
/// `route.maze.max_nodes`.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the inputs of one route, and the searches, the tree and the conversion of one net in one place"
)]
pub fn route_net_kept(
    ctx: &DpCtx<'_>,
    units: &MazeUnits,
    area: (MazeBox, GIdx),
    pins: &[(GIdx, GIdx)],
    kept: Option<&Kept>,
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
    w.reads.clear();
    if w.record {
        w.reads.resize_with(n.div_ceil(64), || Cell::new(0));
    }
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
    w.index.reset(bw, bh);
    w.path.clear();
    let (x0, y0) = (usize::from(bx.lo.0), usize::from(bx.lo.1));
    let cell_of = |v: usize| (v % cells % bw, v % cells / bw, v / cells);
    // The kept parts: the part of pin 0 is the tree, the others are aims.
    let kept = kept.filter(|k| {
        k.nodes.iter().all(|&(x, y, l)| {
            (bx.lo.0..=bx.hi.0).contains(&x)
                && (bx.lo.1..=bx.hi.1).contains(&y)
                && usize::from(l) < nl
        })
    });
    let has_parts = kept.is_some_and(|k| k.parts() > 0);
    w.part_nodes.clear();
    w.part_end.clear();
    w.part_box.clear();
    w.part_left.clear();
    w.pin_part.clear();
    w.pin_part.resize(w.pins.len(), NONE);
    w.part_pins.clear();
    let mut first = true;
    // The pin connected last; the next search aims at the unconnected pin nearest to it.
    let mut last = root;
    if let Some(k) = kept.filter(|_| has_parts) {
        if w.ctag.len() < n {
            w.ctag.resize(w.tree.len().max(n), 0);
            w.cid.resize(w.tree.len().max(n), 0);
        }
        for j in 0..k.parts() {
            let mut b = MazeBox {
                lo: (GIdx::MAX, GIdx::MAX),
                hi: (0, 0),
            };
            for &(x, y, l) in k.part(j) {
                let v = usize::from(l) * cells + (usize::from(y) - y0) * bw + (usize::from(x) - x0);
                w.part_nodes.push(u32::try_from(v).unwrap_or(0));
                b.lo = (b.lo.0.min(x), b.lo.1.min(y));
                b.hi = (b.hi.0.max(x), b.hi.1.max(y));
                if let Ok(p) = w.pins.binary_search(&(x, y)) {
                    w.pin_part[p] = u32::try_from(j).unwrap_or(0);
                }
            }
            w.part_end
                .push(u32::try_from(w.part_nodes.len()).unwrap_or(0));
            w.part_box.push(b);
            w.part_left.push(true);
        }
        for p in 0..w.pins.len() {
            if w.pin_part[p] != NONE {
                w.part_pins
                    .push((w.pin_part[p], u32::try_from(p).unwrap_or(0)));
            }
        }
        w.part_pins.sort_unstable();
        let rootp = k.root.map(|j| j as usize);
        for j in 0..k.parts() {
            let lo = if j == 0 {
                0
            } else {
                w.part_end[j - 1] as usize
            };
            for q in lo..w.part_end[j] as usize {
                let v = w.part_nodes[q] as usize;
                if Some(j) == rootp {
                    w.tree[v] = net;
                    w.push_node(v, cells, bw);
                } else {
                    w.ctag[v] = net;
                    w.cid[v] = u32::try_from(j).unwrap_or(0);
                }
            }
        }
        if let Some(j) = rootp {
            w.part_left[j] = false;
            first = false;
            for &(_, p) in pins_of_part(&w.part_pins, j) {
                w.done[p as usize] = true;
            }
        }
    }
    let stack = |l: usize| stack_cost(ctx, units, l);
    let pops_before = w.search.pops;
    let reach = SOURCE_SLACK * units.step();
    // The pins left stop a search: their `GCell`s carry the epoch of the net until the pin is
    // connected, so a search does not mark them again (a net of tens of thousands of pins would
    // otherwise spend its time on the marks).
    let epoch = w.next_epoch();
    for k in 0..w.pins.len() {
        if w.done[k] || w.pin_part[k] != NONE {
            continue;
        }
        let (i, j) = w.pins[k];
        let c = (usize::from(j) - y0) * bw + (usize::from(i) - x0);
        w.target[c] = epoch;
        w.pin[c] = u32::try_from(k).unwrap_or(u32::MAX);
    }
    // Above `NEAREST_MAX` pins the aim is the first pin left in column, row order; the pins
    // before this one are connected or in a kept part, and stay so.
    let mut first_left = 0;
    loop {
        // The pins left and the parts left: every one stops a search; the nearest to the last
        // pin connected is the aim.
        let mut aim: Option<(MazeBox, u32)> = None;
        let near = w.pins.len() <= NEAREST_MAX;
        let dist = |b: MazeBox| {
            let d = |v: GIdx, lo: GIdx, hi: GIdx| {
                u32::from(lo.saturating_sub(v).max(v.saturating_sub(hi)))
            };
            d(last.0, b.lo.0, b.hi.0) + d(last.1, b.lo.1, b.hi.1)
        };
        if near {
            for (k, &(i, j)) in w.pins.iter().enumerate() {
                if w.done[k] || w.pin_part[k] != NONE {
                    continue;
                }
                let b = MazeBox {
                    lo: (i, j),
                    hi: (i, j),
                };
                let d = dist(b);
                if aim.is_none_or(|(_, best)| d < best) {
                    aim = Some((b, d));
                }
            }
        } else {
            while first_left < w.pins.len()
                && (w.done[first_left] || w.pin_part[first_left] != NONE)
            {
                first_left += 1;
            }
            if let Some(&(i, j)) = w.pins.get(first_left) {
                aim = Some((
                    MazeBox {
                        lo: (i, j),
                        hi: (i, j),
                    },
                    0,
                ));
            }
        }
        for (j, &b) in w.part_box.iter().enumerate() {
            if !w.part_left[j] {
                continue;
            }
            let d = if near { dist(b) } else { 0 };
            if aim.is_none_or(|(_, best)| d < best) {
                aim = Some((b, d));
            }
        }
        let Some((tbox, _)) = aim else {
            break;
        };
        let h = |x: usize, y: usize| units.h(x0 + x, y0 + y, tbox);
        // The area of this search, in columns and rows of the box.
        let (ax, ay) = (usize::from(tbox.lo.0) - x0, usize::from(tbox.lo.1) - y0);
        let (ax2, ay2) = (usize::from(tbox.hi.0) - x0, usize::from(tbox.hi.1) - y0);
        w.sources.clear();
        let mut lim = (ax, ay, ax2, ay2);
        let mut hold = |x: usize, y: usize| {
            lim = (lim.0.min(x), lim.1.min(y), lim.2.max(x), lim.3.max(y));
        };
        if first {
            let (x, y) = (usize::from(root.0) - x0, usize::from(root.1) - y0);
            hold(x, y);
            for l in 0..nl {
                let v = l * cells + y * bw + x;
                w.sources.push((u32::try_from(v).unwrap_or(0), stack(l)));
            }
        } else {
            // The tree nodes near the aim start the search: those within `reach` of the
            // nearest. A start node far away would take a longer path to the aim.
            let nodes = &w.nodes;
            w.index.near(h, (ax, ay, ax2, ay2), reach, |p| {
                let (x, y, _) = cell_of(nodes[p as usize] as usize);
                (x, y)
            });
            for &p in &w.index.hit {
                let v = nodes[p as usize];
                let (x, y, _) = cell_of(v as usize);
                hold(x, y);
                w.sources.push((v, 0));
            }
        }
        first = false;
        // The box of the start nodes, in columns and rows of the grid.
        let from = {
            let g = |v: usize| GIdx::try_from(v).unwrap_or(GIdx::MAX);
            let mut b = (usize::MAX, usize::MAX, 0, 0);
            for &(v, _) in &w.sources {
                let (x, y, _) = cell_of(v as usize);
                b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
            }
            MazeBox {
                lo: (g(x0 + b.0.min(b.2)), g(y0 + b.1.min(b.3))),
                hi: (g(x0 + b.2), g(y0 + b.3)),
            }
        };
        let lim = (
            lim.0.saturating_sub(margin),
            lim.1.saturating_sub(margin),
            lim.2.saturating_add(margin).min(bw - 1),
            lim.3.saturating_add(margin).min(bh - 1),
        );
        let plane_before = w.plane.pops;
        let graph = BoxGraph {
            ctx,
            units,
            origin: (x0, y0),
            size: (bw, bh, cells),
            layers: nl,
            lim,
            aim: tbox,
            from,
            target: &w.target,
            epoch,
            ctag: if has_parts { &w.ctag } else { &[] },
            net,
            saturated: Cell::new(0),
            reads: &w.reads,
            own_bits: &w.own_bits,
            own_vals: &w.own_vals,
            plane: RefCell::new(&mut w.plane),
            plane_on: Cell::new(false),
        };
        // First with the distance to the aim alone, for at most `PATH_BUDGET` times the nodes
        // of a straight path on every layer: a search that needs more floods a plateau of
        // steps the distance prices too low, and the estimate of the plane costs less than the
        // nodes it saves.
        let gap = |lo: GIdx, hi: GIdx, a: GIdx, b: GIdx| {
            usize::from(a.saturating_sub(hi).max(lo.saturating_sub(b)))
        };
        let straight = gap(from.lo.0, from.hi.0, tbox.lo.0, tbox.hi.0)
            + gap(from.lo.1, from.hi.1, tbox.lo.1, tbox.hi.1)
            + 1;
        let budget = (PATH_BUDGET * straight * nl) as u64;
        let mut found = w
            .search
            .run_within(&graph, w.sources.iter().copied(), budget);
        if found.is_none() {
            // The estimate searches backward from the `GCell`s of the stops in the area:
            // the pins left and the nodes of the kept parts left.
            let pw = lim.2 - lim.0 + 1;
            let in_lim =
                |x: usize, y: usize| (lim.0..=lim.2).contains(&x) && (lim.1..=lim.3).contains(&y);
            w.plane_src.clear();
            let first_x = w.pins.partition_point(|p| usize::from(p.0) < x0 + lim.0);
            for &(i, j) in &w.pins[first_x..] {
                let (x, y) = (usize::from(i) - x0, usize::from(j) - y0);
                if x > lim.2 {
                    break;
                }
                if in_lim(x, y) && w.target[y * bw + x] == epoch {
                    w.plane_src
                        .push(u32::try_from((y - lim.1) * pw + (x - lim.0)).unwrap_or(0));
                }
            }
            for j in 0..w.part_box.len() {
                if !w.part_left[j] {
                    continue;
                }
                let lo = if j == 0 {
                    0
                } else {
                    w.part_end[j - 1] as usize
                };
                for &v in &w.part_nodes[lo..w.part_end[j] as usize] {
                    let (x, y, _) = cell_of(v as usize);
                    if in_lim(x, y) {
                        w.plane_src
                            .push(u32::try_from((y - lim.1) * pw + (x - lim.0)).unwrap_or(0));
                    }
                }
            }
            graph.plane_on.set(true);
            graph
                .plane
                .borrow_mut()
                .begin(&Plane { g: &graph }, w.plane_src.iter().map(|&p| (p, 0)));
            found = Some(w.search.run(&graph, w.sources.iter().copied()));
        }
        let found = found.flatten();
        stats.saturated += graph.saturated.get();
        let plane_pops = w.plane.pops - plane_before;
        stats.pops += plane_pops;
        stats.estimate_pops += plane_pops;
        let Some(found) = found else {
            // Unreachable: every node of the box connects to every other.
            break;
        };
        let t = found.node as usize;
        // The path back to the tree; it joins the tree and connects the pins it crosses.
        let mut v = t;
        loop {
            w.path.push(u32::try_from(v).unwrap_or(0));
            if has_parts && w.ctag[v] == net {
                // A kept part: it joins the tree whole, with the pins it holds.
                let j = w.cid[v] as usize;
                if v == t {
                    let (x, y, _) = cell_of(v);
                    last = (
                        GIdx::try_from(x0 + x).unwrap_or(GIdx::MAX),
                        GIdx::try_from(y0 + y).unwrap_or(GIdx::MAX),
                    );
                }
                let lo = if j == 0 {
                    0
                } else {
                    w.part_end[j - 1] as usize
                };
                for q in lo..w.part_end[j] as usize {
                    let u = w.part_nodes[q] as usize;
                    w.ctag[u] = 0;
                    if w.tree[u] != net {
                        w.tree[u] = net;
                        w.push_node(u, cells, bw);
                    }
                }
                w.part_left[j] = false;
                for &(_, p) in pins_of_part(&w.part_pins, j) {
                    w.done[p as usize] = true;
                }
            }
            if w.tree[v] != net {
                w.tree[v] = net;
                w.push_node(v, cells, bw);
            }
            let (x, y, _) = cell_of(v);
            if w.target[y * bw + x] == epoch {
                let k = w.pin[y * bw + x] as usize;
                if !w.done[k] && v == t {
                    last = w.pins[k];
                }
                w.done[k] = true;
                w.target[y * bw + x] = 0;
            }
            let Some(p) = w.search.parent(u32::try_from(v).unwrap_or(0)) else {
                break;
            };
            v = p as usize;
        }
        w.path.push(NONE);
    }
    stats.pops += w.search.pops - pops_before;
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
    if let Some(k) = kept.filter(|_| has_parts) {
        runs.extend_from_slice(&k.runs);
        vias.extend_from_slice(&k.vias);
    }
    crate::pattern::merge_runs(runs);
    // The stack of each pin from the lowest routing layer up to the lowest layer of the route
    // in its GCell, as vias: a search may start or stop on any layer at the price of the
    // stack, so the stack is part of the route whatever layer it reached.
    let cover = Cover::new(grid, runs, vias);
    for &c in &w.pins {
        if let Some(top) = cover.lowest(c) {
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

/// Calls `f(layer, tile, length)` for every piece of the demand of a route:
/// one `GCell` length for each edge a run crosses, held by `tile`. Vias put no demand.
pub fn for_wire_demand(grid: &RouteGrid, runs: &[GridRun], mut f: impl FnMut(usize, usize, i64)) {
    for r in runs {
        let leg = run_leg(grid, r);
        grid.walk(&leg, |t, len| f(usize::from(r.layer), t, len));
    }
}

/// The entries of part `j` in the sorted list of (part, pin).
fn pins_of_part(v: &[(u32, u32)], j: usize) -> &[(u32, u32)] {
    let j = u32::try_from(j).unwrap_or(u32::MAX);
    let lo = v.partition_point(|e| e.0 < j);
    let hi = v.partition_point(|e| e.0 <= j);
    &v[lo..hi]
}

/// The layers of a route by `GCell`, sorted: for the lowest layer of the route at any `GCell`
/// by search, so that a net of many pins does not scan its whole route for each pin.
struct Cover(Vec<(u32, u8)>);

impl Cover {
    /// The cells of the runs and of the vias, each with its layer.
    fn new(grid: &RouteGrid, runs: &[GridRun], vias: &[GVia]) -> Cover {
        let key = |x: GIdx, y: GIdx| (u32::from(y) << 16) | u32::from(x);
        let mut v: Vec<(u32, u8)> = Vec::new();
        for r in runs {
            if grid.horizontal(usize::from(r.layer)) {
                v.extend((r.lo..=r.hi).map(|x| (key(x, r.line), r.layer)));
            } else {
                v.extend((r.lo..=r.hi).map(|y| (key(r.line, y), r.layer)));
            }
        }
        v.extend(vias.iter().map(|b| (key(b.x, b.y), b.layer)));
        v.sort_unstable();
        Cover(v)
    }

    /// The lowest layer of the route at `GCell` `(x, y)`: of the runs that cover it and the vias
    /// in it.
    fn lowest(&self, (x, y): (GIdx, GIdx)) -> Option<u8> {
        let k = (u32::from(y) << 16) | u32::from(x);
        let i = self.0.partition_point(|e| e.0 < k);
        self.0.get(i).filter(|e| e.0 == k).map(|e| e.1)
    }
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
    out.via_layers.clear();
    out.via_layers.resize(nl, 0);
    w.splits.clear();
    for v in vias {
        let l = i32::from(v.layer);
        push_splits(grid, &mut w.splits, (v.x, v.y), l, l + 1);
        add_via_levels(&mut out.via_layers, l, l + 1);
    }
    let mut seen: Vec<(GIdx, GIdx)> = pins.to_vec();
    seen.sort_unstable();
    seen.dedup();
    if !runs.is_empty() || !vias.is_empty() {
        let cover = Cover::new(grid, runs, vias);
        for &c in &seen {
            if let Some(l) = cover.lowest(c) {
                let top = i32::from(l);
                if top > pin_layer {
                    out.vias += u64::from((top - pin_layer).unsigned_abs());
                    push_splits(grid, &mut w.splits, c, pin_layer, top);
                    add_via_levels(&mut out.via_layers, pin_layer, top);
                }
            }
        }
    }
    w.runs.clear();
    w.runs.extend_from_slice(runs);
    out.runs = union_runs(grid, &mut w.runs, &mut w.splits, &mut out.grid);
    out.length.copy_from_slice(&out.grid);
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "small counts and coordinates of a test"
)]
mod tests {
    use std::cell::Cell;

    use super::TreeIndex;

    /// A heuristic that falls with the distance to the aim box on each axis, with unequal steps
    /// per column and row, as the prefix sums of the units are.
    fn h(aim: (usize, usize, usize, usize)) -> impl Fn(usize, usize) -> u64 {
        move |x, y| {
            let d = |v: usize, lo: usize, hi: usize| {
                (lo.saturating_sub(v) + v.saturating_sub(hi)) as u64
            };
            3 * d(x, aim.0, aim.2) + 5 * d(y, aim.1, aim.3)
        }
    }

    fn lcg(s: &mut u64) -> usize {
        *s = s
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (*s >> 33) as usize
    }

    #[test]
    fn the_start_nodes_are_those_of_a_scan_of_the_whole_tree() {
        let (bw, bh) = (70, 55);
        let mut s = 5;
        for case in 0..200 {
            let n = 1 + lcg(&mut s) % 400;
            let nodes: Vec<(usize, usize)> = (0..n)
                .map(|_| (lcg(&mut s) % bw, lcg(&mut s) % bh))
                .collect();
            let (x0, y0) = (lcg(&mut s) % bw, lcg(&mut s) % bh);
            let aim = (
                x0,
                y0,
                (x0 + lcg(&mut s) % 4).min(bw - 1),
                (y0 + lcg(&mut s) % 4).min(bh - 1),
            );
            let reach = (lcg(&mut s) % 60) as u64;
            let mut index = TreeIndex::default();
            index.reset(bw, bh);
            for (p, &(x, y)) in nodes.iter().enumerate() {
                index.add(x, y, p as u32);
            }
            index.near(h(aim), aim, reach, |p| nodes[p as usize]);
            let hf = h(aim);
            let least = nodes.iter().map(|&(x, y)| hf(x, y)).min().unwrap();
            let want: Vec<u32> = (0..n as u32)
                .filter(|&p| {
                    let (x, y) = nodes[p as usize];
                    hf(x, y) <= least + reach
                })
                .collect();
            assert_eq!(index.hit, want, "case {case}");
        }
    }

    #[test]
    fn a_search_looks_at_the_nodes_near_its_aim_and_not_at_the_whole_tree() {
        // 90 000 nodes on a 300 by 300 box, the aim in a corner: the blocks far from it are
        // left by their bound, so the nodes looked at stay a small share of the tree.
        let (bw, bh) = (300, 300);
        let mut index = TreeIndex::default();
        index.reset(bw, bh);
        let nodes: Vec<(usize, usize)> = (0..bw * bh).map(|v| (v % bw, v / bw)).collect();
        for (p, &(x, y)) in nodes.iter().enumerate() {
            index.add(x, y, p as u32);
        }
        let aim = (0, 0, 1, 1);
        let looked = Cell::new(0_u64);
        index.near(h(aim), aim, 16, |p| {
            looked.set(looked.get() + 1);
            nodes[p as usize]
        });
        assert!(index.hit.len() > 1);
        assert!(
            looked.get() < 4000,
            "{} of {} nodes",
            looked.get(),
            nodes.len()
        );
    }
}
