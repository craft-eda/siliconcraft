//! The hand-off of the 2D result to the 3D grid: each straight run of a net's 2D edges takes a
//! layer per edge of its direction by a dynamic program along the run (the congestion of the
//! edge on the layer, a price per via level where the layer changes and per level from the pins),
//! nets one after the other in net order; then, for a few rounds, every net with an edge on an
//! overflowed layer is taken out and assigned again on the demand of the others. Every `GCell`
//! where layers meet (a turn, a branch, a pin, a change of layer) gets the stack of vias between
//! the lowest and the highest layer there.
//!
//! This is a simple assignment of ours, not the layer assignment of a published router
//! (NTHU-Route 3.0 follows a layer assignment paper of its own; the design page lists the
//! departure). It is serial: the choice of a run reads the demand of the runs before it.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    reason = "tile indices and layers are far below 2^31; short names for grid coordinates"
)]

use sc_grid::capacity::TRACK_FRAC_BITS;

use sc_api::diag::Diagnostic;
use sc_kernel::try_map;

use crate::grid::{DemandMap, GIdx, RouteGrid};
use crate::maze::GVia;
use crate::negotiate::MazeStore;
use crate::nthu::plane::{Plane, Tile};
use crate::pattern::GridRun;
use crate::router::{BATCH_GRAIN, BLOCK, Batcher, NET_GRAIN};

/// The cost of a via level, in the units of the fill of an edge (1000 for a full edge).
/// The cost of a via level, in the units of the fill of an edge (1000 for a full edge).
const VIA_COST: i64 = 300;
/// The cost of an edge per layer index above the lowest, which keeps runs low.
const HEIGHT_COST: i64 = 15;
/// The cost of an edge with demand above its capacity.
const OVER_COST: i64 = 1_000_000_000;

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
    /// The demand of the tile is not read: an edge over its capacity costs what an empty one does.
    pub no_capacity: bool,
}

/// The most that stands for "not allowed" in a cost; sums saturate here.
const INF: i64 = 1 << 60;

fn pin_pay(on: bool, pin: usize, l: usize, nl: usize) -> i64 {
    if on {
        VIA_COST * pin.min(nl - 1).abs_diff(l) as i64
    } else {
        0
    }
}

fn add(a: i64, b: i64) -> i64 {
    (a + b).min(INF)
}

/// The cost of edge `e` on layer `l`: [`OVER_COST`] per unit above capacity, else the fill of
/// the tile (and a little for the height). Wrong-direction layers are [`INF`].
fn edge_cost(
    grid: &RouteGrid,
    cur: &DemandMap,
    geo: (usize, bool, i64),
    l: usize,
    faults: Faults,
) -> i64 {
    let (t, horizontal, len) = geo;
    if grid.horizontal(l) != horizontal {
        return INF;
    }
    #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
    let free = grid.cap().length(l, t as sc_grid::Tile);
    if faults.no_capacity {
        return HEIGHT_COST * l as i64;
    }
    let d = (i64::from(cur.get(l, t)) + len) << TRACK_FRAC_BITS;
    HEIGHT_COST * l as i64
        + if d > free {
            OVER_COST + (d - free).min(OVER_COST)
        } else {
            d * 1000 / free.max(1)
        }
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

/// The upward sweep: `f(v, l)` of every tile, children before parents.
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
                cost[lo * nl + hi] = VIA_COST * (hi - lo) as i64;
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
                                add(up, VIA_COST * l.abs_diff(l2) as i64)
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
                    g = add(g, VIA_COST * usize::from(r[0]).abs_diff(l) as i64);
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

/// The layer of each edge of one net, in the order of the sorted `edges`.
///
/// The net's edges form a tree on its tiles (an edge that closes a cycle takes its cheapest
/// layer on its own). For a tile `v` and the layer `l` of the edge to its parent, `f(v, l)` is
/// the least cost of the subtree below, where the tile pays `VIA_COST` for each level of the
/// stack from the lowest to the highest layer that touches it (the layer of a pin included),
/// and each child edge on layer `l'` pays its own cost and `f(child, l')`. For a range of
/// layers `[lo, hi]` the children choose independently the best layer in it, so each tile
/// tries every range.
pub fn solve_net(
    grid: &RouteGrid,
    cur: &DemandMap,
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
            .map(|&g| {
                (0..nl)
                    .map(|l| edge_cost(grid, cur, g, l, faults))
                    .collect()
            })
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

/// The cost of giving the sorted `edges` of a net the `layers`: each edge's cost plus
/// `VIA_COST` per level of the stack at each tile (from the lowest to the highest layer of the
/// edges there and of the pin on it). The program of [`solve_net`] minimises it.
#[must_use]
pub fn net_cost(
    grid: &RouteGrid,
    cur: &DemandMap,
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
        total = add(
            total,
            edge_cost(grid, cur, edge_geo(grid, nx, e), l, Faults::default()),
        );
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
        total = add(total, VIA_COST * (hi - lo) as i64);
    }
    total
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
    let (nx, _) = plane.side();
    let nets = plane.nets();
    let pin = usize::try_from(pin_layer.max(0)).unwrap_or(0);
    // The edges of every net and their box, per chunk of nets in parallel.
    let ids: Vec<usize> = (0..nets.len().div_ceil(NET_GRAIN)).collect();
    let parts = try_map(&ids, |_, &c| {
        let lo = c * NET_GRAIN;
        let hi = (lo + NET_GRAIN).min(nets.len());
        Ok((lo..hi)
            .map(|ni| {
                let n = &nets[ni];
                if n.npins == 0 || n.tps.iter().all(|t| t.route.len() < 2) {
                    return (Vec::new(), ((0, 0), (0, 0)));
                }
                let edges = plane.net_edges(ni);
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
                (edges, ((g(x0), g(y0)), (g(x1), g(y1))))
            })
            .collect::<Vec<_>>())
    })?;
    let (mut edges_of, boxes): (Vec<Vec<usize>>, Vec<_>) = parts.into_iter().flatten().unzip();
    // Shorter nets first (ties by net): they have the fewest ways to go, and the long nets
    // that come last take the layers that are left.
    let mut order: Vec<(usize, usize)> = (0..nets.len())
        .filter(|&ni| !edges_of[ni].is_empty())
        .map(|ni| (edges_of[ni].len(), ni))
        .collect();
    order.sort_unstable();
    let mut layers_of: Vec<Vec<u8>> = vec![Vec::new(); nets.len()];
    // Nets whose boxes are disjoint (in blocks) read and write disjoint demand, so a batch of
    // them equals one net after the other in the order.
    let mut batcher = Batcher::new(grid, order.len(), BLOCK);
    let mut batch: Vec<usize> = Vec::new();
    while batcher.next(|k| boxes[order[k].1], window, &mut batch) {
        let groups: Vec<&[usize]> = batch.chunks(BATCH_GRAIN).collect();
        let solved = try_map(&groups, |_, grp| {
            Ok(grp
                .iter()
                .map(|&k| {
                    let ni = order[k].1;
                    let pins = &nets[ni].nodes[..nets[ni].npins];
                    let l = solve_net(grid, cur, nx, &edges_of[ni], pins, pin, Faults::default());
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
