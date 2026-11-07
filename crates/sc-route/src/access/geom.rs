//! Geometry of a few touching rectangles: maximal rectangles and boundary edges, on a grid
//! compressed to the coordinates of the rectangles. The shapes of one pin plus one via are a few
//! rectangles, so the cost of a call is small; [`MAX_RECTS`] bounds it for odd pins.

use sc_core::geom::{Dbu, Point, Rect};

/// The most rectangles a union takes: above it, the rectangles stand for themselves.
pub const MAX_RECTS: usize = 256;

/// True when `a` and `b` overlap or touch.
#[must_use]
pub fn meets(a: Rect, b: Rect) -> bool {
    a.lo.x <= b.hi.x && b.lo.x <= a.hi.x && a.lo.y <= b.hi.y && b.lo.y <= a.hi.y
}

/// True when `a` and `b` share area.
#[must_use]
pub fn overlaps(a: Rect, b: Rect) -> bool {
    a.lo.x < b.hi.x && b.lo.x < a.hi.x && a.lo.y < b.hi.y && b.lo.y < a.hi.y
}

/// True when `b` lies inside `a`.
#[must_use]
pub fn contains(a: Rect, b: Rect) -> bool {
    a.lo.x <= b.lo.x && a.lo.y <= b.lo.y && b.hi.x <= a.hi.x && b.hi.y <= a.hi.y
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

/// The side of a rectangle that matters for width rules.
#[must_use]
pub fn width_of(r: Rect) -> i64 {
    r.width().min(r.height())
}

/// A straight part of the boundary of a union.
#[allow(
    clippy::struct_excessive_bools,
    reason = "the direction, the side and two corners"
)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Edge {
    /// True for an edge along y.
    pub vertical: bool,
    /// Its position across its direction.
    pub pos: Dbu,
    /// Its lower end along its direction.
    pub lo: Dbu,
    /// Its upper end along its direction.
    pub hi: Dbu,
    /// True when the outside of the union is on the side of larger coordinates.
    pub outward_up: bool,
    /// The corner at `lo` is convex.
    pub lo_convex: bool,
    /// The corner at `hi` is convex.
    pub hi_convex: bool,
}

impl Edge {
    /// The length.
    #[must_use]
    pub fn len(&self) -> i64 {
        i64::from(self.hi) - i64::from(self.lo)
    }

    /// True for an edge of no length (never returned by [`Union::edges`]).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lo == self.hi
    }
}

/// The union of some rectangles on a compressed grid.
#[derive(Clone, Debug)]
pub struct Union {
    xs: Vec<Dbu>,
    ys: Vec<Dbu>,
    /// Per column the filled rows, as a bit set of `words` words.
    cols: Vec<u64>,
    words: usize,
}

impl Union {
    /// The union of `rects`. Rectangles of no area are dropped.
    #[must_use]
    pub fn new(rects: &[Rect]) -> Union {
        let mut xs: Vec<Dbu> = Vec::with_capacity(rects.len() * 2);
        let mut ys: Vec<Dbu> = Vec::with_capacity(rects.len() * 2);
        for r in rects.iter().filter(|r| r.width() > 0 && r.height() > 0) {
            xs.extend([r.lo.x, r.hi.x]);
            ys.extend([r.lo.y, r.hi.y]);
        }
        xs.sort_unstable();
        xs.dedup();
        ys.sort_unstable();
        ys.dedup();
        let (n, m) = (xs.len().saturating_sub(1), ys.len().saturating_sub(1));
        let words = m.div_ceil(64).max(1);
        let mut cols = vec![0u64; n * words];
        for r in rects.iter().filter(|r| r.width() > 0 && r.height() > 0) {
            let (c0, c1) = (index(&xs, r.lo.x), index(&xs, r.hi.x));
            let (r0, r1) = (index(&ys, r.lo.y), index(&ys, r.hi.y));
            for c in c0..c1 {
                for row in r0..r1 {
                    cols[c * words + row / 64] |= 1u64 << (row % 64);
                }
            }
        }
        Union {
            xs,
            ys,
            cols,
            words,
        }
    }

    fn filled(&self, c: usize, row: usize) -> bool {
        self.cols[c * self.words + row / 64] >> (row % 64) & 1 == 1
    }

    /// True when the grid cell at signed indexes is filled; false outside the grid.
    fn at(&self, c: isize, row: isize) -> bool {
        let (n, m) = (self.xs.len() - 1, self.ys.len() - 1);
        match (usize::try_from(c), usize::try_from(row)) {
            (Ok(c), Ok(r)) if c < n && r < m => self.filled(c, r),
            _ => false,
        }
    }

    /// The maximal rectangles, sorted.
    #[must_use]
    pub fn maximal(&self) -> Vec<Rect> {
        let mut out = Vec::new();
        if self.xs.len() < 2 || self.ys.len() < 2 {
            return out;
        }
        let (n, m) = (self.xs.len() - 1, self.ys.len() - 1);
        let mut mask = vec![0u64; self.words];
        for i in 0..n {
            mask.copy_from_slice(&self.cols[i * self.words..(i + 1) * self.words]);
            for j in i..n {
                if j > i {
                    let col = &self.cols[j * self.words..(j + 1) * self.words];
                    for (a, b) in mask.iter_mut().zip(col) {
                        *a &= *b;
                    }
                }
                if mask.iter().all(|w| *w == 0) {
                    break;
                }
                let mut row = 0;
                while row < m {
                    if mask[row / 64] >> (row % 64) & 1 == 0 {
                        row += 1;
                        continue;
                    }
                    let start = row;
                    while row < m && mask[row / 64] >> (row % 64) & 1 == 1 {
                        row += 1;
                    }
                    let all = |c: usize| (start..row).all(|r| self.filled(c, r));
                    if (i == 0 || !all(i - 1)) && (j + 1 == n || !all(j + 1)) {
                        out.push(Rect {
                            lo: Point {
                                x: self.xs[i],
                                y: self.ys[start],
                            },
                            hi: Point {
                                x: self.xs[j + 1],
                                y: self.ys[row],
                            },
                        });
                    }
                }
            }
        }
        out.sort_unstable();
        out
    }

    /// The boundary edges, each as long as it runs straight. A corner is convex when the cell
    /// beyond the end of the edge on its outside is empty.
    #[must_use]
    #[allow(
        clippy::cast_possible_wrap,
        clippy::cast_sign_loss,
        reason = "grid indexes of a few rectangles, at least 0 where they index"
    )]
    pub fn edges(&self) -> Vec<Edge> {
        let mut out = Vec::new();
        if self.xs.len() < 2 || self.ys.len() < 2 {
            return out;
        }
        let (n, m) = ((self.xs.len() - 1) as isize, (self.ys.len() - 1) as isize);
        for row in 0..=m {
            for up in [false, true] {
                let outside = if up { row } else { row - 1 };
                let inside = if up { row - 1 } else { row };
                let side = |c: isize| self.at(c, inside) && !self.at(c, outside);
                let mut c = 0;
                while c < n {
                    if !side(c) {
                        c += 1;
                        continue;
                    }
                    let s = c;
                    while c < n && side(c) {
                        c += 1;
                    }
                    out.push(Edge {
                        vertical: false,
                        pos: self.ys[row as usize],
                        lo: self.xs[s as usize],
                        hi: self.xs[c as usize],
                        outward_up: up,
                        lo_convex: !self.at(s - 1, outside),
                        hi_convex: !self.at(c, outside),
                    });
                }
            }
        }
        for col in 0..=n {
            for up in [false, true] {
                let outside = if up { col } else { col - 1 };
                let inside = if up { col - 1 } else { col };
                let side = |r: isize| self.at(inside, r) && !self.at(outside, r);
                let mut r = 0;
                while r < m {
                    if !side(r) {
                        r += 1;
                        continue;
                    }
                    let s = r;
                    while r < m && side(r) {
                        r += 1;
                    }
                    out.push(Edge {
                        vertical: true,
                        pos: self.xs[col as usize],
                        lo: self.ys[s as usize],
                        hi: self.ys[r as usize],
                        outward_up: up,
                        lo_convex: !self.at(outside, s - 1),
                        hi_convex: !self.at(outside, r),
                    });
                }
            }
        }
        out
    }
}

fn index(v: &[Dbu], x: Dbu) -> usize {
    v.partition_point(|&a| a < x)
}

/// The maximal rectangles of the union of `rects`; above [`MAX_RECTS`] the rectangles as given.
#[must_use]
pub fn maximal_rects(rects: &[Rect]) -> Vec<Rect> {
    if rects.len() > MAX_RECTS {
        let mut v = rects.to_vec();
        v.sort_unstable();
        v.dedup();
        return v;
    }
    Union::new(rects).maximal()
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
        // An L: a tall bar and a foot to the right.
        let got = maximal_rects(&[r(0, 0, 10, 40), r(10, 0, 30, 10)]);
        assert_eq!(got, vec![r(0, 0, 10, 40), r(0, 0, 30, 10)]);
    }

    #[test]
    fn a_rectangle_inside_another_is_no_maximal_rectangle() {
        assert_eq!(
            maximal_rects(&[r(0, 0, 10, 10), r(2, 2, 4, 4)]),
            vec![r(0, 0, 10, 10)]
        );
    }

    #[test]
    fn a_plus_has_two_maximal_rectangles() {
        let got = maximal_rects(&[r(4, 0, 6, 10), r(0, 4, 10, 6)]);
        assert_eq!(got, vec![r(0, 4, 10, 6), r(4, 0, 6, 10)]);
    }

    #[test]
    fn the_edges_of_an_l_with_their_corners() {
        // (0,0)-(30,0)-(30,10)-(10,10)-(10,40)-(0,40).
        let mut got = Union::new(&[r(0, 0, 10, 40), r(10, 0, 30, 10)]).edges();
        got.sort_by_key(|e| (e.vertical, e.pos, e.lo));
        assert_eq!(got.len(), 6);
        // The bottom edge has two convex corners.
        assert_eq!(
            got[0],
            Edge {
                vertical: false,
                pos: 0,
                lo: 0,
                hi: 30,
                outward_up: false,
                lo_convex: true,
                hi_convex: true
            }
        );
        // The top of the foot ends at the bar: concave at its low end.
        assert_eq!(
            got[1],
            Edge {
                vertical: false,
                pos: 10,
                lo: 10,
                hi: 30,
                outward_up: true,
                lo_convex: false,
                hi_convex: true
            }
        );
        // The right side of the bar: concave at its low end, convex at its top.
        let bar = got.iter().find(|e| e.vertical && e.pos == 10).unwrap();
        assert_eq!(
            (bar.lo, bar.hi, bar.lo_convex, bar.hi_convex),
            (10, 40, false, true)
        );
    }

    #[test]
    fn gaps_are_zero_along_an_axis_of_overlap() {
        assert_eq!(gaps(r(0, 0, 10, 10), r(5, 15, 8, 20)), (0, 5));
        assert_eq!(gaps(r(0, 0, 10, 10), r(13, 14, 20, 20)), (3, 4));
    }
}
