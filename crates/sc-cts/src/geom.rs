//! Merging regions as tilted rectangles.
//!
//! A merging region of DME is a Manhattan arc (a segment of slope +1 or -1, or a point)
//! \[@chao92; @boese92\]. In the coordinates `u = x + y`, `v = x - y` a Manhattan arc is an
//! interval in one coordinate and a point in the other, the rectilinear distance is
//! `max(|du|, |dv|)`, and the set of points within distance `r` of a region is the region grown
//! by `r` in both coordinates. A [`Trr`] (tilted rectangular region) is a rectangle in `(u, v)`;
//! the intersection of two grown regions whose radii add up to their distance is again a
//! Manhattan arc. All coordinates are integers (`i64`), so every distance is exact.

use sc_core::geom::Point;

/// A rectangle in `(u, v) = (x + y, x - y)`, bounds included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Trr {
    /// Lowest `u`.
    pub u0: i64,
    /// Highest `u`.
    pub u1: i64,
    /// Lowest `v`.
    pub v0: i64,
    /// Highest `v`.
    pub v1: i64,
}

/// The gap between the intervals `[a0, a1]` and `[b0, b1]`, 0 when they meet.
fn gap(a0: i64, a1: i64, b0: i64, b1: i64) -> i64 {
    (b0 - a1).max(a0 - b1).max(0)
}

impl Trr {
    /// The region of one point.
    #[must_use]
    pub fn point(p: Point) -> Trr {
        let (x, y) = (i64::from(p.x), i64::from(p.y));
        Trr {
            u0: x + y,
            u1: x + y,
            v0: x - y,
            v1: x - y,
        }
    }

    /// The rectilinear distance between the closest points of `self` and `o`.
    #[must_use]
    pub fn dist(&self, o: &Trr) -> i64 {
        gap(self.u0, self.u1, o.u0, o.u1).max(gap(self.v0, self.v1, o.v0, o.v1))
    }

    /// The points within rectilinear distance `r` of the region.
    #[must_use]
    pub fn grow(&self, r: i64) -> Trr {
        Trr {
            u0: self.u0 - r,
            u1: self.u1 + r,
            v0: self.v0 - r,
            v1: self.v1 + r,
        }
    }

    /// The common part, `None` when there is none.
    #[must_use]
    pub fn meet(&self, o: &Trr) -> Option<Trr> {
        let t = Trr {
            u0: self.u0.max(o.u0),
            u1: self.u1.min(o.u1),
            v0: self.v0.max(o.v0),
            v1: self.v1.min(o.v1),
        };
        (t.u0 <= t.u1 && t.v0 <= t.v1).then_some(t)
    }

    /// The point of the region closest to `p` in rectilinear distance, on the database grid.
    ///
    /// The closest `(u, v)` clamps each coordinate. A point of the grid has `u + v` even; when
    /// the clamped point does not, the first of `u + 1`, `u - 1`, `v + 1`, `v - 1` that stays in
    /// the region is taken, else `u + 1` (one database unit off the region, which only a region
    /// of one odd point can cause).
    #[must_use]
    pub fn nearest(&self, p: Point) -> Point {
        let q = Trr::point(p);
        let u = q.u0.clamp(self.u0, self.u1);
        let v = q.v0.clamp(self.v0, self.v1);
        let (u, v) = if (u + v).rem_euclid(2) == 0 {
            (u, v)
        } else if u < self.u1 {
            (u + 1, v)
        } else if u > self.u0 {
            (u - 1, v)
        } else if v < self.v1 {
            (u, v + 1)
        } else if v > self.v0 {
            (u, v - 1)
        } else {
            (u + 1, v)
        };
        // u + v is even, so both halves are exact; a design coordinate fits i32.
        Point {
            x: i32::try_from((u + v).div_euclid(2)).unwrap_or(i32::MAX),
            y: i32::try_from((u - v).div_euclid(2)).unwrap_or(i32::MAX),
        }
    }

    /// The larger side in `u` or `v`: 0 for a point, the length of the arc for an arc.
    #[must_use]
    pub fn extent(&self) -> i64 {
        (self.u1 - self.u0).max(self.v1 - self.v0)
    }
}

/// The rectilinear distance of two points.
#[must_use]
pub fn manhattan(a: Point, b: Point) -> i64 {
    (i64::from(a.x) - i64::from(b.x)).abs() + (i64::from(a.y) - i64::from(b.y)).abs()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    #[test]
    fn distance_is_rectilinear() {
        let a = Trr::point(p(0, 0));
        let b = Trr::point(p(3, -4));
        assert_eq!(a.dist(&b), 7);
        assert_eq!(manhattan(p(0, 0), p(3, -4)), 7);
    }

    #[test]
    fn grown_regions_meet_in_an_arc() {
        // Two points 10 apart, radii 4 and 6: the merging segment is a Manhattan arc.
        let a = Trr::point(p(0, 0));
        let b = Trr::point(p(6, 4));
        let m = a.grow(4).meet(&b.grow(6)).unwrap();
        assert!(m.u0 == m.u1 || m.v0 == m.v1, "{m:?}");
        for q in [
            m.nearest(p(0, 0)),
            m.nearest(p(6, 4)),
            m.nearest(p(100, -50)),
        ] {
            assert_eq!(manhattan(q, p(0, 0)), 4, "{q:?}");
            assert_eq!(manhattan(q, p(6, 4)), 6, "{q:?}");
        }
    }

    #[test]
    fn nearest_point_is_on_the_grid() {
        // A region of u in [1, 3], v = 0: u + v odd at 1 and 3.
        let r = Trr {
            u0: 1,
            u1: 3,
            v0: 0,
            v1: 0,
        };
        let q = r.nearest(p(0, 0));
        assert_eq!(q, p(1, 1));
        assert_eq!(Trr::point(q).dist(&r), 0);
    }
}
