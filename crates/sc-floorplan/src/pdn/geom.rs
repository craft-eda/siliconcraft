//! Rectangles of shapes, pins and instances, and an index for overlap queries.

use craft_core::geom::{Dbu, Point, Rect};
use craft_core::id::{InstId, LibCellId};
use craft_db::library::{LayerKind, MasterClass};
use craft_db::{BlockageKind, Design, LibSet, MasterRef, PlaceStatus};
use rayon::prelude::*;

/// The overlap of two rectangles with a positive area.
#[must_use]
pub fn overlap(a: &Rect, b: &Rect) -> Option<Rect> {
    let r = Rect {
        lo: Point {
            x: a.lo.x.max(b.lo.x),
            y: a.lo.y.max(b.lo.y),
        },
        hi: Point {
            x: a.hi.x.min(b.hi.x),
            y: a.hi.y.min(b.hi.y),
        },
    };
    (r.lo.x < r.hi.x && r.lo.y < r.hi.y).then_some(r)
}

/// Whether two rectangles touch or overlap (closed rectangles meet).
#[must_use]
pub fn touch(a: &Rect, b: &Rect) -> bool {
    a.lo.x <= b.hi.x && b.lo.x <= a.hi.x && a.lo.y <= b.hi.y && b.lo.y <= a.hi.y
}

pub use craft_core::geom::place_rect;
pub use craft_db::seg_rect;

/// The routing blockers of each layer: routing blockages of the design and the obstruction
/// and pin shapes of placed block instances (macros). Indexed by layer.
#[must_use]
#[allow(clippy::many_single_char_names, reason = "table and row names")]
pub fn layer_blockers(d: &Design, libs: &LibSet) -> Vec<Vec<Rect>> {
    let mut out: Vec<Vec<Rect>> = vec![Vec::new(); libs.layers().len()];
    let b = &d.blockages;
    for i in 0..b.len() {
        if !*b.alive.get(i) || *b.kind.get(i) != BlockageKind::Routing {
            continue;
        }
        let layer = *b.layer.get(i) as usize;
        if let Some(v) = out.get_mut(layer) {
            v.push(*b.rect.get(i));
        }
    }
    let t = &d.insts;
    for i in 0..t.len() {
        if !*t.alive.get(i) || *t.status.get(i) == PlaceStatus::Unplaced {
            continue;
        }
        let MasterRef::LibCell(c) = *t.master.get(i) else {
            continue;
        };
        let m = libs.master(c);
        if m.class != MasterClass::Block {
            continue;
        }
        let at = Point {
            x: *t.x.get(i),
            y: *t.y.get(i),
        };
        let o = *t.orient.get(i);
        // The pins of a macro are no blockers: they have a net, see [`macro_pins`].
        for s in &m.obstructions {
            if let (Some(v), Some(r)) = (
                out.get_mut(s.layer.index()),
                place_rect(s.rect, m.size, o, at),
            ) {
                v.push(r);
            }
        }
    }
    out
}

/// The hard placement blockages of the design (the halos of the macros among them): no cell is
/// placed on them, so no row has sites there.
#[must_use]
pub fn placement_covers(d: &Design) -> Vec<Rect> {
    let b = &d.blockages;
    (0..b.len())
        .filter(|&i| *b.alive.get(i) && *b.kind.get(i) == BlockageKind::Placement)
        .map(|i| *b.rect.get(i))
        .collect()
}

/// A pin shape of a placed macro on a routing layer.
#[derive(Clone, Copy, Debug)]
pub struct MacroPin {
    /// The layer index.
    pub layer: u32,
    /// The shape, placed.
    pub rect: Rect,
    /// The instance.
    pub inst: InstId,
    /// The master of the instance.
    pub cell: LibCellId,
    /// The index of the pin in the master.
    pub pin: usize,
}

/// The pin shapes of the placed macros on routing layers, in instance, pin and shape order.
#[must_use]
#[allow(clippy::many_single_char_names, reason = "table and row names")]
pub fn macro_pins(d: &Design, libs: &LibSet) -> Vec<MacroPin> {
    let mut out = Vec::new();
    let t = &d.insts;
    for i in 0..t.len() {
        if !*t.alive.get(i) || *t.status.get(i) == PlaceStatus::Unplaced {
            continue;
        }
        let MasterRef::LibCell(c) = *t.master.get(i) else {
            continue;
        };
        let m = libs.master(c);
        if m.class != MasterClass::Block {
            continue;
        }
        let at = Point {
            x: *t.x.get(i),
            y: *t.y.get(i),
        };
        let o = *t.orient.get(i);
        for (k, p) in m.pins.iter().enumerate() {
            for s in &p.shapes {
                if libs.layers().get(s.layer.index()).map(|l| l.kind) != Some(LayerKind::Routing) {
                    continue;
                }
                if let Some(r) = place_rect(s.rect, m.size, o, at) {
                    out.push(MacroPin {
                        layer: s.layer.raw(),
                        rect: r,
                        inst: InstId::new(i),
                        cell: c,
                        pin: k,
                    });
                }
            }
        }
    }
    out
}

/// Whether a placed macro of the design has a pin shape on a routing layer whose pin maps to a
/// supply net of the plan (`PinSupplies`, the rule of the build): the `macro_pins` pattern has
/// something to make.
#[must_use]
pub fn has_supply_macro_pins(d: &Design) -> bool {
    let (Some(libs), Some(data)) = (d.libs.as_deref(), super::data_of(d)) else {
        return false;
    };
    let mut rule = super::supply::PinSupplies::new(data);
    macro_pins(d, libs).iter().any(|p| {
        rule.of(libs, p.cell)
            .get(p.pin)
            .copied()
            .flatten()
            .is_some()
    })
}

/// `r` grown by `by` on every side.
#[must_use]
pub fn grow(r: Rect, by: Dbu) -> Rect {
    Rect {
        lo: Point {
            x: r.lo.x.saturating_sub(by),
            y: r.lo.y.saturating_sub(by),
        },
        hi: Point {
            x: r.hi.x.saturating_add(by),
            y: r.hi.y.saturating_add(by),
        },
    }
}

/// Rectangles with an ID, for overlap queries. Wide shapes are sorted by their lower edge and
/// tall ones by their left edge, so a query scans the shapes whose sorted edge is within the
/// largest extent of the query; for rails and straps that is the shapes that cross it.
#[derive(Debug, Default)]
pub struct Index {
    wide: Vec<(Rect, usize)>,
    tall: Vec<(Rect, usize)>,
    wide_h: i64,
    tall_w: i64,
}

impl Index {
    /// An index of `items`.
    #[must_use]
    pub fn new(items: impl IntoIterator<Item = (Rect, usize)>) -> Index {
        let mut ix = Index::default();
        for (r, id) in items {
            if r.width() >= r.height() {
                ix.wide_h = ix.wide_h.max(r.height());
                ix.wide.push((r, id));
            } else {
                ix.tall_w = ix.tall_w.max(r.width());
                ix.tall.push((r, id));
            }
        }
        ix.wide.par_sort_by_key(|(r, id)| (r.lo.y, r.lo.x, *id));
        ix.tall.par_sort_by_key(|(r, id)| (r.lo.x, r.lo.y, *id));
        ix
    }

    /// The IDs of the shapes that `pred(shape, q)` accepts among those near `q` (within the
    /// largest extent), in ID order.
    pub fn query(&self, q: &Rect, pred: impl Fn(&Rect, &Rect) -> bool) -> Vec<usize> {
        let mut out = Vec::new();
        let lo_y = i64::from(q.lo.y) - self.wide_h;
        let start = self.wide.partition_point(|(r, _)| i64::from(r.lo.y) < lo_y);
        for (r, id) in &self.wide[start..] {
            if r.lo.y > q.hi.y {
                break;
            }
            if pred(r, q) {
                out.push(*id);
            }
        }
        let lo_x = i64::from(q.lo.x) - self.tall_w;
        let start = self.tall.partition_point(|(r, _)| i64::from(r.lo.x) < lo_x);
        for (r, id) in &self.tall[start..] {
            if r.lo.x > q.hi.x {
                break;
            }
            if pred(r, q) {
                out.push(*id);
            }
        }
        out.sort_unstable();
        out
    }
}

/// Rectangles of any size with an ID, for touch queries by small rectangles: the via metal of a
/// layer. The rectangles are split by size class (the powers of two of the width and the height),
/// each class on a grid of bins as large as its largest rectangle, sorted by row and column. A
/// query looks at up to three columns and rows per class, so a long via array among small pads
/// does not widen the search for the pads.
#[derive(Debug, Default)]
pub struct Bins {
    classes: Vec<BinClass>,
}

#[derive(Debug)]
struct BinClass {
    bin_w: i64,
    bin_h: i64,
    /// Row, column, rectangle and ID, sorted.
    items: Vec<(i64, i64, Rect, usize)>,
}

impl Bins {
    /// The bins of `items`.
    #[must_use]
    pub fn new(items: Vec<(Rect, usize)>) -> Bins {
        // Above the extent: a rectangle starts less than one bin before the query.
        let class = |v: i64| (v + 1).max(1).ilog2();
        let mut by: std::collections::BTreeMap<(u32, u32), Vec<(Rect, usize)>> =
            std::collections::BTreeMap::new();
        for (r, id) in items {
            by.entry((class(r.width()), class(r.height())))
                .or_default()
                .push((r, id));
        }
        let classes = by
            .into_iter()
            .map(|((w, h), v)| {
                let (bin_w, bin_h) = (1i64 << (w + 1), 1i64 << (h + 1));
                let mut items: Vec<(i64, i64, Rect, usize)> = v
                    .into_iter()
                    .map(|(r, id)| {
                        (
                            i64::from(r.lo.y).div_euclid(bin_h),
                            i64::from(r.lo.x).div_euclid(bin_w),
                            r,
                            id,
                        )
                    })
                    .collect();
                items.par_sort_by_key(|t| (t.0, t.1, t.3));
                BinClass {
                    bin_w,
                    bin_h,
                    items,
                }
            })
            .collect();
        Bins { classes }
    }

    /// Calls `f` with the ID of every rectangle that touches `q`.
    pub fn for_touching(&self, q: &Rect, mut f: impl FnMut(usize)) {
        for c in &self.classes {
            let rows = (i64::from(q.lo.y) - c.bin_h).div_euclid(c.bin_h)
                ..=i64::from(q.hi.y).div_euclid(c.bin_h);
            let cols = (i64::from(q.lo.x) - c.bin_w).div_euclid(c.bin_w)
                ..=i64::from(q.hi.x).div_euclid(c.bin_w);
            for row in rows {
                let start = c
                    .items
                    .partition_point(|t| (t.0, t.1) < (row, *cols.start()));
                for t in &c.items[start..] {
                    if (t.0, t.1) > (row, *cols.end()) {
                        break;
                    }
                    if touch(&t.2, q) {
                        f(t.3);
                    }
                }
            }
        }
    }
}

/// Whether `r` touches or overlaps one of `blockers`: shapes of other nets at no spacing.
#[must_use]
pub fn blocked(r: &Rect, blockers: &[Rect]) -> bool {
    blockers.iter().any(|b| touch(r, b))
}

/// The pieces of the interval `[lo, hi]` that the intervals `cuts` leave.
#[must_use]
pub fn cut_interval(lo: Dbu, hi: Dbu, mut cuts: Vec<(Dbu, Dbu)>) -> Vec<(Dbu, Dbu)> {
    cuts.sort_unstable();
    let mut out = Vec::new();
    let mut at = lo;
    for (a, b) in cuts {
        if b <= at {
            continue;
        }
        if a >= hi {
            break;
        }
        if a > at {
            out.push((at, a));
        }
        at = at.max(b);
    }
    if at < hi {
        out.push((at, hi));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_core::geom::Orient;

    fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
    }

    #[test]
    fn cut_interval_leaves_the_gaps() {
        assert_eq!(
            cut_interval(0, 100, vec![(20, 30), (25, 40), (90, 120)]),
            vec![(0, 20), (40, 90)]
        );
        assert_eq!(cut_interval(0, 10, vec![(-5, 20)]), vec![]);
        assert_eq!(cut_interval(0, 10, vec![]), vec![(0, 10)]);
    }

    #[test]
    fn bins_find_what_touches_in_every_size_class() {
        let items = vec![
            (r(0, 0, 100, 18), 0),
            (r(100, 0, 110, 18), 1),
            (r(-5000, 9, 5000, 27), 2),
            (r(500, 500, 510, 510), 3),
            (r(-30, -40, -20, -30), 4),
        ];
        let b = Bins::new(items);
        let found = |q: Rect| {
            let mut v = Vec::new();
            b.for_touching(&q, |i| v.push(i));
            v.sort_unstable();
            v
        };
        // Touches 0 at its edge and the long one at the height of 2; 1 and 3 are off.
        assert_eq!(found(r(50, 18, 60, 20)), vec![0, 2]);
        // A closed corner touch counts, one unit off does not.
        assert_eq!(found(r(110, 18, 120, 28)), vec![1, 2]);
        assert_eq!(found(r(111, 28, 120, 30)), Vec::<usize>::new());
        // Far along the long one only.
        assert_eq!(found(r(4900, 10, 4910, 20)), vec![2]);
        assert_eq!(found(r(505, 505, 506, 506)), vec![3]);
        // Negative coordinates.
        assert_eq!(found(r(-25, -35, -24, -34)), vec![4]);
        assert_eq!(found(r(-20, -30, -19, -29)), vec![4]);
    }

    #[test]
    fn index_finds_crossings() {
        let ix = Index::new([
            (r(0, 0, 100, 4), 0),
            (r(0, 50, 100, 54), 1),
            (r(10, -5, 14, 60), 2),
        ]);
        let q = r(9, 49, 15, 55);
        assert_eq!(ix.query(&q, |a, b| overlap(a, b).is_some()), vec![1, 2]);
    }

    #[test]
    fn place_rect_flips_with_the_cell() {
        // A 10 x 20 cell with a rail at the bottom, flipped south at (100, 200): the rail
        // moves to the top of the box.
        let rail = r(0, -2, 10, 2);
        assert_eq!(
            place_rect(
                rail,
                Point { x: 10, y: 20 },
                Orient::FS,
                Point { x: 100, y: 200 }
            ),
            Some(r(100, 218, 110, 222))
        );
        assert_eq!(
            place_rect(
                rail,
                Point { x: 10, y: 20 },
                Orient::N,
                Point { x: 100, y: 200 }
            ),
            Some(r(100, 198, 110, 202))
        );
    }
}
