//! The 2D plane of the NTHU-Route 3.0 stage: capacity and demand per edge summed over the layers
//! of a direction, the negotiated cost and its history, the search of one two-pin segment, the
//! iteration over every segment, the rebuild of the two-pin sets and the refinement stage.
//!
//! Sources: NTHU-Route 2.0 (Chang et al., IEEE TCAD 29(12), 2010, `nthuroute2-10` on the
//! design page) for the stages, the cost and the congested regions; the published source of
//! NTHU-Route 3.0 (read for fidelity only, nothing copied) for the details the paper leaves
//! open: the amplifier inside the fifth power, the bend cost `floor(4 b)` charged on new edges
//! only, the box that grows by 1 per iteration, the check of every segment at its own turn and
//! the rebuild of each changed net's two-pin set from the edges it occupies. The global routing
//! design page lists them and the departures.
//!
//! The reroute is serial: the segments of one iteration are rerouted one after the other, each on
//! the demand the earlier ones left. The parts of an iteration that depend on no commit order
//! run in parallel on the blocks of `par.rs`; [`mod@super`] lists them and what stays serial.
//! Memory of the parallel parts, over the plane's own: the list of the segments held twice while
//! its chunks are joined (8 bytes a segment, twice), 16 bytes for each segment of a group or
//! of the refinement list, 4 bytes for each edge of a group, the four region tables (8 bytes a
//! tile each, built one per task, so at most 4 at a time whatever the thread count), and
//! the rebuild of a batch of at most `BATCH_TILES` route tiles (the sets, the changes and the
//! edge lists, each of the size of those routes).
//!
//! An edge is `2 t` for the edge into tile `t` from the left and `2 t + 1` for the edge into
//! `t` from below, as the demand map of the router holds it.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::struct_excessive_bools,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "tile indices, grid sides and small counts, all far below 2^31"
)]

use dary_heap::QuaternaryHeap;
use std::cmp::Reverse;

use rustc_hash::{FxHashMap, FxHashSet};
use sc_api::diag::Diagnostic;
use sc_kernel::{map_range, try_map_costed};

use super::par::{self, Path};

/// A tile of the grid, row by row.
pub type Tile = u32;

/// The held-back cost of an edge: nothing costs more.
const COST_CAP: f64 = 1.0e9;
/// The capacity a zero-capacity edge counts as, in tracks.
const MIN_CAP: f64 = 0.001;
/// The subintervals of congestion between the largest and 1.
const INTERVALS: u32 = 10;
/// The cost of one edge of a monotonic path of the refinement stage that the net does not hold,
/// so that of two paths with as many full edges the one with fewer new edges wins: below the
/// cost of one full edge for any path of fewer than 10 000 edges. The maze of the stage has no
/// such term: it orders paths by the full edges, then the bends.
const REFINE_LENGTH: f64 = 1.0e-4;
/// The cost of a bend of a refinement path, below the length term for any path of fewer than
/// 100 bends.
const REFINE_BEND: f64 = 1.0e-6;

/// Switches that turn one rule of the stage off, so a test can see that the rule matters. All
/// off in every run of the router.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Faults {
    /// The list of segments to check is frozen at the start of the iteration, as the paper
    /// describes, instead of every segment being checked at its own turn.
    pub frozen_list: bool,
    /// The two-pin sets are not rebuilt from the edges the nets occupy.
    pub no_rebuild: bool,
    /// The history grows before the cost of the iteration is refreshed.
    pub history_first: bool,
    /// The bend cost is charged on edges the net already holds too.
    pub bend_on_held: bool,
    /// The refinement stage does not try monotonic routing before the maze.
    pub refine_no_mono: bool,
    /// The refinement stage does not rebuild the two-pin sets after an iteration.
    pub refine_no_rebuild: bool,
    /// The refinement stage orders its segments by the count of overflowed edges they cross
    /// and the net, not by the overflow they cross and the box.
    pub refine_count_order: bool,
}

/// A two-pin segment: the nodes of its net it joins and the tiles of its route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tp {
    /// A node of the net.
    pub a: usize,
    /// The other node.
    pub b: usize,
    /// The tiles of the route from `a`'s tile to `b`'s, adjacent tiles one after the other.
    pub route: Vec<Tile>,
}

/// A net: its pins and Steiner points as tiles (the pins first, `npins` of them, in distinct
/// tiles) and the two-pin segments that join them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Net {
    /// The pins; 0 for a net that needs no route.
    pub npins: usize,
    /// The nodes.
    pub nodes: Vec<Tile>,
    /// The segments.
    pub tps: Vec<Tp>,
}

/// The sums of the overflow of the plane.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Overflow {
    /// The edges with demand above capacity.
    pub edges: u64,
    /// The demand above capacity summed over them, in tracks.
    pub tracks: f64,
    /// The demand of all edges: the wire length in tiles.
    pub wire: u64,
    /// The largest demand above capacity of an edge.
    pub max: f64,
}

/// What one iteration did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Round {
    /// The segments rerouted.
    pub rerouted: u64,
    /// The nets with a segment rerouted, ascending.
    pub dirty: Vec<u32>,
}

/// The plane.
pub struct Plane {
    nx: usize,
    ny: usize,
    cap: Vec<f64>,
    dem: Vec<i32>,
    hist: Vec<u32>,
    cost: Vec<f64>,
    nets: Vec<Net>,
    /// For each net and edge the segments of the net that hold it; the demand counts it once.
    held: FxHashMap<u64, u8>,
    base: f64,
    ik: f64,
    refine: bool,
    /// The length term of a refinement search: [`REFINE_LENGTH`] or 0.
    len: f64,
    faults: Faults,
    /// The search states: per tile 3 for the search from the sources (the arrival direction) and
    /// 3 for the search from the sinks (the direction of the next edge), in one stripe so a step
    /// reads one place.
    state: Vec<State>,
    /// The pops of the last search.
    pops: u64,
    sinks: Vec<u32>,
    epoch: u32,
    own: Vec<u32>,
    own_ep: u32,
    trace: Option<Vec<(u32, u32)>>,
}

/// The cost of an edge of capacity `cap`, demand `dem` and history `hist` at the constants `base`
/// and `ik` of the iteration: `b + h p` with `p = ((d + 1) f / c)^5`, capped.
#[inline]
fn cost_of(cap: f64, dem: i32, hist: u32, base: f64, ik: f64) -> f64 {
    let c = cap.max(MIN_CAP);
    let d = f64::from(dem);
    let h = f64::from(hist);
    let r = (d + 1.0) / c;
    let f = ik / (ik - (h - 1.0)).max(1.0e-9);
    let p = (r * f).powi(5);
    (base + h * p).min(COST_CAP)
}

/// The base cost `b` of iteration `i` of the main stage: `1 - exp(-5 exp(-0.1 i))`.
fn base_cost(i: u32) -> f64 {
    1.0 - libm::exp(-5.0 * libm::exp(-0.1 * f64::from(i)))
}

/// The cost of a bend in iteration `i` of the main stage, `floor(4 b)`: it falls with the
/// iterations and is 0 from the iteration on where the schedule has settled.
#[must_use]
pub fn bend_cost(i: u32) -> f64 {
    (4.0 * base_cost(i)).floor()
}

/// The search state of one (tile, arrival direction): the epoch of the search that set it, the
/// distance and the state it came from, in one record so a visit touches one cache line.
#[derive(Clone, Copy, Default)]
struct State {
    dist: f64,
    stamp: u32,
    par: u32,
}

/// The queue key of a state: the bits of its distance (a distance is never negative, so the bits
/// order as the value does), then its index. The order of keys is the order of `(distance, index)`.
fn queue_key(dist: f64, st: usize) -> u128 {
    (u128::from(dist.to_bits()) << 32) | st as u128
}

/// The room the two ends of a search give the limit that cuts states: the sums of the two ends
/// add the same edges in another order, so they differ from the sums of one end in the last
/// bits.
const LIMIT_SLACK: f64 = 1.0 + 1.0e-9;

/// The cost of the edges for one search, with the fields read once.
#[derive(Clone, Copy)]
struct Steps<'a> {
    own: &'a [u32],
    cost: &'a [f64],
    dem: &'a [i32],
    cap: &'a [f64],
    own_ep: u32,
    refine: bool,
    len: f64,
}

impl Steps<'_> {
    /// The cost of edge `e` for the net of the last [`Plane::begin_net`] and whether the net
    /// holds it. An edge of the net costs 0. The refinement stage (paper p. 1934) costs 1 for an
    /// edge that one more wire would overflow, else 0; the source breaks ties by the length, then
    /// the bends, and the two small terms do the same on one number.
    #[inline]
    fn of(&self, e: usize) -> (f64, bool) {
        if self.own[e] == self.own_ep {
            (0.0, true)
        } else if self.refine {
            if f64::from(self.dem[e]) + 1.0 > self.cap[e] {
                (1.0 + self.len, false)
            } else {
                (self.len, false)
            }
        } else {
            (self.cost[e], false)
        }
    }
}

/// The neighbour `k` (right, left, up, down) of tile `t` at `(x, y)` on a plane of `nx` by `ny`
/// tiles: its column and row, its tile, the edge between and the direction of the edge (1
/// horizontal, 2 vertical); `None` outside the grid. With one column `edge_between` reads a
/// vertical step as a horizontal one (its first test, `b == a + 1`, holds), so such a plane keeps
/// that function; with more columns the edge of a step is known from the tile.
#[inline]
fn neighbour(
    (nx, ny): (usize, usize),
    t: usize,
    x: usize,
    y: usize,
    k: usize,
) -> Option<(usize, usize, usize, usize, usize)> {
    let (px, py, nd) = match k {
        0 => (x + 1, y, 1),
        1 => (x.wrapping_sub(1), y, 1),
        2 => (x, y + 1, 2),
        _ => (x, y.wrapping_sub(1), 2),
    };
    if px >= nx || py >= ny {
        return None;
    }
    let nt = py * nx + px;
    let e = if nx > 1 {
        match k {
            0 => nt * 2,
            1 => t * 2,
            2 => nt * 2 + 1,
            _ => t * 2 + 1,
        }
    } else {
        edge_between(nx, t as Tile, nt as Tile)
    };
    Some((px, py, nt, e, nd))
}

/// The two ends of [`Plane::search_two`] and what they share. The states of both ends are in one
/// slice, passed in: 6 per tile, the first 3 of the search from the sources (the arrival
/// direction) and the last 3 of the search from the sinks (the direction of the next edge).
struct Ends<'a> {
    steps: Steps<'a>,
    fwd: QuaternaryHeap<Reverse<u128>>,
    bwd: QuaternaryHeap<Reverse<u128>>,
    dims: (usize, usize),
    bx: (usize, usize, usize, usize),
    ep: u32,
    bend: f64,
    bend_on_held: bool,
    /// The cost bound of the search.
    bound: f64,
    /// The cost that cuts states: the bound and the best meeting, with their room.
    limit: f64,
    /// The cost of the best path through a state of each end found so far.
    meet: f64,
}

impl Ends<'_> {
    /// Takes the forward state `st` out of the queue at distance `g` and puts its steps in.
    /// `top_b` is the top of the queue of the backward search.
    fn expand_forward(&mut self, state: &mut [State], st: usize, g: f64, top_b: f64) {
        let (t, dir) = (st / 6, st % 3);
        let (nx, bx) = (self.dims.0, self.bx);
        if g + at_tile(state, t, 3, dir, top_b, self.ep, self.bend).0 > self.limit {
            return;
        }
        let (x, y) = (t % nx, t / nx);
        for k in 0..4 {
            let Some((px, py, nt, e, nd)) = neighbour(self.dims, t, x, y, k) else {
                continue;
            };
            if px < bx.0 || px > bx.2 || py < bx.1 || py > bx.3 {
                continue;
            }
            let (mut step, held) = self.steps.of(e);
            if dir != 0 && dir != nd && (self.bend_on_held || !held) {
                step += self.bend;
            }
            let ng = g + step;
            if ng > self.bound {
                continue;
            }
            let ns = nt * 6 + nd;
            if state[ns].stamp == self.ep && ng >= state[ns].dist {
                continue;
            }
            let (rest, met) = at_tile(state, nt, 3, nd, top_b, self.ep, self.bend);
            self.meet = self.meet.min(ng + met);
            self.limit = self.limit.min(self.meet * LIMIT_SLACK);
            if ng + rest > self.limit {
                continue;
            }
            state[ns] = State {
                dist: ng,
                stamp: self.ep,
                par: st as u32,
            };
            self.fwd.push(Reverse(queue_key(ng, ns)));
        }
    }

    /// Takes the backward state `st` out of the queue at distance `g` and puts its reversed steps
    /// in. `top_f` is the top of the queue of the forward search.
    fn expand_backward(&mut self, state: &mut [State], st: usize, g: f64, top_f: f64) {
        let (t, dir) = (st / 6, st % 3);
        let (nx, bx) = (self.dims.0, self.bx);
        let (x, y) = (t % nx, t / nx);
        // A step goes into a tile of the box, so none comes out of a tile outside it.
        if g + at_tile(state, t, 0, dir, top_f, self.ep, self.bend).0 > self.limit
            || x < bx.0
            || x > bx.2
            || y < bx.1
            || y > bx.3
        {
            return;
        }
        for k in 0..4 {
            let Some((_, _, nt, e, nd)) = neighbour(self.dims, t, x, y, k) else {
                continue;
            };
            let (mut step, held) = self.steps.of(e);
            if dir != 0 && dir != nd {
                step += self.bend;
            }
            let ng = g + step;
            if ng > self.limit {
                continue;
            }
            // The next edge of the path from the tile it leaves, as far as it charges a bend to
            // the edge before it.
            let next = if self.bend_on_held || !held { nd } else { 0 };
            let ns = nt * 6 + 3 + next;
            if state[ns].stamp == self.ep && ng >= state[ns].dist {
                continue;
            }
            let (rest, met) = at_tile(state, nt, 0, next, top_f, self.ep, self.bend);
            self.meet = self.meet.min(ng + met);
            self.limit = self.limit.min(self.meet * LIMIT_SLACK);
            if ng + rest > self.limit {
                continue;
            }
            state[ns] = State {
                dist: ng,
                stamp: self.ep,
                par: st as u32,
            };
            self.bwd.push(Reverse(queue_key(ng, ns)));
        }
    }
}

/// The distance at the top of a queue, infinity when it is empty. An entry of a state that has a
/// shorter distance now may be at the top; its distance is still at most every distance in the
/// queue, which is all the search needs of it.
#[inline]
fn top_of(heap: &QuaternaryHeap<Reverse<u128>>) -> f64 {
    heap.peek().map_or(f64::INFINITY, |&Reverse(key)| {
        f64::from_bits((key >> 32) as u64)
    })
}

/// The cost of the bend where a path that arrived in direction `d` goes on in direction `c`
/// (0: none, or no bend is charged there).
#[inline]
fn joint(d: usize, c: usize, bend: f64) -> f64 {
    if d != 0 && c != 0 && d != c {
        bend
    } else {
        0.0
    }
}

/// What the other end of the search has at tile `t` for the state `(t, d)` of this end, as
/// `(rest, meet)`. `rest` is a lower bound on the cost of the rest of a path: the distance of a
/// state the other end has settled, plus the bend where the two meet, and for a state it has not
/// settled the top of its queue (every distance in the queue and beyond it is at least that);
/// the states with a distance up to the top are settled. `meet` is the least cost of a path
/// through a state the other end has reached there (infinity when it has reached none).
#[inline]
fn at_tile(
    other: &[State],
    t: usize,
    base: usize,
    d: usize,
    top: f64,
    ep: u32,
    bend: f64,
) -> (f64, f64) {
    let (mut rest, mut meet) = (f64::INFINITY, f64::INFINITY);
    for c in 0..3 {
        let s = other[t * 6 + base + c];
        if s.stamp == ep {
            let v = s.dist + joint(d, c, bend);
            meet = meet.min(v);
            rest = rest.min(if s.dist <= top { v } else { top });
        } else {
            rest = rest.min(top);
        }
    }
    (rest, meet)
}

/// The edge between adjacent tiles `a` and `b`.
#[must_use]
pub fn edge_between(nx: usize, a: Tile, b: Tile) -> usize {
    let (a, b) = (a as usize, b as usize);
    if b == a + 1 {
        b * 2
    } else if a == b + 1 {
        a * 2
    } else if b == a + nx {
        b * 2 + 1
    } else {
        debug_assert_eq!(a, b + nx);
        a * 2 + 1
    }
}

fn key(net: usize, e: usize) -> u64 {
    ((net as u64) << 32) | e as u64
}

/// Sums over rectangles of a grid of values, some tiles without one.
struct Prefix {
    w: usize,
    s: Vec<f64>,
    n: Vec<f64>,
}

/// The inclusive prefix sums of the values `v(x, y)` of a `w` by `h` grid, one more row and
/// column of zeros first. Each entry is `v + left + below - corner` in this order, the form the
/// router has always summed in: the floats are not associative, so the table is built by this
/// one recurrence and never split.
fn prefix_table(w: usize, h: usize, v: impl Fn(usize, usize) -> f64) -> Vec<f64> {
    let mut s = vec![0.0; (w + 1) * (h + 1)];
    for y in 0..h {
        for x in 0..w {
            let i = (y + 1) * (w + 1) + x + 1;
            s[i] = v(x, y) + s[i - 1] + s[i - (w + 1)] - s[i - (w + 1) - 1];
        }
    }
    s
}

impl Prefix {
    /// The sums of `val` and the count of the tiles that have one (`has`). The four tables of the
    /// two planes (sums and counts, horizontal and vertical edges) do not depend on each other
    /// and are built at once; each is serial (see [`prefix_table`]).
    fn pair(
        w: usize,
        h: usize,
        vh: impl Fn(usize, usize) -> Option<f64> + Sync,
        vv: impl Fn(usize, usize) -> Option<f64> + Sync,
    ) -> [Prefix; 2] {
        let one = |k: usize| match k {
            0 => prefix_table(w, h, |x, y| vh(x, y).unwrap_or(0.0)),
            1 => prefix_table(w, h, |x, y| vh(x, y).map_or(0.0, |_| 1.0)),
            2 => prefix_table(w, h, |x, y| vv(x, y).unwrap_or(0.0)),
            _ => prefix_table(w, h, |x, y| vv(x, y).map_or(0.0, |_| 1.0)),
        };
        let mut t = if par::big(w * h, Path::Tables) {
            map_range(4, one)
        } else {
            (0..4).map(one).collect::<Vec<_>>()
        }
        .into_iter();
        let mut next = || t.next().unwrap_or_default();
        let (s0, n0, s1, n1) = (next(), next(), next(), next());
        [Prefix { w, s: s0, n: n0 }, Prefix { w, s: s1, n: n1 }]
    }

    /// The sum and count over columns `x0..=x1` and rows `y0..=y1`; empty when `x0 > x1`.
    fn rect(&self, x0: usize, y0: usize, x1: usize, y1: usize) -> (f64, f64) {
        if x0 > x1 || y0 > y1 {
            return (0.0, 0.0);
        }
        let w = self.w + 1;
        let g = |v: &[f64]| {
            v[(y1 + 1) * w + x1 + 1] - v[y0 * w + x1 + 1] - v[(y1 + 1) * w + x0] + v[y0 * w + x0]
        };
        (g(&self.s), g(&self.n))
    }
}

/// The rebuilt two-pin set of a net: its nodes and the chains between them.
struct Rebuilt {
    nodes: Vec<Tile>,
    chains: Vec<(usize, usize, Vec<Tile>)>,
}

/// The nets with a flag, ascending. A scan of flags is under a millisecond for millions of nets,
/// so it stays serial.
fn ascending(flags: &[bool]) -> Vec<u32> {
    (0..flags.len())
        .filter(|&n| flags[n])
        .map(|n| n as u32)
        .collect()
}

/// The route tiles of the nets of one batch of a rebuild.
const BATCH_TILES: usize = 1 << 21;

/// What a rebuild changes in the plane for one net: the edges its old routes hold, with the
/// count of segments that hold each, against the edges of the new routes.
struct Delta {
    /// The edges only the old routes hold: the net's demand on them goes.
    lose: Vec<u32>,
    /// The edges only the new routes hold, with their count of segments: the demand comes.
    gain: Vec<(u32, u8)>,
    /// The edges both hold with another count: only the count changes.
    recount: Vec<(u32, u8)>,
    /// Every edge of either: the cost of each is computed again.
    touched: Vec<u32>,
}

/// The edges of `routes` with how often each is crossed, ascending: the held count of the net.
fn held_of<'a>(nx: usize, routes: impl Iterator<Item = &'a [Tile]>) -> Vec<(u32, u8)> {
    let mut es: Vec<u32> = routes
        .flat_map(|r| r.windows(2).map(|w| edge_between(nx, w[0], w[1]) as u32))
        .collect();
    es.sort_unstable();
    let mut out: Vec<(u32, u8)> = Vec::new();
    for e in es {
        match out.last_mut() {
            Some((last, c)) if *last == e => *c += 1,
            _ => out.push((e, 1)),
        }
    }
    out
}

impl Delta {
    fn of(nx: usize, net: &Net, new: &Rebuilt) -> Delta {
        let old = held_of(nx, net.tps.iter().map(|t| t.route.as_slice()));
        let now = held_of(nx, new.chains.iter().map(|c| c.2.as_slice()));
        let mut d = Delta {
            lose: Vec::new(),
            gain: Vec::new(),
            recount: Vec::new(),
            touched: Vec::with_capacity(old.len() + now.len()),
        };
        let (mut i, mut j) = (0, 0);
        while i < old.len() || j < now.len() {
            match (old.get(i), now.get(j)) {
                (Some(&(eo, co)), Some(&(en, cn))) if eo == en => {
                    if co != cn {
                        d.recount.push((eo, cn));
                    }
                    d.touched.push(eo);
                    i += 1;
                    j += 1;
                }
                (Some(&(eo, _)), Some(&(en, _))) if eo < en => {
                    d.lose.push(eo);
                    d.touched.push(eo);
                    i += 1;
                }
                (Some(&(eo, _)), None) => {
                    d.lose.push(eo);
                    d.touched.push(eo);
                    i += 1;
                }
                (_, Some(&(en, cn))) => {
                    d.gain.push((en, cn));
                    d.touched.push(en);
                    j += 1;
                }
                (None, None) => break,
            }
        }
        d
    }
}

/// The spanning tree of `adj` from `root` by breadth-first search: its adjacency and which tiles
/// it reaches. `None` when a pin is not reached.
fn spanning_tree(
    adj: &[Vec<usize>],
    root: usize,
    pin_ix: &[usize],
) -> Option<(Vec<Vec<usize>>, Vec<bool>)> {
    let n = adj.len();
    let mut parent = vec![usize::MAX; n];
    parent[root] = root;
    let mut order = vec![root];
    let mut head = 0;
    while head < order.len() {
        let u = order[head];
        head += 1;
        for &w in &adj[u] {
            if parent[w] == usize::MAX {
                parent[w] = u;
                order.push(w);
            }
        }
    }
    if pin_ix.iter().any(|&p| parent[p] == usize::MAX) {
        return None;
    }
    let mut tadj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &u in &order[1..] {
        tadj[u].push(parent[u]);
        tadj[parent[u]].push(u);
    }
    Some((tadj, parent.iter().map(|&p| p != usize::MAX).collect()))
}

/// Cuts the dangling leaves that are no pin from the tree (`alive` marks what stays) and gives
/// the degree of every tile in what is left.
fn prune_leaves(tadj: &[Vec<usize>], is_pin: &[bool], alive: &mut [bool]) -> Vec<usize> {
    let n = tadj.len();
    let mut deg: Vec<usize> = tadj.iter().map(Vec::len).collect();
    let mut stack: Vec<usize> = (0..n)
        .filter(|&i| alive[i] && deg[i] == 1 && !is_pin[i])
        .collect();
    while let Some(t) = stack.pop() {
        if !alive[t] || deg[t] != 1 || is_pin[t] {
            continue;
        }
        alive[t] = false;
        for &p in &tadj[t] {
            if alive[p] {
                deg[p] -= 1;
                if deg[p] == 1 && !is_pin[p] {
                    stack.push(p);
                }
            }
        }
    }
    for (i, d) in deg.iter_mut().enumerate() {
        *d = tadj[i].iter().filter(|&&w| alive[w]).count();
    }
    deg
}

/// The two-pin set of `net` from the edges it occupies: a spanning tree of the occupied tiles
/// from the first pin by breadth-first search, dangling non-pin leaves cut, a node at every pin
/// and at every tile of tree degree 3 or more, one segment per chain between nodes. Every edge
/// then belongs to one segment. `None` when a pin is not reached (the net is left as it is).
fn rebuilt(net: &Net) -> Option<Rebuilt> {
    let mut edges: Vec<(Tile, Tile)> = Vec::new();
    for tp in &net.tps {
        for w in tp.route.windows(2) {
            edges.push((w[0].min(w[1]), w[0].max(w[1])));
        }
    }
    edges.sort_unstable();
    edges.dedup();
    let pins = &net.nodes[..net.npins];
    let mut tiles: Vec<Tile> = edges.iter().flat_map(|&(a, b)| [a, b]).collect();
    tiles.extend_from_slice(pins);
    tiles.sort_unstable();
    tiles.dedup();
    let at = |t: Tile| tiles.binary_search(&t).unwrap_or(0);
    let n = tiles.len();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &(a, b) in &edges {
        let (ia, ib) = (at(a), at(b));
        adj[ia].push(ib);
        adj[ib].push(ia);
    }
    let pin_ix: Vec<usize> = pins.iter().map(|&p| at(p)).collect();
    let root = *pin_ix.first()?;
    let (tadj, mut alive) = spanning_tree(&adj, root, &pin_ix)?;
    let mut is_pin = vec![false; n];
    for &p in &pin_ix {
        is_pin[p] = true;
    }
    let deg = prune_leaves(&tadj, &is_pin, &mut alive);
    let mut nodes: Vec<Tile> = pins.to_vec();
    let mut node_of = vec![usize::MAX; n];
    for (k, &p) in pin_ix.iter().enumerate() {
        node_of[p] = k;
    }
    for i in 0..n {
        if alive[i] && !is_pin[i] && deg[i] >= 3 {
            node_of[i] = nodes.len();
            nodes.push(tiles[i]);
        }
    }
    let mut chains = Vec::new();
    let mut done: FxHashSet<(usize, usize)> = FxHashSet::default();
    for start in 0..n {
        if node_of[start] == usize::MAX || !alive[start] {
            continue;
        }
        let mut nb: Vec<usize> = tadj[start].iter().copied().filter(|&w| alive[w]).collect();
        nb.sort_unstable();
        for first in nb {
            if done.contains(&(start, first)) {
                continue;
            }
            let mut path = vec![tiles[start], tiles[first]];
            let (mut prev, mut cur) = (start, first);
            while node_of[cur] == usize::MAX {
                let next = tadj[cur].iter().copied().find(|&x| alive[x] && x != prev)?;
                path.push(tiles[next]);
                prev = cur;
                cur = next;
            }
            done.insert((start, first));
            done.insert((cur, prev));
            chains.push((node_of[start], node_of[cur], path));
        }
    }
    Some(Rebuilt { nodes, chains })
}

impl Plane {
    /// A plane of `nx` by `ny` tiles with the capacity in tracks of the edge into each tile from
    /// the left (`hcap`) and from below (`vcap`), and the nets with their segments' routes
    /// empty. `faults` is [`Faults::default`] in every run of the router.
    #[must_use]
    pub fn new(
        nx: usize,
        ny: usize,
        hcap: &[f64],
        vcap: &[f64],
        nets: Vec<Net>,
        faults: Faults,
    ) -> Plane {
        let n = nx * ny;
        let mut cap = vec![0.0; 2 * n];
        for t in 0..n {
            cap[2 * t] = hcap[t];
            cap[2 * t + 1] = vcap[t];
        }
        let mut p = Plane {
            nx,
            ny,
            cap,
            dem: vec![0; 2 * n],
            hist: vec![1; 2 * n],
            cost: vec![1.0; 2 * n],
            nets,
            held: FxHashMap::default(),
            base: 1.0,
            ik: 1.5,
            refine: false,
            len: 0.0,
            faults,
            state: vec![State::default(); 6 * n],
            pops: 0,
            sinks: vec![0; n],
            epoch: 0,
            own: vec![0; 2 * n],
            own_ep: 0,
            trace: None,
        };
        p.set_iter(1);
        // Routes given with the nets (a test) count as demand.
        for ni in 0..p.nets.len() {
            let routes: Vec<Vec<Tile>> = p.nets[ni].tps.iter().map(|t| t.route.clone()).collect();
            for r in &routes {
                p.add_route(ni, r);
            }
        }
        p
    }

    /// Records the segments rerouted, in order, from now on ([`Plane::take_trace`]).
    pub fn trace_reroutes(&mut self) {
        self.trace = Some(Vec::new());
    }

    /// The segments rerouted since the last call, as (net, segment).
    pub fn take_trace(&mut self) -> Vec<(u32, u32)> {
        self.trace.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// The nets.
    #[must_use]
    pub fn nets(&self) -> &[Net] {
        &self.nets
    }

    /// The columns and rows.
    #[must_use]
    pub fn side(&self) -> (usize, usize) {
        (self.nx, self.ny)
    }

    /// The demand on edge `e`.
    #[must_use]
    pub fn demand(&self, e: usize) -> i32 {
        self.dem[e]
    }

    /// The history of edge `e`.
    #[must_use]
    pub fn history(&self, e: usize) -> u32 {
        self.hist[e]
    }

    /// The cost of edge `e` as it stands.
    #[must_use]
    pub fn edge_cost_now(&self, e: usize) -> f64 {
        self.cost[e]
    }

    /// The capacity of edge `e` in tracks.
    #[must_use]
    pub fn capacity(&self, e: usize) -> f64 {
        self.cap[e]
    }

    /// The segments of `net` that hold edge `e`.
    #[must_use]
    pub fn holders(&self, net: usize, e: usize) -> u8 {
        self.held.get(&key(net, e)).copied().unwrap_or(0)
    }

    /// The cost of edge `e` at the iteration set: `b + h p` with the amplifier inside the fifth
    /// power (`p = ((d + 1) f / c)^5`), capped.
    fn edge_cost(&self, e: usize) -> f64 {
        cost_of(self.cap[e], self.dem[e], self.hist[e], self.base, self.ik)
    }

    /// The constants of iteration `i` and every edge's cost.
    fn set_iter(&mut self, i: u32) {
        let ii = f64::from(i);
        let b = base_cost(i);
        self.base = b;
        self.ik = ii * (1.5 + 3.0 * b);
        // One writer per edge, a function of that edge only: parallel chunks.
        let (cap, dem, hist, base, ik) = (&self.cap, &self.dem, &self.hist, self.base, self.ik);
        par::update(&mut self.cost, Path::Cost, |e, c| {
            *c = cost_of(cap[e], dem[e], hist[e], base, ik);
        });
    }

    fn grow_history(&mut self) {
        let (cap, dem) = (&self.cap, &self.dem);
        par::update(&mut self.hist, Path::History, |e, h| {
            if f64::from(dem[e]) > cap[e] {
                *h += 1;
            }
        });
    }

    /// Starts iteration `i`: the cost of every edge is refreshed first and the history of the
    /// edges that end the last iteration overflowed grows after it, so the cost of iteration
    /// `i` reads the history of the one before.
    pub fn begin_iteration(&mut self, i: u32) {
        self.refine = false;
        if self.faults.history_first {
            self.grow_history();
            self.set_iter(i);
        } else {
            self.set_iter(i);
            self.grow_history();
        }
    }

    fn bend(&self) -> f64 {
        if self.refine {
            REFINE_BEND
        } else {
            (4.0 * self.base).floor()
        }
    }

    fn add_route(&mut self, net: usize, route: &[Tile]) {
        for w in route.windows(2) {
            let e = edge_between(self.nx, w[0], w[1]);
            let c = self.held.entry(key(net, e)).or_insert(0);
            *c += 1;
            if *c == 1 {
                self.dem[e] += 1;
                self.cost[e] = self.edge_cost(e);
            }
        }
    }

    fn remove_route(&mut self, net: usize, route: &[Tile]) {
        for w in route.windows(2) {
            let e = edge_between(self.nx, w[0], w[1]);
            let k = key(net, e);
            let Some(c) = self.held.get_mut(&k) else {
                continue;
            };
            *c -= 1;
            if *c == 0 {
                self.held.remove(&k);
                self.dem[e] -= 1;
                self.cost[e] = self.edge_cost(e);
            }
        }
    }

    /// Marks the edges `net` holds, for the cost of a search: an edge of the net costs nothing.
    pub fn begin_net(&mut self, net: usize) {
        self.own_ep += 1;
        let ep = self.own_ep;
        for tp in &self.nets[net].tps {
            for w in tp.route.windows(2) {
                self.own[edge_between(self.nx, w[0], w[1])] = ep;
            }
        }
    }

    fn held_now(&self, e: usize) -> bool {
        self.own[e] == self.own_ep
    }

    fn overflowed(&self, e: usize) -> bool {
        f64::from(self.dem[e]) > self.cap[e]
    }

    fn overflowed_route(&self, route: &[Tile]) -> bool {
        route
            .windows(2)
            .any(|w| self.overflowed(edge_between(self.nx, w[0], w[1])))
    }

    fn xy(&self, t: Tile) -> (usize, usize) {
        (t as usize % self.nx, t as usize / self.nx)
    }

    fn steps(&self) -> Steps<'_> {
        Steps {
            own: &self.own,
            cost: &self.cost,
            dem: &self.dem,
            cap: &self.cap,
            own_ep: self.own_ep,
            refine: self.refine,
            len: self.len,
        }
    }

    fn step_cost(&self, e: usize) -> f64 {
        self.steps().of(e).0
    }

    /// The cost of a route for the net of the last [`Plane::begin_net`]: the cost of each edge
    /// it does not hold and a bend cost at every turn.
    #[must_use]
    pub fn path_cost(&self, route: &[Tile]) -> f64 {
        let mut c = 0.0;
        let mut last = 0;
        for w in route.windows(2) {
            let e = edge_between(self.nx, w[0], w[1]);
            c += self.step_cost(e);
            let d = if e.is_multiple_of(2) { 1 } else { 2 };
            if last != 0 && last != d {
                c += self.bend();
            }
            last = d;
        }
        c
    }

    /// The shortest path from `sources` to a sink tile inside `bx = (x0, y0, x1, y1)`, over
    /// (tile, arrival direction), and its cost; `None` when no path costs `bound` or less. With
    /// `mono` the search is the monotonic one (`search_mono`), else the one from both ends
    /// (`search_two`). The cost of an edge the net holds is 0 and a bend on it costs
    /// nothing; a bend on a new edge costs `floor(4 b)`.
    pub fn search(
        &mut self,
        sources: &[Tile],
        sinks: &[Tile],
        bx: (usize, usize, usize, usize),
        mono: Option<Tile>,
        bound: f64,
    ) -> Option<(Vec<Tile>, f64)> {
        match mono {
            Some(t) => self.search_mono(sources, sinks, bx, t, bound),
            None => self.search_two(sources, sinks, bx, bound),
        }
    }

    /// The pops of the queues in the last search, stale entries included.
    #[must_use]
    pub fn last_pops(&self) -> u64 {
        self.pops
    }

    /// Dijkstra from `sources` to the first sink tile settled, with only the steps that come
    /// closer to the tile `to`. The queue pops by distance, then state.
    fn search_mono(
        &mut self,
        sources: &[Tile],
        sinks: &[Tile],
        bx: (usize, usize, usize, usize),
        to: Tile,
        bound: f64,
    ) -> Option<(Vec<Tile>, f64)> {
        self.epoch += 1;
        let ep = self.epoch;
        for &t in sinks {
            self.sinks[t as usize] = ep;
        }
        let nx = self.nx;
        let bend = self.bend();
        // The source charges a bend whether or not the edge is held in the refinement stage.
        let bend_on_held = self.faults.bend_on_held || self.refine;
        let mut heap: QuaternaryHeap<Reverse<u128>> = QuaternaryHeap::new();
        for &s in sources {
            let st = s as usize * 6;
            if self.state[st].stamp != ep || self.state[st].dist > 0.0 {
                self.state[st] = State {
                    dist: 0.0,
                    stamp: ep,
                    par: u32::MAX,
                };
                heap.push(Reverse(queue_key(0.0, st)));
            }
        }
        let (mx, my) = self.xy(to);
        let steps = Steps {
            own: &self.own,
            cost: &self.cost,
            dem: &self.dem,
            cap: &self.cap,
            own_ep: self.own_ep,
            refine: self.refine,
            len: self.len,
        };
        let mut pops = 0_u64;
        while let Some(Reverse(key)) = heap.pop() {
            pops += 1;
            let st = (key & 0xffff_ffff) as usize;
            let g = f64::from_bits((key >> 32) as u64);
            let cur = self.state[st];
            if cur.stamp != ep || g > cur.dist {
                continue;
            }
            let t = st / 6;
            let dir = st % 6;
            if self.sinks[t] == ep {
                self.pops = pops;
                return Some((self.path_to(st), g));
            }
            let (x, y) = (t % nx, t / nx);
            for k in 0..4 {
                let Some((px, py, nt, e, nd)) = neighbour((self.nx, self.ny), t, x, y, k) else {
                    continue;
                };
                if px < bx.0 || px > bx.2 || py < bx.1 || py > bx.3 {
                    continue;
                }
                let closer = px.abs_diff(mx) < x.abs_diff(mx) || py.abs_diff(my) < y.abs_diff(my);
                if !closer {
                    continue;
                }
                let (mut step, held) = steps.of(e);
                if dir != 0 && dir != nd && (bend_on_held || !held) {
                    step += bend;
                }
                let ng = g + step;
                if ng > bound {
                    continue;
                }
                let ns = nt * 6 + nd;
                let nsr = &mut self.state[ns];
                if nsr.stamp != ep || ng < nsr.dist {
                    *nsr = State {
                        dist: ng,
                        stamp: ep,
                        par: st as u32,
                    };
                    heap.push(Reverse(queue_key(ng, ns)));
                }
            }
        }
        self.pops = pops;
        None
    }

    /// Dijkstra from `sources` to the first sink tile settled, from both ends (bidirectional
    /// search: Nicholson 1966 and Pohl 1971, `nicholson66` and `pohl71` on the design page, with
    /// the exact path of one end kept). The forward search is that of a search from the sources
    /// alone: it pops by (distance, state), keeps the first parent that reaches a state with the
    /// least distance, and ends where that search ends, so the path is the same, ties included.
    /// The backward search runs from the sinks over the reversed steps, with the same costs and
    /// bends (its state is the tile and the direction of the next edge, 0 when no bend is charged
    /// for the edge before it), and gives the forward search a lower bound on the rest of a path:
    /// the distance of a state the backward search has settled (plus the bend where the two
    /// meet), else the top of its queue.
    ///
    /// A forward state is dropped when its distance and that bound pass the limit. Every state
    /// that lies on a path of the least cost, or on a path that ties with it in the last bits of
    /// the floats, has a distance and a bound that sum to at most the least cost, and so passes;
    /// a state it takes its parent from, or whose distance it reads, lies on such a path, so the
    /// states that stay hold the distances and parents the search from the sources alone gives,
    /// whatever else is dropped. The limit is `bound` and, once the two ends have met, the cost
    /// of the best meeting, each with `LIMIT_SLACK` for the float sums that run in the other
    /// direction. The backward search drops a state the same way with the forward bound. The end
    /// with the shorter queue goes on, while the tops of both queues add up to no more than the
    /// limit.
    ///
    /// A step goes into a tile of the box only, so the backward search leaves a tile of the box
    /// only (a sink outside the box has no step to it), and a source outside the box is a start.
    fn search_two(
        &mut self,
        sources: &[Tile],
        sinks: &[Tile],
        bx: (usize, usize, usize, usize),
        bound: f64,
    ) -> Option<(Vec<Tile>, f64)> {
        self.epoch += 1;
        let ep = self.epoch;
        for &t in sinks {
            self.sinks[t as usize] = ep;
        }
        let mut ends = Ends {
            steps: Steps {
                own: &self.own,
                cost: &self.cost,
                dem: &self.dem,
                cap: &self.cap,
                own_ep: self.own_ep,
                refine: self.refine,
                len: self.len,
            },
            fwd: QuaternaryHeap::new(),
            bwd: QuaternaryHeap::new(),
            dims: (self.nx, self.ny),
            bx,
            ep,
            bend: self.bend(),
            // The source charges a bend whether or not the edge is held in the refinement stage.
            bend_on_held: self.faults.bend_on_held || self.refine,
            bound,
            limit: bound * LIMIT_SLACK,
            meet: f64::INFINITY,
        };
        for &s in sources {
            let st = s as usize * 6;
            if self.state[st].stamp != ep || self.state[st].dist > 0.0 {
                self.state[st] = State {
                    dist: 0.0,
                    stamp: ep,
                    par: u32::MAX,
                };
                ends.fwd.push(Reverse(queue_key(0.0, st)));
            }
        }
        for &t in sinks {
            let st = t as usize * 6 + 3;
            self.state[st] = State {
                dist: 0.0,
                stamp: ep,
                par: u32::MAX,
            };
            ends.bwd.push(Reverse(queue_key(0.0, st)));
        }
        let mut pops = 0_u64;
        loop {
            let top_f = top_of(&ends.fwd);
            let top_b = top_of(&ends.bwd);
            if top_f.is_infinite() {
                self.pops = pops;
                return None;
            }
            let back =
                top_b.is_finite() && top_f + top_b <= ends.limit && ends.fwd.len() > ends.bwd.len();
            let Some(Reverse(key)) = (if back { ends.bwd.pop() } else { ends.fwd.pop() }) else {
                continue;
            };
            pops += 1;
            let st = (key & 0xffff_ffff) as usize;
            let g = f64::from_bits((key >> 32) as u64);
            let cur = self.state[st];
            if cur.stamp != ep || g > cur.dist {
                continue;
            }
            let t = st / 6;
            if back {
                ends.expand_backward(&mut self.state, st, g, top_f);
            } else {
                if self.sinks[t] == ep {
                    self.pops = pops;
                    return Some((self.path_to(st), g));
                }
                ends.expand_forward(&mut self.state, st, g, top_b);
            }
        }
    }

    /// The tiles from a source to state `st` of the last search, following the parents.
    fn path_to(&self, st: usize) -> Vec<Tile> {
        let mut path = vec![(st / 6) as Tile];
        let mut at = st;
        while self.state[at].par != u32::MAX {
            at = self.state[at].par as usize;
            path.push((at / 6) as Tile);
        }
        path.dedup();
        path.reverse();
        path
    }

    /// The two L shapes between tiles `a` and `b`.
    fn l_paths(&self, a: Tile, b: Tile) -> [Vec<Tile>; 2] {
        let nx = self.nx;
        let (ax, ay) = self.xy(a);
        let (bx, by) = self.xy(b);
        let walk = |corner: (usize, usize)| {
            let mut out = vec![a];
            let (mut x, mut y) = (ax, ay);
            for to in [corner, (bx, by)] {
                while (x, y) != to {
                    if x == to.0 {
                        y = if y < to.1 { y + 1 } else { y - 1 };
                    } else {
                        x = if x < to.0 { x + 1 } else { x - 1 };
                    }
                    out.push((y * nx + x) as Tile);
                }
            }
            out
        };
        [walk((bx, ay)), walk((ax, by))]
    }

    fn half_perimeter(&self, ni: usize, ti: usize) -> i64 {
        let net = &self.nets[ni];
        let tp = &net.tps[ti];
        let (ax, ay) = self.xy(net.nodes[tp.a]);
        let (bx, by) = self.xy(net.nodes[tp.b]);
        (ax as i64 - bx as i64).abs() + (ay as i64 - by as i64).abs()
    }

    /// The segments as `(box, net, segment)`, the smaller box first: the key ends in the segment,
    /// so the order is total and the sort is parallel.
    fn initial_order(&self) -> Vec<(i64, u32, u32)> {
        let mut order =
            self.segments(|ni, ti, _| Some((self.half_perimeter(ni, ti), ni as u32, ti as u32)));
        par::sort_total(&mut order, Path::Sort);
        order
    }

    /// The initial stage: every segment on the cheaper of its two L shapes, the smaller boxes
    /// first.
    pub fn initial(&mut self) {
        let order = self.initial_order();
        let mut last = usize::MAX;
        for (_, ni, ti) in order {
            let (ni, ti) = (ni as usize, ti as usize);
            if ni != last {
                self.begin_net(ni);
                last = ni;
            }
            let (a, b) = (
                self.nets[ni].nodes[self.nets[ni].tps[ti].a],
                self.nets[ni].nodes[self.nets[ni].tps[ti].b],
            );
            let best = if a == b {
                vec![a]
            } else {
                let c = self.l_paths(a, b);
                if self.path_cost(&c[1]) < self.path_cost(&c[0]) {
                    c[1].clone()
                } else {
                    c[0].clone()
                }
            };
            self.add_route(ni, &best);
            for w in best.windows(2) {
                self.own[edge_between(self.nx, w[0], w[1])] = self.own_ep;
            }
            self.nets[ni].tps[ti].route = best;
        }
    }

    /// The nodes of `net` on the side of node `a` and of node `b` of segment `ti` once it is
    /// cut out; `None` when the other segments with a route join them (the segment is
    /// redundant).
    fn sides(net: &Net, ti: usize) -> Option<Vec<u8>> {
        let k = net.nodes.len();
        let mut adj: Vec<Vec<usize>> = vec![Vec::new(); k];
        for (tj, tp) in net.tps.iter().enumerate() {
            // A segment with no route (one given up as redundant) joins nothing.
            if tj != ti && !tp.route.is_empty() {
                adj[tp.a].push(tp.b);
                adj[tp.b].push(tp.a);
            }
        }
        let mut comp = vec![0_u8; k];
        for (start, tag) in [(net.tps[ti].a, 1_u8), (net.tps[ti].b, 2_u8)] {
            if comp[start] != 0 {
                return None;
            }
            comp[start] = tag;
            let mut stack = vec![start];
            while let Some(u) = stack.pop() {
                for &v in &adj[u] {
                    if comp[v] == 0 {
                        comp[v] = tag;
                        stack.push(v);
                    }
                }
            }
        }
        Some(comp)
    }

    /// Takes segment `ti` of net `ni` out and routes it again if its path crosses an overflowed
    /// edge now. Returns whether it was rerouted.
    ///
    /// The main stage accepts a path that costs no more than the bound (the cheaper of the old
    /// path and the monotonic one, with a margin) and puts the old path back when there is none.
    /// The refinement stage accepts a path only when it costs less than the bound, which the
    /// monotonic path lowers when it is cheaper than the old one, and puts back the monotonic
    /// path then, else the old one.
    fn reroute(&mut self, ni: usize, ti: usize, dexp: usize) -> bool {
        if !self.overflowed_route(&self.nets[ni].tps[ti].route) {
            return false;
        }
        let refine = self.refine;
        let old = std::mem::take(&mut self.nets[ni].tps[ti].route);
        self.remove_route(ni, &old);
        self.begin_net(ni);
        if let Some(t) = self.trace.as_mut() {
            t.push((ni as u32, ti as u32));
        }
        let (ia, ib) = (self.nets[ni].tps[ti].a, self.nets[ni].tps[ti].b);
        let (a, b) = (self.nets[ni].nodes[ia], self.nets[ni].nodes[ib]);
        let (ax, ay) = self.xy(a);
        let (bx, by) = self.xy(b);
        // The monotonic search of the refinement stage breaks ties by the new edges.
        self.len = if refine { REFINE_LENGTH } else { 0.0 };
        let old_cost = self.path_cost(&old);
        let mut kept = old;
        // Monotonic routing first.
        let mbox = (ax.min(bx), ay.min(by), ax.max(bx), ay.max(by));
        let mut bound = old_cost;
        if !(refine && self.faults.refine_no_mono) {
            let limit = if refine { old_cost } else { f64::INFINITY };
            if let Some((path, c)) = self.search(&[a], &[b], mbox, Some(b), limit)
                && !(refine && c >= old_cost)
            {
                let clean = !path.windows(2).any(|w| {
                    let e = edge_between(self.nx, w[0], w[1]);
                    !self.held_now(e) && f64::from(self.dem[e]) + 1.0 > self.cap[e]
                });
                if clean {
                    self.add_route(ni, &path);
                    self.nets[ni].tps[ti].route = path;
                    return true;
                }
                bound = bound.min(c);
                if refine {
                    kept = path;
                }
            }
        }
        if refine {
            // The maze takes a path only when it has fewer full edges than the one kept, or as
            // many and fewer bends.
            self.len = 0.0;
            bound = self.path_cost(&kept);
        }
        // Adaptive multi-source multi-sink maze routing: the two sides of the net as sources
        // and sinks.
        let Some(comp) = Plane::sides(&self.nets[ni], ti) else {
            // The other segments join the two nodes: this one is redundant and goes.
            return true;
        };
        let net = &self.nets[ni];
        let tiles_of = |tag: u8| -> Vec<Tile> {
            (0..net.nodes.len())
                .filter(|&v| comp[v] == tag)
                .map(|v| net.nodes[v])
                .collect()
        };
        let (srcs, snks) = (tiles_of(1), tiles_of(2));
        let bx_ = (
            ax.min(bx).saturating_sub(dexp),
            ay.min(by).saturating_sub(dexp),
            (ax.max(bx) + dexp).min(self.nx - 1),
            (ay.max(by) + dexp).min(self.ny - 1),
        );
        let limit = if refine { bound } else { bound * 1.000_001 };
        let found = self
            .search(&srcs, &snks, bx_, None, limit)
            .filter(|&(_, c)| !refine || c < bound);
        let Some((path, _)) = found else {
            self.add_route(ni, &kept);
            self.nets[ni].tps[ti].route = kept;
            return true;
        };
        self.join(ni, ti, &comp, path);
        true
    }

    /// Puts `path` in as the route of segment `ti`, between the nodes of the two sides it
    /// starts and ends at.
    fn join(&mut self, ni: usize, ti: usize, comp: &[u8], path: Vec<Tile>) {
        let (sa, sb) = (path[0], path[path.len() - 1]);
        let net = &self.nets[ni];
        let find = |tag: u8, t: Tile, dflt: usize| {
            (0..net.nodes.len())
                .find(|&v| comp[v] == tag && net.nodes[v] == t)
                .unwrap_or(dflt)
        };
        let (na, nb) = (find(1, sa, net.tps[ti].a), find(2, sb, net.tps[ti].b));
        self.add_route(ni, &path);
        let tp = &mut self.nets[ni].tps[ti];
        tp.a = na;
        tp.b = nb;
        tp.route = path;
    }

    fn congestion(&self, e: usize) -> Option<f64> {
        (self.cap[e] > 0.0).then(|| f64::from(self.dem[e]) / self.cap[e])
    }

    /// One iteration `it` of the main stage with the box margin `dexp`: refreshes the costs and
    /// the history, then checks the segments in the order of the congested regions (the least
    /// congested subinterval first, the larger box first inside it), then the rest; a segment
    /// is rerouted when its path crosses an overflowed edge at its turn. The caller rebuilds the
    /// two-pin sets of the nets in the result ([`Plane::rebuild`]).
    pub fn iterate(&mut self, it: u32, dexp: usize) -> Round {
        self.begin_iteration(it);
        let frozen = self.faults.frozen_list;
        let list: Vec<(u32, u32)> = self.segments(|ni, ti, tp| {
            (!frozen || self.overflowed_route(&tp.route)).then_some((ni as u32, ti as u32))
        });
        let mut done = vec![false; list.len()];
        let mut rerouted = 0_u64;
        let mut dirty = vec![false; self.nets.len()];
        let mx = self.largest_congestion();
        let step = (mx - 1.0) / f64::from(INTERVALS);
        for j in (1..=INTERVALS).rev() {
            let hi = mx - f64::from(j - 1) * step;
            let lo = mx - f64::from(j) * step;
            // The regions of a group are found on the plane the groups before it left, and the
            // segments of the group are listed and ordered only then: that dependency stays.
            // Inside the group the list and its order are computed in parallel.
            let inreg = self.regions(lo, hi, j == 1);
            let Some(inreg) = inreg else { continue };
            let marked = par::keep(list.len(), Path::Marked, |k| {
                if done[k] {
                    return false;
                }
                let net = &self.nets[list[k].0 as usize];
                let tp = &net.tps[list[k].1 as usize];
                inreg[net.nodes[tp.a] as usize] || inreg[net.nodes[tp.b] as usize]
            });
            for k in self.by_box(&list, &marked) {
                let k = k as usize;
                done[k] = true;
                let (ni, ti) = (list[k].0 as usize, list[k].1 as usize);
                if self.reroute(ni, ti, dexp) {
                    rerouted += 1;
                    dirty[ni] = true;
                }
            }
        }
        let rest = par::keep(list.len(), Path::Marked, |k| !done[k]);
        for k in self.by_box(&list, &rest) {
            let (ni, ti) = (list[k as usize].0 as usize, list[k as usize].1 as usize);
            if self.reroute(ni, ti, dexp) {
                rerouted += 1;
                dirty[ni] = true;
            }
        }
        Round {
            rerouted,
            dirty: ascending(&dirty),
        }
    }

    /// The items `f(net, segment, tp)` gives for the segments of every net, in net and segment
    /// order. Many small tasks of nets, so work stealing evens out nets of any size.
    fn segments<T: Send>(&self, f: impl Fn(usize, usize, &Tp) -> Option<T> + Sync) -> Vec<T> {
        par::gather(self.nets.len(), Path::Segments, |range, out| {
            for ni in range {
                for (ti, tp) in self.nets[ni].tps.iter().enumerate() {
                    out.extend(f(ni, ti, tp));
                }
            }
        })
    }

    /// The largest congestion of an edge, at least 1. A maximum does not depend on the order it
    /// is taken in.
    fn largest_congestion(&self) -> f64 {
        let n = self.dem.len();
        let chunk = |c: usize| {
            let (lo, hi) = (c * sc_kernel::GRAIN, ((c + 1) * sc_kernel::GRAIN).min(n));
            (lo..hi)
                .filter_map(|e| self.congestion(e))
                .fold(1.0_f64, f64::max)
        };
        if par::big(n, Path::Congestion) {
            map_range(n.div_ceil(sc_kernel::GRAIN), chunk)
                .into_iter()
                .fold(1.0_f64, f64::max)
        } else {
            (0..n.div_ceil(sc_kernel::GRAIN))
                .map(chunk)
                .fold(1.0_f64, f64::max)
        }
    }

    /// The segments `ids` of `list`, the larger box first and among equal boxes the lower index:
    /// a total order (the index is the last key), so it is the order of a stable sort and the
    /// same at any thread count.
    fn by_box(&self, list: &[(u32, u32)], ids: &[u32]) -> Vec<u32> {
        let mut keyed: Vec<(Reverse<i64>, u32)> = if par::big(ids.len(), Path::Sort) {
            map_range(ids.len(), |i| self.keyed(list, ids[i]))
        } else {
            ids.iter().map(|&k| self.keyed(list, k)).collect()
        };
        par::sort_total(&mut keyed, Path::Sort);
        keyed.into_iter().map(|(_, k)| k).collect()
    }

    fn keyed(&self, list: &[(u32, u32)], k: u32) -> (Reverse<i64>, u32) {
        let (ni, ti) = list[k as usize];
        (Reverse(self.half_perimeter(ni as usize, ti as usize)), k)
    }

    /// The tiles of the congested regions of the subinterval `[lo, hi)` (the last one holds its
    /// upper end): a rectangle grows around each overflowed edge of the subinterval until the
    /// mean congestion in it is below `lo`. `None` when no edge is in the subinterval.
    fn regions(&self, lo: f64, hi: f64, last: bool) -> Option<Vec<bool>> {
        let (nx, ny) = (self.nx, self.ny);
        // The edges of the subinterval, ascending: the scan is parallel, the growth below is in
        // this order (a rectangle that covers the tile of a later edge skips it).
        let cands = par::keep(self.dem.len(), Path::Candidates, |e| {
            if !self.overflowed(e) || self.cap[e] <= 0.0 {
                return false;
            }
            let c = f64::from(self.dem[e]) / self.cap[e];
            c >= lo && (c < hi || last)
        });
        if cands.is_empty() {
            return None;
        }
        let [ph, pv] = Prefix::pair(
            nx,
            ny,
            |x, y| {
                if x == 0 {
                    None
                } else {
                    self.congestion((y * nx + x) * 2)
                }
            },
            |x, y| {
                if y == 0 {
                    None
                } else {
                    self.congestion((y * nx + x) * 2 + 1)
                }
            },
        );
        let mut inreg = vec![false; nx * ny];
        let mut any = false;
        for &e in &cands {
            let e = e as usize;
            let t = e / 2;
            if inreg[t] {
                continue;
            }
            let (cx, cy) = (t % nx, t / nx);
            let (mut x0, mut y0, mut x1, mut y1) = (cx, cy, cx, cy);
            loop {
                let (sh, nh) = ph.rect(x0 + 1, y0, x1, y1);
                let (sv, nv) = pv.rect(x0, y0 + 1, x1, y1);
                let avg = if nh + nv > 0.0 {
                    (sh + sv) / (nh + nv)
                } else {
                    0.0
                };
                if avg < lo || (x0 == 0 && y0 == 0 && x1 == nx - 1 && y1 == ny - 1) {
                    break;
                }
                x0 = x0.saturating_sub(1);
                y0 = y0.saturating_sub(1);
                x1 = (x1 + 1).min(nx - 1);
                y1 = (y1 + 1).min(ny - 1);
            }
            for yy in y0..=y1 {
                for xx in x0..=x1 {
                    inreg[yy * nx + xx] = true;
                }
            }
            any = true;
        }
        any.then_some(inreg)
    }

    /// Rebuilds the two-pin set of each net of `nets` (ascending) from the edges it occupies,
    /// so every edge belongs to one segment.
    ///
    /// The work of a net depends on that net alone (its routes, its own held counts), so the
    /// sets and what the net changes in the plane are computed per net in parallel, the largest
    /// routes first, in batches of at most `BATCH_TILES` route tiles. That bounds the memory:
    /// the sets, the changes and the edge lists of one batch, each of the size of its routes,
    /// whatever the thread count. What stays serial is the apply of the changes: per net the
    /// edges it gains or loses and the counts that differ (one hash operation and one demand step
    /// each, a part of the size of the edit; the edges a net keeps cost none) and the moves of the
    /// sets; the cost of every touched edge is computed in parallel and stored. The plane after it
    /// is the plane of taking every old route out and putting every new route in, net by net: the
    /// demand of an edge is its demand with the net's old hold taken and its new hold given, the
    /// held counts are the new ones, the cost of a touched edge is that of its final demand
    /// (`rebuild_plain` is the reference of the tests).
    ///
    /// # Errors
    /// None today; the parallel map is fallible.
    pub fn rebuild(&mut self, nets: &[u32]) -> Result<(), Diagnostic> {
        if self.faults.no_rebuild {
            return Ok(());
        }
        let nx = self.nx;
        let mut at = 0;
        while at < nets.len() {
            // The next batch: nets while the routes held stay within the bound, at least one.
            let (mut end, mut tiles) = (at, 0_usize);
            while end < nets.len() && (end == at || tiles < BATCH_TILES) {
                tiles += self.net_tiles(nets[end] as usize);
                end += 1;
            }
            let batch = &nets[at..end];
            at = end;
            let all = &self.nets;
            let work = |_: usize, &ni: &u32| {
                let net = &all[ni as usize];
                Ok(rebuilt(net).map(|b| {
                    let d = Delta::of(nx, net, &b);
                    (b, d)
                }))
            };
            let built = if par::big(tiles, Path::Rebuild) {
                try_map_costed(batch, |&ni| self.net_tiles(ni as usize) as u64, work)?
            } else {
                batch
                    .iter()
                    .enumerate()
                    .map(|(i, ni)| work(i, ni))
                    .collect::<Result<Vec<_>, Diagnostic>>()?
            };
            let mut touched: Vec<u32> = Vec::new();
            for (&ni, built) in batch.iter().zip(built) {
                let Some((b, d)) = built else { continue };
                let ni = ni as usize;
                for &e in &d.lose {
                    self.held.remove(&key(ni, e as usize));
                    self.dem[e as usize] -= 1;
                }
                for &(e, c) in &d.gain {
                    self.held.insert(key(ni, e as usize), c);
                    self.dem[e as usize] += 1;
                }
                for &(e, c) in &d.recount {
                    self.held.insert(key(ni, e as usize), c);
                }
                touched.extend_from_slice(&d.touched);
                let net = &mut self.nets[ni];
                net.nodes = b.nodes;
                net.tps = b
                    .chains
                    .into_iter()
                    .map(|(a, bb, route)| Tp { a, b: bb, route })
                    .collect();
            }
            // The cost of an edge is a function of its final demand; an edge touched twice gets
            // the same value twice.
            let vals = par::map(touched.len(), Path::Rebuild, |i| {
                self.edge_cost(touched[i] as usize)
            });
            for (&e, v) in touched.iter().zip(vals) {
                self.cost[e as usize] = v;
            }
        }
        Ok(())
    }

    /// The tiles of the routes of net `ni`: the cost of its rebuild.
    fn net_tiles(&self, ni: usize) -> usize {
        self.nets[ni].tps.iter().map(|t| t.route.len()).sum()
    }

    /// [`Plane::rebuild`] as plain loops, net by net: the reference of the tests.
    #[cfg(test)]
    fn rebuild_plain(&mut self, nets: &[u32]) {
        for &ni in nets {
            let Some(b) = rebuilt(&self.nets[ni as usize]) else {
                continue;
            };
            let ni = ni as usize;
            let old: Vec<Vec<Tile>> = self.nets[ni]
                .tps
                .iter_mut()
                .map(|t| std::mem::take(&mut t.route))
                .collect();
            for r in &old {
                self.remove_route(ni, r);
            }
            let net = &mut self.nets[ni];
            net.nodes = b.nodes;
            net.tps = Vec::with_capacity(b.chains.len());
            let routes: Vec<Vec<Tile>> = b.chains.iter().map(|c| c.2.clone()).collect();
            for (a, bb, path) in b.chains {
                net.tps.push(Tp {
                    a,
                    b: bb,
                    route: path,
                });
            }
            for r in &routes {
                self.add_route(ni, r);
            }
        }
    }

    /// The overflow now.
    #[must_use]
    pub fn overflow(&self) -> Overflow {
        let mut o = Overflow::default();
        for e in 0..self.dem.len() {
            let d = f64::from(self.dem[e]);
            o.wire += u64::try_from(self.dem[e]).unwrap_or(0);
            if d > self.cap[e] {
                o.edges += 1;
                o.tracks += d - self.cap[e];
                o.max = o.max.max(d - self.cap[e]);
            }
        }
        o
    }

    /// The segments that cross overflow as `(overflow, box, net, segment)` (the first two reversed), the most overflow
    /// first, then the larger box, then the net and segment (the order is total, so the sort is
    /// parallel). Each segment's overflow is read on the demand as the iteration starts (nothing
    /// is rerouted yet), so the list is built in parallel.
    fn refine_list(&self) -> Vec<(Reverse<i64>, Reverse<i64>, usize, usize)> {
        let nx = self.nx;
        let mut list = self.segments(|ni, ti, tp| {
            let (mut count, mut over) = (0_i64, 0.0_f64);
            for w in tp.route.windows(2) {
                let e = edge_between(nx, w[0], w[1]);
                if self.overflowed(e) {
                    count += 1;
                    over += f64::from(self.dem[e]) - self.cap[e];
                }
            }
            (count > 0).then(|| {
                // The overflow in 1/1024 of a track, so the order is on integers.
                let (hi, lo) = if self.faults.refine_count_order {
                    (count, 0)
                } else {
                    ((over * 1024.0).round() as i64, self.half_perimeter(ni, ti))
                };
                (Reverse(hi), Reverse(lo), ni, ti)
            })
        });
        par::sort_total(&mut list, Path::Sort);
        list
    }

    /// One iteration of the refinement stage (paper p. 1934) with the box margin `dexp`: the
    /// segments that cross an overflowed edge, the one that crosses the most overflow first and
    /// among equals the larger box, are checked in that order, each at its turn, and rerouted
    /// when its path still crosses an overflowed edge. The cost of an edge is 1 when one more
    /// wire would overflow it and 0 otherwise; monotonic routing comes first, the maze second,
    /// and a path is taken only when it is cheaper than the one it replaces. No regions. When
    /// overflow is left, the two-pin sets of the nets with a rerouted segment are rebuilt from
    /// the edges they occupy. Returns what was rerouted.
    ///
    /// # Errors
    /// None today; the rebuild is fallible.
    pub fn refine(&mut self, dexp: usize) -> Result<Round, Diagnostic> {
        self.refine = true;
        let list = self.refine_list();
        let mut round = Round::default();
        let mut dirty = vec![false; self.nets.len()];
        for (_, _, ni, ti) in list {
            if self.reroute(ni, ti, dexp) {
                round.rerouted += 1;
                dirty[ni] = true;
            }
        }
        self.refine = false;
        self.len = 0.0;
        round.dirty = ascending(&dirty);
        if !self.faults.refine_no_rebuild && self.overflow().edges > 0 {
            self.rebuild(&round.dirty)?;
        }
        Ok(round)
    }

    /// The tiles of every edge of every net, per net, each edge once: what the layer
    /// assignment takes over.
    #[must_use]
    pub fn net_edges(&self, ni: usize) -> Vec<usize> {
        let mut es: Vec<usize> = Vec::new();
        for tp in &self.nets[ni].tps {
            for w in tp.route.windows(2) {
                es.push(edge_between(self.nx, w[0], w[1]));
            }
        }
        es.sort_unstable();
        es.dedup();
        es
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_kernel::run_at;
    use std::sync::atomic::Ordering;

    fn rng(s: &mut u64) -> u64 {
        *s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = *s;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A plane of 520 by 520 tiles with 20000 nets of 2 to 4 pins within 8 tiles of each other,
    /// all in the corner of 100 by 100 tiles, on a capacity of 1 to 3 tracks: every parallel path
    /// of the plane has more items than its threshold, the corner is congested, and the box of a
    /// segment is small so the searches are short.
    fn big_plane(seed: u64) -> Plane {
        let (nx, ny) = (520_usize, 520_usize);
        let mut s = seed;
        let cap = |s: &mut u64| {
            (0..nx * ny)
                .map(|_| 1.0 + (rng(s) % 3) as f64)
                .collect::<Vec<_>>()
        };
        let (hcap, vcap) = (cap(&mut s), cap(&mut s));
        let nets = (0..20_000)
            .map(|_| {
                let (x, y) = ((rng(&mut s) % 92) as usize, (rng(&mut s) % 92) as usize);
                let k = 2 + (rng(&mut s) % 3) as usize;
                let mut nodes: Vec<Tile> = Vec::new();
                while nodes.len() < k {
                    let (px, py) = (
                        x + (rng(&mut s) % 8) as usize,
                        y + (rng(&mut s) % 8) as usize,
                    );
                    let t = (py * nx + px) as Tile;
                    if !nodes.contains(&t) {
                        nodes.push(t);
                    }
                }
                let tps = (1..k)
                    .map(|i| Tp {
                        a: i - 1,
                        b: i,
                        route: Vec::new(),
                    })
                    .collect();
                Net {
                    npins: k,
                    nodes,
                    tps,
                }
            })
            .collect();
        Plane::new(nx, ny, &hcap, &vcap, nets, Faults::default())
    }

    /// Everything a run leaves: the segments, the demand, the cost and the history of every
    /// edge as bits, the held counts, and what each round did.
    type Left = (
        Vec<Net>,
        Vec<i32>,
        Vec<u64>,
        Vec<u32>,
        Vec<(u64, u64)>,
        Vec<(u32, u64)>,
    );

    fn left(p: &Plane, rounds: Vec<(u64, u64)>) -> Left {
        let mut held: Vec<(u64, u8)> = p.held.iter().map(|(&k, &c)| (k, c)).collect();
        held.sort_unstable();
        (
            p.nets.clone(),
            p.dem.clone(),
            p.cost.iter().map(|c| c.to_bits()).collect(),
            p.hist.clone(),
            rounds,
            held.into_iter()
                .map(|(k, c)| (c.into(), k))
                .map(|(c, k): (u32, u64)| (c, k))
                .collect(),
        )
    }

    /// Three iterations of the main stage with a rebuild after each, then two of the
    /// refinement stage.
    fn run(seed: u64, plain_rebuild: bool) -> Left {
        let mut p = big_plane(seed);
        p.initial();
        let mut rounds = Vec::new();
        for it in 1..=3_u32 {
            let r = p.iterate(it, it as usize + 1);
            rounds.push((r.rerouted, r.dirty.len() as u64));
            // The history of the overflowed edges grows, as it does at the start of the next
            // iteration, and leaves their cost behind: the rebuild must refresh every edge it
            // touches, those its nets keep too.
            p.grow_history();
            if plain_rebuild {
                p.rebuild_plain(&r.dirty);
            } else {
                p.rebuild(&r.dirty).unwrap();
            }
        }
        for d in 2..4 {
            let r = p.refine(d).unwrap();
            rounds.push((r.rerouted, r.dirty.len() as u64));
        }
        left(&p, rounds)
    }

    #[test]
    fn the_plane_is_the_same_at_every_thread_count_and_every_parallel_path_is_taken() {
        let seen = |p: Path| par::TAKEN[p as usize].load(Ordering::Relaxed);
        let paths = [
            Path::Cost,
            Path::History,
            Path::Congestion,
            Path::Segments,
            Path::Candidates,
            Path::Marked,
            Path::Sort,
            Path::Tables,
            Path::Rebuild,
        ];
        // One thread runs the plain loops; the other counts run the parallel paths and give what
        // the plain loops give.
        let want = run_at(1, || run(11, false)).unwrap();
        let before: Vec<u64> = paths.iter().map(|&p| seen(p)).collect();
        assert!(run_at(2, || run(11, false)).unwrap() == want, "2 threads");
        for (i, &p) in paths.iter().enumerate() {
            assert!(seen(p) > before[i], "path {i} was not taken");
        }
        for t in [8, 28] {
            assert!(run_at(t, || run(11, false)).unwrap() == want, "{t} threads");
        }
        // The case reroutes, and the rebuild changes the sets.
        assert!(
            want.4.iter().all(|&(rerouted, _)| rerouted > 0),
            "{:?}",
            want.4
        );
    }

    /// The three sorted lists of the plane against the plain loops and sorts they replaced.
    /// The box of a segment is a small count, so almost every pair of segments ties on it.
    #[test]
    fn the_orders_are_those_of_the_plain_sorts() {
        let check = || {
            let mut p = big_plane(13);
            let plain: Vec<(i64, u32, u32)> = {
                let mut v = Vec::new();
                for ni in 0..p.nets.len() {
                    for ti in 0..p.nets[ni].tps.len() {
                        v.push((p.half_perimeter(ni, ti), ni as u32, ti as u32));
                    }
                }
                v.sort_unstable();
                v
            };
            assert!(p.initial_order() == plain, "initial");
            p.initial();
            p.trace_reroutes();
            let r = p.iterate(1, 2);
            assert!(r.rerouted > 0);
            // The nets with a segment rerouted, ascending, once each.
            let mut nets: Vec<u32> = p.take_trace().into_iter().map(|(n, _)| n).collect();
            nets.sort_unstable();
            nets.dedup();
            assert!(r.dirty == nets, "dirty");
            // The segments of the plane as the iteration left it, by the box.
            let list: Vec<(u32, u32)> = plain.iter().map(|&(_, n, t)| (n, t)).collect();
            let ids: Vec<u32> = (0..list.len() as u32).step_by(2).collect();
            let mut want = ids.clone();
            want.sort_by_cached_key(|&k| {
                (
                    Reverse(
                        p.half_perimeter(list[k as usize].0 as usize, list[k as usize].1 as usize),
                    ),
                    k,
                )
            });
            assert!(p.by_box(&list, &ids) == want, "by box");
            // The refinement list: the original loop and its stable sort.
            let nx = p.nx;
            let mut want = Vec::new();
            for (ni, net) in p.nets.iter().enumerate() {
                for (ti, tp) in net.tps.iter().enumerate() {
                    let (mut count, mut over) = (0_i64, 0.0_f64);
                    for w in tp.route.windows(2) {
                        let e = edge_between(nx, w[0], w[1]);
                        if p.overflowed(e) {
                            count += 1;
                            over += f64::from(p.dem[e]) - p.cap[e];
                        }
                    }
                    if count > 0 {
                        want.push((
                            (over * 1024.0).round() as i64,
                            p.half_perimeter(ni, ti),
                            ni,
                            ti,
                        ));
                    }
                }
            }
            want.sort_by_key(|&(hi, lo, ni, ti)| (Reverse(hi), Reverse(lo), ni, ti));
            let got: Vec<_> = p
                .refine_list()
                .into_iter()
                .map(|(hi, lo, ni, ti)| (hi.0, lo.0, ni, ti))
                .collect();
            assert!(!got.is_empty() && got == want, "refine");
        };
        for t in [1, 2, 8, 28] {
            run_at(t, check).unwrap();
        }
    }

    /// An edge the rebuild keeps still gets its cost computed again: the history grew after the
    /// cost was set, and the plain rebuild takes the route out and puts it in, which refreshes it.
    #[test]
    fn an_edge_the_rebuild_keeps_gets_its_cost_again() {
        let net = || Net {
            npins: 2,
            nodes: vec![0, 3, 1],
            tps: vec![
                Tp {
                    a: 0,
                    b: 2,
                    route: vec![0, 1],
                },
                Tp {
                    a: 2,
                    b: 1,
                    route: vec![1, 2, 3],
                },
            ],
        };
        let build = || {
            let mut p = Plane::new(4, 1, &[0.5; 4], &[0.5; 4], vec![net()], Faults::default());
            p.grow_history();
            p
        };
        let (mut a, mut b) = (build(), build());
        assert!(a.hist.contains(&2));
        a.rebuild(&[0]).unwrap();
        b.rebuild_plain(&[0]);
        assert_eq!(left(&a, Vec::new()), left(&b, Vec::new()));
        // The kept edges now cost what their grown history says.
        let fresh: Vec<u64> = (0..a.cost.len())
            .map(|e| a.edge_cost(e).to_bits())
            .collect();
        assert_eq!(
            a.cost.iter().map(|c| c.to_bits()).collect::<Vec<_>>(),
            fresh
        );
    }

    #[test]
    fn the_rebuild_is_the_plain_rebuild() {
        let want = run_at(1, || run(12, true)).unwrap();
        for t in [1, 8] {
            assert!(run_at(t, || run(12, false)).unwrap() == want, "{t} threads");
        }
    }

    /// The 6 states of tile 0 with the three of the end at `base` reached at `dists`.
    fn tile(base: usize, dists: [f64; 3], ep: u32) -> Vec<State> {
        let mut s = vec![State::default(); 6];
        for (c, &dist) in dists.iter().enumerate() {
            s[base + c] = State {
                dist,
                stamp: ep,
                par: u32::MAX,
            };
        }
        s
    }

    #[test]
    fn the_bound_of_the_rest_counts_a_state_only_once_the_other_end_has_settled_it() {
        let (ep, bend, top) = (7, 3.0, 2.0);
        // All three states at the tile are reached but none is settled (every label is above the
        // top of the queue): the rest is at least the top, whatever the labels are. A label
        // taken for a distance would give 5 here.
        let s = tile(3, [5.0, 6.0, 7.0], ep);
        let (rest, meet) = at_tile(&s, 0, 3, 1, top, ep, bend);
        assert_eq!(rest.to_bits(), top.to_bits());
        // The meeting cost reads the labels all the same: the least, with a bend for a turn.
        assert_eq!(meet.to_bits(), 5.0_f64.to_bits());
        // A settled state counts its distance, plus the bend where the two paths turn.
        let s = tile(3, [9.0, 1.5, 1.0], ep);
        let rest = |d| at_tile(&s, 0, 3, d, top, ep, bend).0.to_bits();
        assert_eq!(rest(1), 1.5_f64.to_bits());
        assert_eq!(rest(2), 1.0_f64.to_bits());
        // 1 and the bend of 3 are above the top, so the top is the bound.
        let s = tile(3, [9.0, 1.0, 9.0], ep);
        let (rest, _) = at_tile(&s, 0, 3, 2, top, ep, bend);
        assert_eq!(rest.to_bits(), top.to_bits());
        // States of an older search do not count.
        let (rest, meet) = at_tile(&tile(3, [0.0; 3], ep - 1), 0, 3, 1, top, ep, bend);
        assert_eq!(rest.to_bits(), top.to_bits());
        assert!(meet.is_infinite());
    }
}
