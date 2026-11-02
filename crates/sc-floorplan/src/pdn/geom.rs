//! Rectangles of shapes, pins and instances, and an index for overlap queries.

use sc_core::geom::{Dbu, Orient, Point, Rect, oriented2};
use sc_db::library::MasterClass;
use sc_db::{BlockageKind, Design, LibSet, MasterRef, PlaceStatus, Seg, SegForm};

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

/// The metal of a segment: a path is its centre line widened by half the width on each side
/// and lengthened by its extensions (0 for special wiring by default); a rectangle is itself;
/// a virtual connection has none. `None` also when a coordinate leaves the 32-bit range.
#[must_use]
pub fn seg_rect(s: &Seg) -> Option<Rect> {
    match s.form {
        SegForm::Virtual => None,
        SegForm::Rect => Some(Rect { lo: s.a, hi: s.b }),
        SegForm::Path => {
            let half_lo = i64::from(s.width) / 2;
            let half_hi = i64::from(s.width) - half_lo;
            let ea = i64::from(s.ext_a.unwrap_or(0));
            let eb = i64::from(s.ext_b.unwrap_or(0));
            let (a, b) = (s.a, s.b);
            let fit = |v: i64| Dbu::try_from(v).ok();
            if a.y == b.y {
                let (x0, e0, x1, e1) = if a.x <= b.x {
                    (a.x, ea, b.x, eb)
                } else {
                    (b.x, eb, a.x, ea)
                };
                Some(Rect {
                    lo: Point {
                        x: fit(i64::from(x0) - e0)?,
                        y: fit(i64::from(a.y) - half_lo)?,
                    },
                    hi: Point {
                        x: fit(i64::from(x1) + e1)?,
                        y: fit(i64::from(a.y) + half_hi)?,
                    },
                })
            } else {
                let (y0, e0, y1, e1) = if a.y <= b.y {
                    (a.y, ea, b.y, eb)
                } else {
                    (b.y, eb, a.y, ea)
                };
                Some(Rect {
                    lo: Point {
                        x: fit(i64::from(a.x) - half_lo)?,
                        y: fit(i64::from(y0) - e0)?,
                    },
                    hi: Point {
                        x: fit(i64::from(a.x) + half_hi)?,
                        y: fit(i64::from(y1) + e1)?,
                    },
                })
            }
        }
    }
}

/// A rectangle of a master (relative to its origin, north orientation) placed at `at` in
/// orientation `o`; `size` is the master size. `None` when it leaves the 32-bit range.
#[must_use]
pub fn place_rect(r: Rect, size: Point, o: Orient, at: Point) -> Option<Rect> {
    let s = [size.x, size.y];
    let p = |q: Point| {
        let d = oriented2([q.x.checked_mul(2)?, q.y.checked_mul(2)?], s, o);
        Some(Point {
            x: Dbu::try_from(d[0] / 2 + i64::from(at.x)).ok()?,
            y: Dbu::try_from(d[1] / 2 + i64::from(at.y)).ok()?,
        })
    };
    Some(Rect::new(p(r.lo)?, p(r.hi)?))
}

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
        let shapes = m
            .obstructions
            .iter()
            .chain(m.pins.iter().flat_map(|p| p.shapes.iter()));
        for s in shapes {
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
        ix.wide.sort_by_key(|(r, id)| (r.lo.y, r.lo.x, *id));
        ix.tall.sort_by_key(|(r, id)| (r.lo.x, r.lo.y, *id));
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

/// Whether `r` overlaps one of `blockers` with a positive area.
#[must_use]
pub fn blocked(r: &Rect, blockers: &[Rect]) -> bool {
    blockers.iter().any(|b| overlap(r, b).is_some())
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
