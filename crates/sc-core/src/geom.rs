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

/// An axis-aligned rectangle. `lo` is inclusive, `hi` is exclusive.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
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

#[cfg(test)]
mod tests {
    use super::*;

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
