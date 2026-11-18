//! The union of the rectangles of one piece of metal: its exact area and perimeter, and the
//! pairs of touching rectangles.
//!
//! Area and perimeter come from one sweep over the x coordinates with a segment tree over the
//! compressed y coordinates that keeps the covered length (the measure of a union of
//! rectangles, Bentley 1977): the area is the covered length times the step to the next event,
//! and the length of the boundary is the sum of the changes of the covered length at the events
//! (the vertical edges); a second sweep with the axes swapped gives the horizontal edges. At
//! one x the additions apply first and then the removals, each group's change counted, so an
//! edge shared by two rectangles is no boundary and the edges of two spans that end and start at
//! one x are both counted. Both are exact integers in DBU. Time `O(r log r)` and memory `O(r)` for `r`
//! rectangles.
//!
//! The touching pairs come from a loop over all pairs for a few rectangles and from an R-tree
//! (`rstar`) above [`BRUTE`], so a net with thousands of shapes on a layer costs
//! `O(r log r + pairs)`.

use rstar::{AABB, RTree, RTreeObject};
use sc_core::geom::Rect;

/// Up to this many rectangles the pairs are tested one against the other.
pub const BRUTE: usize = 32;

/// True when the closed rectangles share a point: they overlap or touch at an edge or a corner.
#[must_use]
pub fn touches(a: Rect, b: Rect) -> bool {
    a.lo.x <= b.hi.x && b.lo.x <= a.hi.x && a.lo.y <= b.hi.y && b.lo.y <= a.hi.y
}

/// The root of `i` in a union-find over `p` (a parent index per element), with path halving.
pub fn find(p: &mut [u32], mut i: u32) -> u32 {
    while p[i as usize] != i {
        let g = p[p[i as usize] as usize];
        p[i as usize] = g;
        i = g;
    }
    i
}

/// Joins the sets of `a` and `b`.
pub fn union(p: &mut [u32], a: u32, b: u32) {
    let (ra, rb) = (find(p, a), find(p, b));
    if ra != rb {
        // The smaller index is the root, so the result does not depend on the call order.
        p[ra.max(rb) as usize] = ra.min(rb);
    }
}

struct Item(usize, Rect);

fn envelope(r: Rect) -> AABB<[i64; 2]> {
    AABB::from_corners(
        [i64::from(r.lo.x), i64::from(r.lo.y)],
        [i64::from(r.hi.x), i64::from(r.hi.y)],
    )
}

impl RTreeObject for Item {
    type Envelope = AABB<[i64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        envelope(self.1)
    }
}

/// `f(i, j)` for every pair `i < j` of `rects` that touch, in no fixed order.
pub fn pairs_within(rects: &[Rect], mut f: impl FnMut(usize, usize)) {
    if rects.len() <= BRUTE {
        for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                if touches(rects[i], rects[j]) {
                    f(i, j);
                }
            }
        }
        return;
    }
    let tree = RTree::bulk_load(rects.iter().enumerate().map(|(i, &r)| Item(i, r)).collect());
    for (i, &r) in rects.iter().enumerate() {
        for it in tree.locate_in_envelope_intersecting(envelope(r)) {
            if it.0 > i {
                f(i, it.0);
            }
        }
    }
}

/// `f(i, j)` for every pair of `a[i]` and `b[j]` that touch, in no fixed order.
pub fn pairs_between(a: &[Rect], b: &[Rect], mut f: impl FnMut(usize, usize)) {
    if a.len().saturating_mul(b.len()) <= BRUTE * BRUTE {
        for (i, &x) in a.iter().enumerate() {
            for (j, &y) in b.iter().enumerate() {
                if touches(x, y) {
                    f(i, j);
                }
            }
        }
        return;
    }
    let tree = RTree::bulk_load(b.iter().enumerate().map(|(j, &r)| Item(j, r)).collect());
    for (i, &r) in a.iter().enumerate() {
        for it in tree.locate_in_envelope_intersecting(envelope(r)) {
            f(i, it.0);
        }
    }
}

/// An event of the sweep: at `x`, add (`+1`) or remove (`-1`) the span `lo..hi` of the
/// compressed y cells.
#[derive(Clone, Copy)]
struct Event {
    x: i32,
    delta: i32,
    lo: usize,
    hi: usize,
}

/// The segment tree of the covered length over the cells between the compressed coordinates.
struct Cover<'a> {
    ys: &'a [i32],
    count: Vec<i32>,
    len: Vec<i64>,
}

impl<'a> Cover<'a> {
    fn new(ys: &'a [i32]) -> Self {
        let n = ys.len().max(2) * 4;
        Self {
            ys,
            count: vec![0; n],
            len: vec![0; n],
        }
    }

    /// Adds `delta` to the cover of the cells `lo..hi` below `node`, which spans the cells
    /// `a..b`.
    fn update(
        &mut self,
        node: usize,
        (a, b): (usize, usize),
        (lo, hi): (usize, usize),
        delta: i32,
    ) {
        if hi <= a || b <= lo {
            return;
        }
        if lo <= a && b <= hi {
            self.count[node] += delta;
        } else {
            let m = usize::midpoint(a, b);
            self.update(node * 2, (a, m), (lo, hi), delta);
            self.update(node * 2 + 1, (m, b), (lo, hi), delta);
        }
        self.len[node] = if self.count[node] > 0 {
            i64::from(self.ys[b]) - i64::from(self.ys[a])
        } else if b - a == 1 {
            0
        } else {
            self.len[node * 2] + self.len[node * 2 + 1]
        };
    }
}

/// The area and the vertical boundary of the union of `rects` as `(x0, x1, y0, y1)`.
fn sweep(rects: &[(i32, i32, i32, i32)]) -> (i64, i64) {
    let mut ys: Vec<i32> = Vec::with_capacity(rects.len() * 2);
    for &(_, _, y0, y1) in rects {
        ys.push(y0);
        ys.push(y1);
    }
    ys.sort_unstable();
    ys.dedup();
    let index = |y: i32| ys.partition_point(|&v| v < y);
    let mut events: Vec<Event> = Vec::with_capacity(rects.len() * 2);
    for &(x0, x1, y0, y1) in rects {
        let (lo, hi) = (index(y0), index(y1));
        events.push(Event {
            x: x0,
            delta: 1,
            lo,
            hi,
        });
        events.push(Event {
            x: x1,
            delta: -1,
            lo,
            hi,
        });
    }
    // At one x the additions come first: the covered length may only grow over them, then only
    // fall over the removals, so the rise and the fall are both counted (an end and a start at
    // one x with different spans leave the edges of their symmetric difference).
    events.sort_by_key(|e| (e.x, -e.delta));
    let mut cover = Cover::new(&ys);
    let cells = ys.len() - 1;
    let (mut area, mut boundary) = (0i64, 0i64);
    let mut last = events[0].x;
    let mut k = 0;
    while k < events.len() {
        let x = events[k].x;
        area += cover.len[1] * (i64::from(x) - i64::from(last));
        last = x;
        for delta in [1, -1] {
            let before = cover.len[1];
            while k < events.len() && events[k].x == x && events[k].delta == delta {
                let e = events[k];
                cover.update(1, (0, cells), (e.lo, e.hi), e.delta);
                k += 1;
            }
            boundary += (cover.len[1] - before).abs();
        }
    }
    (area, boundary)
}

/// The area (in DBU squared) and the perimeter (in DBU, holes included) of the union of
/// `rects`. Rectangles without area are left out.
#[must_use]
pub fn measure(rects: &[Rect]) -> (i64, i64) {
    let live: Vec<(i32, i32, i32, i32)> = rects
        .iter()
        .filter(|r| r.width() > 0 && r.height() > 0)
        .map(|r| (r.lo.x, r.hi.x, r.lo.y, r.hi.y))
        .collect();
    match live.as_slice() {
        [] => (0, 0),
        &[(x0, x1, y0, y1)] => {
            let (w, h) = (i64::from(x1) - i64::from(x0), i64::from(y1) - i64::from(y0));
            (w * h, 2 * (w + h))
        }
        _ => {
            let (area, vertical) = sweep(&live);
            let swapped: Vec<(i32, i32, i32, i32)> = live
                .iter()
                .map(|&(x0, x1, y0, y1)| (y0, y1, x0, x1))
                .collect();
            let (_, horizontal) = sweep(&swapped);
            (area, vertical + horizontal)
        }
    }
}
