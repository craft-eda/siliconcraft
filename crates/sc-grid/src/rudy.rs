//! RUDY wire demand on a tile grid.
//!
//! RUDY (P. Spindler, F. M. Johannes, "Fast and Accurate Routing Demand Estimation for
//! Efficient Routability-driven Placement", DATE 2007, doi 10.1109/DATE.2007.364463) spreads
//! the wire of each net uniformly over the bounding box of its pins: net `n` with a box of
//! width `w` and height `h` has the wire density `(w + h) / (w h)` inside the box, the
//! half-perimeter wirelength over the box area. The demand of a tile is the integral of the
//! summed densities over the tile, in DBU of wire:
//!
//! `D(t) = sum_n (w_n + h_n) * |box_n ∩ t| / (w_n h_n)`.
//!
//! The overlap area splits by axis, so a net puts `(w + h) * fx(i) * fy(j)` into tile `(i, j)`,
//! where `fx(i)` is the share of the box's x span in column `i`. A box with `w = 0` (all pins on
//! one vertical line) is the limit of the formula: `fx` is 1 in the column holding the line and
//! the wire lies along the line. A net with one pin, or all pins on one point, has no wire.
//!
//! Along an axis a box covers a first column, a run of whole columns and a last column, and the
//! share is constant on each (only the last column of the grid is narrower, and it can only be
//! the last column of a box). So a net adds at most nine constant blocks of tiles, each added
//! to a two-dimensional difference array in O(1); prefix sums over the array give the map. The
//! cost is O(pins) for the boxes plus O(tiles) for the sums, whatever the box sizes.
//!
//! Arithmetic is integer: coordinates are doubled as in the half-perimeter wirelength of `sc-place`, each block value
//! is the exact rational `(w + h) ox oy / (w h)` rounded half to even to [`DEMAND_FRAC_BITS`]
//! fractional bits of a DBU, and every addition is an integer one, so the map does not depend
//! on the thread count or the order of the nets.
//!
//! Memory: the boxes (32 bytes per net, 8 more for the per-net lengths) and two arrays of
//! 8 bytes per tile at a time (the difference array of `(nx + 1)(ny + 1)` and one of the two
//! prefix passes), so `40 nets + 16 (nx + 1)(ny + 1)` bytes on top of the model, independent of
//! the thread count.

use std::borrow::Cow;

use craft_api::diag::Diagnostic;
use craft_kernel::{FixedAccum, Job, for_chunks_mut};

use crate::codes::{RUDY_NOT_UNIFORM, RUDY_OUTSIDE, RUDY_TOO_LARGE};
use crate::congestion::{
    Changed, CongestionEstimator, CostClass, DemandView, DirtySet, ESTIMATE_PHASES, EstimatorMeta,
    LayerDetail, NoDemand, PlacedView, UpdateKind,
};
use crate::resource::ResourceModel;
use crate::tiles::Tile;

use crate::rank::{TopShare, rank_desc, top_shares};
use crate::tiles::{Axis, TileGrid};

/// The fractional bits of a DBU of wire in [`RudyMap::demand`].
pub const DEMAND_FRAC_BITS: u32 = 16;

/// The nets per task. A data partition, not derived from the thread count.
const GRAIN: usize = 2048;

/// The table entries per leaf of the digest of [`DensityIndex`].
const DIGEST_GRAIN: usize = 1 << 14;

/// The tiles per task of the prefix passes, rounded to whole rows or columns.
const TILE_GRAIN: usize = 1 << 14;

/// The bounding box of a net's pins, every coordinate doubled (a pin on a half unit is exact).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetBox {
    /// Twice the lower-left corner.
    pub lo2: [i64; 2],
    /// Twice the upper-right corner.
    pub hi2: [i64; 2],
}

/// A wire-demand map: one value per tile of `grid`, in tile order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RudyMap {
    /// The grid.
    pub grid: TileGrid,
    /// The demand of each tile in DBU of wire, fixed point with [`DEMAND_FRAC_BITS`]
    /// fractional bits.
    pub demand: Vec<i64>,
}

impl RudyMap {
    /// The demand of tile `index` in DBU of wire.
    #[must_use]
    pub fn demand_dbu(&self, index: usize) -> f64 {
        to_dbu(i128::from(self.demand[index]))
    }

    /// The demand of all tiles in DBU of wire.
    #[must_use]
    pub fn total_dbu(&self) -> f64 {
        to_dbu(self.demand.iter().map(|&v| i128::from(v)).sum())
    }
}

#[allow(clippy::cast_precision_loss, reason = "a demand for reporting")]
fn to_dbu(v: i128) -> f64 {
    v as f64 / f64::from(1_u32 << DEMAND_FRAC_BITS)
}

/// The mean wire density of a RUDY map over a box, in O(1) per query.
///
/// The density of a tile is its demand over its area. The mean over a box is the area-weighted
/// mean of the densities of the tiles it covers: along an axis the box covers a first column, a
/// run of whole columns and a last column with a constant overlap each (the runs of the map
/// build), so the mean is a sum of at most nine blocks, each the demand of a rectangle of tiles
/// (read from the summed-area table of the demand) times the share of its tiles that the box
/// covers. A box with zero width or height is read in the one column or row that holds it, as
/// the map itself puts the wire of such a net there. A box that leaves the grid is clamped to it.
///
/// Memory: 8 bytes per tile. The table is built with the prefix passes of the map, in parallel
/// and in integers; a query is the same at any thread count.
///
/// Overflow: an entry of the table is the demand of a block of tiles from the corner, so at most
/// the total demand of the map, which [`rudy_boxes`] keeps below `i64::MAX` in fixed point
/// ([`RudyError::TooLarge`]); no entry wraps.
#[derive(Clone, Debug, PartialEq)]
pub struct DensityIndex {
    grid: TileGrid,
    /// The demand of the tiles `0..=i` by `0..=j`, in tile order, fixed point.
    sums: Vec<i64>,
    dbu_per_um: f64,
    /// The tile sizes along x and y in DBU, uniform by construction.
    pitch: [i64; 2],
}

impl RudyMap {
    /// The index of box means of this map, with `dbu_per_um` database units per micron.
    ///
    /// # Errors
    /// [`RudyError::NotUniform`] on a grid with several tile sizes.
    pub fn density_index(&self, dbu_per_um: f64) -> Result<DensityIndex, RudyError> {
        let g = &self.grid;
        let ax = g.axes(1);
        let (Some(px), Some(py)) = (ax[0].pitch(), ax[1].pitch()) else {
            return Err(RudyError::NotUniform {
                nx: g.nx(),
                ny: g.ny(),
            });
        };
        // The map's own prefix pass on the demand laid out with one spare column and row.
        let sx = g.nx() + 1;
        let mut padded = vec![0_i64; sx * (g.ny() + 1)];
        for_chunks_mut(&mut padded, sx * (TILE_GRAIN / sx).max(1), |start, rows| {
            for (r, row) in rows.chunks_mut(sx).enumerate() {
                let j = start / sx + r;
                if j < g.ny() {
                    row[..g.nx()].copy_from_slice(&self.demand[j * g.nx()..(j + 1) * g.nx()]);
                }
            }
        });
        Ok(DensityIndex {
            grid: g.clone(),
            sums: prefix(g, padded),
            dbu_per_um,
            pitch: [px, py],
        })
    }
}

impl DensityIndex {
    /// The demand of the tiles `x0..=x1` by `y0..=y1`, fixed point.
    fn block(&self, (x0, x1): (usize, usize), (y0, y1): (usize, usize)) -> i128 {
        let nx = self.grid.nx();
        let at = |i: Option<usize>, j: Option<usize>| match (i, j) {
            (Some(i), Some(j)) => i128::from(self.sums[j * nx + i]),
            _ => 0,
        };
        at(Some(x1), Some(y1)) - at(x0.checked_sub(1), Some(y1)) - at(Some(x1), y0.checked_sub(1))
            + at(x0.checked_sub(1), y0.checked_sub(1))
    }

    /// A digest of the grid, the unit and the table, equal for equal indexes (up to a collision
    /// of 2^-64), so two indexes are compared in O(1) after the one pass that made the digest.
    /// A fixed tree of leaves of `DIGEST_GRAIN` entries: the same at any thread count.
    #[must_use]
    pub fn digest(&self) -> u64 {
        let mix = |h: u64, v: u64| (h ^ v).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23);
        let leaf = |c: &[i64]| {
            c.iter()
                .fold(0xcbf2_9ce4_8422_2325, |h, &v| mix(h, v.cast_unsigned()))
        };
        let body =
            craft_kernel::tree_reduce(&self.sums, DIGEST_GRAIN, leaf, |a, b| mix(mix(a, b), 1))
                .unwrap_or(0);
        let count = |n: usize| u64::try_from(n).unwrap_or(u64::MAX);
        [
            count(self.grid.nx()),
            count(self.grid.ny()),
            self.dbu_per_um.to_bits(),
            self.pitch[0].cast_unsigned(),
            self.pitch[1].cast_unsigned(),
        ]
        .into_iter()
        .fold(body, mix)
    }

    /// The mean density over the box from `lo` to `hi` (database units, any order of the
    /// corners) in um of wire per square um.
    #[must_use]
    pub fn mean_um(&self, lo: [i64; 2], hi: [i64; 2]) -> f64 {
        let ax = self.grid.axes(1);
        let [px, py] = self.pitch;
        let clamp = |v: i64, a: &Axis| v.clamp(a.lo(), a.hi());
        let span = |a: usize| {
            let (p, q) = (clamp(lo[a], &ax[a]), clamp(hi[a], &ax[a]));
            (p.min(q), p.max(q))
        };
        let ((x0, x1), (y0, y1)) = (span(0), span(1));
        let (xr, nx, dx) = runs(&ax[0], px, x0, x1);
        let (yr, ny, dy) = runs(&ax[1], py, y0, y1);
        let mut acc = 0.0_f64;
        for &(ya, yb, oy) in &yr[..ny] {
            for &(xa, xb, ox) in &xr[..nx] {
                // The tiles of a block have one size: only the last column and row are
                // narrower and each is a run of its own.
                let (w, h) = (ax[0].len(xa), ax[1].len(ya));
                let sum = self.block((xa, xb), (ya, yb));
                #[allow(clippy::cast_precision_loss, reason = "a density for an estimate")]
                let part = sum as f64 / (w as f64 * h as f64) * (ox as f64 * oy as f64);
                acc += part;
            }
        }
        #[allow(clippy::cast_precision_loss, reason = "a density for an estimate")]
        let per_dbu = acc / f64::from(1_u32 << DEMAND_FRAC_BITS) / (dx as f64 * dy as f64);
        per_dbu * self.dbu_per_um
    }
}

/// Why a RUDY map could not be built.
#[derive(Clone, Debug, PartialEq)]
pub enum RudyError {
    /// `count` net boxes leave the grid; `first` is the first one's net index.
    Outside {
        /// The first net, by index.
        first: usize,
        /// The nets.
        count: usize,
    },
    /// The total wire is beyond the fixed-point range of a tile.
    TooLarge {
        /// The total wire in DBU.
        total_dbu: f64,
    },
    /// The grid is not uniform.
    NotUniform {
        /// The columns.
        nx: usize,
        /// The rows.
        ny: usize,
    },
}

impl RudyError {
    /// The message of the error on `grid`. `first` replaces the default naming of the first net
    /// of [`RudyError::Outside`] (`; first: net N`) when the caller knows more, for example the
    /// pin and its object; it starts with a semicolon.
    #[must_use]
    pub fn message(&self, grid: &TileGrid, first: Option<String>) -> String {
        match self {
            RudyError::Outside { first: net, count } => {
                let s = if *count == 1 { "" } else { "s" };
                let at = first.unwrap_or_else(|| format!("; first: net {net}"));
                let a = grid.area();
                format!(
                    "{count} net{s} with a pin outside the tile grid{at}; the grid covers ({}, {}) to ({}, {})",
                    a.lo.x, a.lo.y, a.hi.x, a.hi.y
                )
            }
            RudyError::TooLarge { total_dbu } => format!(
                "the total wire of {total_dbu} DBU is beyond the fixed-point range of the demand"
            ),
            RudyError::NotUniform { nx, ny } => {
                format!("the tile grid of {nx} by {ny} tiles is not uniform")
            }
        }
    }
}

/// The RUDY map of the net boxes `boxes` (doubled coordinates); `None` is a net with no wire.
///
/// # Errors
/// [`RudyError::Outside`] when a box leaves the grid, [`RudyError::TooLarge`] when the total
/// wire is beyond the fixed-point range, [`RudyError::NotUniform`] on a grid with several tile
/// sizes.
pub fn rudy_boxes(grid: &TileGrid, boxes: &[Option<NetBox>]) -> Result<RudyMap, RudyError> {
    rudy_core(grid, boxes)
}

/// Twice the corners of the grid area.
#[must_use]
pub fn bounds2(grid: &TileGrid) -> ([i64; 2], [i64; 2]) {
    let a = grid.area();
    (
        [2 * i64::from(a.lo.x), 2 * i64::from(a.lo.y)],
        [2 * i64::from(a.hi.x), 2 * i64::from(a.hi.y)],
    )
}

/// The runs of columns with a constant overlap `(first, last, overlap)` of the span `[a, b]` on
/// a uniform axis of pitch `pitch`, and the span length (1 for a point, whose one column takes
/// all of it).
fn runs(ax: &Axis, pitch: i64, a: i64, b: i64) -> ([(usize, usize, i64); 3], usize, i64) {
    let mut out = [(0, 0, 0); 3];
    if a == b {
        let c = ax.at(a);
        out[0] = (c, c, 1);
        return (out, 1, 1);
    }
    let (c0, c1) = (ax.at(a), ax.last(b));
    if c0 >= c1 {
        out[0] = (c0, c0, b - a);
        return (out, 1, b - a);
    }
    let mut k = 0;
    out[k] = (c0, c0, ax.start(c0 + 1) - a);
    k += 1;
    if c1 > c0 + 1 {
        out[k] = (c0 + 1, c1 - 1, pitch);
        k += 1;
    }
    out[k] = (c1, c1, b - ax.start(c1));
    (out, k + 1, b - a)
}

/// `num / den` rounded half to even; both positive.
fn div_round(num: i128, den: i128) -> i128 {
    let (q, r) = (num / den, num % den);
    if 2 * r > den || (2 * r == den && q % 2 == 1) {
        q + 1
    } else {
        q
    }
}

fn rudy_core(grid: &TileGrid, boxes: &[Option<NetBox>]) -> Result<RudyMap, RudyError> {
    let (lo, hi) = bounds2(grid);
    let ax = grid.axes(2);
    let (Some(px), Some(py)) = (ax[0].pitch(), ax[1].pitch()) else {
        return Err(RudyError::NotUniform {
            nx: grid.nx(),
            ny: grid.ny(),
        });
    };
    let sx = grid.nx() + 1;
    let diff = FixedAccum::new(sx * (grid.ny() + 1));
    // Per net: twice the wirelength, or -1 for a box outside the grid.
    let mut len2 = vec![0_i64; boxes.len()];
    for_chunks_mut(&mut len2, GRAIN, |start, chunk| {
        for (k, l) in chunk.iter_mut().enumerate() {
            let Some(b) = boxes[start + k] else {
                continue;
            };
            if (0..2).any(|a| b.lo2[a] < lo[a] || b.hi2[a] > hi[a] || b.lo2[a] > b.hi2[a]) {
                *l = -1;
                continue;
            }
            let h2 = (b.hi2[0] - b.lo2[0]) + (b.hi2[1] - b.lo2[1]);
            *l = h2;
            if h2 == 0 {
                continue;
            }
            let (xr, nx, dx) = runs(&ax[0], px, b.lo2[0], b.hi2[0]);
            let (yr, ny, dy) = runs(&ax[1], py, b.lo2[1], b.hi2[1]);
            // The doubled length counts each DBU twice: one fractional bit less.
            let scale = i128::from(h2) << (DEMAND_FRAC_BITS - 1);
            let den = i128::from(dx) * i128::from(dy);
            for &(y0, y1, oy) in &yr[..ny] {
                for &(x0, x1, ox) in &xr[..nx] {
                    let v = div_round(scale * i128::from(ox) * i128::from(oy), den);
                    // At most `h2 << 15`, far inside `i64`.
                    #[allow(clippy::cast_possible_truncation, reason = "bounded above")]
                    let v = v as i64;
                    diff.add(y0 * sx + x0, v);
                    diff.add(y0 * sx + x1 + 1, v.wrapping_neg());
                    diff.add((y1 + 1) * sx + x0, v.wrapping_neg());
                    diff.add((y1 + 1) * sx + x1 + 1, v);
                }
            }
        }
    });
    let mut bad = len2.iter().enumerate().filter(|(_, l)| **l < 0);
    if let Some((first, _)) = bad.next() {
        return Err(RudyError::Outside {
            first,
            count: 1 + bad.count(),
        });
    }
    // Every tile holds at most the total wire plus half a unit per net (the rounding), so the
    // wrapping sums are exact when that bound fits.
    let total: i128 = len2.iter().map(|&l| i128::from(l)).sum::<i128>() << (DEMAND_FRAC_BITS - 1);
    let bound = total + i128::try_from(boxes.len()).unwrap_or(i128::MAX / 2);
    if bound > i128::from(i64::MAX) {
        return Err(RudyError::TooLarge {
            total_dbu: to_dbu(total),
        });
    }
    drop(len2);
    Ok(RudyMap {
        grid: grid.clone(),
        demand: prefix(grid, diff.into_vec()),
    })
}

/// The two-dimensional prefix sums of the difference array `d` (`(nx + 1) (ny + 1)`, row by
/// row) over the `nx` by `ny` tiles, in tile order. Each pass writes whole rows or columns per
/// task with wrapping integer additions.
fn prefix(grid: &TileGrid, mut d: Vec<i64>) -> Vec<i64> {
    let (nx, ny) = (grid.nx(), grid.ny());
    let sx = nx + 1;
    // Along x, row by row.
    for_chunks_mut(&mut d, sx * (TILE_GRAIN / sx).max(1), |_, rows| {
        for row in rows.chunks_mut(sx) {
            for i in 1..sx {
                row[i] = row[i].wrapping_add(row[i - 1]);
            }
        }
    });
    // Along y, column by column, into column order.
    let mut cols = vec![0_i64; nx * ny];
    for_chunks_mut(&mut cols, ny * (TILE_GRAIN / ny).max(1), |start, chunk| {
        for (c, col) in chunk.chunks_mut(ny).enumerate() {
            let i = start / ny + c;
            let mut acc = 0_i64;
            for (j, v) in col.iter_mut().enumerate() {
                acc = acc.wrapping_add(d[j * sx + i]);
                *v = acc;
            }
        }
    });
    drop(d);
    // Back to tile order.
    let mut out = vec![0_i64; nx * ny];
    for_chunks_mut(&mut out, nx * (TILE_GRAIN / nx).max(1), |start, chunk| {
        for (r, row) in chunk.chunks_mut(nx).enumerate() {
            let j = start / nx + r;
            for (i, v) in row.iter_mut().enumerate() {
                *v = cols[i * ny + j];
            }
        }
    });
    out
}

/// The summary of a demand map, in density: the demand of a tile over its area, um of wire
/// per square um. Edge tiles are smaller, so density, not demand, ranks them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DemandStats {
    /// The number of tiles.
    pub tiles: usize,
    /// The demand of all tiles in um of wire.
    pub total_um: f64,
    /// The highest density.
    pub peak: f64,
    /// The column and row of the densest tile, the first in tile order on a tie.
    pub peak_tile: (usize, usize),
    /// The densest 0.5, 1, 2 and 5 percent ([`crate::rank::TOP_PER_MILLE`]).
    pub top: [TopShare; 4],
}

/// The density statistics of `map` with `dbu_per_um` database units per micron.
///
/// The densities are ranked with [`rank_desc`] (densest first, ties in tile order) and each
/// share is averaged by [`top_shares`], so the result does not depend on the thread count.
#[must_use]
pub fn demand_stats(map: &RudyMap, dbu_per_um: u32) -> DemandStats {
    let g = &map.grid;
    let mut dens: Vec<(f64, usize)> = vec![(0.0, 0); g.len()];
    for_chunks_mut(&mut dens, TILE_GRAIN, |start, chunk| {
        for (k, v) in chunk.iter_mut().enumerate() {
            let t = start + k;
            // One division of two exact values: wire DBU times DBU per um over area DBU^2.
            let num = i128::from(map.demand[t]) * i128::from(dbu_per_um);
            let den = i128::from(g.tile_area(t)) << DEMAND_FRAC_BITS;
            #[allow(clippy::cast_precision_loss, reason = "a density for reporting")]
            let d = num as f64 / den as f64;
            *v = (d, t);
        }
    });
    rank_desc(&mut dens);
    let top = top_shares(&dens);
    DemandStats {
        tiles: dens.len(),
        total_um: map.total_dbu() / f64::from(dbu_per_um),
        peak: dens[0].0,
        peak_tile: g.coords(dens[0].1),
        top,
    }
}

impl DemandView for RudyMap {
    fn detail(&self) -> LayerDetail {
        LayerDetail::Summed
    }

    fn layers(&self) -> usize {
        1
    }

    fn tiles(&self) -> usize {
        self.demand.len()
    }

    fn frac_bits(&self) -> u32 {
        DEMAND_FRAC_BITS
    }

    fn get(&self, _layer: usize, tile: Tile) -> u64 {
        u64::try_from(self.demand[tile as usize]).unwrap_or(0)
    }

    fn slice(&self, _layer: usize) -> Cow<'_, [u64]> {
        Cow::Owned(
            self.demand
                .iter()
                .map(|&v| u64::try_from(v).unwrap_or(0))
                .collect(),
        )
    }
}

/// The provider `rudy`: the RUDY map of the placement, the summed demand of every tile, rebuilt
/// by every update (O(pins + tiles), per chunk of nets, integer sums).
///
/// The boxes are those of the doubled pin coordinates of the view
/// ([`PlacedView::pins_doubled`]), so the map is the one `place.rudy` gives. It charges no work to
/// the job: the cost is bounded by the pins and the tiles, and the budget of a pass is its caller's.
#[derive(Debug, Default)]
pub struct RudyEstimator {
    map: Option<RudyMap>,
}

impl RudyEstimator {
    /// A provider that has estimated nothing.
    #[must_use]
    pub fn new() -> RudyEstimator {
        RudyEstimator::default()
    }

    /// The map of the last update.
    #[must_use]
    pub fn map(&self) -> Option<&RudyMap> {
        self.map.as_ref()
    }
}

/// The boxes of the nets of `view`, in net order; `None` for a net with fewer than two pins.
fn view_boxes(view: &dyn PlacedView) -> Vec<Option<NetBox>> {
    let mut out = vec![None; view.net_count()];
    for_chunks_mut(&mut out, GRAIN, |start, chunk| {
        let mut pins = Vec::new();
        for (k, b) in chunk.iter_mut().enumerate() {
            view.pins_doubled(start + k, &mut pins);
            if pins.len() < 2 {
                continue;
            }
            let (mut lo, mut hi) = ([i64::MAX; 2], [i64::MIN; 2]);
            for q in &pins {
                for a in 0..2 {
                    lo[a] = lo[a].min(q[a]);
                    hi[a] = hi[a].max(q[a]);
                }
            }
            *b = Some(NetBox { lo2: lo, hi2: hi });
        }
    });
    out
}

impl CongestionEstimator for RudyEstimator {
    fn meta(&self) -> EstimatorMeta {
        EstimatorMeta {
            id: "rudy",
            layers: LayerDetail::Summed,
            update: UpdateKind::Rebuild,
            cost: CostClass::InLoop,
            phase: ESTIMATE_PHASES[0],
        }
    }

    fn update(
        &mut self,
        view: &dyn PlacedView,
        dirty: DirtySet<'_>,
        res: &ResourceModel,
        _job: &Job,
    ) -> Result<Changed, Diagnostic> {
        let boxes = view_boxes(view);
        let map = rudy_core(res.grid(), &boxes).map_err(|e| {
            let code = match e {
                RudyError::Outside { .. } => RUDY_OUTSIDE,
                RudyError::TooLarge { .. } => RUDY_TOO_LARGE,
                RudyError::NotUniform { .. } => RUDY_NOT_UNIFORM,
            };
            Diagnostic::new(code, e.message(res.grid(), None))
        })?;
        self.map = Some(map);
        Ok(Changed {
            nets: match dirty {
                DirtySet::All => (0..u32::try_from(boxes.len()).unwrap_or(u32::MAX)).collect(),
                DirtySet::Nets(n) => n.to_vec(),
            },
        })
    }

    fn demand(&self) -> &dyn DemandView {
        match &self.map {
            Some(m) => m,
            None => &NoDemand,
        }
    }

    fn state_digest(&self) -> [u8; 32] {
        let mut h = blake3::Hasher::new();
        if let Some(m) = &self.map {
            for v in &m.demand {
                h.update(&v.to_le_bytes());
            }
        }
        *h.finalize().as_bytes()
    }
}
