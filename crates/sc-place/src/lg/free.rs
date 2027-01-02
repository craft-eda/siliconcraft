//! The free sites of the rows for a cell that must stay where it is planned: the row space less
//! fixed objects, hard blockages, the legal multi-row objects and the objects a caller names as
//! obstacles, with the places taken one at a time.
//!
//! A caller that plans a cell on a site before the cell exists (a clock buffer whose delay is
//! computed from the place it will have) asks for the free site nearest a point
//! ([`FreeSites::nearest`]), and takes it ([`FreeSites::take`]) so the next cell gets another.
//! The same cell placed later by [`crate::Scope::Over`] with the cell among the kept obstacles
//! stays on that site: it is clear of everything that scope sees.

#![allow(clippy::many_single_char_names, reason = "coordinates")]

use craft_api::diag::Diagnostic;
use craft_core::geom::Orient;
use craft_core::geom::Point;

use super::segments::{Blk, Layout};
use super::{blk, is_tall};
use crate::model::PlaceModel;

/// The free sites of a placement model.
#[derive(Clone, Debug, Default)]
pub struct FreeSites {
    layout: Layout,
    /// Per segment, the places taken: `[x0, x1)` sorted by `x0`.
    taken: Vec<Vec<(i64, i64)>>,
    row_h: i64,
}

impl FreeSites {
    /// The free row space of `m`: its segments (free of fixed objects and hard blockages) less
    /// the movable objects taller than a row and the objects flagged in `obstacles` (one flag
    /// per object), each at its place in `m`.
    ///
    /// # Errors
    /// None in practice: the cut of the segments does not fail.
    ///
    /// # Panics
    /// When `obstacles` does not have one flag per object.
    pub fn new(m: &PlaceModel, obstacles: &[bool]) -> Result<FreeSites, Diagnostic> {
        let objs = &m.objs;
        assert!(obstacles.len() == objs.len(), "one flag per object");
        let blocks: Vec<Blk> = (0..objs.len())
            .filter(|&i| obstacles[i] || is_tall(m, i))
            .map(|i| {
                let (w, h) = objs.size(i, objs.orient[i]);
                blk(
                    i64::from(objs.at[i].x),
                    i64::from(objs.at[i].y),
                    i64::from(w),
                    i64::from(h),
                )
            })
            .collect();
        let row_h = i64::from(m.rows.height);
        let layout = Layout::new(m.rows.segments.clone()).cut(row_h, &blocks)?;
        let taken = vec![Vec::new(); layout.segs.len()];
        Ok(FreeSites {
            layout,
            taken,
            row_h,
        })
    }

    /// The lower-left corner and the orientation of the free place of width `w` nearest `at`
    /// (the lower-left corner the cell would have there) by rectilinear distance, on a site
    /// and clear of the places taken; ties go to the lower row, then the left place. `None`
    /// when no segment holds `w`.
    #[must_use]
    pub fn nearest(&self, at: Point, w: i64) -> Option<(Point, Orient)> {
        let (tx, ty) = (i64::from(at.x), i64::from(at.y));
        let levels = &self.layout.levels;
        if levels.is_empty() || w <= 0 {
            return None;
        }
        // (distance, y, x, segment)
        let mut best: Option<(i64, i64, i64, usize)> = None;
        let k0 = levels.partition_point(|l| l.y < ty);
        let (mut lo, mut hi) = (k0, k0);
        loop {
            // The next level outward: the nearer of the one below `lo` and the one at `hi`.
            let below = lo.checked_sub(1).map(|k| (ty - levels[k].y, k));
            let above = levels.get(hi).map(|l| (l.y - ty, hi));
            let (dy, k) = match (below, above) {
                (Some(b), Some(a)) => {
                    if b.0 <= a.0 {
                        b
                    } else {
                        a
                    }
                }
                (Some(b), None) => b,
                (None, Some(a)) => a,
                (None, None) => break,
            };
            if k < lo {
                lo = k;
            } else {
                hi = k + 1;
            }
            if best.is_some_and(|b| dy > b.0) {
                break;
            }
            let l = levels[k];
            for j in l.lo..l.hi {
                if let Some(x) = self.place_in(j, tx, w) {
                    let d = (x - tx).abs() + dy;
                    let y = i64::from(self.layout.segs[j].y);
                    let cand = (d, y, x, j);
                    if best.is_none_or(|b| (cand.0, cand.1, cand.2) < (b.0, b.1, b.2)) {
                        best = Some(cand);
                    }
                }
            }
        }
        let (_, y, x, j) = best?;
        let s = self.layout.segs[j];
        let p = Point {
            x: i32::try_from(x).ok()?,
            y: i32::try_from(y).ok()?,
        };
        Some((p, s.orient))
    }

    /// The x of the free place of width `w` in segment `j` nearest `tx`, on a site and clear of
    /// the places taken there.
    fn place_in(&self, j: usize, tx: i64, w: i64) -> Option<i64> {
        let s = self.layout.segs[j];
        let (x_lo, x_hi, p) = (i64::from(s.x_lo), i64::from(s.x_hi), i64::from(s.site_w));
        if x_hi - x_lo < w || p <= 0 {
            return None;
        }
        let last = x_lo + (x_hi - w - x_lo).div_euclid(p) * p;
        let snap = |x: i64| {
            let k = (x - x_lo + p / 2).div_euclid(p);
            (x_lo + k * p).clamp(x_lo, last)
        };
        let taken = &self.taken[j];
        let free = |x: i64| taken.iter().all(|&(a, b)| x + w <= a || x >= b);
        let mut cands = vec![snap(tx)];
        for &(a, b) in taken {
            // Left of a taken place (rounded down to a site) and right of it (rounded up).
            let l = x_lo + (a - w - x_lo).div_euclid(p) * p;
            let r = x_lo + (b - x_lo + p - 1).div_euclid(p) * p;
            cands.push(l);
            cands.push(r);
        }
        cands
            .into_iter()
            .filter(|&x| x >= x_lo && x <= last && free(x))
            .min_by_key(|&x| ((x - tx).abs(), x))
    }

    /// The finest step a place can be moved by: the least site width of the segments, in
    /// database units; 0 when there is no segment.
    #[must_use]
    pub fn site_pitch(&self) -> i64 {
        self.layout
            .segs
            .iter()
            .map(|s| i64::from(s.site_w))
            .filter(|&p| p > 0)
            .min()
            .unwrap_or(0)
    }

    /// Takes the place of width `w` with lower-left corner `at`; false when it is not free
    /// (outside every segment or on a place taken).
    pub fn take(&mut self, at: Point, w: i64) -> bool {
        let (x, y) = (i64::from(at.x), i64::from(at.y));
        let Some(j) = self.layout.containing(x, x + w, y) else {
            return false;
        };
        let t = &mut self.taken[j];
        if !t.iter().all(|&(a, b)| x + w <= a || x >= b) {
            return false;
        }
        let k = t.partition_point(|&(a, _)| a < x);
        t.insert(k, (x, x + w));
        true
    }

    /// The row height.
    #[must_use]
    pub fn row_height(&self) -> i64 {
        self.row_h
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Segment;

    fn seg(y: i32, x_lo: i32, x_hi: i32, orient: Orient) -> Segment {
        Segment {
            y,
            x_lo,
            x_hi,
            site_w: 10,
            orient,
        }
    }

    /// Two rows of 100 units, the lower one cut at 40 to 60 by an obstacle.
    fn two_rows() -> FreeSites {
        let layout = Layout::new(vec![
            seg(0, 0, 40, Orient::N),
            seg(0, 60, 100, Orient::N),
            seg(50, 0, 100, Orient::FS),
        ]);
        let taken = vec![Vec::new(); layout.segs.len()];
        FreeSites {
            layout,
            taken,
            row_h: 50,
        }
    }

    fn p(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    #[test]
    fn the_nearest_free_site_is_on_a_site_clear_of_obstacles_and_of_places_taken() {
        let mut f = two_rows();
        // On a site of its row: rounded to the nearest site.
        assert_eq!(f.nearest(p(14, 3), 20), Some((p(10, 0), Orient::N)));
        // Over the obstacle: the nearer free end, the left one on a tie.
        assert_eq!(f.nearest(p(40, 0), 20), Some((p(20, 0), Orient::N)));
        assert_eq!(f.nearest(p(52, 0), 20), Some((p(60, 0), Orient::N)));
        // A taken place is passed by, to the side or to the next row.
        assert!(f.take(p(60, 0), 20));
        assert!(!f.take(p(70, 0), 20));
        assert_eq!(f.nearest(p(60, 0), 20), Some((p(80, 0), Orient::N)));
        assert!(f.take(p(80, 0), 20));
        assert_eq!(f.nearest(p(70, 10), 20), Some((p(70, 50), Orient::FS)));
        // Wider than every free run of the lower row: the upper row.
        assert_eq!(f.nearest(p(0, 0), 50), Some((p(0, 50), Orient::FS)));
        assert_eq!(f.nearest(p(0, 0), 200), None);
        // Over an obstacle a place cannot be taken.
        assert!(!f.take(p(40, 0), 10));
    }
}
