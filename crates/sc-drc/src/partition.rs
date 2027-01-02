//! The windows of a full check: rectangles that tile the layout, sized by cost.
//!
//! Adaptive (the default): the cost of a point is one per maximal rectangle at its lower left
//! corner (the pair checks grow with the rectangles near each other) plus, at the anchor of
//! each polygon, the size of its geometry (maximal rectangles, slices and edges: the work of
//! its shape rules, which run in the window of the anchor). The costs are counted (in parallel,
//! integer sums) on a grid of at most 256 by 256 cells whose lines are quantiles of the polygon
//! anchors, so the cells are small where the shapes are dense, and a k-d split cuts a box of
//! cells at the cost median until its cost is at most the larger of 1/1024 of the total and
//! [`MIN_LEAF`], or it is one cell. So the windows hold about equal work and there are many of
//! them, and work stealing evens out the tail. The serial part is the split of the grid, a
//! fixed size. Uniform: an n by n grid of equal windows, for comparison.
//!
//! The windows depend on the shapes only, never on the thread count, and the results do not
//! depend on the windows (each violation has one owning point).

use craft_api::diag::Diagnostic;
use craft_core::geom::{Point, Rect};

use crate::engine::Engine;

/// The most lines per axis of the grid of the adaptive split.
const SIDE: usize = 256;
/// The smallest cost a window is split below.
pub const MIN_LEAF: u64 = 512;
/// The share of the total cost a window may hold: 1/`PARTS`.
const PARTS: u64 = 1024;

/// How the full check cuts the layout into windows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Partition {
    /// By cost (k-d split of a cost histogram).
    Adaptive,
    /// `n` by `n` equal windows.
    Uniform(u32),
}

/// The area of `e` grown so every owning point lies inside: the halo plus one unit.
fn area_of(e: &Engine) -> Rect {
    let m = e.tech.max_halo().saturating_add(2);
    let a = e.area;
    Rect {
        lo: Point {
            x: a.lo.x.saturating_sub(m),
            y: a.lo.y.saturating_sub(m),
        },
        hi: Point {
            x: a.hi.x.saturating_add(m),
            y: a.hi.y.saturating_add(m),
        },
    }
}

/// The windows of `e`, in a fixed order.
///
/// # Errors
/// The first error of a task (none today).
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::too_many_lines,
    reason = "grid indexes and coordinates inside the area; the two partitions in one place"
)]
pub fn windows(e: &Engine, how: Partition) -> Result<Vec<Rect>, Diagnostic> {
    let area = area_of(e);
    let (w, h) = (area.width().max(1), area.height().max(1));
    if let Partition::Uniform(n) = how {
        let x_at = |i: i64, n: i64| (i64::from(area.lo.x) + w * i / n) as i32;
        let y_at = |j: i64, n: i64| (i64::from(area.lo.y) + h * j / n) as i32;
        let n = i64::from(n.max(1));
        let mut out = Vec::new();
        for j in 0..n {
            for i in 0..n {
                out.push(Rect {
                    lo: Point {
                        x: x_at(i, n),
                        y: y_at(j, n),
                    },
                    hi: Point {
                        x: x_at(i + 1, n),
                        y: y_at(j + 1, n),
                    },
                });
            }
        }
        return Ok(out);
    }
    // The grid lines: quantiles of the lower left corners of the maximal rectangles of the
    // polygons, one rectangle per polygon, so the cells are small where the shapes are dense
    // (Bentley's k-d cut by median, on a grid so that the cost of a box is one lookup).
    let corners = craft_kernel::tree_reduce(
        &e.polys,
        1 << 12,
        |ps| {
            ps.iter()
                .filter(|p| p.alive)
                .map(|p| p.anchor)
                .collect::<Vec<_>>()
        },
        |mut a, b| {
            a.extend(b);
            a
        },
    )
    .unwrap_or_default();
    // One pass over the polygons, reduced by a tree that depends on their count only.
    Ok(kd(area, corners, PARTS, |cell, cells| {
        craft_kernel::tree_reduce(
            &e.polys,
            1 << 12,
            |ps| {
                let mut hist = vec![0u64; cells];
                for p in ps.iter().filter(|p| p.alive) {
                    let g = &p.geom;
                    for m in &g.maxrects {
                        hist[cell(m.rect.lo)] += 1;
                    }
                    // The shape rules of a polygon run where its anchor lies.
                    let c = (g.maxrects.len() + g.slices_h.len() + g.slices_v.len()) as u64
                        + g.loops.iter().map(|l| l.len() as u64).sum::<u64>();
                    hist[cell(p.anchor)] += c;
                }
                hist
            },
            |mut a, b| {
                for (x, y) in a.iter_mut().zip(b) {
                    *x += y;
                }
                a
            },
        )
        .unwrap_or_else(|| vec![0u64; cells])
    }))
}

/// The windows from the lower left corners of the entries and their cost: grid lines at the
/// quantiles of `corners`, the cost of each cell by `hist` (given the cell of a point and the
/// number of cells) and a k-d split at the cost median until a window costs at most the larger
/// of 1/`parts` of the total and [`MIN_LEAF`]. The windows tile `area`.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    clippy::too_many_lines,
    reason = "grid indexes and coordinates inside the area"
)]
pub(crate) fn kd(
    area: Rect,
    mut corners: Vec<Point>,
    parts: u64,
    hist: impl FnOnce(&(dyn Fn(Point) -> usize + Sync), usize) -> Vec<u64>,
) -> Vec<Rect> {
    let lines = |corners: &mut Vec<Point>, by_x: bool, lo: i32, hi: i32| -> Vec<i32> {
        let v = |p: &Point| if by_x { p.x } else { p.y };
        craft_kernel::sort_by_key(corners, |p| v(p));
        let mut g = vec![lo];
        for k in 1..SIDE {
            if let Some(p) = corners.get(k * corners.len() / SIDE) {
                g.push(v(p).clamp(lo, hi));
            }
        }
        g.push(hi);
        g.dedup();
        g
    };
    let xs = lines(&mut corners, true, area.lo.x, area.hi.x);
    let ys = lines(&mut corners, false, area.lo.y, area.hi.y);
    drop(corners);
    let (nx, ny) = (xs.len() - 1, ys.len() - 1);
    let cell = |pt: Point| {
        let find = |g: &[i32], v: i32| g.partition_point(|&l| l <= v).clamp(1, g.len() - 1) - 1;
        find(&ys, pt.y) * nx + find(&xs, pt.x)
    };
    let hist = hist(&cell, nx * ny);
    // Prefix sums.
    let s1 = nx + 1;
    let mut pre = vec![0u64; s1 * (ny + 1)];
    for y in 0..ny {
        let mut row = 0u64;
        for x in 0..nx {
            row += hist[y * nx + x];
            pre[(y + 1) * s1 + x + 1] = pre[y * s1 + x + 1] + row;
        }
    }
    let cost = |x0: usize, x1: usize, y0: usize, y1: usize| {
        pre[y1 * s1 + x1] + pre[y0 * s1 + x0] - pre[y0 * s1 + x1] - pre[y1 * s1 + x0]
    };
    let total = cost(0, nx, 0, ny);
    let leaf = (total / parts).max(MIN_LEAF);
    let mut out = Vec::new();
    let mut stack = vec![(0usize, nx, 0usize, ny)];
    while let Some((x0, x1, y0, y1)) = stack.pop() {
        let c = cost(x0, x1, y0, y1);
        let (dx, dy) = (x1 - x0, y1 - y0);
        if c <= leaf || (dx == 1 && dy == 1) {
            // Every box is a window, empty ones too: the windows must tile the area.
            out.push(Rect {
                lo: Point {
                    x: xs[x0],
                    y: ys[y0],
                },
                hi: Point {
                    x: xs[x1],
                    y: ys[y1],
                },
            });
            continue;
        }
        // Split the side with more cells at the cost median (at least one cell on each side).
        if dx >= dy {
            let mut k = x0 + 1;
            while k < x1 - 1 && cost(x0, k, y0, y1) * 2 < c {
                k += 1;
            }
            stack.push((k, x1, y0, y1));
            stack.push((x0, k, y0, y1));
        } else {
            let mut k = y0 + 1;
            while k < y1 - 1 && cost(x0, x1, y0, k) * 2 < c {
                k += 1;
            }
            stack.push((x0, x1, k, y1));
            stack.push((x0, x1, y0, k));
        }
    }
    out
}
