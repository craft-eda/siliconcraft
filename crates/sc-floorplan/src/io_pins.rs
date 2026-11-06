//! I/O pin slots on a boundary and the even spread of the pins over them.
//!
//! The pins sit on the edges of a boundary rectangle (the die or the core). Each edge has a
//! layer: the bottom and top edges take a layer whose tracks run vertically, the left and right
//! edges one whose tracks run horizontally. A slot is a track position along the edge:
//!
//! - the slots of an edge are `offset + k * step`, with `step` the minimum spacing in tracks
//!   times the track pitch along the edge and `offset` the first track of the layer;
//! - the first slot index is the first whose pin shape (half the layer width, rounded up, to
//!   each side) starts at or after the edge start, plus `ceil(keepout / step)` slots of corner
//!   keep-out; the last slot is found the same way from the edge end.
//!
//! This is the slot grid of the reference pin placer at its default spacing (`OpenROAD`
//! `IOPlacer::findLayerSlots` at commit `6556255d`). The slots are listed counter-clockwise from
//! the lower-left corner: bottom edge to the right, right edge up, top edge to the left, left
//! edge down. Pin `i` of `n` takes slot `floor((2i + 1) * S / (2n))` of the `S` slots, so the
//! pins keep port order and are spread evenly over the slots. That spread is our convention,
//! not a published one; the reference assigns pins to slots by connectivity. The work is serial
//! and in proportion to the number of pins, small next to the placement that follows.

use sc_core::geom::{Point, Rect};

/// One of the four edges of the boundary.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Edge {
    /// The bottom edge; pins move along x.
    Bottom,
    /// The right edge; pins move along y.
    Right,
    /// The top edge; pins move along x.
    Top,
    /// The left edge; pins move along y.
    Left,
}

impl Edge {
    /// Whether pins on this edge move along x (bottom and top).
    #[must_use]
    pub fn along_x(self) -> bool {
        matches!(self, Edge::Bottom | Edge::Top)
    }
}

/// The track grid of the pin layer of an edge, along the edge.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EdgeLayer {
    /// Track pitch along the edge in DBU, above 0.
    pub pitch: i64,
    /// Position of the first track along the edge in DBU.
    pub offset: i64,
    /// The pin width in DBU (the layer width), 0 or more.
    pub width: i64,
    /// Corner keep-out in DBU, 0 or more.
    pub keepout: i64,
}

/// The rules of [`slot`], [`slot_counts`] and [`spread`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SlotRules {
    /// The layer of the bottom and top edges.
    pub bottom_top: EdgeLayer,
    /// The layer of the left and right edges.
    pub left_right: EdgeLayer,
    /// Minimum spacing between pins in tracks, above 0.
    pub min_tracks: i64,
}

/// One slot: its point on the boundary and its edge.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    /// The point on the boundary.
    pub at: Point,
    /// The edge.
    pub edge: Edge,
}

/// The slot index range `lo..=hi` of one edge from `start` to `end` (along the edge).
fn index_range(start: i64, end: i64, l: &EdgeLayer, min_tracks: i64) -> (i64, i64, i64) {
    let step = l.pitch * min_tracks;
    let half = (l.width + 1) / 2;
    let corner = div_ceil(l.keepout, step);
    let lo = div_ceil(start + half - l.offset, step).max(0) + corner;
    let hi = (end - half - l.offset).div_euclid(step) - corner;
    (lo, hi, step)
}

fn div_ceil(a: i64, b: i64) -> i64 {
    -((-a).div_euclid(b))
}

/// The number of slots on each edge, in the order bottom, right, top, left.
#[must_use]
pub fn slot_counts(boundary: Rect, r: &SlotRules) -> [u64; 4] {
    let (lo_x, lo_y) = (i64::from(boundary.lo.x), i64::from(boundary.lo.y));
    let (hi_x, hi_y) = (i64::from(boundary.hi.x), i64::from(boundary.hi.y));
    let count = |(lo, hi, _): (i64, i64, i64)| u64::try_from(hi - lo + 1).unwrap_or(0);
    let x = count(index_range(lo_x, hi_x, &r.bottom_top, r.min_tracks));
    let y = count(index_range(lo_y, hi_y, &r.left_right, r.min_tracks));
    [x, y, x, y]
}

/// The slot `index` (counter-clockwise from the lower-left corner) of `boundary`, or `None`
/// past the last slot. The point lies on the closed boundary, so the `hi` edges count.
///
/// # Panics
/// Never for a `boundary` with `i32` corners: a slot lies inside its edge.
#[must_use]
#[allow(
    clippy::expect_used,
    reason = "a slot lies inside its edge, whose ends are i32"
)]
pub fn slot(boundary: Rect, r: &SlotRules, index: u64) -> Option<Slot> {
    let (lo_x, lo_y) = (i64::from(boundary.lo.x), i64::from(boundary.lo.y));
    let (hi_x, hi_y) = (i64::from(boundary.hi.x), i64::from(boundary.hi.y));
    let (xl, xh, xs) = index_range(lo_x, hi_x, &r.bottom_top, r.min_tracks);
    let (yl, yh, ys) = index_range(lo_y, hi_y, &r.left_right, r.min_tracks);
    let counts = slot_counts(boundary, r);
    let mut k = index;
    let fit = |v: i64| i32::try_from(v).expect("a slot coordinate fits i32");
    let at = |edge: Edge, k: u64| -> Slot {
        let k = i64::try_from(k).expect("a slot index below the count fits i64");
        let (x, y) = match edge {
            Edge::Bottom => (r.bottom_top.offset + (xl + k) * xs, lo_y),
            Edge::Top => (r.bottom_top.offset + (xh - k) * xs, hi_y),
            Edge::Right => (hi_x, r.left_right.offset + (yl + k) * ys),
            Edge::Left => (lo_x, r.left_right.offset + (yh - k) * ys),
        };
        Slot {
            at: Point {
                x: fit(x),
                y: fit(y),
            },
            edge,
        }
    };
    for (edge, &n) in [Edge::Bottom, Edge::Right, Edge::Top, Edge::Left]
        .iter()
        .zip(&counts)
    {
        if k < n {
            return Some(at(*edge, k));
        }
        k -= n;
    }
    None
}

/// The slots of `n` pins, in pin order, spread evenly over the `total` slots of `boundary`:
/// pin `i` takes slot `floor((2i + 1) * total / (2n))`. `None` when `n` is above `total`.
///
/// # Panics
/// Never: every index is below the slot count.
#[must_use]
#[allow(clippy::expect_used, reason = "the slot index is below the slot count")]
pub fn spread(boundary: Rect, r: &SlotRules, n: usize) -> Option<Vec<Slot>> {
    let total: u64 = slot_counts(boundary, r).iter().sum();
    let count = u64::try_from(n).ok()?;
    if count > total {
        return None;
    }
    Some(
        (0..count)
            .map(|i| {
                let k = (2 * u128::from(i) + 1) * u128::from(total) / (2 * u128::from(count));
                let k = u64::try_from(k).expect("an index below the slot count fits u64");
                slot(boundary, r, k).expect("an index below the slot count is a slot")
            })
            .collect(),
    )
}

/// The shape of a pin of width `width` on `edge`, relative to its point: a square of the width,
/// centred on the point along the edge and reaching from the edge into the boundary.
#[must_use]
pub fn pin_shape(edge: Edge, width: i32) -> Rect {
    let w = width.max(0);
    let (a, b) = (-(w / 2), w - w / 2);
    match edge {
        Edge::Bottom => Rect {
            lo: Point { x: a, y: 0 },
            hi: Point { x: b, y: w },
        },
        Edge::Top => Rect {
            lo: Point { x: a, y: -w },
            hi: Point { x: b, y: 0 },
        },
        Edge::Left => Rect {
            lo: Point { x: 0, y: a },
            hi: Point { x: w, y: b },
        },
        Edge::Right => Rect {
            lo: Point { x: -w, y: a },
            hi: Point { x: 0, y: b },
        },
    }
}

#[cfg(test)]
mod tests;
