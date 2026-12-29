//! The world square and its tile grid.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "coordinates are database units (i32) and tile indexes below 2^16; f64 holds them exactly"
)]

use crate::TILE_PX;

/// The world: a square of `2^log2_side` DBU at `origin`, cut into `2^z x 2^z` tiles at level `z`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct World {
    /// Lower-left corner.
    pub origin: [i32; 2],
    /// Log2 of the side in DBU.
    pub log2_side: u8,
    /// The finest level.
    pub zmax: u8,
}

impl World {
    /// The side in DBU.
    #[must_use]
    pub fn side(&self) -> i64 {
        1i64 << self.log2_side.min(40)
    }

    /// The edge of a tile at level `z` in DBU (exact while `z <= log2_side`).
    #[must_use]
    pub fn tile_side(&self, z: u8) -> i64 {
        self.side() >> z.min(62)
    }

    /// Screen pixels per DBU at level `z`.
    #[must_use]
    pub fn px_per_dbu(&self, z: u8) -> f64 {
        TILE_PX as f64 * 2f64.powi(i32::from(z)) / self.side() as f64
    }

    /// True when `id` is a tile of the grid.
    #[must_use]
    pub fn has(&self, id: TileId) -> bool {
        id.z <= self.zmax && (u64::from(id.x) | u64::from(id.y)) < 1u64 << id.z.min(63)
    }
}

/// A tile address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TileId {
    /// Level.
    pub z: u8,
    /// Column.
    pub x: u32,
    /// Row.
    pub y: u32,
}

impl TileId {
    /// `[x0, y0, x1, y1]` in DBU, upper edge exclusive.
    #[must_use]
    pub fn bounds(&self, w: &World) -> [i64; 4] {
        let s = w.tile_side(self.z);
        let x0 = i64::from(w.origin[0]) + i64::from(self.x) * s;
        let y0 = i64::from(w.origin[1]) + i64::from(self.y) * s;
        [x0, y0, x0 + s, y0 + s]
    }
}

/// The level and tiles that cover `view` (`[x0, y0, x1, y1]` in DBU) at `px_per_dbu` screen scale.
///
/// The level is the coarsest one at least as sharp as the screen, capped at `zmax`. Tiles are
/// half-open: a view that ends on a tile edge does not take the next tile. Row-major, y first.
#[must_use]
#[allow(
    clippy::many_single_char_names,
    reason = "z, x, y, w are the grid terms"
)]
pub fn cover(w: &World, view: [f64; 4], px_per_dbu: f64) -> (u8, Vec<TileId>) {
    let mut z = 0u8;
    while z < w.zmax && w.px_per_dbu(z) < px_per_dbu {
        z += 1;
    }
    let n = (1u64 << z) as f64;
    let side = w.side() as f64;
    let ts = side / n;
    let range = |lo: f64, hi: f64, origin: i32| {
        let lo = (lo - f64::from(origin)) / ts;
        let hi = (hi - f64::from(origin)) / ts;
        let last = (n - 1.0).max(0.0);
        let a = lo.floor().clamp(0.0, last);
        let b = (hi.ceil() - 1.0).clamp(0.0, last).max(a);
        // Both are clamped to 0..=n-1 <= u32::MAX.
        (a as u32, b as u32)
    };
    let (x0, x1) = range(view[0], view[2], w.origin[0]);
    let (y0, y1) = range(view[1], view[3], w.origin[1]);
    let mut out = Vec::new();
    for y in y0..=y1 {
        for x in x0..=x1 {
            out.push(TileId { z, x, y });
        }
    }
    (z, out)
}
