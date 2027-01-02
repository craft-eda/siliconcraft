//! Small helpers on rectangles.

use craft_core::geom::{Dbu, Point, Rect};

/// True when `a` and `b` overlap or touch.
#[must_use]
pub fn meets(a: Rect, b: Rect) -> bool {
    a.lo.x <= b.hi.x && b.lo.x <= a.hi.x && a.lo.y <= b.hi.y && b.lo.y <= a.hi.y
}

/// `r` grown by `d` on all sides, saturating at the 32-bit range.
#[must_use]
pub fn grow(r: Rect, d: Dbu) -> Rect {
    Rect {
        lo: Point {
            x: r.lo.x.saturating_sub(d),
            y: r.lo.y.saturating_sub(d),
        },
        hi: Point {
            x: r.hi.x.saturating_add(d),
            y: r.hi.y.saturating_add(d),
        },
    }
}

/// `r` moved by `(dx, dy)`, saturating at the 32-bit range.
#[must_use]
pub fn shift(r: Rect, dx: Dbu, dy: Dbu) -> Rect {
    Rect {
        lo: Point {
            x: r.lo.x.saturating_add(dx),
            y: r.lo.y.saturating_add(dy),
        },
        hi: Point {
            x: r.hi.x.saturating_add(dx),
            y: r.hi.y.saturating_add(dy),
        },
    }
}

/// The gaps between `a` and `b` along x and y, 0 where they overlap or touch.
#[must_use]
pub fn gaps(a: Rect, b: Rect) -> (i64, i64) {
    let gap = |alo: Dbu, ahi: Dbu, blo: Dbu, bhi: Dbu| {
        (i64::from(blo) - i64::from(ahi))
            .max(i64::from(alo) - i64::from(bhi))
            .max(0)
    };
    (
        gap(a.lo.x, a.hi.x, b.lo.x, b.hi.x),
        gap(a.lo.y, a.hi.y, b.lo.y, b.hi.y),
    )
}

/// The maximal rectangles of the union of `rects`, sorted; the rectangles as given when the union
/// is too large for the rule engine's geometry (it then checks them the same way).
#[must_use]
pub fn maximal_rects(rects: &[Rect]) -> Vec<Rect> {
    let fixed: Vec<(Rect, bool)> = rects.iter().map(|&r| (r, true)).collect();
    let mut out: Vec<Rect> = sc_drc::poly::build(&fixed).map_or_else(
        |_| rects.to_vec(),
        |g| g.maxrects.iter().map(|p| p.rect).collect(),
    );
    out.sort_unstable();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(a: i32, b: i32, c: i32, d: i32) -> Rect {
        Rect {
            lo: Point { x: a, y: b },
            hi: Point { x: c, y: d },
        }
    }

    #[test]
    fn the_maximal_rectangles_of_an_l() {
        let got = maximal_rects(&[r(0, 0, 10, 40), r(10, 0, 30, 10)]);
        assert_eq!(got, vec![r(0, 0, 10, 40), r(0, 0, 30, 10)]);
    }

    #[test]
    fn gaps_are_zero_along_an_axis_of_overlap() {
        assert_eq!(gaps(r(0, 0, 10, 10), r(5, 15, 8, 20)), (0, 5));
        assert_eq!(gaps(r(0, 0, 10, 10), r(13, 14, 20, 20)), (3, 4));
    }
}
