//! The hand-off of the 2D result to the 3D grid by COLA, the layer assignment of Lee and Wang
//! (`cola08`, IEEE TCAD 27(9), 2008): the nets one at a time in the order of their score, each
//! by a dynamic program over its tree that minimises the vias (SOLA), a layer being allowed for
//! an edge only when it keeps the total and the maximum overflow of the 2D result (APEC).
//! Every `GCell` where layers meet (a turn, a branch, a pin, a change of layer) gets the stack
//! of vias between the lowest and the highest layer there.
//!
//! The design page lists the rules and what the paper leaves open. Nets whose boxes are
//! disjoint run in parallel and equal one net after the other in the order.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::struct_excessive_bools,
    clippy::too_many_arguments,
    reason = "tile indices, edge counts and layers are far below 2^31 and 2^52; short names for \
              grid coordinates; one switch per rule; the program takes its net, grid and demand"
)]

use std::sync::atomic::{AtomicU32, Ordering};

use sc_grid::capacity::TRACK_FRAC_BITS;

use sc_api::diag::Diagnostic;
use sc_kernel::try_map;

use crate::grid::{DemandMap, GIdx, RouteGrid};
use crate::maze::GVia;
use crate::negotiate::MazeStore;
use crate::nthu::plane::{Plane, Tile};
use crate::pattern::GridRun;
use crate::router::{BATCH_GRAIN, BLOCK, Batcher, NET_GRAIN};

/// The weight of one fixed point unit of congestion violation against a via level. It only
/// orders the fallback of an edge that has no allowed layer; a net has far fewer via levels
/// than this.
const VIOLATION: i64 = 1 << 40;
/// The weight of one via level: above the sum of the tie-break costs of any net.
const VIA: i64 = 1 << 26;
/// The cost of an edge per layer index above the lowest (tie-break only).
const HEIGHT_COST: i64 = 15;
/// The factors `alpha` and `beta` of the score of a net, equal as in the paper.
const ALPHA: f64 = 1.0;
/// The weight `gamma` of the average density in the score. The paper says "much smaller than
/// `alpha` and `beta`" and uses it for tie-breaking; the value is ours.
const GAMMA: f64 = 0.01;

/// A straight run of 2D edges: horizontal or not, its row or column, its first and last tile
/// along it.
#[derive(Clone, Copy)]
struct Seg {
    horizontal: bool,
    line: usize,
    lo: usize,
    hi: usize,
}

impl Seg {
    /// The tile that holds the `k`-th edge of the run and the cell along the run it ends at.
    fn edge(&self, nx: usize, k: usize) -> (usize, usize) {
        let c = self.lo + 1 + k;
        let t = if self.horizontal {
            self.line * nx + c
        } else {
            c * nx + self.line
        };
        (t, c)
    }

    fn edges(&self) -> usize {
        self.hi - self.lo
    }
}

/// The maximal straight runs of the sorted edges `edges` (edge `2 t` is horizontal into tile
/// `t`, `2 t + 1` vertical).
fn segments(edges: &[usize], nx: usize) -> Vec<Seg> {
    let mut out: Vec<Seg> = Vec::new();
    // Horizontal edges `2 t` are sorted by tile, so by row and then column.
    let mut prev: Option<(usize, usize)> = None;
    for &e in edges.iter().filter(|e| e.is_multiple_of(2)) {
        let t = e / 2;
        let (x, y) = (t % nx, t / nx);
        match (prev, out.last_mut()) {
            (Some((py, px)), Some(s)) if py == y && px + 1 == x => s.hi = x,
            _ => out.push(Seg {
                horizontal: true,
                line: y,
                lo: x - 1,
                hi: x,
            }),
        }
        prev = Some((y, x));
    }
    let mut vert: Vec<(usize, usize)> = edges
        .iter()
        .filter(|e| *e % 2 == 1)
        .map(|&e| (e / 2 % nx, e / 2 / nx))
        .collect();
    vert.sort_unstable();
    let first_vertical = out.len();
    let mut prev: Option<(usize, usize)> = None;
    for (x, y) in vert {
        match (prev, out.len() > first_vertical) {
            (Some((px, py)), true) if px == x && py + 1 == y => {
                if let Some(s) = out.last_mut() {
                    s.hi = y;
                }
            }
            _ => out.push(Seg {
                horizontal: false,
                line: x,
                lo: y - 1,
                hi: y,
            }),
        }
        prev = Some((x, y));
    }
    out
}

/// The length of the edge into cell `c` along the layers of a direction.
fn edge_len(grid: &RouteGrid, horizontal: bool, c: usize) -> i64 {
    let [ax, ay] = grid.tiles().axis();
    if horizontal { ax.len(c) } else { ay.len(c) }
}

/// The tile that holds edge `e`, whether it is horizontal and its length.
fn edge_geo(grid: &RouteGrid, nx: usize, e: usize) -> (usize, bool, i64) {
    let t = e / 2;
    let horizontal = e.is_multiple_of(2);
    let c = if horizontal { t % nx } else { t / nx };
    (t, horizontal, edge_len(grid, horizontal, c))
}

/// Switches that turn one rule of the assignment off, so a test can see that the rule matters.
/// All off in every run of the router.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Faults {
    /// A tile pays for the layer change of each edge against its parent edge, not for one
    /// stack from the lowest to the highest layer that touches it.
    pub parent_only: bool,
    /// The layer of a pin is not part of the stack of its tile.
    pub no_pin_stack: bool,
    /// The maximum overflow condition of APEC is not checked.
    pub no_max_condition: bool,
    /// The total overflow condition of APEC is not checked.
    pub no_total_condition: bool,
    /// The cycles of a net are kept: an edge that closes one takes its best layer alone.
    pub keep_cycles: bool,
    /// The nets go shortest first (fewest edges) and not by the score of the paper.
    pub shortest_first: bool,
    /// Among layers of equal via cost the lowest layer wins, not the one with the least fill.
    pub no_fill_tie: bool,
}

/// The congestion the assignment must keep: the overflow `o1` of every 2D edge (edge `2 t` is
/// horizontal into tile `t`, `2 t + 1` vertical) in tracks with [`TRACK_FRAC_BITS`] fractional
/// bits, and the most overflow `bound` a layer edge may have, per direction (index 1 for
/// horizontal): `ceil(MO / k)` for the `k` layers of the direction.
#[derive(Clone, Copy)]
pub struct Congestion<'a> {
    /// Overflow of each 2D edge.
    pub o1: &'a [i64],
    /// The bound on a layer edge, vertical then horizontal.
    pub bound: [i64; 2],
}

/// The most that stands for "not allowed" in a cost; sums saturate here.
const INF: i64 = 1 << 60;

fn pin_pay(on: bool, pin: usize, l: usize, nl: usize) -> i64 {
    if on {
        VIA * pin.min(nl - 1).abs_diff(l) as i64
    } else {
        0
    }
}

fn add(a: i64, b: i64) -> i64 {
    (a + b).min(INF)
}

/// The cost of edge `geo` on every layer: the tie-break cost for a layer APEC allows (the paper
/// leaves ties between layers of equal via cost open; the fill of the layer edge, then the
/// layer index, is ours and measured), 0 with [`Faults::no_fill_tie`], [`INF`] for the others and
/// for the layers of the other direction. The two conditions are the two of the paper: the
/// overflow of the layer edge after the assignment is at most the bound, and the overflow of
/// the layer edges of the 2D edge after it is at most the overflow of the 2D edge. When no
/// layer of the direction is allowed (the capacities are fractions, so the proof of the paper
/// that one always is does not hold), each layer of the direction costs its violation and the
/// program takes the least.
fn edge_costs(
    grid: &RouteGrid,
    cur: &DemandMap,
    cong: &Congestion,
    geo: (usize, bool, i64),
    faults: Faults,
) -> Vec<i64> {
    let (t, horizontal, len) = geo;
    let nl = grid.layers();
    let e = 2 * t + usize::from(!horizontal);
    let unit = 1_i64 << TRACK_FRAC_BITS;
    let mut now = vec![0_i64; nl];
    let mut then = vec![0_i64; nl];
    let mut then_dem = vec![0_i64; nl];
    let mut sum = 0_i64;
    for l in (0..nl).filter(|&l| grid.horizontal(l) == horizontal) {
        let cap = i64::from(grid.cap().tracks(l, t as sc_grid::Tile));
        let d = i64::from(cur.get(l, t)) / len.max(1);
        now[l] = ((d * unit) - cap).max(0);
        then[l] = (((d + 1) * unit) - cap).max(0);
        then_dem[l] = (d + 1) * unit;
        sum += now[l];
    }
    let bound = cong.bound[usize::from(horizontal)];
    let mut out = vec![INF; nl];
    let mut viol = vec![INF; nl];
    for l in (0..nl).filter(|&l| grid.horizontal(l) == horizontal) {
        let max = if faults.no_max_condition {
            0
        } else {
            (then[l] - bound).max(0)
        };
        let total = if faults.no_total_condition {
            0
        } else {
            (sum - now[l] + then[l] - cong.o1[e]).max(0)
        };
        viol[l] = max + total;
        if viol[l] == 0 {
            out[l] = if faults.no_fill_tie {
                0
            } else {
                let cap = i64::from(grid.cap().tracks(l, t as sc_grid::Tile)).max(1);
                HEIGHT_COST * l as i64 + (then_dem[l] * 1000 / cap).min(4000)
            };
        }
    }
    if out.iter().all(|&c| c == INF) {
        for l in (0..nl).filter(|&l| grid.horizontal(l) == horizontal) {
            out[l] = viol[l].saturating_mul(VIOLATION).min(INF / 4);
        }
    }
    out
}

/// The tiles of a net's edges as a spanning forest.
struct Forest {
    n: usize,
    /// The parent tile of each tile, `usize::MAX` for a root.
    parent: Vec<usize>,
    /// The index of the edge to the parent.
    pedge: Vec<usize>,
    /// The tiles by breadth first search, parents first.
    order: Vec<usize>,
    children: Vec<Vec<usize>>,
    is_pin: Vec<bool>,
}

/// The forest of the sorted `edges`, grown from the pin tiles first.
fn forest(nx: usize, edges: &[usize], pins: &[Tile]) -> Forest {
    let mut tiles: Vec<usize> = Vec::with_capacity(edges.len() * 2);
    for &e in edges {
        let t = e / 2;
        tiles.push(if e.is_multiple_of(2) { t - 1 } else { t - nx });
        tiles.push(t);
    }
    tiles.sort_unstable();
    tiles.dedup();
    let n = tiles.len();
    let node = |t: usize| tiles.binary_search(&t).unwrap_or(0);
    let mut adj: Vec<Vec<(usize, usize)>> = vec![Vec::new(); n];
    for (k, &e) in edges.iter().enumerate() {
        let t = e / 2;
        let a = node(if e.is_multiple_of(2) { t - 1 } else { t - nx });
        let b = node(t);
        adj[a].push((b, k));
        adj[b].push((a, k));
    }
    let mut is_pin = vec![false; n];
    for &p in pins {
        if let Ok(i) = tiles.binary_search(&(p as usize)) {
            is_pin[i] = true;
        }
    }
    let mut parent = vec![usize::MAX; n];
    let mut pedge = vec![usize::MAX; n];
    let mut seen = vec![false; n];
    let mut order: Vec<usize> = Vec::with_capacity(n);
    let starts = (0..n).filter(|&i| is_pin[i]).chain(0..n);
    for s in starts {
        if seen[s] {
            continue;
        }
        seen[s] = true;
        let mut head = order.len();
        order.push(s);
        while head < order.len() {
            let v = order[head];
            head += 1;
            for &(w, k) in &adj[v] {
                if !seen[w] {
                    seen[w] = true;
                    parent[w] = v;
                    pedge[w] = k;
                    order.push(w);
                }
            }
        }
    }
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    for &v in &order {
        if parent[v] != usize::MAX {
            children[parent[v]].push(v);
        }
    }
    Forest {
        n,
        parent,
        pedge,
        order,
        children,
        is_pin,
    }
}

/// The sorted `edges` of a net without the edges that close a cycle: the tree of a breadth first
/// search from its first pin tile (the preprocessing of the paper, which removes an arbitrary
/// set of edges from each cycle; the connections of the net stay).
#[must_use]
pub fn remove_cycles(nx: usize, edges: &[usize], pins: &[Tile]) -> Vec<usize> {
    let fo = forest(nx, edges, pins);
    let mut keep = vec![false; edges.len()];
    for &v in &fo.order {
        if fo.pedge[v] != usize::MAX {
            keep[fo.pedge[v]] = true;
        }
    }
    edges
        .iter()
        .zip(keep)
        .filter_map(|(&e, k)| k.then_some(e))
        .collect()
}

/// What the upward sweep found: for each tile and layer of its parent edge the least cost of
/// the subtree and the range of layers that gives it, and the range at each root.
struct Sweep {
    f: Vec<Vec<i64>>,
    range: Vec<Vec<[u8; 2]>>,
    best_root: Vec<[u8; 2]>,
}

/// The costs of the net's edges per layer and whether each edge is horizontal.
struct Costs {
    ecost: Vec<Vec<i64>>,
    horizontal: Vec<bool>,
}

/// The upward sweep: `mvc(v, l)` of every tile, children before parents. A tile pays one via
/// level for each level of the stack from its lowest to its highest layer.
fn sweep_up(grid: &RouteGrid, pin: usize, fo: &Forest, c: &Costs, faults: Faults) -> Sweep {
    let nl = grid.layers();
    let n = fo.n;
    let mut sw = Sweep {
        f: vec![Vec::new(); n],
        range: vec![Vec::new(); n],
        best_root: vec![[0, 0]; n],
    };
    let mut cost = vec![0_i64; nl * nl];
    let mut m = vec![(INF, [0_u8; 2]); nl * nl];
    for &v in fo.order.iter().rev() {
        let pin_on = fo.is_pin[v] && !faults.no_pin_stack;
        // cost[lo][hi]: the stack plus the best layer of each child inside the range.
        for lo in 0..nl {
            for hi in lo..nl {
                cost[lo * nl + hi] = VIA * (hi - lo) as i64;
            }
        }
        for &ch in &fo.children[v] {
            let k = fo.pedge[ch];
            let g: Vec<i64> = (0..nl).map(|l| add(c.ecost[k][l], sw.f[ch][l])).collect();
            for lo in 0..nl {
                let mut run = INF;
                for hi in lo..nl {
                    run = run.min(g[hi]);
                    cost[lo * nl + hi] = add(cost[lo * nl + hi], run);
                }
            }
        }
        // at(l): the least cost with the parent edge on layer `l` and its range.
        let mut own: Vec<i64> = Vec::new();
        if faults.parent_only {
            own = (0..nl)
                .map(|l| {
                    let mut cost = pin_pay(pin_on, pin, l, nl);
                    for &ch in &fo.children[v] {
                        let k = fo.pedge[ch];
                        let best = (0..nl)
                            .map(|l2| {
                                let up = add(c.ecost[k][l2], sw.f[ch][l2]);
                                add(up, VIA * l.abs_diff(l2) as i64)
                            })
                            .min()
                            .unwrap_or(INF);
                        cost = add(cost, best);
                    }
                    cost
                })
                .collect();
        } else {
            // m[a][b]: the least cost of a range with `lo <= a` and `hi >= b`.
            for a in 0..nl {
                for b in (a..nl).rev() {
                    let mut best = (cost[a * nl + b], [a as u8, b as u8]);
                    if a > 0 && m[(a - 1) * nl + b].0 < best.0 {
                        best = m[(a - 1) * nl + b];
                    }
                    if b + 1 < nl && m[a * nl + b + 1].0 < best.0 {
                        best = m[a * nl + b + 1];
                    }
                    m[a * nl + b] = best;
                }
            }
        }
        let p = pin_on.then(|| pin.min(nl - 1));
        let at = |l: usize| -> (i64, [u8; 2]) {
            if faults.parent_only {
                (own[l], [l as u8, l as u8])
            } else if let Some(p) = p {
                m[l.min(p) * nl + l.max(p)]
            } else {
                m[l * nl + l]
            }
        };
        if fo.parent[v] == usize::MAX {
            sw.best_root[v] = (0..nl).map(&at).min_by_key(|x| x.0).map_or([0, 0], |x| x.1);
        } else {
            let mut fv = vec![INF; nl];
            let mut rv = vec![[0_u8; 2]; nl];
            for l in 0..nl {
                if grid.horizontal(l) == c.horizontal[fo.pedge[v]] {
                    (fv[l], rv[l]) = at(l);
                }
            }
            sw.f[v] = fv;
            sw.range[v] = rv;
        }
    }
    sw
}

/// The downward sweep: from the roots, each child edge takes its best layer inside its
/// parent's range; the layer of every tree edge.
fn sweep_down(nl: usize, fo: &Forest, c: &Costs, sw: &Sweep, faults: Faults) -> Vec<u8> {
    let mut out = vec![0_u8; c.ecost.len()];
    let mut chosen: Vec<[u8; 2]> = vec![[0, 0]; fo.n];
    for &v in &fo.order {
        let r = if fo.parent[v] == usize::MAX {
            sw.best_root[v]
        } else {
            chosen[v]
        };
        for &ch in &fo.children[v] {
            let k = fo.pedge[ch];
            let (mut bl, mut bc) = (usize::from(r[0]), INF + 1);
            let span = if faults.parent_only {
                0..nl
            } else {
                usize::from(r[0])..usize::from(r[1]) + 1
            };
            for l in span {
                let mut g = add(c.ecost[k][l], sw.f[ch][l]);
                if faults.parent_only {
                    g = add(g, VIA * usize::from(r[0]).abs_diff(l) as i64);
                }
                if g < bc {
                    (bl, bc) = (l, g);
                }
            }
            out[k] = u8::try_from(bl).unwrap_or(u8::MAX);
            chosen[ch] = sw.range[ch][bl];
        }
    }
    out
}

/// The layer of each edge of one net, in the order of the sorted `edges`: SOLA with the layers
/// APEC allows.
///
/// The net's edges form a tree on its tiles (an edge that closes a cycle takes its allowed
/// layer on its own; [`remove_cycles`] leaves none). For a tile `v` and the layer `l` of the
/// edge to its parent, `mvc(v, l)` is the least cost of the subtree below, where the tile pays
/// one via level for each level of the stack from the lowest to the highest layer that touches
/// it (the layer of a pin included), and each child edge on layer `l'` pays `mvc(child, l')`
/// and is infinite on a layer APEC does not allow. For a range of layers `[lo, hi]` the
/// children choose independently the best layer in it, so each tile tries every range (the
/// recurrence of the paper enumerates the layers of the children; the result is the same).
/// Ties go to the lowest layer.
pub fn solve_net(
    grid: &RouteGrid,
    cur: &DemandMap,
    cong: &Congestion,
    nx: usize,
    edges: &[usize],
    pins: &[Tile],
    pin: usize,
    faults: Faults,
) -> Vec<u8> {
    let nl = grid.layers();
    let geo: Vec<(usize, bool, i64)> = edges.iter().map(|&e| edge_geo(grid, nx, e)).collect();
    let fo = forest(nx, edges, pins);
    let costs = Costs {
        ecost: geo
            .iter()
            .map(|&g| edge_costs(grid, cur, cong, g, faults))
            .collect(),
        horizontal: geo.iter().map(|g| g.1).collect(),
    };
    let sw = sweep_up(grid, pin, &fo, &costs, faults);
    let mut out = sweep_down(nl, &fo, &costs, &sw, faults);
    // Edges that close a cycle take the cheapest layer.
    let mut tree = vec![false; edges.len()];
    for &v in &fo.order {
        if fo.pedge[v] != usize::MAX {
            tree[fo.pedge[v]] = true;
        }
    }
    for k in 0..edges.len() {
        if !tree[k] {
            let l = (0..nl).min_by_key(|&l| (costs.ecost[k][l], l)).unwrap_or(0);
            out[k] = u8::try_from(l).unwrap_or(u8::MAX);
        }
    }
    out
}

/// The cost of giving the sorted `edges` of a net the `layers`: the via levels of the stacks at
/// each tile (from the lowest to the highest layer of the edges there and of the pin on it),
/// and [`INF`] when an edge is on a layer APEC does not allow. The program of [`solve_net`]
/// minimises it.
#[must_use]
pub fn net_cost(
    grid: &RouteGrid,
    cur: &DemandMap,
    cong: &Congestion,
    nx: usize,
    edges: &[usize],
    pins: &[Tile],
    pin: usize,
    layers: &[u8],
) -> i64 {
    let mut total = 0_i64;
    let mut at: Vec<(usize, usize)> = Vec::new();
    for (&e, &l) in edges.iter().zip(layers) {
        let l = usize::from(l);
        let c = edge_costs(grid, cur, cong, edge_geo(grid, nx, e), Faults::default());
        total = add(total, c[l]);
        let t = e / 2;
        at.push((t, l));
        at.push((if e.is_multiple_of(2) { t - 1 } else { t - nx }, l));
    }
    for &p in pins {
        at.push((p as usize, pin.min(grid.layers() - 1)));
    }
    at.sort_unstable();
    let mut i = 0;
    while i < at.len() {
        let t = at[i].0;
        let (mut lo, mut hi) = (at[i].1, at[i].1);
        while i < at.len() && at[i].0 == t {
            lo = lo.min(at[i].1);
            hi = hi.max(at[i].1);
            i += 1;
        }
        total = add(total, VIA * (hi - lo) as i64);
    }
    total
}

/// What the score of a net reads of its 2D route.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NetStat {
    /// The wire length: the number of 2D edges (all have the same length in the paper).
    pub length: usize,
    /// The number of pins.
    pub pins: usize,
    /// The average density of its edges: their demand over their capacity.
    pub density: f64,
}

/// The net order of the paper: `Score = alpha / Length + beta PinNum + gamma AvgDensity`
/// sorted in decreasing order (`alpha = beta`, `gamma` much smaller), ties by net. `stats`
/// holds `None` for a net with nothing to assign. With [`Faults::shortest_first`] the order is
/// the fewest edges first.
#[must_use]
pub fn net_order(stats: &[Option<NetStat>], faults: Faults) -> Vec<usize> {
    let mut v: Vec<(f64, usize)> = stats
        .iter()
        .enumerate()
        .filter_map(|(ni, s)| {
            s.map(|s| {
                let score = if faults.shortest_first {
                    -(s.length as f64)
                } else {
                    ALPHA / s.length.max(1) as f64 + ALPHA * s.pins as f64 + GAMMA * s.density
                };
                (score, ni)
            })
        })
        .collect();
    v.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    v.into_iter().map(|x| x.1).collect()
}

/// The overflow `o1` of the 2D edges after the preprocessing (`demand` of each edge, `cap` the
/// capacity in tracks) in fixed point, and the bound of a layer edge per direction: the
/// largest overflow over the `layers` of the direction, rounded up to whole tracks (the
/// paper's `ceil(MO / k)`, with the `k` layers of the direction in place of the `k / 2` of its
/// preferred direction form).
#[must_use]
pub fn congestion_of(demand: &[u32], cap: &[f64], layers: [usize; 2]) -> (Vec<i64>, [i64; 2]) {
    let unit = f64::from(1_u32 << TRACK_FRAC_BITS);
    let o1: Vec<i64> = demand
        .iter()
        .zip(cap)
        .map(|(&d, &c)| ((f64::from(d) - c) * unit).round().max(0.0) as i64)
        .collect();
    let mo = o1.iter().copied().max().unwrap_or(0);
    let whole = 1_i64 << TRACK_FRAC_BITS;
    let bound = |k: usize| {
        let per = mo.cast_unsigned().div_ceil(k.max(1) as u64);
        (per.div_ceil(whole.cast_unsigned()) * whole.cast_unsigned()).cast_signed()
    };
    (o1, [bound(layers[0]), bound(layers[1])])
}

/// A net's sorted edges and the layer of each.
struct Assigned {
    edges: Vec<usize>,
    layers: Vec<u8>,
}

/// Adds (or takes out) the demand of the net on its layers.
fn put(grid: &RouteGrid, cur: &DemandMap, nx: usize, edges: &[usize], layers: &[u8]) {
    for (&e, &l) in edges.iter().zip(layers) {
        let (t, _, len) = edge_geo(grid, nx, e);
        cur.add(usize::from(l), t, len);
    }
}

/// What the first pass finds of a net.
struct Prep {
    edges: Vec<usize>,
    bbox: ((GIdx, GIdx), (GIdx, GIdx)),
    stat: Option<NetStat>,
}

/// Assigns the 2D routes of `plane` to layers: the maze routes of every net with a route, and
/// the demand they put on `cur`. `pin_layer` is the layer the pins are on (below 0: under the
/// lowest layer, the stack from there is left to the lengths).
pub(crate) fn assign(
    grid: &RouteGrid,
    plane: &Plane,
    pin_layer: i32,
    cur: &DemandMap,
    window: usize,
) -> Result<MazeStore, Diagnostic> {
    assign_with(grid, plane, pin_layer, cur, window, Faults::default())
}

/// [`assign`] with rules switched off.
///
/// # Errors
/// A spent budget or a cancel.
pub fn assign_with(
    grid: &RouteGrid,
    plane: &Plane,
    pin_layer: i32,
    cur: &DemandMap,
    window: usize,
    faults: Faults,
) -> Result<MazeStore, Diagnostic> {
    let (nx, ny) = plane.side();
    let nets = plane.nets();
    let pin = usize::try_from(pin_layer.max(0)).unwrap_or(0);
    // The edges of every net without its cycles, its box, its score inputs and the demand of
    // the 2D edges that is left, per chunk of nets in parallel (integer sums, so the demand is
    // the same at any thread count).
    let d1: Vec<AtomicU32> = (0..2 * nx * ny).map(|_| AtomicU32::new(0)).collect();
    let ids: Vec<usize> = (0..nets.len().div_ceil(NET_GRAIN)).collect();
    let parts = try_map(&ids, |_, &c| {
        let lo = c * NET_GRAIN;
        let hi = (lo + NET_GRAIN).min(nets.len());
        Ok((lo..hi)
            .map(|ni| {
                let n = &nets[ni];
                if n.npins == 0 || n.tps.iter().all(|t| t.route.len() < 2) {
                    return Prep {
                        edges: Vec::new(),
                        bbox: ((0, 0), (0, 0)),
                        stat: None,
                    };
                }
                let all = plane.net_edges(ni);
                let pins = &n.nodes[..n.npins];
                let (mut dem, mut cap) = (0.0_f64, 0.0_f64);
                for &e in &all {
                    dem += f64::from(plane.demand(e));
                    cap += plane.capacity(e);
                }
                let stat = NetStat {
                    length: all.len(),
                    pins: n.npins,
                    density: dem / cap.max(0.001),
                };
                let edges = if faults.keep_cycles {
                    all
                } else {
                    remove_cycles(nx, &all, pins)
                };
                for &e in &edges {
                    d1[e].fetch_add(1, Ordering::Relaxed);
                }
                let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
                for &e in &edges {
                    let t = e / 2;
                    let a = if e.is_multiple_of(2) { t - 1 } else { t - nx };
                    for t in [a, t] {
                        let (x, y) = (t % nx, t / nx);
                        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
                    }
                }
                let g = |v: usize| GIdx::try_from(v).unwrap_or(GIdx::MAX);
                Prep {
                    edges,
                    bbox: ((g(x0), g(y0)), (g(x1), g(y1))),
                    stat: Some(stat),
                }
            })
            .collect::<Vec<_>>())
    })?;
    let preps: Vec<Prep> = parts.into_iter().flatten().collect();
    let demand: Vec<u32> = d1.iter().map(|d| d.load(Ordering::Relaxed)).collect();
    let cap: Vec<f64> = (0..2 * nx * ny).map(|e| plane.capacity(e)).collect();
    let dir = |h: bool| {
        (0..grid.layers())
            .filter(|&l| grid.horizontal(l) == h)
            .count()
    };
    let (o1, bound) = congestion_of(&demand, &cap, [dir(false), dir(true)]);
    let cong = Congestion { o1: &o1, bound };
    let stats: Vec<Option<NetStat>> = preps.iter().map(|p| p.stat).collect();
    let order = net_order(&stats, faults);
    let boxes: Vec<_> = preps.iter().map(|p| p.bbox).collect();
    let mut edges_of: Vec<Vec<usize>> = preps.into_iter().map(|p| p.edges).collect();
    let mut layers_of: Vec<Vec<u8>> = vec![Vec::new(); nets.len()];
    // Nets whose boxes are disjoint (in blocks) read and write disjoint demand, so a batch of
    // them equals one net after the other in the order.
    let mut batcher = Batcher::new(grid, order.len(), BLOCK);
    let mut batch: Vec<usize> = Vec::new();
    while batcher.next(|k| boxes[order[k]], window, &mut batch) {
        let groups: Vec<&[usize]> = batch.chunks(BATCH_GRAIN).collect();
        let solved = try_map(&groups, |_, grp| {
            Ok(grp
                .iter()
                .map(|&k| {
                    let ni = order[k];
                    let pins = &nets[ni].nodes[..nets[ni].npins];
                    let l = solve_net(grid, cur, &cong, nx, &edges_of[ni], pins, pin, faults);
                    put(grid, cur, nx, &edges_of[ni], &l);
                    (ni, l)
                })
                .collect::<Vec<_>>())
        })?;
        for (ni, l) in solved.into_iter().flatten() {
            layers_of[ni] = l;
        }
    }
    let all: Vec<Option<Assigned>> = (0..nets.len())
        .map(|ni| {
            (!edges_of[ni].is_empty()).then(|| Assigned {
                edges: std::mem::take(&mut edges_of[ni]),
                layers: std::mem::take(&mut layers_of[ni]),
            })
        })
        .collect();
    Ok(emit(plane, &all, pin_layer))
}

/// The runs and vias of every assigned net, as maze routes.
fn emit(plane: &Plane, all: &[Option<Assigned>], pin_layer: i32) -> MazeStore {
    let (nx, _) = plane.side();
    let nets = plane.nets();
    let mut store = MazeStore::default();
    let pin = u8::try_from(pin_layer.max(0)).unwrap_or(0);
    let mut runs: Vec<GridRun> = Vec::new();
    let mut vias: Vec<GVia> = Vec::new();
    let mut at: Vec<(Tile, u8)> = Vec::new();
    for (ni, a) in all.iter().enumerate() {
        let Some(a) = a else { continue };
        runs.clear();
        vias.clear();
        at.clear();
        for s in &segments(&a.edges, nx) {
            let layers: Vec<u8> = (0..s.edges())
                .map(|k| {
                    let (t, _) = s.edge(nx, k);
                    let e = 2 * t + usize::from(!s.horizontal);
                    a.edges.binary_search(&e).map_or(0, |i| a.layers[i])
                })
                .collect();
            let line = GIdx::try_from(s.line).unwrap_or(GIdx::MAX);
            let mut k = 0;
            while k < layers.len() {
                let l = layers[k];
                let mut e = k;
                while e + 1 < layers.len() && layers[e + 1] == l {
                    e += 1;
                }
                let (lo, hi) = (s.lo + k, s.lo + e + 1);
                runs.push(GridRun {
                    layer: l,
                    line,
                    lo: GIdx::try_from(lo).unwrap_or(GIdx::MAX),
                    hi: GIdx::try_from(hi).unwrap_or(GIdx::MAX),
                });
                for c in lo..=hi {
                    let t = if s.horizontal {
                        s.line * nx + c
                    } else {
                        c * nx + s.line
                    };
                    #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                    at.push((t as Tile, l));
                }
                k = e + 1;
            }
        }
        for &p in &nets[ni].nodes[..nets[ni].npins] {
            at.push((p, pin));
        }
        at.sort_unstable();
        let mut i = 0;
        while i < at.len() {
            let t = at[i].0;
            let lo = at[i].1;
            let mut hi = lo;
            while i < at.len() && at[i].0 == t {
                hi = at[i].1;
                i += 1;
            }
            let (x, y) = (t as usize % nx, t as usize / nx);
            for l in lo..hi {
                vias.push(GVia {
                    layer: l,
                    x: GIdx::try_from(x).unwrap_or(GIdx::MAX),
                    y: GIdx::try_from(y).unwrap_or(GIdx::MAX),
                });
            }
        }
        runs.sort_unstable();
        vias.sort_unstable();
        vias.dedup();
        store.push(u32::try_from(ni).unwrap_or(u32::MAX), &runs, &vias);
    }
    store
}
