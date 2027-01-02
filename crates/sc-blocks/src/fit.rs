//! What fits inside a block shape: the widths and heights of the largest rectangles that lie
//! inside the union of the rectangles of the shape, whatever the cut of the shape into
//! rectangles. A node of `w` by `h` fits when some pair is at least `w` by `h`.
//!
//! The shape is laid on the grid of its distinct x and y edges (at most `2 * MAX_RECTS` each);
//! a cell of the grid is inside the union or not. For each run of columns `i0..=i1` the cells
//! covered in all of them are merged into vertical runs, and each run gives the pair (width of
//! the columns, height of the run). The pairs that no other pair holds are kept. The work is the
//! columns squared times the rows, bounded by the rectangles of a shape (`shape::MAX_RECTS`); a
//! shape is computed once, before the node pass.

use craft_core::geom::Rect;

use crate::shape::covered;

/// The pairs (width, height) of the largest rectangles inside a shape, none inside another.
#[must_use]
pub fn frontier(rects: &[Rect]) -> Vec<(i64, i64)> {
    let mut xs: Vec<i64> = rects
        .iter()
        .flat_map(|r| [i64::from(r.lo.x), i64::from(r.hi.x)])
        .collect();
    let mut ys: Vec<i64> = rects
        .iter()
        .flat_map(|r| [i64::from(r.lo.y), i64::from(r.hi.y)])
        .collect();
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    let (nx, ny) = (xs.len().saturating_sub(1), ys.len().saturating_sub(1));
    // Cell (i, j) is inside the union when its centre is covered (cells do not straddle edges).
    let inside: Vec<bool> = (0..nx * ny)
        .map(|k| {
            let (i, j) = (k % nx, k / nx);
            let cell = cell_rect(xs[i], ys[j], xs[i + 1], ys[j + 1]);
            cell.is_some_and(|c| covered(&c, rects))
        })
        .collect();
    let mut pairs: Vec<(i64, i64)> = Vec::new();
    for i0 in 0..nx {
        let mut all = vec![true; ny];
        for i1 in i0..nx {
            for (j, a) in all.iter_mut().enumerate() {
                *a = *a && inside[j * nx + i1];
            }
            let width = xs[i1 + 1] - xs[i0];
            let mut j = 0;
            while j < ny {
                if !all[j] {
                    j += 1;
                    continue;
                }
                let start = j;
                while j < ny && all[j] {
                    j += 1;
                }
                pairs.push((width, ys[j] - ys[start]));
            }
        }
    }
    // Keep the pairs that no other pair holds, sorted by width.
    pairs.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));
    let mut out: Vec<(i64, i64)> = Vec::new();
    for p in pairs {
        if out.last().is_none_or(|q| p.1 > q.1) {
            out.push(p);
        }
    }
    out.reverse();
    out
}

fn cell_rect(x0: i64, y0: i64, x1: i64, y1: i64) -> Option<Rect> {
    let p = |x: i64, y: i64| {
        Some(craft_core::geom::Point {
            x: i32::try_from(x).ok()?,
            y: i32::try_from(y).ok()?,
        })
    };
    Some(Rect {
        lo: p(x0, y0)?,
        hi: p(x1, y1)?,
    })
}

/// True when a `w` by `h` rectangle fits inside the shape of frontier `f`.
#[must_use]
pub fn fits(f: &[(i64, i64)], w: i64, h: i64) -> bool {
    f.iter().any(|&(fw, fh)| fw >= w && fh >= h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_core::geom::Point;

    fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
    }

    #[test]
    fn the_fit_does_not_depend_on_the_cut() {
        let whole = frontier(&[r(0, 0, 100, 100)]);
        let halves = frontier(&[r(0, 0, 100, 50), r(0, 50, 100, 100)]);
        let quarters = frontier(&[
            r(0, 0, 50, 50),
            r(50, 0, 100, 50),
            r(0, 50, 50, 100),
            r(50, 50, 100, 100),
        ]);
        assert_eq!(whole, vec![(100, 100)]);
        assert_eq!(halves, whole);
        assert_eq!(quarters, whole);
        assert!(fits(&halves, 80, 80));
        assert!(!fits(&halves, 101, 1));
    }

    #[test]
    fn an_l_shape_holds_its_two_arms() {
        // A foot of 100 x 20 and an arm of 20 x 100.
        let f = frontier(&[r(0, 0, 100, 20), r(0, 20, 20, 100)]);
        assert_eq!(f, vec![(20, 100), (100, 20)]);
        assert!(fits(&f, 90, 20) && fits(&f, 20, 90));
        assert!(!fits(&f, 30, 30));
    }
}
