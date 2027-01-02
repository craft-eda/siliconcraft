//! Block shapes: a shape is a list of rectangles that may touch but not overlap, one connected
//! region, placed by mirroring it inside its bounding box (the maps of `craft_core::geom`).
//! Areas are exact integers.

use craft_core::geom::{Orient, Point, Rect, place_rect};

/// The most rectangles of one shape. The checks of a shape compare its rectangles in pairs,
/// so the bound keeps them small.
pub const MAX_RECTS: usize = 256;

/// A rectangle from `[x0, y0, x1, y1]`, `None` when it has no area.
#[must_use]
pub fn rect_of(b: [i32; 4]) -> Option<Rect> {
    (b[0] < b[2] && b[1] < b[3]).then_some(Rect {
        lo: Point { x: b[0], y: b[1] },
        hi: Point { x: b[2], y: b[3] },
    })
}

/// `[x0, y0, x1, y1]` of a rectangle.
#[must_use]
pub fn box_of(r: Rect) -> [i32; 4] {
    [r.lo.x, r.lo.y, r.hi.x, r.hi.y]
}

/// A rectangle of `w` by `h` at `(x, y)`, `None` when a corner leaves the 32-bit range.
#[must_use]
pub fn at(x: i32, y: i32, w: i32, h: i32) -> Option<Rect> {
    Some(Rect {
        lo: Point { x, y },
        hi: Point {
            x: x.checked_add(w)?,
            y: y.checked_add(h)?,
        },
    })
}

/// The area two rectangles share.
#[must_use]
pub fn shared(a: &Rect, b: &Rect) -> u128 {
    let w = i64::from(a.hi.x.min(b.hi.x)) - i64::from(a.lo.x.max(b.lo.x));
    let h = i64::from(a.hi.y.min(b.hi.y)) - i64::from(a.lo.y.max(b.lo.y));
    if w <= 0 || h <= 0 {
        0
    } else {
        u128::from(w.unsigned_abs()) * u128::from(h.unsigned_abs())
    }
}

/// The area of a rectangle.
#[must_use]
pub fn area(r: &Rect) -> u128 {
    u128::from(r.width().unsigned_abs()) * u128::from(r.height().unsigned_abs())
}

/// The area of a shape (rectangles that do not overlap).
#[must_use]
pub fn shape_area(rects: &[Rect]) -> u128 {
    rects.iter().map(area).sum()
}

/// True when `r` lies in `outer`.
#[must_use]
pub fn inside(r: &Rect, outer: &Rect) -> bool {
    outer.lo.x <= r.lo.x && r.hi.x <= outer.hi.x && outer.lo.y <= r.lo.y && r.hi.y <= outer.hi.y
}

/// True when `r` is covered by the union of `set` (rectangles that do not overlap): the area
/// they share with `r` sums to its area.
#[must_use]
pub fn covered(r: &Rect, set: &[Rect]) -> bool {
    set.iter().map(|q| shared(r, q)).sum::<u128>() >= area(r)
}

/// The bounding box of rectangles.
#[must_use]
pub fn bbox(rects: &[Rect]) -> Option<Rect> {
    let (first, rest) = rects.split_first()?;
    Some(rest.iter().fold(*first, |a, r| a.union(r)))
}

/// The first pair of rectangles (in index order) that share area.
#[must_use]
pub fn first_overlap(rects: &[Rect]) -> Option<(usize, usize)> {
    (0..rects.len()).find_map(|i| {
        (i + 1..rects.len())
            .find(|&j| shared(&rects[i], &rects[j]) > 0)
            .map(|j| (i, j))
    })
}

/// The number of connected regions of rectangles that do not overlap: two rectangles are in
/// one region when they share a piece of an edge of non-zero length (touching at a corner
/// only does not join them). Union-find (`craft_kernel::union_find`) over the pairs, quadratic in
/// the rectangles, which
/// [`MAX_RECTS`] bounds.
#[must_use]
pub fn regions(rects: &[Rect]) -> usize {
    use craft_kernel::union_find::{find, union};
    let n = u32::try_from(rects.len()).unwrap_or(u32::MAX);
    let up: Vec<std::sync::atomic::AtomicU32> =
        (0..n).map(std::sync::atomic::AtomicU32::new).collect();
    let touch = |a: &Rect, b: &Rect| {
        let ox = i64::from(a.hi.x.min(b.hi.x)) - i64::from(a.lo.x.max(b.lo.x));
        let oy = i64::from(a.hi.y.min(b.hi.y)) - i64::from(a.lo.y.max(b.lo.y));
        (ox > 0 && oy >= 0) || (oy > 0 && ox >= 0)
    };
    for i in 0..n {
        for j in i + 1..n {
            if touch(&rects[i as usize], &rects[j as usize]) {
                union(&up, i, j);
            }
        }
    }
    (0..n).filter(|&i| find(&up, i) == i).count()
}

/// Places a shape (rectangles relative to the lower-left corner of a `size` bounding box) at
/// `at` in orientation `o`: the whole shape is mirrored inside its bounding box. `None` when a
/// corner leaves the 32-bit range.
#[must_use]
pub fn place(rel: &[Rect], size: [i32; 2], o: Orient, at: Point) -> Option<Vec<Rect>> {
    let size = Point {
        x: size[0],
        y: size[1],
    };
    rel.iter().map(|r| place_rect(*r, size, o, at)).collect()
}

/// A rectangle in box `from` (orientation `from_o`) moved to the same place in box `to`
/// (orientation `to_o`, the same size), both of the mirror set: the first mirror undone and the
/// second applied, one map since each mirror is its own inverse. `None` when it leaves the 32-bit range or the
/// boxes differ in size.
#[must_use]
pub fn carry(r: Rect, from: Rect, from_o: Orient, to: Rect, to_o: Orient) -> Option<Rect> {
    if from.width() != to.width() || from.height() != to.height() {
        return None;
    }
    let size = Point {
        x: i32::try_from(from.width()).ok()?,
        y: i32::try_from(from.height()).ok()?,
    };
    let rel = Rect {
        lo: Point {
            x: r.lo.x.checked_sub(from.lo.x)?,
            y: r.lo.y.checked_sub(from.lo.y)?,
        },
        hi: Point {
            x: r.hi.x.checked_sub(from.lo.x)?,
            y: r.hi.y.checked_sub(from.lo.y)?,
        },
    };
    flips(from_o)?;
    flips(to_o)?;
    place_rect(rel, size, craft_core::geom::compose(from_o, to_o), to.lo)
}

/// The flips of a mirror orientation: (x flips, y flips); `None` for a turned one.
#[must_use]
pub fn flips(o: Orient) -> Option<(bool, bool)> {
    match o {
        Orient::N => Some((false, false)),
        Orient::FN => Some((true, false)),
        Orient::FS => Some((false, true)),
        Orient::S => Some((true, true)),
        Orient::E | Orient::W | Orient::FE | Orient::FW => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
    }

    #[test]
    fn regions_join_on_an_edge_not_on_a_corner() {
        assert_eq!(regions(&[r(0, 0, 10, 10), r(10, 0, 20, 5)]), 1);
        assert_eq!(regions(&[r(0, 0, 10, 10), r(10, 10, 20, 20)]), 2);
        assert_eq!(regions(&[r(0, 0, 10, 10), r(11, 0, 20, 10)]), 2);
        assert_eq!(regions(&[]), 0);
    }

    #[test]
    fn a_node_moves_and_mirrors_with_its_block() {
        let m = r(101, 101, 103, 104);
        let from = r(100, 100, 110, 110);
        let to = r(500, 0, 510, 10);
        assert_eq!(
            carry(m, from, Orient::N, to, Orient::N),
            Some(r(501, 1, 503, 4))
        );
        assert_eq!(
            carry(m, from, Orient::N, to, Orient::FN),
            Some(r(507, 1, 509, 4))
        );
        assert_eq!(
            carry(m, from, Orient::N, to, Orient::S),
            Some(r(507, 6, 509, 9))
        );
        let back = carry(m, from, Orient::N, from, Orient::FN).unwrap_or(m);
        assert_eq!(carry(back, from, Orient::FN, from, Orient::N), Some(m));
        assert_eq!(carry(m, from, Orient::N, r(0, 0, 11, 10), Orient::N), None);
    }

    #[test]
    fn covered_sums_the_shared_area() {
        let set = [r(0, 0, 10, 10), r(10, 0, 20, 10)];
        assert!(covered(&r(5, 2, 15, 8), &set));
        assert!(!covered(&r(5, 2, 25, 8), &set));
        assert_eq!(
            first_overlap(&[r(0, 0, 10, 10), r(10, 0, 20, 10), r(5, 5, 6, 6)]),
            Some((0, 2))
        );
    }
}
