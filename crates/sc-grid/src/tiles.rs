//! A grid of tiles over a rectangle, the die: the grid that maps of a placed or routed design
//! (wire demand, capacity, overflow) are kept on, and the `GCell` grid of routing.
//!
//! The grid holds one sorted array of tile edges per axis, in DBU, so a uniform grid, a grid of
//! several patterns and a coarsened grid are one type. A uniform grid has tiles of one size from
//! the lower-left corner of the area, the last column and row clipped to the area, so they can
//! be narrower. A coordinate belongs to the tile whose half-open span `[lo, hi)` holds it,
//! except the upper edge of the area, which belongs to the last column or row. Tiles are
//! numbered row by row from the lower left: `j * nx + i`, a [`Tile`].
//!
//! Distances along an axis are differences of edges (the edge array is the prefix sum of the
//! tile sizes), never a constant pitch.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Point, Rect};

use crate::codes::{NO_TILE_AREA, TILE_SIZE, TOO_MANY_TILES};

/// The index of a tile of a grid, `j * nx + i`. One type for every map on the grid.
pub type Tile = u32;

/// The most tiles a grid may have. It bounds the memory of a map (8 bytes per tile and value)
/// and keeps a [`Tile`] in 32 bits.
pub const MAX_TILES: usize = 1 << 24;

/// A grid of tiles. See the module docs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileGrid {
    area: Rect,
    x: Axis,
    y: Axis,
}

/// One axis of a grid: the tile edges, from the lower edge of the area to the upper. Edges may
/// be scaled (see [`TileGrid::axes`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Axis {
    edges: Vec<i64>,
    /// The size of every tile but the last when they are equal (the last is at most that).
    pitch: Option<i64>,
}

/// The tiles of a span of `len` in tiles of `tile`, the last one clipped.
fn count(len: i64, tile: i64) -> i64 {
    (len + tile - 1) / tile
}

fn too_many(what: &str, nx: i64, ny: i64) -> Diagnostic {
    Diagnostic::new(
        TOO_MANY_TILES,
        format!("{what} give {nx} by {ny} tiles, more than {MAX_TILES}"),
    )
}

impl Axis {
    fn new(edges: Vec<i64>) -> Axis {
        let n = edges.len() - 1;
        let first = edges[1] - edges[0];
        let uniform = (1..n).all(|c| edges[c + 1] - edges[c] == first)
            || (n >= 2
                && (1..n - 1).all(|c| edges[c + 1] - edges[c] == first)
                && edges[n] - edges[n - 1] <= first);
        Axis {
            edges,
            pitch: uniform.then_some(first),
        }
    }

    fn uniform(lo: i64, hi: i64, tile: i64) -> Axis {
        let n = count(hi - lo, tile);
        let mut edges: Vec<i64> = (0..n).map(|k| lo + k * tile).collect();
        edges.push(hi);
        Axis {
            edges,
            pitch: Some(tile),
        }
    }

    fn scaled(&self, s: i64) -> Axis {
        Axis {
            edges: self.edges.iter().map(|e| e * s).collect(),
            pitch: self.pitch.map(|p| p * s),
        }
    }

    /// The number of tiles, at least 1.
    #[must_use]
    pub fn n(&self) -> usize {
        self.edges.len() - 1
    }

    /// The lower edge of the axis.
    #[must_use]
    pub fn lo(&self) -> i64 {
        self.edges[0]
    }

    /// The upper edge of the axis.
    #[must_use]
    pub fn hi(&self) -> i64 {
        self.edges[self.n()]
    }

    /// The tile edges, `n + 1` of them.
    #[must_use]
    pub fn edges(&self) -> &[i64] {
        &self.edges
    }

    /// The size of every tile but the last, when they are all equal (and the last is at most
    /// that): the pitch of a uniform axis.
    #[must_use]
    pub fn pitch(&self) -> Option<i64> {
        self.pitch
    }

    /// The tile of a coordinate in `[lo, hi]`: half-open, the upper edge in the last.
    #[must_use]
    pub fn at(&self, v: i64) -> usize {
        let n = self.n();
        let c = match self.pitch {
            Some(p) => usize::try_from((v - self.lo()) / p).unwrap_or(0),
            None => self.edges.partition_point(|&e| e <= v).saturating_sub(1),
        };
        c.min(n - 1)
    }

    /// The last tile that a span ending at `v` (above its start) overlaps.
    #[must_use]
    pub fn last(&self, v: i64) -> usize {
        let n = self.n();
        let c = match self.pitch {
            Some(p) => usize::try_from((v - self.lo() + p - 1) / p - 1).unwrap_or(0),
            None => self.edges.partition_point(|&e| e < v).saturating_sub(1),
        };
        c.min(n - 1)
    }

    /// The lower edge of tile `c`.
    #[must_use]
    pub fn start(&self, c: usize) -> i64 {
        self.edges[c]
    }

    /// The size of tile `c`.
    #[must_use]
    pub fn len(&self, c: usize) -> i64 {
        self.edges[c + 1] - self.edges[c]
    }

    /// Always false: an axis has at least one tile.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The axis with every `f` tiles merged into one, the last group taking what is left.
    fn coarsen(&self, f: usize) -> Axis {
        let f = f.max(1);
        let mut edges: Vec<i64> = self.edges.iter().step_by(f).copied().collect();
        if *edges.last().unwrap_or(&0) != self.hi() {
            edges.push(self.hi());
        }
        let pitch = self
            .pitch
            .and_then(|p| i64::try_from(f).ok().map(|f| p * f));
        if pitch.is_some() {
            Axis { edges, pitch }
        } else {
            Axis::new(edges)
        }
    }
}

impl TileGrid {
    /// The uniform grid of `tile_w` by `tile_h` tiles over `area`.
    ///
    /// # Errors
    /// `GRD0001` when `area` is empty, `GRD0002` when a tile size is below 1 and `GRD0003` when
    /// the grid has more than [`MAX_TILES`] tiles.
    pub fn new(area: Rect, tile_w: Dbu, tile_h: Dbu) -> Result<TileGrid, Diagnostic> {
        let (w, h) = size(area)?;
        if tile_w < 1 || tile_h < 1 {
            return Err(Diagnostic::new(
                TILE_SIZE,
                format!("the tile size {tile_w} by {tile_h} DBU is not at least 1 by 1"),
            ));
        }
        let (nx, ny) = (count(w, i64::from(tile_w)), count(h, i64::from(tile_h)));
        let what = format!("tiles of {tile_w} by {tile_h} DBU on a die of {w} by {h} DBU");
        if usize::try_from(nx * ny).map_or(true, |t| t > MAX_TILES) {
            return Err(too_many(&what, nx, ny));
        }
        Ok(TileGrid {
            area,
            x: Axis::uniform(
                i64::from(area.lo.x),
                i64::from(area.hi.x),
                i64::from(tile_w),
            ),
            y: Axis::uniform(
                i64::from(area.lo.y),
                i64::from(area.hi.y),
                i64::from(tile_h),
            ),
        })
    }

    /// The grid of square tiles of `tile_um` microns over `area`, the side rounded half to even
    /// to whole database units at `dbu_per_um` units per micron.
    ///
    /// # Errors
    /// `GRD0002` when the side rounds below 1 or beyond 32 bits; the errors of [`TileGrid::new`].
    pub fn square_um(area: Rect, tile_um: f64, dbu_per_um: u32) -> Result<TileGrid, Diagnostic> {
        let side = side_dbu(tile_um, dbu_per_um)?;
        TileGrid::new(area, side, side)
    }

    /// The grid with the tile edges `xs` and `ys` (each from the lower to the upper edge of the
    /// area, strictly increasing).
    ///
    /// # Errors
    /// `GRD0001` when the area is empty, `GRD0002` when the edges are not strictly increasing
    /// or have fewer than two entries, `GRD0003` above [`MAX_TILES`] tiles.
    pub fn from_edges(xs: &[Dbu], ys: &[Dbu]) -> Result<TileGrid, Diagnostic> {
        let bad = |what: &str| {
            Diagnostic::new(
                TILE_SIZE,
                format!("the {what} tile edges are not at least two strictly increasing values"),
            )
        };
        for (e, what) in [(xs, "x"), (ys, "y")] {
            if e.len() < 2 || e.windows(2).any(|w| w[0] >= w[1]) {
                return Err(bad(what));
            }
        }
        let area = Rect::new(
            Point { x: xs[0], y: ys[0] },
            Point {
                x: xs[xs.len() - 1],
                y: ys[ys.len() - 1],
            },
        );
        size(area)?;
        let (nx, ny) = (xs.len() - 1, ys.len() - 1);
        if nx.saturating_mul(ny) > MAX_TILES {
            return Err(too_many(
                "the tile edges",
                i64::try_from(nx).unwrap_or(i64::MAX),
                i64::try_from(ny).unwrap_or(i64::MAX),
            ));
        }
        let axis = |e: &[Dbu]| Axis::new(e.iter().map(|&v| i64::from(v)).collect());
        Ok(TileGrid {
            area,
            x: axis(xs),
            y: axis(ys),
        })
    }

    /// The grid with every `fx` columns and `fy` rows merged into one tile, the last group of
    /// each axis taking what is left: the coarse view whose tile `(I, J)` holds the tiles
    /// `I fx .. (I + 1) fx` by `J fy .. (J + 1) fy` of this grid. A factor of 0 is taken as 1.
    #[must_use]
    pub fn coarsen(&self, fx: usize, fy: usize) -> TileGrid {
        TileGrid {
            area: self.area,
            x: self.x.coarsen(fx),
            y: self.y.coarsen(fy),
        }
    }

    /// The area the grid covers.
    #[must_use]
    pub fn area(&self) -> Rect {
        self.area
    }

    /// The x and y axes in DBU.
    #[must_use]
    pub fn axis(&self) -> [&Axis; 2] {
        [&self.x, &self.y]
    }

    /// The two axes of the grid, x then y, every coordinate times `scale` (2 for doubled
    /// coordinates).
    #[must_use]
    pub fn axes(&self, scale: i64) -> [Axis; 2] {
        [self.x.scaled(scale), self.y.scaled(scale)]
    }

    /// The width and height of every tile but the last column and row, when the grid is
    /// uniform.
    #[must_use]
    pub fn pitch(&self) -> Option<(Dbu, Dbu)> {
        let w = Dbu::try_from(self.x.pitch?).ok()?;
        let h = Dbu::try_from(self.y.pitch?).ok()?;
        Some((w, h))
    }

    /// The number of columns.
    #[must_use]
    pub fn nx(&self) -> usize {
        self.x.n()
    }

    /// The number of rows.
    #[must_use]
    pub fn ny(&self) -> usize {
        self.y.n()
    }

    /// The number of tiles.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nx() * self.ny()
    }

    /// Always false: a grid has at least one tile.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        false
    }

    /// The index of tile `(i, j)`: column `i`, row `j`.
    #[must_use]
    pub fn index(&self, i: usize, j: usize) -> usize {
        j * self.nx() + i
    }

    /// The column and row of tile `index`.
    #[must_use]
    pub fn coords(&self, index: usize) -> (usize, usize) {
        (index % self.nx(), index / self.nx())
    }

    /// The span of column `i`.
    #[must_use]
    pub fn x_span(&self, i: usize) -> (Dbu, Dbu) {
        span(&self.x, i)
    }

    /// The span of row `j`.
    #[must_use]
    pub fn y_span(&self, j: usize) -> (Dbu, Dbu) {
        span(&self.y, j)
    }

    /// Tile `(i, j)` as a rectangle.
    #[must_use]
    pub fn tile(&self, i: usize, j: usize) -> Rect {
        let (x0, x1) = self.x_span(i);
        let (y0, y1) = self.y_span(j);
        Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
    }

    /// The area of tile `index` in square DBU.
    #[must_use]
    pub fn tile_area(&self, index: usize) -> i64 {
        let (i, j) = self.coords(index);
        self.x.len(i) * self.y.len(j)
    }
}

/// The width and height of a non-empty area.
fn size(area: Rect) -> Result<(i64, i64), Diagnostic> {
    let (w, h) = (
        i64::from(area.hi.x) - i64::from(area.lo.x),
        i64::from(area.hi.y) - i64::from(area.lo.y),
    );
    if w <= 0 || h <= 0 {
        return Err(Diagnostic::new(
            NO_TILE_AREA,
            format!("the die area {w} by {h} DBU is empty"),
        ));
    }
    Ok((w, h))
}

fn span(a: &Axis, k: usize) -> (Dbu, Dbu) {
    // Edges come from `Dbu` coordinates.
    #[allow(clippy::cast_possible_truncation, reason = "edges are Dbu")]
    (a.start(k) as Dbu, a.start(k + 1) as Dbu)
}

/// A tile side of `tile_um` microns in DBU, rounded half to even.
///
/// # Errors
/// `GRD0002` when it rounds below 1 or beyond 32 bits.
pub fn side_dbu(tile_um: f64, dbu_per_um: u32) -> Result<Dbu, Diagnostic> {
    let v = (tile_um * f64::from(dbu_per_um)).round_ties_even();
    if v.is_finite() && v >= 1.0 && v <= f64::from(i32::MAX) {
        #[allow(clippy::cast_possible_truncation, reason = "range checked")]
        return Ok(v as Dbu);
    }
    Err(Diagnostic::new(
        TILE_SIZE,
        format!(
            "the tile size {tile_um} um at {dbu_per_um} DBU per um rounds to {v} DBU, not 1 to {} DBU",
            i32::MAX
        ),
    ))
}
