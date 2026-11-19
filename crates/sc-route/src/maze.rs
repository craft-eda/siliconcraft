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
//! **Memory.** Per node of the box 24 bytes (20 in the search, tree mark) plus 8 per `GCell` of the
//! box for the pin marks, kept per task and reused by epoch counters, never cleared; the ring of
//! the queue (at most 4096 buckets, a reset clears only the buckets it used) and the queue entries
//! of the search.

#![allow(
    clippy::many_single_char_names,
    reason = "the notation of the search: nodes, layers, costs and the work"
)]

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use sc_api::diag::Diagnostic;
use sc_kernel::try_map;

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
    /// The multiplier of every tile and layer under the demand now, when the units were made
    /// with [`MazeUnits::with_cache`].
    cache: Option<Arc<UnitCache>>,
}

/// The tiles per task when the cache of multipliers is filled.
const CACHE_GRAIN: usize = 1 << 14;

/// The multiplier of each tile and layer, as `DpCtx::unit` gives it for the demand and history
/// of the iteration: a search reads a multiplier several times per node it takes from the
/// queue, and the demand changes only where a route is taken out or added, so the value is
/// kept and made again there ([`MazeUnits::refresh`]). 4 bytes per tile and layer.
#[derive(Debug)]
struct UnitCache {
    tiles: usize,
    v: Vec<AtomicU32>,
}

/// The aim of the shift: an empty `GCell` step costs about this much.
const STEP_UNITS: u64 = 16;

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
        self.cache = Some(Arc::new(UnitCache { tiles: nt, v }));
        Ok(self)
    }

    /// Makes the cached multiplier of tile `t` on layer `l` again from the demand `ctx` has now.
    /// Two tasks never refresh a tile at the same time: the routes of one task lie in its own
    /// box, and a bulk batch refreshes serially. Nothing to do without a cache.
    pub fn refresh(&self, ctx: &DpCtx<'_>, l: usize, t: usize) {
        if let Some(c) = &self.cache {
            c.v[l * c.tiles + t].store(ctx.unit(l, t), Ordering::Relaxed);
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

/// The end of a path in the list of paths.
const NONE: u32 = u32::MAX;

/// The working memory of [`route_net`], kept per thread: see the module docs for its size.
#[derive(Debug, Default)]
pub struct MazeWork {
    search: SearchWork,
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
    /// Per `GCell` of the box the epoch at which it is an unconnected pin.
    target: &'a [u32],
    epoch: u32,
    /// Per node the net it belongs to an unjoined kept part for; empty when there are none.
    ctag: &'a [u32],
    net: u32,
    /// Wire steps whose multiplier was held at the cost model's largest.
    saturated: Cell<u64>,
}

impl BoxGraph<'_> {
    #[inline]
    fn cell_of(&self, v: usize) -> (usize, usize, usize) {
        let (bw, _, cells) = self.size;
        (v % cells % bw, v % cells / bw, v / cells)
    }

    #[inline]
    fn unit(&self, l: usize, t: usize) -> u64 {
        let u = match &self.units.cache {
            Some(c) => c.v[l * c.tiles + t].load(Ordering::Relaxed),
            None => self.ctx.unit(l, t),
        };
        if u >= self.units.max_unit {
            self.saturated.set(self.saturated.get() + 1);
        }
        u64::from(u)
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
        self.units.h(self.origin.0 + x, self.origin.1 + y, self.aim)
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
        let (x0, y0) = self.origin;
        let units = self.units;
        let grid = self.ctx.grid;
        let tg = grid.tiles();
        let tile = |x: usize, y: usize| tg.index(x0 + x, y0 + y);
        let lim = self.lim;
        let h = |x: usize, y: usize| units.h(x0 + x, y0 + y, self.aim);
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
            // The step crosses one edge, held by the `GCell` further along.
            let te = if up { t1 } else { t0 };
            let c = ((da.max(0).unsigned_abs() + db.max(0).unsigned_abs()) * self.unit(l, te))
                >> units.shift;
            let u = l * cells + ny * bw + nx;
            f(u32::try_from(u).unwrap_or(0), c, h(nx, ny));
        }
        // Vias.
        if l + 1 < self.layers {
            f(u32::try_from(e + cells).unwrap_or(0), units.via, h(x, y));
        }
        if l > 0 {
            f(u32::try_from(e - cells).unwrap_or(0), units.via, h(x, y));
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
                    w.nodes.push(u32::try_from(v).unwrap_or(0));
                } else {
                    w.ctag[v] = net;
                    w.cid[v] = u32::try_from(j).unwrap_or(0);
                }
            }
        }
        if let Some(j) = rootp {
            w.part_left[j] = false;
            first = false;
            for p in 0..w.pins.len() {
                if w.pin_part[p] as usize == j {
                    w.done[p] = true;
                }
            }
        }
    }
    let stack = |l: usize| stack_cost(ctx, units, l);
    let pops_before = w.search.pops;
    let reach = SOURCE_SLACK * units.step();
    loop {
        // The pins left and the parts left: every one stops a search; the nearest to the last
        // pin connected is the aim.
        let epoch = w.next_epoch();
        let mut aim: Option<(MazeBox, u32)> = None;
        let near = w.pins.len() <= NEAREST_MAX;
        let dist = |b: MazeBox| {
            let d = |v: GIdx, lo: GIdx, hi: GIdx| {
                u32::from(lo.saturating_sub(v).max(v.saturating_sub(hi)))
            };
            d(last.0, b.lo.0, b.hi.0) + d(last.1, b.lo.1, b.hi.1)
        };
        for (k, &(i, j)) in w.pins.iter().enumerate() {
            if w.done[k] || w.pin_part[k] != NONE {
                continue;
            }
            let c = (usize::from(j) - y0) * bw + (usize::from(i) - x0);
            w.target[c] = epoch;
            w.pin[c] = u32::try_from(k).unwrap_or(u32::MAX);
            let b = MazeBox {
                lo: (i, j),
                hi: (i, j),
            };
            let d = if near { dist(b) } else { 0 };
            if aim.is_none_or(|(_, best)| d < best) {
                aim = Some((b, d));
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
                w.sources.push((v, 0));
            }
        }
        first = false;
        let lim = (
            lim.0.saturating_sub(margin),
            lim.1.saturating_sub(margin),
            lim.2.saturating_add(margin).min(bw - 1),
            lim.3.saturating_add(margin).min(bh - 1),
        );
        let graph = BoxGraph {
            ctx,
            units,
            origin: (x0, y0),
            size: (bw, bh, cells),
            layers: nl,
            lim,
            aim: tbox,
            target: &w.target,
            epoch,
            ctag: if has_parts { &w.ctag } else { &[] },
            net,
            saturated: Cell::new(0),
        };
        let found = w.search.run(&graph, w.sources.iter().copied());
        stats.saturated += graph.saturated.get();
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
                        w.nodes.push(w.part_nodes[q]);
                    }
                }
                w.part_left[j] = false;
                for p in 0..w.pins.len() {
                    if w.pin_part[p] as usize == j {
                        w.done[p] = true;
                    }
                }
            }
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
            let Some(p) = w.search.parent(u32::try_from(v).unwrap_or(0)) else {
                break;
            };
            v = p as usize;
        }
        w.path.push(NONE);
    }
    stats.pops = w.search.pops - pops_before;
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

/// Calls `f(layer, tile, length)` for every piece of the demand of a route:
/// one `GCell` length for each edge a run crosses, held by `tile`. Vias put no demand.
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
        for &c in &seen {
            if let Some(l) = lowest_at(grid, runs, vias, c) {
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
