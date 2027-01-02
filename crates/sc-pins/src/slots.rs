//! The slot grid of a pin boundary.
//!
//! The pins sit on the edges of a boundary rectangle (the die or the core). The bottom and top
//! edges take layers whose tracks run vertically, the left and right edges layers whose tracks
//! run horizontally; an edge may have several layers. A slot is a track position of one layer
//! along the edge:
//!
//! - the slots of a track pattern of a layer are `offset + k * step`, `k` from 0, with `step`
//!   the minimum spacing in tracks times the step of the pattern and `offset` its first track;
//! - the first slot index is the first whose pin shape (half the layer width, rounded up, to
//!   each side) starts at or after the edge start, plus `ceil(keepout / step)` slots of corner
//!   keep-out; the last slot is found the same way from the edge end, and is at most the last
//!   track of the pattern (`k * min_tracks <= count - 1`; the reference compares the slot index
//!   with `count - 1` itself, which for a pattern that ends before the edge would put slots past
//!   its last track: our correction).
//!
//! A layer with several patterns along the edge has the slots of each (one [`EdgeLayer`] per
//! pattern), as the reference makes slots per pattern.
//!
//! This is the slot grid of the reference pin placer at its default spacing (`OpenROAD`
//! `IOPlacer::findLayerSlots` at commit `6556255d`). The reference makes the slots of each
//! layer of an edge on its own (`IOPlacer::findSlots`), so the minimum spacing holds per layer
//! and two layers may have a slot at the same position; so does this grid. The slots of an
//! edge are the union of the slots of its layers, each slot keeping its layer, in the order of
//! their position along the edge, a tie in the order of the layer list: our convention (the
//! reference appends the slots layer by layer). The slots are numbered counter-clockwise from
//! the lower-left corner: bottom edge to the right, right edge up, top edge to the left, left
//! edge down. The grid holds the positions of one bottom and one left edge (the top and the
//! right edge are the same positions), 16 bytes a position, and finds any slot from its index
//! in constant time.

use craft_core::geom::{Orient, Point, Rect, turn_rect};
use craft_core::id::LayerId;
use serde::{Deserialize, Serialize};

/// One of the four edges of the boundary, in slot order.
#[derive(Copy, Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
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

/// One track pattern of a pin layer of an edge, along the edge.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct EdgeLayer {
    /// The layer.
    pub layer: LayerId,
    /// Track pitch along the edge in DBU, above 0.
    pub pitch: i64,
    /// Position of the first track along the edge in DBU.
    pub offset: i64,
    /// The number of tracks of the pattern, above 0.
    pub count: i64,
    /// The pin width in DBU (the layer width), 0 or more.
    pub width: i64,
    /// The pin depth into the boundary in DBU, the width or more: see [`pin_depth`].
    pub depth: i64,
    /// `AREA` of the layer in DBU squared, when it has one.
    pub min_area: Option<i64>,
    /// Corner keep-out in DBU, 0 or more.
    pub keepout: i64,
}

/// The rules of a [`SlotGrid`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotRules {
    /// The layers of the bottom and top edges (vertical tracks), in list order.
    pub vertical: Vec<EdgeLayer>,
    /// The layers of the left and right edges (horizontal tracks), in list order.
    pub horizontal: Vec<EdgeLayer>,
    /// Minimum spacing between pins of one layer in tracks, above 0.
    pub min_tracks: i64,
}

impl SlotRules {
    /// The layers of `edge`.
    #[must_use]
    pub fn layers(&self, edge: Edge) -> &[EdgeLayer] {
        if edge.along_x() {
            &self.vertical
        } else {
            &self.horizontal
        }
    }

    /// The edge layer of `layer` on `edge`, if the edge has it.
    #[must_use]
    pub fn layer(&self, edge: Edge, layer: LayerId) -> Option<&EdgeLayer> {
        self.layers(edge).iter().find(|l| l.layer == layer)
    }

    /// The number of slots on `edge` for `boundary`, without building a [`SlotGrid`].
    #[must_use]
    pub fn edge_count(&self, boundary: Rect, edge: Edge) -> u64 {
        let (start, end) = if edge.along_x() {
            (i64::from(boundary.lo.x), i64::from(boundary.hi.x))
        } else {
            (i64::from(boundary.lo.y), i64::from(boundary.hi.y))
        };
        self.layers(edge)
            .iter()
            .map(|l| layer_count(start, end, l, self.min_tracks))
            .fold(0_u64, u64::saturating_add)
    }

    /// The total number of slots on `boundary`, without building a [`SlotGrid`].
    #[must_use]
    pub fn slot_count(&self, boundary: Rect) -> u64 {
        self.edge_count(boundary, Edge::Bottom)
            .saturating_add(self.edge_count(boundary, Edge::Left))
            .saturating_mul(2)
    }
}

/// One slot: its index in the grid, its point on the boundary, its edge and its layer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    /// The index, counter-clockwise from the lower-left corner.
    pub index: u64,
    /// The point on the boundary.
    pub at: Point,
    /// The edge.
    pub edge: Edge,
    /// The layer.
    pub layer: LayerId,
}

/// The inclusive slot index range `[lo, hi]` of one layer along an edge from `start` to `end`.
fn layer_range(start: i64, end: i64, l: &EdgeLayer, min_tracks: i64) -> (i64, i64) {
    if l.pitch <= 0 || min_tracks <= 0 || l.count <= 0 {
        return (1, 0);
    }
    let step = i128::from(l.pitch) * i128::from(min_tracks);
    let half = (i128::from(l.width) + 1) / 2;
    let corner = -((-i128::from(l.keepout)).div_euclid(step));
    let lo = -((-(i128::from(start) + half - i128::from(l.offset))).div_euclid(step));
    let lo = lo.max(0) + corner;
    let last = (i128::from(l.count) - 1).div_euclid(i128::from(min_tracks));
    let hi = (i128::from(end) - half - i128::from(l.offset))
        .div_euclid(step)
        .min(last)
        - corner;
    match (i64::try_from(lo), i64::try_from(hi)) {
        (Ok(lo), Ok(hi)) => (lo, hi),
        _ => (1, 0),
    }
}

fn layer_count(start: i64, end: i64, l: &EdgeLayer, min_tracks: i64) -> u64 {
    let (lo, hi) = layer_range(start, end, l, min_tracks);
    if hi < lo {
        0
    } else {
        u64::try_from(i128::from(hi) - i128::from(lo) + 1).unwrap_or(u64::MAX)
    }
}

/// The slot positions of one layer along an edge from `start` to `end`.
fn layer_positions(
    start: i64,
    end: i64,
    l: &EdgeLayer,
    min_tracks: i64,
) -> impl Iterator<Item = i64> {
    let (lo, hi) = layer_range(start, end, l, min_tracks);
    let step = i128::from(l.pitch) * i128::from(min_tracks);
    let offset = i128::from(l.offset);
    (lo..=hi).map(move |k| i64::try_from(offset + i128::from(k) * step).unwrap_or(i64::MAX))
}

fn div_ceil(a: i64, b: i64) -> i64 {
    -((-a).div_euclid(b))
}

/// The positions of an edge: the union of the slots of its layers, by position, a tie in
/// layer order.
fn edge_positions(
    start: i64,
    end: i64,
    layers: &[EdgeLayer],
    min_tracks: i64,
) -> Vec<(i64, LayerId)> {
    let mut v: Vec<(i64, usize, LayerId)> = layers
        .iter()
        .enumerate()
        .flat_map(|(i, l)| layer_positions(start, end, l, min_tracks).map(move |p| (p, i, l.layer)))
        .collect();
    v.sort_unstable_by_key(|&(p, i, _)| (p, i));
    v.into_iter().map(|(p, _, l)| (p, l)).collect()
}

/// The slots of a boundary under a set of rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotGrid {
    boundary: Rect,
    /// Positions along x of the bottom and top edges.
    x: Vec<(i64, LayerId)>,
    /// Positions along y of the left and right edges.
    y: Vec<(i64, LayerId)>,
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
            x: edge_positions(lo_x, hi_x, &rules.vertical, rules.min_tracks),
            y: edge_positions(lo_y, hi_y, &rules.horizontal, rules.min_tracks),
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
        let n = if edge.along_x() {
            self.x.len()
        } else {
            self.y.len()
        };
        u64::try_from(n).unwrap_or(u64::MAX)
    }

    /// The number of slots of `layer` on `edge`.
    #[must_use]
    pub fn count_on(&self, edge: Edge, layer: LayerId) -> u64 {
        let v = if edge.along_x() { &self.x } else { &self.y };
        let n = v.iter().filter(|s| s.1 == layer).count();
        u64::try_from(n).unwrap_or(u64::MAX)
    }

    /// The number of slots.
    #[must_use]
    pub fn len(&self) -> u64 {
        2 * (self.count(Edge::Bottom) + self.count(Edge::Left))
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
                let k = usize::try_from(k).expect("a slot index below the count fits usize");
                let bnd = self.boundary;
                let (x, y, layer) = match edge {
                    Edge::Bottom => (self.x[k].0, i64::from(bnd.lo.y), self.x[k].1),
                    Edge::Right => (i64::from(bnd.hi.x), self.y[k].0, self.y[k].1),
                    Edge::Top => {
                        let s = self.x[self.x.len() - 1 - k];
                        (s.0, i64::from(bnd.hi.y), s.1)
                    }
                    Edge::Left => {
                        let s = self.y[self.y.len() - 1 - k];
                        (i64::from(bnd.lo.x), s.0, s.1)
                    }
                };
                let fit = |v: i64| i32::try_from(v).expect("a slot coordinate fits i32");
                return Some(Slot {
                    index,
                    at: Point {
                        x: fit(x),
                        y: fit(y),
                    },
                    edge,
                    layer,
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
                    self.get(spread_index(i, count, total))
                        .expect("an index below the slot count is a slot")
                })
                .collect(),
        )
    }

    /// The slots of `n` pins spread evenly over the slots `free` (indices of this grid, in
    /// index order), as [`SlotGrid::spread`] spreads over all: pin `i` takes
    /// `free[floor((2i + 1) * F / (2n))]`. `None` when `n` is above `F` or an index is not a
    /// slot.
    #[must_use]
    pub fn spread_among(&self, free: &[u64], n: usize) -> Option<Vec<Slot>> {
        let total = u64::try_from(free.len()).ok()?;
        let count = u64::try_from(n).ok()?;
        if count > total {
            return None;
        }
        (0..count)
            .map(|i| {
                let k = usize::try_from(spread_index(i, count, total)).ok()?;
                self.get(*free.get(k)?)
            })
            .collect()
    }

    /// The index of the slot across the boundary from slot `index`: on the opposite edge, at
    /// the same position along the edge and on the same layer (the bottom and top edges share
    /// their positions, as do the left and right edges). `None` past the last slot.
    #[must_use]
    pub fn mirror(&self, index: u64) -> Option<u64> {
        let (b, r) = (self.count(Edge::Bottom), self.count(Edge::Right));
        let k = index;
        if k < b {
            Some(b + r + (b - 1 - k))
        } else if k < b + r {
            Some(2 * b + r + (r - 1 - (k - b)))
        } else if k < 2 * b + r {
            Some(b - 1 - (k - b - r))
        } else if k < self.len() {
            Some(b + (r - 1 - (k - 2 * b - r)))
        } else {
            None
        }
    }

    /// The position of `slot` along its edge: x on the bottom and top edges, y on the left
    /// and right edges.
    #[must_use]
    pub fn along(slot: &Slot) -> i64 {
        along(slot.edge, slot.at)
    }
}

/// The index of pin `i` of `count` spread over `total` slots: `floor((2i + 1) * total /
/// (2 * count))`, below `total` for `i < count`.
fn spread_index(i: u64, count: u64, total: u64) -> u64 {
    let k = (2 * u128::from(i) + 1) * u128::from(total) / (2 * u128::from(count));
    u64::try_from(k).unwrap_or(u64::MAX)
}

/// The position of the point `at` along `edge`: x on the bottom and top edges, y on the left
/// and right edges.
#[must_use]
pub fn along(edge: Edge, at: Point) -> i64 {
    if edge.along_x() {
        i64::from(at.x)
    } else {
        i64::from(at.y)
    }
}

/// The edge of `boundary` that the point `at` lies on, or `None` for a point off the edges or
/// on a corner (where two edges meet). The `hi` edges count.
#[must_use]
pub fn edge_of(boundary: Rect, at: Point) -> Option<Edge> {
    let (lo, hi) = (boundary.lo, boundary.hi);
    let in_x = at.x > lo.x && at.x < hi.x;
    let in_y = at.y > lo.y && at.y < hi.y;
    if in_x && at.y == lo.y {
        Some(Edge::Bottom)
    } else if in_x && at.y == hi.y {
        Some(Edge::Top)
    } else if in_y && at.x == lo.x {
        Some(Edge::Left)
    } else if in_y && at.x == hi.x {
        Some(Edge::Right)
    } else {
        None
    }
}

/// The depth of a pin of width `width` into the boundary, on a layer with the minimum area
/// `min_area` (`AREA` and `LEF58_AREA`, in DBU squared) and the manufacturing grid `grid`: the width, or the first
/// depth that gives the area, rounded up to the grid. This is the length of the reference pin
/// placer, `max(width, ceil(area / width))` rounded up to the grid (`OpenROAD`
/// `IOPlacer::computePinSize` at commit `6556255d`), with the exact layer width where the
/// reference widens an odd width by one unit. A grid of 0 or 1 is no grid.
#[must_use]
pub fn pin_depth(width: i32, min_area: Option<i64>, grid: i32) -> i32 {
    if width <= 0 {
        return 0;
    }
    let w = i64::from(width);
    let need = min_area.map_or(0, |a| div_ceil(a.max(0), w));
    let d = w.max(need);
    let g = i64::from(grid);
    let d = if g > 1 { div_ceil(d, g) * g } else { d };
    i32::try_from(d).unwrap_or(i32::MAX)
}

/// The shape of a pin on `edge`, relative to its point: `size` along the edge, centred on the
/// point (the odd DBU on the high side), and `depth` from the edge into the boundary. The shape
/// of the bottom edge is turned to the other edges with `craft_core::geom::turn_rect`: mirrored
/// about the x axis for the top edge (`FS`), turned by 90 degrees for the right edge (`W`) and
/// mirrored about the diagonal for the left edge (`FW`). Negative sizes count as 0.
///
/// # Panics
/// Never: the corners are within the size and depth of the origin, which `i32` holds.
#[must_use]
#[allow(
    clippy::expect_used,
    reason = "the turned corners stay within the size and depth of the origin"
)]
pub fn pin_rect(edge: Edge, size: i32, depth: i32) -> Rect {
    let (w, d) = (size.max(0), depth.max(0));
    let bottom = Rect {
        lo: Point { x: -(w / 2), y: 0 },
        hi: Point { x: w - w / 2, y: d },
    };
    let orient = match edge {
        Edge::Bottom => return bottom,
        Edge::Top => Orient::FS,
        Edge::Right => Orient::W,
        Edge::Left => Orient::FW,
    };
    turn_rect(bottom, orient, Point { x: 0, y: 0 }).expect("a turned pin shape fits i32")
}

#[cfg(test)]
mod tests;
