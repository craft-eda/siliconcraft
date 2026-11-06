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
//! Arithmetic is integer: coordinates are doubled as in [`mod@crate::hpwl`], each block value
//! is the exact rational `(w + h) ox oy / (w h)` rounded half to even to [`DEMAND_FRAC_BITS`]
//! fractional bits of a DBU, and every addition is an integer one, so the map does not depend
//! on the thread count or the order of the nets.
//!
//! Memory: the boxes (32 bytes per net, 8 more for the per-net lengths) and two arrays of
//! 8 bytes per tile at a time (the difference array of `(nx + 1)(ny + 1)` and one of the two
//! prefix passes), so `40 nets + 16 (nx + 1)(ny + 1)` bytes on top of the model, independent of
//! the thread count.

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point};
use sc_kernel::{FixedAccum, GRAIN as REDUCE_GRAIN, for_chunks_mut, sort_by, tree_reduce};

use crate::codes::{DEMAND_TOO_LARGE, PIN_OUTSIDE_TILES};
use crate::model::PlaceModel;
use crate::tiles::TileGrid;

/// The fractional bits of a DBU of wire in [`RudyMap::demand`].
pub const DEMAND_FRAC_BITS: u32 = 16;

/// The nets per task. A data partition, not derived from the thread count.
const GRAIN: usize = 2048;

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

/// The boxes of the nets of `m` at `pos` with `orient`, in net order; `None` for a net with
/// fewer than two pins.
///
/// # Panics
/// Panics when `pos` or `orient` has fewer entries than the model has objects.
#[must_use]
pub fn net_boxes(m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> Vec<Option<NetBox>> {
    assert!(
        pos.len() >= m.objs.len() && orient.len() >= m.objs.len(),
        "one position and orientation per object"
    );
    let mut out = vec![None; m.net_count()];
    for_chunks_mut(&mut out, GRAIN, |start, chunk| {
        for (k, b) in chunk.iter_mut().enumerate() {
            let pins = m.nets.row(start + k);
            if pins.len() < 2 {
                continue;
            }
            let (mut lo, mut hi) = ([i64::MAX; 2], [i64::MIN; 2]);
            for p in pins {
                let q = pin2(m, pos, orient, p.obj as usize, p.slot as usize);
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

fn pin2(m: &PlaceModel, pos: &[Point], orient: &[Orient], obj: usize, slot: usize) -> [i64; 2] {
    let off = m.pin_off2(obj, slot, orient[obj]);
    [
        2 * i64::from(pos[obj].x) + off[0],
        2 * i64::from(pos[obj].y) + off[1],
    ]
}

/// The RUDY map of the nets of `m` at `pos` with `orient`.
///
/// # Errors
/// `PLC0904` when a pin lies outside the grid, naming the first such net's pin;
/// `PLC0905` when the total wire is beyond the fixed-point range.
///
/// # Panics
/// Panics when `pos` or `orient` has fewer entries than the model has objects.
pub fn rudy(
    m: &PlaceModel,
    pos: &[Point],
    orient: &[Orient],
    grid: &TileGrid,
) -> Result<RudyMap, Diagnostic> {
    let boxes = net_boxes(m, pos, orient);
    rudy_core(grid, &boxes).map_err(|e| match e {
        Fail::Outside { first, count } => {
            let (lo, hi) = bounds2(grid);
            let pin = m.nets.row(first).iter().find_map(|p| {
                let q = pin2(m, pos, orient, p.obj as usize, p.slot as usize);
                let out = (0..2).any(|a| q[a] < lo[a] || q[a] > hi[a]);
                out.then_some((p.obj as usize, q))
            });
            let at = pin.map_or_else(String::new, |(obj, q)| {
                format!(
                    "; first: a pin of {} at ({}, {})",
                    m.objs.name[obj],
                    half(q[0]),
                    half(q[1])
                )
            });
            outside(count, &format!("{at}{}", die(grid)))
        }
        Fail::Diag(d) => *d,
    })
}

/// The RUDY map of the net boxes `boxes` (doubled coordinates); `None` is a net with no wire.
///
/// # Errors
/// `PLC0904` when a box leaves the grid, naming the first such net by index;
/// `PLC0905` when the total wire is beyond the fixed-point range.
pub fn rudy_boxes(grid: &TileGrid, boxes: &[Option<NetBox>]) -> Result<RudyMap, Diagnostic> {
    rudy_core(grid, boxes).map_err(|e| match e {
        Fail::Outside { first, count } => {
            outside(count, &format!("; first: net {first}{}", die(grid)))
        }
        Fail::Diag(d) => *d,
    })
}

fn outside(count: usize, rest: &str) -> Diagnostic {
    let s = if count == 1 { "" } else { "s" };
    Diagnostic::new(
        PIN_OUTSIDE_TILES,
        format!("{count} net{s} with a pin outside the tile grid{rest}"),
    )
}

fn die(grid: &TileGrid) -> String {
    let a = grid.area();
    format!(
        "; the grid covers ({}, {}) to ({}, {})",
        a.lo.x, a.lo.y, a.hi.x, a.hi.y
    )
}

/// A doubled coordinate in DBU.
#[allow(clippy::cast_precision_loss, reason = "a coordinate for a message")]
fn half(v2: i64) -> f64 {
    v2 as f64 / 2.0
}

enum Fail {
    Outside { first: usize, count: usize },
    Diag(Box<Diagnostic>),
}

/// Twice the corners of the grid area.
fn bounds2(grid: &TileGrid) -> ([i64; 2], [i64; 2]) {
    let a = grid.area();
    (
        [2 * i64::from(a.lo.x), 2 * i64::from(a.lo.y)],
        [2 * i64::from(a.hi.x), 2 * i64::from(a.hi.y)],
    )
}

/// One axis of the grid, doubled.
#[derive(Clone, Copy)]
struct Axis {
    lo2: i64,
    pitch2: i64,
    n: usize,
}

impl Axis {
    /// The column of a coordinate inside the area: half-open, the upper edge in the last.
    fn at(self, v2: i64) -> usize {
        usize::try_from((v2 - self.lo2) / self.pitch2).map_or(0, |c| c.min(self.n - 1))
    }

    /// The last column a span ending at `v2` (above its start) overlaps.
    fn last(self, v2: i64) -> usize {
        let c = (v2 - self.lo2 + self.pitch2 - 1) / self.pitch2 - 1;
        usize::try_from(c).map_or(0, |c| c.min(self.n - 1))
    }

    fn start(self, c: usize) -> i64 {
        self.lo2 + i64::try_from(c).unwrap_or(i64::MAX / 4) * self.pitch2
    }

    /// The runs of columns with a constant overlap `(first, last, overlap)` of the span
    /// `[a, b]`, and the span length (1 for a point, whose one column takes all of it).
    fn runs(self, a: i64, b: i64) -> ([(usize, usize, i64); 3], usize, i64) {
        let mut out = [(0, 0, 0); 3];
        if a == b {
            let c = self.at(a);
            out[0] = (c, c, 1);
            return (out, 1, 1);
        }
        let (c0, c1) = (self.at(a), self.last(b));
        if c0 >= c1 {
            out[0] = (c0, c0, b - a);
            return (out, 1, b - a);
        }
        let mut k = 0;
        out[k] = (c0, c0, self.start(c0 + 1) - a);
        k += 1;
        if c1 > c0 + 1 {
            out[k] = (c0 + 1, c1 - 1, self.pitch2);
            k += 1;
        }
        out[k] = (c1, c1, b - self.start(c1));
        (out, k + 1, b - a)
    }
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

fn rudy_core(grid: &TileGrid, boxes: &[Option<NetBox>]) -> Result<RudyMap, Fail> {
    let (lo, hi) = bounds2(grid);
    let ax = [
        Axis {
            lo2: lo[0],
            pitch2: 2 * i64::from(grid.tile_w()),
            n: grid.nx(),
        },
        Axis {
            lo2: lo[1],
            pitch2: 2 * i64::from(grid.tile_h()),
            n: grid.ny(),
        },
    ];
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
            let (xr, nx, dx) = ax[0].runs(b.lo2[0], b.hi2[0]);
            let (yr, ny, dy) = ax[1].runs(b.lo2[1], b.hi2[1]);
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
        return Err(Fail::Outside {
            first,
            count: 1 + bad.count(),
        });
    }
    // Every tile holds at most the total wire plus half a unit per net (the rounding), so the
    // wrapping sums are exact when that bound fits.
    let total: i128 = len2.iter().map(|&l| i128::from(l)).sum::<i128>() << (DEMAND_FRAC_BITS - 1);
    let bound = total + i128::try_from(boxes.len()).unwrap_or(i128::MAX / 2);
    if bound > i128::from(i64::MAX) {
        return Err(Fail::Diag(Box::new(Diagnostic::new(
            DEMAND_TOO_LARGE,
            format!(
                "the total wire of {} DBU is beyond the fixed-point range of the demand",
                to_dbu(total)
            ),
        ))));
    }
    drop(len2);
    Ok(RudyMap {
        grid: *grid,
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

/// The shares of the densest tiles that [`demand_stats`] averages, in per mille: 0.5, 1, 2 and
/// 5 percent, the shares of the ACE congestion metric (Wei et al., "GLARE: Global and Local
/// Wiring Aware Routability Evaluation", DAC 2012, doi 10.1145/2228360.2228499), taken here
/// over demand density, not congestion.
pub const TOP_PER_MILLE: [u32; 4] = [5, 10, 20, 50];

/// The mean density of the densest share of the tiles.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TopShare {
    /// The share in percent.
    pub percent: f64,
    /// The tiles of the share: the share of all tiles, rounded up, at least 1.
    pub tiles: usize,
    /// The mean density of those tiles, in um of wire per square um.
    pub mean: f64,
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
    /// The densest 0.5, 1, 2 and 5 percent ([`TOP_PER_MILLE`]).
    pub top: [TopShare; 4],
}

/// The density statistics of `map` with `dbu_per_um` database units per micron.
///
/// The densities are sorted (parallel, stable, densest first, ties in tile order) and each
/// share is averaged with [`tree_reduce`], so the result does not depend on the thread count.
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
    sort_by(&mut dens, |a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    let n = dens.len();
    let top = TOP_PER_MILLE.map(|pm| {
        let k = (n * pm as usize).div_ceil(1000).max(1);
        let sum = tree_reduce(
            &dens[..k],
            REDUCE_GRAIN,
            |s| s.iter().map(|v| v.0).fold(0.0, |a, b| a + b),
            |a, b| a + b,
        )
        .unwrap_or(0.0);
        #[allow(clippy::cast_precision_loss, reason = "a tile count")]
        let mean = sum / k as f64;
        TopShare {
            percent: f64::from(pm) / 10.0,
            tiles: k,
            mean,
        }
    });
    DemandStats {
        tiles: n,
        total_um: map.total_dbu() / f64::from(dbu_per_um),
        peak: dens[0].0,
        peak_tile: g.coords(dens[0].1),
        top,
    }
}
