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
//! The plane is serial: the segments of one iteration are rerouted one after the other, each on
//! the demand the earlier ones left. The rebuild of the two-pin sets is computed per net in
//! parallel and applied in net order.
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
use sc_kernel::try_map;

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
    state: Vec<State>,
    sinks: Vec<u32>,
    epoch: u32,
    own: Vec<u32>,
    own_ep: u32,
    trace: Option<Vec<(u32, u32)>>,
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

impl Prefix {
    fn new(w: usize, h: usize, v: impl Fn(usize, usize) -> Option<f64>) -> Prefix {
        let mut s = vec![0.0; (w + 1) * (h + 1)];
        let mut n = vec![0.0; (w + 1) * (h + 1)];
        for y in 0..h {
            for x in 0..w {
                let (a, b) = v(x, y).map_or((0.0, 0.0), |c| (c, 1.0));
                let i = (y + 1) * (w + 1) + x + 1;
                s[i] = a + s[i - 1] + s[i - (w + 1)] - s[i - (w + 1) - 1];
                n[i] = b + n[i - 1] + n[i - (w + 1)] - n[i - (w + 1) - 1];
            }
        }
        Prefix { w, s, n }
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
            state: vec![State::default(); 3 * n],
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
        let c = self.cap[e].max(MIN_CAP);
        let d = f64::from(self.dem[e]);
        let h = f64::from(self.hist[e]);
        let r = (d + 1.0) / c;
        let f = self.ik / (self.ik - (h - 1.0)).max(1.0e-9);
        let p = (r * f).powi(5);
        (self.base + h * p).min(COST_CAP)
    }

    /// The constants of iteration `i` and every edge's cost.
    fn set_iter(&mut self, i: u32) {
        let ii = f64::from(i);
        let b = base_cost(i);
        self.base = b;
        self.ik = ii * (1.5 + 3.0 * b);
        for e in 0..self.cost.len() {
            self.cost[e] = self.edge_cost(e);
        }
    }

    fn grow_history(&mut self) {
        for e in 0..self.dem.len() {
            if f64::from(self.dem[e]) > self.cap[e] {
                self.hist[e] += 1;
            }
        }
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

    fn step_cost(&self, e: usize) -> f64 {
        if self.held_now(e) {
            0.0
        } else if self.refine {
            // The refinement stage (paper p. 1934): 1 for an edge that one more wire would
            // overflow, else 0. The source breaks ties by the length, then the bends; the two
            // small terms do the same on one number.
            if f64::from(self.dem[e]) + 1.0 > self.cap[e] {
                1.0 + self.len
            } else {
                self.len
            }
        } else {
            self.cost[e]
        }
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

    /// Dijkstra over (tile, arrival direction) from `sources` to the first sink tile settled,
    /// inside `bx = (x0, y0, x1, y1)`. With `mono` only steps that come closer to that tile.
    /// Paths dearer than `bound` are dropped. The cost of an edge the net holds is 0 and a bend
    /// on it costs nothing; a bend on a new edge costs `floor(4 b)`. Returns the path from a
    /// source to a sink and its cost.
    pub fn search(
        &mut self,
        sources: &[Tile],
        sinks: &[Tile],
        bx: (usize, usize, usize, usize),
        mono: Option<Tile>,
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
            let st = s as usize * 3;
            if self.state[st].stamp != ep || self.state[st].dist > 0.0 {
                self.state[st] = State {
                    dist: 0.0,
                    stamp: ep,
                    par: u32::MAX,
                };
                heap.push(Reverse(queue_key(0.0, st)));
            }
        }
        let target = mono.map(|t| self.xy(t));
        let (w, h) = (self.nx, self.ny);
        // With one column `edge_between` reads a vertical step as a horizontal one (its first
        // test, `b == a + 1`, holds), so such a plane keeps that function; with more columns the
        // edge of a step is known from the tile.
        let by_tile = nx > 1;
        let (refine, len, own_ep) = (self.refine, self.len, self.own_ep);
        let (own, cost, dem, cap) = (&self.own, &self.cost, &self.dem, &self.cap);
        while let Some(Reverse(key)) = heap.pop() {
            let st = (key & 0xffff_ffff) as usize;
            let g = f64::from_bits((key >> 32) as u64);
            let cur = self.state[st];
            if cur.stamp != ep || g > cur.dist {
                continue;
            }
            let t = st / 3;
            let dir = st % 3;
            if self.sinks[t] == ep {
                return Some((self.path_to(st), g));
            }
            let (x, y) = (t % nx, t / nx);
            // Right, left, up, down; the edge is into the higher tile of the pair.
            for (k, nd) in [1_usize, 1, 2, 2].into_iter().enumerate() {
                let (px, py) = match k {
                    0 => (x + 1, y),
                    1 => (x.wrapping_sub(1), y),
                    2 => (x, y + 1),
                    _ => (x, y.wrapping_sub(1)),
                };
                if px < bx.0 || px > bx.2 || py < bx.1 || py > bx.3 || px >= w || py >= h {
                    continue;
                }
                if let Some((mx, my)) = target {
                    let closer =
                        px.abs_diff(mx) < x.abs_diff(mx) || py.abs_diff(my) < y.abs_diff(my);
                    if !closer {
                        continue;
                    }
                }
                let nt = py * nx + px;
                let e = if by_tile {
                    match k {
                        0 => nt * 2,
                        1 => t * 2,
                        2 => nt * 2 + 1,
                        _ => t * 2 + 1,
                    }
                } else {
                    edge_between(nx, t as Tile, nt as Tile)
                };
                // `step_cost` of the edge, with the fields read once for the whole search.
                let held = own[e] == own_ep;
                let mut step = if held {
                    0.0
                } else if refine {
                    if f64::from(dem[e]) + 1.0 > cap[e] {
                        1.0 + len
                    } else {
                        len
                    }
                } else {
                    cost[e]
                };
                if dir != 0 && dir != nd && (bend_on_held || !held) {
                    step += bend;
                }
                let ng = g + step;
                if ng > bound {
                    continue;
                }
                let ns = nt * 3 + nd;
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
        None
    }

    /// The tiles from a source to state `st` of the last search, following the parents.
    fn path_to(&self, st: usize) -> Vec<Tile> {
        let mut path = vec![(st / 3) as Tile];
        let mut at = st;
        while self.state[at].par != u32::MAX {
            at = self.state[at].par as usize;
            path.push((at / 3) as Tile);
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

    /// The initial stage: every segment on the cheaper of its two L shapes, the smaller boxes
    /// first.
    pub fn initial(&mut self) {
        let mut order: Vec<(i64, u32, u32)> = Vec::new();
        for ni in 0..self.nets.len() {
            for ti in 0..self.nets[ni].tps.len() {
                order.push((self.half_perimeter(ni, ti), ni as u32, ti as u32));
            }
        }
        order.sort_unstable();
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
        let mut list: Vec<(u32, u32)> = Vec::new();
        for (ni, net) in self.nets.iter().enumerate() {
            for (ti, tp) in net.tps.iter().enumerate() {
                if !self.faults.frozen_list || self.overflowed_route(&tp.route) {
                    list.push((ni as u32, ti as u32));
                }
            }
        }
        let mut done = vec![false; list.len()];
        let mut rerouted = 0_u64;
        let mut dirty = vec![false; self.nets.len()];
        let mut mx = 1.0_f64;
        for e in 0..self.dem.len() {
            if let Some(c) = self.congestion(e) {
                mx = mx.max(c);
            }
        }
        let step = (mx - 1.0) / f64::from(INTERVALS);
        for j in (1..=INTERVALS).rev() {
            let hi = mx - f64::from(j - 1) * step;
            let lo = mx - f64::from(j) * step;
            let inreg = self.regions(lo, hi, j == 1);
            let Some(inreg) = inreg else { continue };
            let mut marked: Vec<usize> = Vec::new();
            for (k, &(ni, ti)) in list.iter().enumerate() {
                if done[k] {
                    continue;
                }
                let net = &self.nets[ni as usize];
                let tp = &net.tps[ti as usize];
                if inreg[net.nodes[tp.a] as usize] || inreg[net.nodes[tp.b] as usize] {
                    marked.push(k);
                }
            }
            marked.sort_by_cached_key(|&k| {
                (
                    Reverse(self.half_perimeter(list[k].0 as usize, list[k].1 as usize)),
                    k,
                )
            });
            for k in marked {
                done[k] = true;
                let (ni, ti) = (list[k].0 as usize, list[k].1 as usize);
                if self.reroute(ni, ti, dexp) {
                    rerouted += 1;
                    dirty[ni] = true;
                }
            }
        }
        let mut rest: Vec<usize> = (0..list.len()).filter(|&k| !done[k]).collect();
        rest.sort_by_cached_key(|&k| {
            (
                Reverse(self.half_perimeter(list[k].0 as usize, list[k].1 as usize)),
                k,
            )
        });
        for k in rest {
            let (ni, ti) = (list[k].0 as usize, list[k].1 as usize);
            if self.reroute(ni, ti, dexp) {
                rerouted += 1;
                dirty[ni] = true;
            }
        }
        Round {
            rerouted,
            dirty: (0..dirty.len())
                .filter(|&n| dirty[n])
                .map(|n| n as u32)
                .collect(),
        }
    }

    /// The tiles of the congested regions of the subinterval `[lo, hi)` (the last one holds its
    /// upper end): a rectangle grows around each overflowed edge of the subinterval until the
    /// mean congestion in it is below `lo`. `None` when no edge is in the subinterval.
    fn regions(&self, lo: f64, hi: f64, last: bool) -> Option<Vec<bool>> {
        let (nx, ny) = (self.nx, self.ny);
        let ph = Prefix::new(nx, ny, |x, y| {
            if x == 0 {
                None
            } else {
                self.congestion((y * nx + x) * 2)
            }
        });
        let pv = Prefix::new(nx, ny, |x, y| {
            if y == 0 {
                None
            } else {
                self.congestion((y * nx + x) * 2 + 1)
            }
        });
        let mut inreg = vec![false; nx * ny];
        let mut any = false;
        for e in 0..self.dem.len() {
            if !self.overflowed(e) || self.cap[e] <= 0.0 {
                continue;
            }
            let c = f64::from(self.dem[e]) / self.cap[e];
            if !(c >= lo && (c < hi || last)) {
                continue;
            }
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
    /// so every edge belongs to one segment. The sets are computed per net in parallel and put
    /// in in net order.
    ///
    /// # Errors
    /// None today; the parallel map is fallible.
    pub fn rebuild(&mut self, nets: &[u32]) -> Result<(), Diagnostic> {
        if self.faults.no_rebuild {
            return Ok(());
        }
        let all = &self.nets;
        let built = try_map(nets, |_, &ni| Ok(rebuilt(&all[ni as usize])))?;
        for (&ni, b) in nets.iter().zip(built) {
            let Some(b) = b else { continue };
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
        Ok(())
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
        let nx = self.nx;
        let mut list: Vec<(i64, i64, usize, usize)> = Vec::new();
        for (ni, net) in self.nets.iter().enumerate() {
            for (ti, tp) in net.tps.iter().enumerate() {
                let (mut count, mut over) = (0_i64, 0.0_f64);
                for w in tp.route.windows(2) {
                    let e = edge_between(nx, w[0], w[1]);
                    if self.overflowed(e) {
                        count += 1;
                        over += f64::from(self.dem[e]) - self.cap[e];
                    }
                }
                if count > 0 {
                    // The overflow in 1/1024 of a track, so the order is on integers.
                    let (hi, lo) = if self.faults.refine_count_order {
                        (count, 0)
                    } else {
                        ((over * 1024.0).round() as i64, self.half_perimeter(ni, ti))
                    };
                    list.push((hi, lo, ni, ti));
                }
            }
        }
        list.sort_by_key(|&(hi, lo, ni, ti)| (Reverse(hi), Reverse(lo), ni, ti));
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
        round.dirty = (0..dirty.len())
            .filter(|&n| dirty[n])
            .map(|n| n as u32)
            .collect();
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
