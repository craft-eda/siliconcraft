//! Integer geometry in database units.

/// The integer unit of length in the database (database unit).
pub type Dbu = i32;

/// A point in DBU.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Point {
    /// X coordinate.
    pub x: Dbu,
    /// Y coordinate.
    pub y: Dbu,
}

/// The rectilinear distance of two points, as pairs of coordinates.
#[must_use]
pub fn manhattan2(a: [i64; 2], b: [i64; 2]) -> i64 {
    (a[0] - b[0]).abs() + (a[1] - b[1]).abs()
}

/// The rectilinear distance of two points in database units.
#[must_use]
pub fn manhattan(a: Point, b: Point) -> i64 {
    manhattan2([a.x, a.y].map(i64::from), [b.x, b.y].map(i64::from))
}

/// An axis-aligned rectangle. `lo` is inclusive, `hi` is exclusive.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug, Default)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct Rect {
    /// Lower-left corner (inclusive).
    pub lo: Point,
    /// Upper-right corner (exclusive).
    pub hi: Point,
}

impl Rect {
    /// Builds a rectangle from two opposite corners, in any order.
    #[must_use]
    pub fn new(a: Point, b: Point) -> Rect {
        Rect {
            lo: Point {
                x: a.x.min(b.x),
                y: a.y.min(b.y),
            },
            hi: Point {
                x: a.x.max(b.x),
                y: a.y.max(b.y),
            },
        }
    }

    /// Width in DBU.
    #[must_use]
    pub fn width(&self) -> i64 {
        i64::from(self.hi.x) - i64::from(self.lo.x)
    }

    /// Height in DBU.
    #[must_use]
    pub fn height(&self) -> i64 {
        i64::from(self.hi.y) - i64::from(self.lo.y)
    }

    /// Area in square DBU.
    ///
    /// Width and height are each at most `2^32 - 1`, so the product can exceed `i64`
    /// for rectangles wider and taller than about `3e9` DBU on both sides; such a rect
    /// overflows (panics in debug builds, wraps in release). Real dies stay far below
    /// this limit.
    #[must_use]
    pub fn area(&self) -> i64 {
        self.width() * self.height()
    }

    /// Whether `p` is inside. The `hi` edges are excluded.
    #[must_use]
    pub fn contains(&self, p: Point) -> bool {
        self.lo.x <= p.x && p.x < self.hi.x && self.lo.y <= p.y && p.y < self.hi.y
    }

    /// The smallest rectangle that covers both rectangles.
    #[must_use]
    pub fn union(&self, o: &Rect) -> Rect {
        Rect {
            lo: Point {
                x: self.lo.x.min(o.lo.x),
                y: self.lo.y.min(o.lo.y),
            },
            hi: Point {
                x: self.hi.x.max(o.hi.x),
                y: self.hi.y.max(o.hi.y),
            },
        }
    }
}

/// Cell orientation: rotation and mirroring.
#[derive(Copy, Clone, Eq, PartialEq, Ord, PartialOrd, Hash, Debug)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[repr(u8)]
pub enum Orient {
    /// North (no change).
    N,
    /// South (rotated 180 degrees).
    S,
    /// East (rotated 270 degrees).
    E,
    /// West (rotated 90 degrees).
    W,
    /// Flipped north (mirrored about the Y axis).
    FN,
    /// Flipped south (mirrored about the X axis).
    FS,
    /// Flipped east.
    FE,
    /// Flipped west.
    FW,
}

/// Maps a point about the origin for orientation `o` (LEF/DEF 5.8: `W` is `R90`, `E` is `R270`,
/// `FN` is `MY`, `FS` is `MX`, `FW` is `MX90` and `FE` is `MY90`).
fn rot(p: [i64; 2], o: Orient) -> [i64; 2] {
    let [x, y] = p;
    match o {
        Orient::N => [x, y],
        Orient::S => [-x, -y],
        Orient::W => [-y, x],
        Orient::E => [y, -x],
        Orient::FN => [-x, y],
        Orient::FS => [x, -y],
        Orient::FW => [y, x],
        Orient::FE => [-y, -x],
    }
}

/// Twice the centre of the bounding box of some rectangles, or `None` without one or when it
/// does not fit 32 bits.
#[must_use]
pub fn centre2(mut it: impl Iterator<Item = Rect>) -> Option<[i32; 2]> {
    let first = it.next()?;
    let r = it.fold(first, |a, b| a.union(&b));
    Some([
        i32::try_from(i64::from(r.lo.x) + i64::from(r.hi.x)).ok()?,
        i32::try_from(i64::from(r.lo.y) + i64::from(r.hi.y)).ok()?,
    ])
}

/// The eight orientations.
const ORIENTS: [Orient; 8] = [
    Orient::N,
    Orient::W,
    Orient::S,
    Orient::E,
    Orient::FN,
    Orient::FW,
    Orient::FS,
    Orient::FE,
];

/// The orientation of `b` applied after `a` (all eight orientations), found by mapping two
/// points about the origin.
#[must_use]
pub fn compose(a: Orient, b: Orient) -> Orient {
    let probe = |o: Orient| [rot([1, 0], o), rot([0, 1], o)];
    let want = [rot(rot([1, 0], a), b), rot(rot([0, 1], a), b)];
    ORIENTS
        .into_iter()
        .find(|&o| probe(o) == want)
        .unwrap_or(Orient::N)
}

/// True when the orientation swaps width and height.
#[must_use]
pub fn sideways(o: Orient) -> bool {
    matches!(o, Orient::E | Orient::W | Orient::FE | Orient::FW)
}

/// Twice the position of a point from the lower-left corner of a `size` box after orientation
/// `o`. `c2` is twice the point in the north orientation, from the lower-left corner. The point
/// and the box are mapped about the origin and measured from the lower-left corner of the
/// mapped box, so the result is exact.
#[must_use]
pub fn oriented2(c2: [i32; 2], size: [Dbu; 2], o: Orient) -> [i64; 2] {
    let corner = rot([i64::from(size[0]), i64::from(size[1])], o);
    let p = rot([i64::from(c2[0]), i64::from(c2[1])], o);
    [p[0] - 2 * corner[0].min(0), p[1] - 2 * corner[1].min(0)]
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

/// A rectangle given about an origin (a via) turned by orientation `o` about that origin and
/// moved to `at`. `None` when it leaves the 32-bit range.
#[must_use]
pub fn turn_rect(r: Rect, o: Orient, at: Point) -> Option<Rect> {
    let p = |q: Point| {
        let d = rot([i64::from(q.x), i64::from(q.y)], o);
        Some(Point {
            x: Dbu::try_from(d[0] + i64::from(at.x)).ok()?,
            y: Dbu::try_from(d[1] + i64::from(at.y)).ok()?,
        })
    };
    Some(Rect::new(p(r.lo)?, p(r.hi)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manhattan_is_the_sum_of_the_axis_distances() {
        let p = |x, y| Point { x, y };
        assert_eq!(manhattan(p(0, 0), p(3, -4)), 7);
        assert_eq!(manhattan(p(3, -4), p(0, 0)), 7);
        assert_eq!(
            manhattan(p(i32::MIN, i32::MIN), p(i32::MAX, i32::MAX)),
            2 * 0xFFFF_FFFF
        );
        assert_eq!(manhattan2([1, 2], [1, 2]), 0);
    }

    #[test]
    fn compose_is_the_group_of_the_eight_orientations() {
        assert_eq!(compose(Orient::FN, Orient::FS), Orient::S);
        assert_eq!(compose(Orient::W, Orient::W), Orient::S);
        assert_eq!(compose(Orient::W, Orient::FN), Orient::FW);
        assert_eq!(compose(Orient::N, Orient::E), Orient::E);
        for a in ORIENTS {
            assert!(
                ORIENTS.iter().any(|&b| compose(a, b) == Orient::N),
                "{a:?} has an inverse"
            );
        }
    }

    #[test]
    fn oriented2_maps_a_pin_with_the_box() {
        // A 10 x 20 cell with a pin at (1, 2), doubled.
        let (c2, size) = ([2, 4], [10, 20]);
        assert_eq!(oriented2(c2, size, Orient::N), [2, 4]);
        // West turns the cell by 90 degrees: a 20 x 10 box with the pin at (18, 1).
        assert_eq!(oriented2(c2, size, Orient::W), [36, 2]);
        // Flipped north mirrors about the Y axis: the pin is at (9, 2).
        assert_eq!(oriented2(c2, size, Orient::FN), [18, 4]);
        assert!(sideways(Orient::W) && sideways(Orient::FE));
        assert!(!sideways(Orient::S) && !sideways(Orient::FN));
    }

    #[test]
    fn centre2_is_the_doubled_centre_of_the_union() {
        let r = |x0, y0, x1, y1| Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 });
        assert_eq!(centre2(std::iter::empty()), None);
        assert_eq!(centre2([r(0, 0, 10, 20)].into_iter()), Some([10, 20]));
        assert_eq!(
            centre2([r(0, 0, 2, 2), r(8, 4, 10, 6)].into_iter()),
            Some([10, 6])
        );
        let big = r(i32::MAX - 1, 0, i32::MAX, 1);
        assert_eq!(centre2([big].into_iter()), None);
    }

    #[test]
    fn a_via_shape_turns_about_its_origin() {
        let r = Rect::new(Point { x: -1, y: -2 }, Point { x: 3, y: 4 });
        let at = Point { x: 100, y: 200 };
        let t = |o| turn_rect(r, o, at).unwrap();
        assert_eq!(
            t(Orient::N),
            Rect::new(Point { x: 99, y: 198 }, Point { x: 103, y: 204 })
        );
        // West is a quarter turn: (x, y) to (-y, x).
        assert_eq!(
            t(Orient::W),
            Rect::new(Point { x: 96, y: 199 }, Point { x: 102, y: 203 })
        );
        assert_eq!(
            t(Orient::FN),
            Rect::new(Point { x: 97, y: 198 }, Point { x: 101, y: 204 })
        );
        assert!(turn_rect(r, Orient::N, Point { x: i32::MAX, y: 0 }).is_none());
        // A cell shape is placed from the lower-left corner of the turned cell.
        let c = Rect::new(Point { x: 1, y: 2 }, Point { x: 3, y: 4 });
        let p = place_rect(c, Point { x: 10, y: 20 }, Orient::S, Point { x: 0, y: 0 }).unwrap();
        assert_eq!(p, Rect::new(Point { x: 7, y: 16 }, Point { x: 9, y: 18 }));
    }

    #[test]
    fn rect_new_normalises() {
        let r = Rect::new(Point { x: 5, y: 7 }, Point { x: 1, y: 2 });
        assert_eq!(r.lo, Point { x: 1, y: 2 });
        assert_eq!(r.hi, Point { x: 5, y: 7 });
    }

    #[test]
    fn rect_area_is_i64() {
        let r = Rect::new(Point { x: 0, y: 0 }, Point { x: i32::MAX, y: 2 });
        assert_eq!(r.area(), 2 * i64::from(i32::MAX));
    }

    #[test]
    fn rect_contains_is_half_open() {
        let r = Rect::new(Point { x: 0, y: 0 }, Point { x: 4, y: 4 });
        assert!(r.contains(Point { x: 0, y: 0 }));
        assert!(r.contains(Point { x: 3, y: 3 }));
        assert!(!r.contains(Point { x: 4, y: 3 }));
        assert!(!r.contains(Point { x: 3, y: 4 }));
    }

    #[test]
    fn rect_union_covers_both() {
        let a = Rect::new(Point { x: 0, y: 0 }, Point { x: 2, y: 2 });
        let b = Rect::new(Point { x: 1, y: -3 }, Point { x: 5, y: 1 });
        let u = a.union(&b);
        assert_eq!(u.lo, Point { x: 0, y: -3 });
        assert_eq!(u.hi, Point { x: 5, y: 2 });
        assert_eq!(u.width(), 5);
        assert_eq!(u.height(), 5);
    }
}
