//! The exact union of the touching rectangles of one owner on one layer: a rectilinear polygon
//! (with holes), its area, its maximal rectangles, its slices and its boundary.
//!
//! The rectangles are put on a grid compressed to their own coordinates (each cell lies wholly
//! inside or outside every rectangle), counted with a two-dimensional difference array. From
//! the grid:
//! - the maximal rectangles (no side can move out without leaving the polygon) by the stack
//!   method over the column heights of each row, each row's candidates kept when the row
//!   above cannot extend them;
//! - the slices of each direction: the runs of each row (column) of cells, joined with the
//!   same run of the next row (column);
//! - the boundary as loops of edges with the polygon on their left (outer loops counter
//!   clockwise, holes clockwise), unit edges joined into maximal edges; at a vertex where two
//!   parts touch at a corner the walk turns left, so each part has its own loop.
//!
//! A cell is fixed when a fixed rectangle (one outside the scope of the check) covers it; a
//! maximal rectangle, slice or edge is fixed when all its cells are.
//!
//! Work and memory: `O(cells + rectangles)` with `cells = (distinct x - 1) * (distinct y - 1)`,
//! at most [`MAX_CELLS`]; beyond that [`build`] refuses and the caller uses the rectangles.

use craft_core::geom::{Point, Rect};

/// The most grid cells of one polygon.
pub const MAX_CELLS: u64 = 1 << 22;

/// A rectangle of a polygon and whether it is fixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Piece {
    /// The rectangle.
    pub rect: Rect,
    /// True when fixed rectangles cover it.
    pub fixed: bool,
}

/// The direction of a boundary edge; the polygon is on its left.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Dir {
    /// Towards larger x: a bottom edge.
    E,
    /// Towards larger y: a right edge.
    N,
    /// Towards smaller x: a top edge.
    W,
    /// Towards smaller y: a left edge.
    S,
}

impl Dir {
    fn index(self) -> u8 {
        match self {
            Dir::E => 0,
            Dir::N => 1,
            Dir::W => 2,
            Dir::S => 3,
        }
    }
}

/// A boundary edge.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Edge {
    /// The start.
    pub a: Point,
    /// The end.
    pub b: Point,
    /// The direction from `a` to `b`.
    pub dir: Dir,
    /// True when fixed rectangles cover the cells inside the edge.
    pub fixed: bool,
    /// True when the corner at `a` is convex.
    pub convex_a: bool,
    /// True when the corner at `b` is convex.
    pub convex_b: bool,
}

impl Edge {
    /// The length.
    #[must_use]
    pub fn len(&self) -> i64 {
        (i64::from(self.b.x) - i64::from(self.a.x)).abs()
            + (i64::from(self.b.y) - i64::from(self.a.y)).abs()
    }

    /// True for an edge of length 0 (never made).
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The lower and upper end points.
    #[must_use]
    pub fn ends(&self) -> (Point, Point) {
        if (self.a.x, self.a.y) <= (self.b.x, self.b.y) {
            (self.a, self.b)
        } else {
            (self.b, self.a)
        }
    }
}

/// A hole of a polygon.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hole {
    /// Its area.
    pub area: i64,
    /// Its bounding box.
    pub bbox: Rect,
}

/// The geometry of one polygon.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Geom {
    /// The area.
    pub area: i64,
    /// The maximal rectangles, sorted.
    pub maxrects: Vec<Piece>,
    /// The horizontal slices (rows of cells joined upwards).
    pub slices_h: Vec<Piece>,
    /// The vertical slices (columns of cells joined rightwards).
    pub slices_v: Vec<Piece>,
    /// The boundary loops.
    pub loops: Vec<Vec<Edge>>,
    /// The holes.
    pub holes: Vec<Hole>,
}

struct Grid {
    xs: Vec<i32>,
    ys: Vec<i32>,
    nx: usize,
    /// Cell bits: 1 covered, 2 fixed.
    cell: Vec<u8>,
    /// Prefix counts of covered and fixed cells, `(ny + 1) * (nx + 1)`.
    cov: Vec<u32>,
    fix: Vec<u32>,
}

impl Grid {
    fn at(&self, r: usize, c: usize) -> u8 {
        self.cell[r * self.nx + c]
    }

    fn count(p: &[u32], w: usize, r0: usize, r1: usize, c0: usize, c1: usize) -> u64 {
        let g = |r: usize, c: usize| u64::from(p[r * w + c]);
        g(r1, c1) + g(r0, c0) - g(r0, c1) - g(r1, c0)
    }

    fn full(&self, r0: usize, r1: usize, c0: usize, c1: usize) -> bool {
        let n = ((r1 - r0) * (c1 - c0)) as u64;
        Self::count(&self.cov, self.nx + 1, r0, r1, c0, c1) == n
    }

    fn fixed(&self, r0: usize, r1: usize, c0: usize, c1: usize) -> bool {
        let n = ((r1 - r0) * (c1 - c0)) as u64;
        Self::count(&self.fix, self.nx + 1, r0, r1, c0, c1) == n
    }

    fn rect(&self, r0: usize, r1: usize, c0: usize, c1: usize) -> Rect {
        Rect {
            lo: Point {
                x: self.xs[c0],
                y: self.ys[r0],
            },
            hi: Point {
                x: self.xs[c1],
                y: self.ys[r1],
            },
        }
    }
}

/// The geometry of the union of `rects` (rectangle, fixed). Rectangles without area are left
/// out.
///
/// # Errors
/// The cell count when it is above [`MAX_CELLS`].
pub fn build(rects: &[(Rect, bool)]) -> Result<Geom, u64> {
    let mut xs: Vec<i32> = Vec::with_capacity(rects.len() * 2);
    let mut ys: Vec<i32> = Vec::with_capacity(rects.len() * 2);
    for (r, _) in rects {
        if r.width() > 0 && r.height() > 0 {
            xs.extend([r.lo.x, r.hi.x]);
            ys.extend([r.lo.y, r.hi.y]);
        }
    }
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    if xs.len() < 2 || ys.len() < 2 {
        return Ok(Geom::default());
    }
    let (nx, ny) = (xs.len() - 1, ys.len() - 1);
    let cells = nx as u64 * ny as u64;
    if cells > MAX_CELLS {
        return Err(cells);
    }
    let w = nx + 1;
    // Difference arrays of the covering counts (all and fixed).
    let mut da = vec![0i32; (ny + 1) * w];
    let mut df = vec![0i32; (ny + 1) * w];
    for &(r, fixed) in rects {
        if r.width() <= 0 || r.height() <= 0 {
            continue;
        }
        let ix = |v: i32| xs.binary_search(&v).unwrap_or(0);
        let iy = |v: i32| ys.binary_search(&v).unwrap_or(0);
        let (c0, c1, r0, r1) = (ix(r.lo.x), ix(r.hi.x), iy(r.lo.y), iy(r.hi.y));
        for d in [&mut da].into_iter().chain(fixed.then_some(&mut df)) {
            d[r0 * w + c0] += 1;
            d[r0 * w + c1] -= 1;
            d[r1 * w + c0] -= 1;
            d[r1 * w + c1] += 1;
        }
    }
    let mut cell = vec![0u8; ny * nx];
    let mut rowa = vec![0i32; nx];
    let mut rowf = vec![0i32; nx];
    for r in 0..ny {
        let (mut sa, mut sf) = (0i32, 0i32);
        for c in 0..nx {
            sa += da[r * w + c];
            sf += df[r * w + c];
            rowa[c] += sa;
            rowf[c] += sf;
            cell[r * nx + c] = u8::from(rowa[c] > 0) | (u8::from(rowf[c] > 0) << 1);
        }
    }
    drop((da, df));
    let mut cov = vec![0u32; (ny + 1) * w];
    let mut fix = vec![0u32; (ny + 1) * w];
    for r in 0..ny {
        let (mut sa, mut sf) = (0u32, 0u32);
        for c in 0..nx {
            let b = cell[r * nx + c];
            sa += u32::from(b & 1);
            sf += u32::from((b >> 1) & 1);
            cov[(r + 1) * w + c + 1] = cov[r * w + c + 1] + sa;
            fix[(r + 1) * w + c + 1] = fix[r * w + c + 1] + sf;
        }
    }
    let g = Grid {
        xs,
        ys,
        nx,
        cell,
        cov,
        fix,
    };
    let mut area = 0i64;
    for r in 0..ny {
        for c in 0..nx {
            if g.at(r, c) & 1 == 1 {
                area += i64::from(g.xs[c + 1] - g.xs[c]) * i64::from(g.ys[r + 1] - g.ys[r]);
            }
        }
    }
    let mut out = Geom {
        area,
        maxrects: maxrects(&g, ny),
        slices_h: slices(&g, ny, true),
        slices_v: slices(&g, ny, false),
        loops: Vec::new(),
        holes: Vec::new(),
    };
    boundary(&g, ny, &mut out);
    Ok(out)
}

fn maxrects(g: &Grid, ny: usize) -> Vec<Piece> {
    let nx = g.nx;
    let mut h = vec![0usize; nx + 1];
    let mut out = Vec::new();
    let mut stack: Vec<usize> = Vec::new();
    for r in 0..ny {
        for (c, hc) in h.iter_mut().enumerate().take(nx) {
            *hc = if g.at(r, c) & 1 == 1 { *hc + 1 } else { 0 };
        }
        h[nx] = 0;
        stack.clear();
        for c in 0..=nx {
            while let Some(&top) = stack.last() {
                if h[top] < h[c] {
                    break;
                }
                stack.pop();
                let ht = h[top];
                let below = stack.last().map_or(0, |&s| h[s]);
                if ht > h[c] && ht > below && ht > 0 {
                    let left = stack.last().map_or(0, |&s| s + 1);
                    let (r0, r1) = (r + 1 - ht, r + 1);
                    let up = r1 < ny && g.full(r1, r1 + 1, left, c);
                    if !up {
                        out.push(Piece {
                            rect: g.rect(r0, r1, left, c),
                            fixed: g.fixed(r0, r1, left, c),
                        });
                    }
                }
            }
            stack.push(c);
        }
    }
    out.sort_unstable();
    out
}

/// The runs of covered cells of each row (`rows`) or column, joined across rows (columns)
/// while the run stays the same.
fn slices(g: &Grid, ny: usize, rows: bool) -> Vec<Piece> {
    let (outer, inner) = if rows { (ny, g.nx) } else { (g.nx, ny) };
    let cov = |o: usize, i: usize| {
        if rows {
            g.at(o, i) & 1 == 1
        } else {
            g.at(i, o) & 1 == 1
        }
    };
    let mut out = Vec::new();
    // Open slices: (run start, run end, first line).
    let mut open: Vec<(usize, usize, usize)> = Vec::new();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let emit = |s: (usize, usize, usize), end: usize, out: &mut Vec<Piece>| {
        let (i0, i1, o0) = s;
        let piece = if rows {
            Piece {
                rect: g.rect(o0, end, i0, i1),
                fixed: g.fixed(o0, end, i0, i1),
            }
        } else {
            Piece {
                rect: g.rect(i0, i1, o0, end),
                fixed: g.fixed(i0, i1, o0, end),
            }
        };
        out.push(piece);
    };
    for o in 0..=outer {
        runs.clear();
        if o < outer {
            let mut i = 0;
            while i < inner {
                if cov(o, i) {
                    let s = i;
                    while i < inner && cov(o, i) {
                        i += 1;
                    }
                    runs.push((s, i));
                } else {
                    i += 1;
                }
            }
        }
        let mut next: Vec<(usize, usize, usize)> = Vec::with_capacity(runs.len());
        for s in open.drain(..) {
            if runs.binary_search(&(s.0, s.1)).is_ok() {
                next.push(s);
            } else {
                emit(s, o, &mut out);
            }
        }
        for &(a, b) in &runs {
            if !next.iter().any(|s| (s.0, s.1) == (a, b)) {
                next.push((a, b, o));
            }
        }
        next.sort_unstable();
        open = next;
    }
    out.sort_unstable();
    out
}

/// A unit edge: start and end vertex (column, row of the grid lines), direction and the cell
/// inside it.
#[derive(Clone, Copy)]
struct Unit {
    a: (u32, u32),
    b: (u32, u32),
    dir: Dir,
    fixed: bool,
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    reason = "grid indexes are below MAX_CELLS; the units, the walk and the join in order"
)]
fn boundary(g: &Grid, ny: usize, out: &mut Geom) {
    let nx = g.nx;
    let cov = |r: usize, c: usize| g.at(r, c) & 1 == 1;
    let fix = |r: usize, c: usize| g.at(r, c) & 2 == 2;
    let mut units: Vec<Unit> = Vec::new();
    for j in 0..=ny {
        for i in 0..nx {
            let below = j > 0 && cov(j - 1, i);
            let above = j < ny && cov(j, i);
            let (i, j32) = (i as u32, j as u32);
            if below && !above {
                units.push(Unit {
                    a: (i + 1, j32),
                    b: (i, j32),
                    dir: Dir::W,
                    fixed: fix(j - 1, i as usize),
                });
            } else if above && !below {
                units.push(Unit {
                    a: (i, j32),
                    b: (i + 1, j32),
                    dir: Dir::E,
                    fixed: fix(j, i as usize),
                });
            }
        }
    }
    for i in 0..=nx {
        for j in 0..ny {
            let left = i > 0 && cov(j, i - 1);
            let right = i < nx && cov(j, i);
            let (i32_, j32) = (i as u32, j as u32);
            if left && !right {
                units.push(Unit {
                    a: (i32_, j32),
                    b: (i32_, j32 + 1),
                    dir: Dir::N,
                    fixed: fix(j, i - 1),
                });
            } else if right && !left {
                units.push(Unit {
                    a: (i32_, j32 + 1),
                    b: (i32_, j32),
                    dir: Dir::S,
                    fixed: fix(j, i),
                });
            }
        }
    }
    units.sort_unstable_by_key(|u| (u.a, u.dir.index()));
    let mut used = vec![false; units.len()];
    let pt = |v: (u32, u32)| Point {
        x: g.xs[v.0 as usize],
        y: g.ys[v.1 as usize],
    };
    for s in 0..units.len() {
        if used[s] {
            continue;
        }
        let mut seq: Vec<usize> = vec![s];
        used[s] = true;
        let mut cur = s;
        loop {
            let end = units[cur].b;
            let lo = units.partition_point(|u| u.a < end);
            let hi = units.partition_point(|u| u.a <= end);
            let d = units[cur].dir.index();
            let rank = |k: usize| {
                let n = units[k].dir.index();
                // Left turn first, then straight, then right.
                if n == (d + 1) % 4 {
                    0
                } else if n == d {
                    1
                } else {
                    2
                }
            };
            let next = (lo..hi)
                .filter(|&k| !used[k] || k == s)
                .min_by_key(|&k| rank(k));
            match next {
                Some(k) if k == s => break,
                Some(k) => {
                    used[k] = true;
                    seq.push(k);
                    cur = k;
                }
                None => break,
            }
        }
        // Join collinear units, starting at a turn.
        let n = seq.len();
        let start = (0..n)
            .find(|&k| units[seq[k]].dir != units[seq[(k + n - 1) % n]].dir)
            .unwrap_or(0);
        let mut edges: Vec<Edge> = Vec::new();
        for k in 0..n {
            let u = units[seq[(start + k) % n]];
            match edges.last_mut() {
                Some(e) if e.dir == u.dir => {
                    e.b = pt(u.b);
                    e.fixed &= u.fixed;
                }
                _ => edges.push(Edge {
                    a: pt(u.a),
                    b: pt(u.b),
                    dir: u.dir,
                    fixed: u.fixed,
                    convex_a: false,
                    convex_b: false,
                }),
            }
        }
        let m = edges.len();
        for k in 0..m {
            let (d, nd) = (edges[k].dir.index(), edges[(k + 1) % m].dir.index());
            let convex = nd == (d + 1) % 4;
            edges[k].convex_b = convex;
            edges[(k + 1) % m].convex_a = convex;
        }
        let twice: i64 = edges
            .iter()
            .map(|e| i64::from(e.a.x) * i64::from(e.b.y) - i64::from(e.b.x) * i64::from(e.a.y))
            .sum();
        if twice < 0 {
            let mut bbox = Rect {
                lo: edges[0].a,
                hi: edges[0].a,
            };
            for e in &edges {
                bbox = bbox.union(&Rect { lo: e.a, hi: e.a });
            }
            out.holes.push(Hole {
                area: -twice / 2,
                bbox,
            });
        }
        out.loops.push(edges);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shape::rect;

    #[test]
    fn an_l_has_two_maximal_rectangles_and_six_edges() {
        let g = build(&[(rect(0, 0, 10, 2), false), (rect(0, 0, 2, 10), false)]).unwrap();
        assert_eq!(g.area, 20 + 20 - 4);
        assert_eq!(
            g.maxrects.iter().map(|p| p.rect).collect::<Vec<_>>(),
            vec![rect(0, 0, 2, 10), rect(0, 0, 10, 2)]
        );
        assert_eq!(g.loops.len(), 1);
        assert_eq!(g.loops[0].len(), 6);
        let convex = g.loops[0].iter().filter(|e| e.convex_b).count();
        assert_eq!(convex, 5);
        assert_eq!(g.holes, Vec::new());
    }

    #[test]
    fn a_ring_has_a_hole() {
        let g = build(&[
            (rect(0, 0, 10, 2), false),
            (rect(0, 8, 10, 10), false),
            (rect(0, 0, 2, 10), false),
            (rect(8, 0, 10, 10), true),
        ])
        .unwrap();
        assert_eq!(g.area, 100 - 36);
        assert_eq!(
            g.holes,
            vec![Hole {
                area: 36,
                bbox: rect(2, 2, 8, 8)
            }]
        );
        assert_eq!(g.maxrects.len(), 4);
        assert!(
            g.maxrects
                .iter()
                .any(|p| p.fixed && p.rect == rect(8, 0, 10, 10))
        );
    }

    #[test]
    fn slices_join_equal_runs() {
        // A T: a bar over a post.
        let g = build(&[(rect(0, 8, 10, 10), false), (rect(4, 0, 6, 10), false)]).unwrap();
        let h: Vec<Rect> = g.slices_h.iter().map(|p| p.rect).collect();
        assert_eq!(h, vec![rect(0, 8, 10, 10), rect(4, 0, 6, 8)]);
        let v: Vec<Rect> = g.slices_v.iter().map(|p| p.rect).collect();
        assert_eq!(
            v,
            vec![rect(0, 8, 4, 10), rect(4, 0, 6, 10), rect(6, 8, 10, 10)]
        );
    }

    #[test]
    fn corner_touching_squares_have_two_loops() {
        let g = build(&[(rect(0, 0, 2, 2), false), (rect(2, 2, 4, 4), false)]).unwrap();
        assert_eq!(g.loops.len(), 2);
        assert!(g.loops.iter().all(|l| l.len() == 4));
    }
}
