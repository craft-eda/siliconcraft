//! The slot grid of a pin boundary.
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
//! `IOPlacer::findLayerSlots` at commit `6556255d`). The slots are numbered counter-clockwise
//! from the lower-left corner: bottom edge to the right, right edge up, top edge to the left,
//! left edge down. A grid holds four index ranges, not the slots, so it costs the same for any
//! number of slots; a slot is computed from its index in constant time.

use sc_core::geom::{Point, Rect};

/// One of the four edges of the boundary, in slot order.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
    /// The four edges in slot order.
    pub const ALL: [Edge; 4] = [Edge::Bottom, Edge::Right, Edge::Top, Edge::Left];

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

/// The rules of a [`SlotGrid`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SlotRules {
    /// The layer of the bottom and top edges.
    pub bottom_top: EdgeLayer,
    /// The layer of the left and right edges.
    pub left_right: EdgeLayer,
    /// Minimum spacing between pins in tracks, above 0.
    pub min_tracks: i64,
}

impl SlotRules {
    /// The layer of `edge`.
    #[must_use]
    pub fn layer(&self, edge: Edge) -> &EdgeLayer {
        if edge.along_x() {
            &self.bottom_top
        } else {
            &self.left_right
        }
    }
}

/// One slot: its index in the grid, its point on the boundary and its edge.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    /// The index, counter-clockwise from the lower-left corner.
    pub index: u64,
    /// The point on the boundary.
    pub at: Point,
    /// The edge.
    pub edge: Edge,
}

/// The slot index range of one edge: track indices `lo..=hi` of `step` from `offset`.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Range {
    lo: i64,
    hi: i64,
    step: i64,
    offset: i64,
}

impl Range {
    fn new(start: i64, end: i64, l: &EdgeLayer, min_tracks: i64) -> Range {
        let step = l.pitch * min_tracks;
        let half = (l.width + 1) / 2;
        let corner = div_ceil(l.keepout, step);
        Range {
            lo: div_ceil(start + half - l.offset, step).max(0) + corner,
            hi: (end - half - l.offset).div_euclid(step) - corner,
            step,
            offset: l.offset,
        }
    }

    fn len(&self) -> u64 {
        u64::try_from(self.hi - self.lo + 1).unwrap_or(0)
    }

    /// The coordinate of track index `k`.
    fn at(&self, k: i64) -> i64 {
        self.offset + k * self.step
    }
}

fn div_ceil(a: i64, b: i64) -> i64 {
    -((-a).div_euclid(b))
}

/// The slots of a boundary under a set of rules.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SlotGrid {
    boundary: Rect,
    x: Range,
    y: Range,
}

impl SlotGrid {
    /// The grid of `boundary` under `rules`. The track pitches and `min_tracks` must be above
    /// 0; [`crate::resolve`] checks them.
    #[must_use]
    pub fn new(boundary: Rect, rules: &SlotRules) -> SlotGrid {
        let (lo_x, lo_y) = (i64::from(boundary.lo.x), i64::from(boundary.lo.y));
        let (hi_x, hi_y) = (i64::from(boundary.hi.x), i64::from(boundary.hi.y));
        SlotGrid {
            boundary,
            x: Range::new(lo_x, hi_x, &rules.bottom_top, rules.min_tracks),
            y: Range::new(lo_y, hi_y, &rules.left_right, rules.min_tracks),
        }
    }

    /// The boundary.
    #[must_use]
    pub fn boundary(&self) -> Rect {
        self.boundary
    }

    /// The number of slots on `edge`.
    #[must_use]
    pub fn count(&self, edge: Edge) -> u64 {
        if edge.along_x() {
            self.x.len()
        } else {
            self.y.len()
        }
    }

    /// The number of slots.
    #[must_use]
    pub fn len(&self) -> u64 {
        2 * (self.x.len() + self.y.len())
    }

    /// Whether the grid has no slot.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The slot `index`, or `None` past the last one. The point lies on the closed boundary, so
    /// the `hi` edges count.
    ///
    /// # Panics
    /// Never for a boundary with `i32` corners: a slot lies inside its edge.
    #[must_use]
    #[allow(
        clippy::expect_used,
        reason = "a slot lies inside its edge, whose ends are i32"
    )]
    pub fn get(&self, index: u64) -> Option<Slot> {
        let mut k = index;
        for edge in Edge::ALL {
            let count = self.count(edge);
            if k < count {
                let k = i64::try_from(k).expect("a slot index below the count fits i64");
                let bnd = self.boundary;
                let (x, y) = match edge {
                    Edge::Bottom => (self.x.at(self.x.lo + k), i64::from(bnd.lo.y)),
                    Edge::Right => (i64::from(bnd.hi.x), self.y.at(self.y.lo + k)),
                    Edge::Top => (self.x.at(self.x.hi - k), i64::from(bnd.hi.y)),
                    Edge::Left => (i64::from(bnd.lo.x), self.y.at(self.y.hi - k)),
                };
                let fit = |v: i64| i32::try_from(v).expect("a slot coordinate fits i32");
                return Some(Slot {
                    index,
                    at: Point {
                        x: fit(x),
                        y: fit(y),
                    },
                    edge,
                });
            }
            k -= count;
        }
        None
    }

    /// Every slot in index order.
    pub fn iter(&self) -> impl Iterator<Item = Slot> + '_ {
        (0..self.len()).map_while(|i| self.get(i))
    }

    /// The slots of `n` pins, in pin order, spread evenly over the `S` slots: pin `i` takes
    /// slot `floor((2i + 1) * S / (2n))`, so the pins keep their order. `None` when `n` is
    /// above `S`. The spread is our convention, not a published one; the reference assigns
    /// pins to slots by connectivity.
    ///
    /// # Panics
    /// Never: every index is below the slot count.
    #[must_use]
    #[allow(clippy::expect_used, reason = "the slot index is below the slot count")]
    pub fn spread(&self, n: usize) -> Option<Vec<Slot>> {
        let total = self.len();
        let count = u64::try_from(n).ok()?;
        if count > total {
            return None;
        }
        Some(
            (0..count)
                .map(|i| {
                    let k = (2 * u128::from(i) + 1) * u128::from(total) / (2 * u128::from(count));
                    let k = u64::try_from(k).expect("an index below the slot count fits u64");
                    self.get(k)
                        .expect("an index below the slot count is a slot")
                })
                .collect(),
        )
    }
}

/// The shape of a pin of width `width` on `edge`, relative to its point: a square of the width,
/// centred on the point along the edge and reaching from the edge into the boundary. Our
/// convention, not a published one.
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
