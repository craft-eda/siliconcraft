//! The `GCell` grid of the router: a view over the capacity map of `sc-grid`, the legs of a
//! route on it and the demand per `GCell` and layer.
//!
//! The grid is `sc_grid::TileGrid` (one edge array per axis, uniform, from edges or coarsened
//! with `CapacityMap::coarsen`) and the capacity is `sc_grid::CapacityMap`; this module adds no
//! second copy of either. A `GCell` column or row is a [`GIdx`].
//!
//! The resource is the edge between two neighbouring `GCell`s along a layer's tracks, as in
//! NTHU-Route 2.0, NCTU-GR 2.0, `FastRoute` and CUGR. One value per `GCell` and layer holds the
//! edge from the previous `GCell` to this one (the first `GCell` of a row or column has none).
//! A wire from the centre of one `GCell` to the centre of another puts one `GCell` length
//! (that of the `GCell` holding the edge) of demand on every edge it crosses, so a wire is one
//! unit of demand per edge and demand compares with the free track length of the edge
//! directly. A leg that starts or ends off a centre (a pin) is snapped to the `GCell` it lies
//! in, as the route is stored and written; a leg inside one `GCell` crosses no edge. Capacity
//! is the edge view of the capacity map ([`CapacityMap::edges`]).

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use sc_grid::{CapacityMap, ResourceModel, TileGrid};

use crate::codes::{
    DEMAND_RANGE, ESTIMATOR_MODEL, GRID_TOO_LARGE, NO_LAYER_PAIR, PIN_OUTSIDE_GRID, TOO_MANY_LAYERS,
};

/// A `GCell` column or row.
pub type GIdx = u16;

/// The most routing layers the layer assignment takes.
pub const MAX_LAYERS: usize = 32;

/// The routing grid: the capacity map and what the router reads of it.
#[derive(Clone, Debug)]
pub struct RouteGrid {
    cap: Arc<CapacityMap>,
    horizontal: Vec<bool>,
    /// The lowest horizontal and the lowest vertical layer.
    lowest: [u8; 2],
}

impl RouteGrid {
    /// The router's view of `cap`, the free tracks per `GCell`: the capacity of an edge is
    /// the smaller of the two `GCell`s it joins ([`CapacityMap::edges`]).
    ///
    /// # Errors
    /// `RTE0001` above 65535 columns or rows, `RTE0002` without a horizontal or a vertical
    /// layer, `RTE0003` above [`MAX_LAYERS`] layers.
    pub fn new(cap: &CapacityMap) -> Result<RouteGrid, Diagnostic> {
        RouteGrid::from_edges(cap.edges())
    }

    /// The router's view of `edges`, a capacity map that already holds one edge per `GCell`
    /// and layer (the edge from the previous `GCell`; see [`CapacityMap::edges`]), for a
    /// source that states edge capacities itself.
    ///
    /// # Errors
    /// As [`RouteGrid::new`].
    pub fn from_edges(cap: CapacityMap) -> Result<RouteGrid, Diagnostic> {
        RouteGrid::from_shared(Arc::new(cap))
    }

    /// The router's view of the edge capacity of `res`, the capacity the use function of the
    /// model divides by: the one map, shared and not copied.
    ///
    /// # Errors
    /// `RTE0047` for a model without layers; else as [`RouteGrid::new`].
    pub fn from_model(res: &ResourceModel) -> Result<RouteGrid, Diagnostic> {
        let Some(edge) = res.edge() else {
            return Err(Diagnostic::new(
                ESTIMATOR_MODEL,
                "the resource model has no layers, so there is no capacity to route on",
            ));
        };
        RouteGrid::from_shared(Arc::clone(edge))
    }

    /// The edge capacity `cap`, shared.
    ///
    /// # Errors
    /// As [`RouteGrid::new`].
    pub fn from_shared(cap: Arc<CapacityMap>) -> Result<RouteGrid, Diagnostic> {
        let g = cap.grid();
        if g.nx() > usize::from(GIdx::MAX) || g.ny() > usize::from(GIdx::MAX) {
            return Err(Diagnostic::new(
                GRID_TOO_LARGE,
                format!(
                    "the GCell grid has {} columns and {} rows, more than {} in one of them",
                    g.nx(),
                    g.ny(),
                    GIdx::MAX
                ),
            ));
        }
        let n = cap.layers().len();
        if n > MAX_LAYERS {
            return Err(Diagnostic::new(
                TOO_MANY_LAYERS,
                format!("{n} routing layers, more than {MAX_LAYERS}"),
            ));
        }
        let horizontal: Vec<bool> = cap.layers().iter().map(|l| l.horizontal).collect();
        let first = |h: bool| horizontal.iter().position(|&x| x == h);
        let (Some(h), Some(v)) = (first(true), first(false)) else {
            let missing = if first(true).is_none() {
                "horizontal"
            } else {
                "vertical"
            };
            return Err(Diagnostic::new(
                NO_LAYER_PAIR,
                format!("the routing layers have no {missing} layer"),
            ));
        };
        #[allow(clippy::cast_possible_truncation, reason = "at most MAX_LAYERS")]
        let lowest = [h as u8, v as u8];
        Ok(RouteGrid {
            cap,
            horizontal,
            lowest,
        })
    }

    /// The capacity map, as edges: tile `t` of a layer holds the edge from the previous tile
    /// along the layer.
    #[must_use]
    pub fn cap(&self) -> &CapacityMap {
        &self.cap
    }

    /// The same capacity map, shared.
    #[must_use]
    pub fn cap_shared(&self) -> &Arc<CapacityMap> {
        &self.cap
    }

    /// The tile grid.
    #[must_use]
    pub fn tiles(&self) -> &TileGrid {
        self.cap.grid()
    }

    /// The number of layers.
    #[must_use]
    pub fn layers(&self) -> usize {
        self.horizontal.len()
    }

    /// True when layer `l` has horizontal tracks.
    #[must_use]
    pub fn horizontal(&self, l: usize) -> bool {
        self.horizontal[l]
    }

    /// The lowest horizontal layer and the lowest vertical layer: the layers of the wire of a
    /// tree edge that stays inside one `GCell` (and the cross part inside a `GCell` of a
    /// straight edge).
    #[must_use]
    pub fn lowest(&self) -> [u8; 2] {
        self.lowest
    }

    /// The column and row of a point.
    ///
    /// # Errors
    /// `RTE0004` for a point outside the grid; `net` names it in the message.
    pub fn cell(&self, p: Point, net: usize) -> Result<(GIdx, GIdx), Diagnostic> {
        let a = self.tiles().area();
        if p.x < a.lo.x || p.x > a.hi.x || p.y < a.lo.y || p.y > a.hi.y {
            return Err(Diagnostic::new(
                PIN_OUTSIDE_GRID,
                format!(
                    "net {net} has a pin at ({}, {}), outside the grid ({}, {}) to ({}, {})",
                    p.x, p.y, a.lo.x, a.lo.y, a.hi.x, a.hi.y
                ),
            ));
        }
        let [ax, ay] = self.tiles().axis();
        // Below 65536 by `new`.
        #[allow(clippy::cast_possible_truncation, reason = "checked in new")]
        Ok((ax.at(i64::from(p.x)) as GIdx, ay.at(i64::from(p.y)) as GIdx))
    }

    /// The centre of column `c` along x.
    #[must_use]
    pub fn centre_x(&self, c: GIdx) -> i64 {
        let ax = self.tiles().axis()[0];
        ax.start(usize::from(c)) + ax.len(usize::from(c)) / 2
    }

    /// The centre of row `r` along y.
    #[must_use]
    pub fn centre_y(&self, r: GIdx) -> i64 {
        let ay = self.tiles().axis()[1];
        ay.start(usize::from(r)) + ay.len(usize::from(r)) / 2
    }

    /// Calls `f(tile, length)` for every edge that `leg` crosses, in order along the leg: the
    /// edges between the `GCell` of `leg.lo` and the `GCell` of `leg.hi`. `tile` is the
    /// `GCell` that holds the edge (the one further along) and `length` its length along the
    /// layer, the demand of one wire on the edge. A leg inside one `GCell` calls nothing.
    pub fn walk(&self, leg: &Leg, mut f: impl FnMut(usize, i64)) {
        self.walk_span(leg, |t, len, _| f(t, len));
    }

    /// As [`walk`](Self::walk), with a third argument: the distance between the centres of the
    /// two `GCell`s of the edge, the length the maze steps over (it equals `length` on a uniform
    /// grid).
    pub fn walk_span(&self, leg: &Leg, mut f: impl FnMut(usize, i64, i64)) {
        if leg.hi <= leg.lo {
            return;
        }
        let g = self.tiles();
        let [ax, ay] = g.axis();
        let (along, line) = if self.horizontal[usize::from(leg.layer)] {
            (ax, usize::from(leg.line))
        } else {
            (ay, usize::from(leg.line))
        };
        let first = along.at(leg.lo) + 1;
        let last = along.at(leg.hi);
        for c in first..=last {
            let t = if self.horizontal[usize::from(leg.layer)] {
                g.index(c, line)
            } else {
                g.index(line, c)
            };
            let span = i64::midpoint(along.len(c), along.len(c - 1));
            f(t, along.len(c), span);
        }
    }
}

/// A straight piece of a route on one layer: along the layer's direction from `lo` to `hi`
/// (DBU, `lo <= hi`) in row `line` (a horizontal layer) or column `line` (a vertical one).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Leg {
    /// The layer.
    pub layer: u8,
    /// The row or column.
    pub line: GIdx,
    /// The lower end along the tracks.
    pub lo: i64,
    /// The upper end along the tracks.
    pub hi: i64,
}

impl Leg {
    /// A leg between two coordinates in either order.
    #[must_use]
    pub fn new(layer: u8, line: GIdx, a: i64, b: i64) -> Leg {
        Leg {
            layer,
            line,
            lo: a.min(b),
            hi: a.max(b),
        }
    }
}

/// Wire demand per `GCell` and layer in DBU, layer by layer in tile order: 4 bytes per
/// `GCell` and layer. Additions and subtractions are atomic integer operations, so the sum
/// does not depend on their order or on the thread count.
#[derive(Debug)]
pub struct DemandMap {
    tiles: usize,
    v: Vec<AtomicU32>,
    overflowed: AtomicBool,
}

impl DemandMap {
    /// An empty map of `layers` layers of `tiles` tiles.
    #[must_use]
    pub fn new(layers: usize, tiles: usize) -> DemandMap {
        DemandMap {
            tiles,
            v: (0..layers * tiles).map(|_| AtomicU32::new(0)).collect(),
            overflowed: AtomicBool::new(false),
        }
    }

    /// A copy. Serial: one pass over the map, small next to routing the nets.
    #[must_use]
    pub fn copy(&self) -> DemandMap {
        DemandMap {
            tiles: self.tiles,
            v: self
                .v
                .iter()
                .map(|a| AtomicU32::new(a.load(Ordering::Relaxed)))
                .collect(),
            overflowed: AtomicBool::new(self.overflowed.load(Ordering::Relaxed)),
        }
    }

    /// The demand of tile `t` on layer `l` in DBU.
    #[must_use]
    pub fn get(&self, l: usize, t: usize) -> u32 {
        self.v[l * self.tiles + t].load(Ordering::Relaxed)
    }

    /// The demand of every tile on layer `l`, in tile order.
    #[must_use]
    pub fn layer(&self, l: usize) -> Vec<u32> {
        self.v[l * self.tiles..(l + 1) * self.tiles]
            .iter()
            .map(|a| a.load(Ordering::Relaxed))
            .collect()
    }

    /// Adds `len` DBU to tile `t` on layer `l`. A sum beyond 32 bits marks the map; see
    /// [`DemandMap::check`].
    pub fn add(&self, l: usize, t: usize, len: i64) {
        let d = u32::try_from(len).unwrap_or(u32::MAX);
        let before = self.v[l * self.tiles + t].fetch_add(d, Ordering::Relaxed);
        if before.checked_add(d).is_none() || d == u32::MAX {
            self.overflowed.store(true, Ordering::Relaxed);
        }
    }

    /// Takes `len` DBU from tile `t` on layer `l`, which holds at least that much.
    pub fn sub(&self, l: usize, t: usize, len: i64) {
        let d = u32::try_from(len).unwrap_or(u32::MAX);
        let before = self.v[l * self.tiles + t].fetch_sub(d, Ordering::Relaxed);
        debug_assert!(before >= d, "demand below zero");
    }

    /// The error of a map that went beyond 32 bits in some tile.
    ///
    /// # Errors
    /// `RTE0005` when an addition went beyond the range.
    pub fn check(&self) -> Result<(), Diagnostic> {
        if self.overflowed.load(Ordering::Relaxed) {
            return Err(Diagnostic::new(
                DEMAND_RANGE,
                "the wire in one GCell on one layer is beyond 2^32 - 1 DBU",
            ));
        }
        Ok(())
    }
}

impl sc_grid::congestion::DemandView for DemandMap {
    fn detail(&self) -> sc_grid::congestion::LayerDetail {
        sc_grid::congestion::LayerDetail::PerLayer
    }

    fn layers(&self) -> usize {
        self.v.len().checked_div(self.tiles).unwrap_or(0)
    }

    fn tiles(&self) -> usize {
        self.tiles
    }

    fn frac_bits(&self) -> u32 {
        0
    }

    fn basis(&self) -> sc_grid::congestion::Basis {
        sc_grid::congestion::Basis::Edge
    }

    fn get(&self, layer: usize, tile: sc_grid::Tile) -> u64 {
        u64::from(DemandMap::get(self, layer, tile as usize))
    }

    fn slice(&self, layer: usize) -> std::borrow::Cow<'_, [u64]> {
        std::borrow::Cow::Owned(
            self.v[layer * self.tiles..(layer + 1) * self.tiles]
                .iter()
                .map(|a| u64::from(a.load(Ordering::Relaxed)))
                .collect(),
        )
    }
}
