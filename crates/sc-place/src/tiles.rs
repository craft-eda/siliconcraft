//! A uniform grid of tiles over a rectangle, the die: the grid that maps of a placed design
//! (wire demand, capacity) are kept on.
//!
//! Tiles are `tile_w` by `tile_h` from the lower-left corner of the area; the last column and
//! row are clipped to the area, so they can be narrower. A coordinate belongs to the tile whose
//! half-open span `[lo, hi)` holds it, except the upper edge of the area, which belongs to the
//! last column or row. Tiles are numbered row by row from the lower left: `j * nx + i`.

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Point, Rect};

use crate::codes::{NO_TILE_AREA, TILE_SIZE, TOO_MANY_TILES};

/// The most tiles a grid may have. It bounds the memory of a map (8 bytes per tile and value).
pub const MAX_TILES: usize = 1 << 24;

/// A uniform tile grid. See the module docs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileGrid {
    area: Rect,
    tile_w: Dbu,
    tile_h: Dbu,
    nx: u32,
    ny: u32,
}

/// The tiles of a span of `len` in tiles of `tile`, the last one clipped.
fn count(len: i64, tile: i64) -> i64 {
    (len + tile - 1) / tile
}

impl TileGrid {
    /// The grid of `tile_w` by `tile_h` tiles over `area`.
    ///
    /// # Errors
    /// `PLC0901` when `area` is empty, `PLC0902` when a tile size is below 1 and `PLC0903` when
    /// the grid has more than [`MAX_TILES`] tiles.
    pub fn new(area: Rect, tile_w: Dbu, tile_h: Dbu) -> Result<TileGrid, Diagnostic> {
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
        if tile_w < 1 || tile_h < 1 {
            return Err(Diagnostic::new(
                TILE_SIZE,
                format!("the tile size {tile_w} by {tile_h} DBU is not at least 1 by 1"),
            ));
        }
        let (nx, ny) = (count(w, i64::from(tile_w)), count(h, i64::from(tile_h)));
        let too_many = || {
            Diagnostic::new(
                TOO_MANY_TILES,
                format!(
                    "tiles of {tile_w} by {tile_h} DBU on a die of {w} by {h} DBU give {nx} by {ny} tiles, more than {MAX_TILES}"
                ),
            )
        };
        let total = usize::try_from(nx * ny).map_err(|_| too_many())?;
        if total > MAX_TILES {
            return Err(too_many());
        }
        Ok(TileGrid {
            area,
            tile_w,
            tile_h,
            nx: u32::try_from(nx).map_err(|_| too_many())?,
            ny: u32::try_from(ny).map_err(|_| too_many())?,
        })
    }

    /// The area the grid covers.
    #[must_use]
    pub fn area(&self) -> Rect {
        self.area
    }

    /// The width of a tile that is not clipped.
    #[must_use]
    pub fn tile_w(&self) -> Dbu {
        self.tile_w
    }

    /// The height of a tile that is not clipped.
    #[must_use]
    pub fn tile_h(&self) -> Dbu {
        self.tile_h
    }

    /// The number of columns.
    #[must_use]
    pub fn nx(&self) -> usize {
        self.nx as usize
    }

    /// The number of rows.
    #[must_use]
    pub fn ny(&self) -> usize {
        self.ny as usize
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

    /// The span of column `i`, clipped to the area.
    #[must_use]
    pub fn x_span(&self, i: usize) -> (Dbu, Dbu) {
        span(self.area.lo.x, self.area.hi.x, self.tile_w, i)
    }

    /// The span of row `j`, clipped to the area.
    #[must_use]
    pub fn y_span(&self, j: usize) -> (Dbu, Dbu) {
        span(self.area.lo.y, self.area.hi.y, self.tile_h, j)
    }

    /// Tile `(i, j)` as a rectangle, clipped to the area.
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
        let (x0, x1) = self.x_span(i);
        let (y0, y1) = self.y_span(j);
        (i64::from(x1) - i64::from(x0)) * (i64::from(y1) - i64::from(y0))
    }
}

fn span(lo: Dbu, hi: Dbu, tile: Dbu, k: usize) -> (Dbu, Dbu) {
    let k = i64::try_from(k).unwrap_or(i64::MAX / 4);
    let a = i64::from(lo) + k * i64::from(tile);
    let b = (a + i64::from(tile)).min(i64::from(hi));
    // Both lie in `[lo, hi]` for a column of the grid.
    #[allow(clippy::cast_possible_truncation, reason = "inside the area")]
    (a.min(i64::from(hi)) as Dbu, b as Dbu)
}
