//! The area of a union of rectangles, and the weighted area of rectangles where each point
//! counts once with the largest weight of the rectangles that cover it.
//!
//! The union area is a sweep along x over the edges of the rectangles, with a segment tree over
//! their distinct y values that keeps the covered length: `O(n log n)` for `n` rectangles. The
//! weighted area is the integral of the area covered at each weight level: with the distinct
//! weights `w1 < w2 < ...`, it is the sum of `(wk - wk-1)` times the union area of the
//! rectangles of weight `wk` or more, so one sweep per distinct weight.

use craft_core::geom::Rect;

/// A segment tree over the intervals between sorted y values: per node the count of
/// rectangles that cover it whole and the length covered below it.
struct Tree {
    ys: Vec<i64>,
    count: Vec<u32>,
    len: Vec<i64>,
}

impl Tree {
    fn new(ys: Vec<i64>) -> Tree {
        let n = ys.len().saturating_sub(1).max(1);
        Tree {
            ys,
            count: vec![0; 4 * n],
            len: vec![0; 4 * n],
        }
    }

    /// Adds `delta` to the cover of `[a, b)` (indices into `ys`) under `node`, which spans
    /// `[lo, hi)`.
    fn add(&mut self, node: usize, (lo, hi): (usize, usize), (a, b): (usize, usize), delta: i32) {
        if b <= lo || hi <= a {
            return;
        }
        if a <= lo && hi <= b {
            self.count[node] = self.count[node].saturating_add_signed(delta);
        } else {
            let mid = usize::midpoint(lo, hi);
            self.add(2 * node + 1, (lo, mid), (a, b), delta);
            self.add(2 * node + 2, (mid, hi), (a, b), delta);
        }
        self.len[node] = if self.count[node] > 0 {
            self.ys[hi] - self.ys[lo]
        } else if hi - lo == 1 {
            0
        } else {
            self.len[2 * node + 1] + self.len[2 * node + 2]
        };
    }
}

/// The area of the union of `rects`.
#[must_use]
pub fn union_area(rects: &[Rect]) -> u128 {
    let mut ys: Vec<i64> = rects
        .iter()
        .flat_map(|r| [i64::from(r.lo.y), i64::from(r.hi.y)])
        .collect();
    ys.sort_unstable();
    ys.dedup();
    if ys.len() < 2 {
        return 0;
    }
    let idx = |y: i32| ys.partition_point(|&v| v < i64::from(y));
    // Events: x, +1 or -1, the y interval.
    let mut ev: Vec<(i64, i32, usize, usize)> = rects
        .iter()
        .filter(|r| r.lo.x < r.hi.x && r.lo.y < r.hi.y)
        .flat_map(|r| {
            let (a, b) = (idx(r.lo.y), idx(r.hi.y));
            [(i64::from(r.lo.x), 1, a, b), (i64::from(r.hi.x), -1, a, b)]
        })
        .collect();
    ev.sort_unstable();
    let top = ys.len() - 1;
    let mut t = Tree::new(ys);
    let mut area: u128 = 0;
    let mut last = ev.first().map_or(0, |e| e.0);
    for (x, delta, a, b) in ev {
        area += u128::from((x - last).unsigned_abs()) * u128::from(t.len[0].unsigned_abs());
        t.add(0, (0, top), (a, b), delta);
        last = x;
    }
    area
}

/// The area of `items` where each point counts once with the largest weight of the items that
/// cover it; weights are from 0 to 1.
#[must_use]
#[allow(clippy::cast_precision_loss, reason = "a weighted area, reported")]
pub fn weighted_area(items: &[(Rect, f64)]) -> f64 {
    let mut levels: Vec<f64> = items.iter().map(|i| i.1).filter(|w| *w > 0.0).collect();
    levels.sort_by(f64::total_cmp);
    levels.dedup();
    let mut prev = 0.0;
    let mut out = 0.0;
    for w in levels {
        let at: Vec<Rect> = items.iter().filter(|i| i.1 >= w).map(|i| i.0).collect();
        out += (w - prev) * union_area(&at) as f64;
        prev = w;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_core::geom::Point;

    fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
    }

    #[test]
    fn overlaps_count_once() {
        assert_eq!(union_area(&[r(0, 0, 10, 10), r(5, 5, 15, 15)]), 175);
        assert_eq!(union_area(&[r(0, 0, 10, 10), r(0, 0, 10, 10)]), 100);
        assert_eq!(union_area(&[r(0, 0, 10, 10), r(20, 0, 30, 10)]), 200);
        assert_eq!(union_area(&[]), 0);
    }

    #[test]
    fn each_point_counts_with_its_strongest_claim() {
        // A fixed 50 x 50 (weight 1) under a hard halo of 60 x 60 (weight 1): 3600.
        assert!(
            (weighted_area(&[(r(0, 0, 50, 50), 1.0), (r(0, 0, 60, 60), 1.0)]) - 3600.0).abs()
                < 1e-9
        );
        // Two blockages, caps 0.5 and 0.75 (weights 0.5 and 0.25), overlapping on 50.
        let w = weighted_area(&[(r(0, 0, 10, 10), 0.5), (r(5, 0, 15, 10), 0.25)]);
        assert!((w - (100.0 * 0.5 + 50.0 * 0.25)).abs() < 1e-9, "{w}");
    }
}
