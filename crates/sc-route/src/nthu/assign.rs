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
    reason = "tile indices and layers are far below 2^31; short names for grid coordinates"
)]

use sc_grid::capacity::TRACK_FRAC_BITS;

use crate::grid::{DemandMap, GIdx, RouteGrid};
use crate::maze::GVia;
use crate::negotiate::MazeStore;
use crate::nthu::plane::{Plane, Tile};
use crate::pattern::GridRun;

/// The cost of a via level, in the units of the fill of an edge (1000 for a full edge).
const VIA_COST: i64 = 300;
/// The cost of an edge per layer index above the lowest, which keeps runs low.
const HEIGHT_COST: i64 = 15;
/// The cost of an edge with demand above its capacity.
const OVER_COST: i64 = 1_000_000;
/// The rounds that assign the nets on overflow again.
const ROUNDS: usize = 8;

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

/// The maximal straight runs of the edges of net `ni`.
fn segments(plane: &Plane, ni: usize) -> Vec<Seg> {
    let (nx, _) = plane.side();
    let edges = plane.net_edges(ni);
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

/// The layer of each edge of `seg` by dynamic program over the layers of its direction, on the
/// demand `cur`.
fn solve(grid: &RouteGrid, cur: &DemandMap, nx: usize, seg: &Seg) -> Vec<u8> {
    let cap = grid.cap();
    let layers: Vec<usize> = (0..grid.layers())
        .filter(|&l| grid.horizontal(l) == seg.horizontal)
        .collect();
    let m = seg.edges();
    let n = layers.len();
    let mut cost = vec![0_i64; m * n];
    for k in 0..m {
        let (t, c) = seg.edge(nx, k);
        let len = edge_len(grid, seg.horizontal, c);
        for (j, &l) in layers.iter().enumerate() {
            let d = (i64::from(cur.get(l, t)) + len) << TRACK_FRAC_BITS;
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
            let free = cap.length(l, t as sc_grid::Tile);
            cost[k * n + j] = HEIGHT_COST * l as i64
                + if d > free {
                    OVER_COST + (d - free).min(OVER_COST)
                } else {
                    d * 1000 / free.max(1)
                };
        }
    }
    // dp[k][j]: the least cost of edges 0..=k with edge k on layers[j]; the first and the last
    // edge also pay the stack from the lowest layer (pins and the runs it joins are low).
    let mut dp = vec![0_i64; m * n];
    let mut from = vec![0_usize; m * n];
    for j in 0..n {
        dp[j] = cost[j] + VIA_COST * layers[j] as i64;
    }
    for k in 1..m {
        for j in 0..n {
            let mut best = (i64::MAX, 0);
            for i in 0..n {
                let c = dp[(k - 1) * n + i] + VIA_COST * layers[i].abs_diff(layers[j]) as i64;
                if c < best.0 {
                    best = (c, i);
                }
            }
            dp[k * n + j] = best.0 + cost[k * n + j];
            from[k * n + j] = best.1;
        }
    }
    let mut j = (0..n)
        .min_by_key(|&j| (dp[(m - 1) * n + j] + VIA_COST * layers[j] as i64, j))
        .unwrap_or(0);
    let mut out = vec![0_u8; m];
    for k in (0..m).rev() {
        out[k] = u8::try_from(layers[j]).unwrap_or(u8::MAX);
        j = from[k * n + j];
    }
    out
}

/// Adds (or takes out) the demand of `seg` on `layers`.
fn put(grid: &RouteGrid, cur: &DemandMap, nx: usize, seg: &Seg, layers: &[u8], add: bool) {
    for (k, &l) in layers.iter().enumerate() {
        let (t, c) = seg.edge(nx, k);
        let len = edge_len(grid, seg.horizontal, c);
        if add {
            cur.add(usize::from(l), t, len);
        } else {
            cur.sub(usize::from(l), t, len);
        }
    }
}

/// Whether an edge of `seg` on `layers` is over its capacity on `cur`.
fn over(grid: &RouteGrid, cur: &DemandMap, nx: usize, seg: &Seg, layers: &[u8]) -> bool {
    let cap = grid.cap();
    layers.iter().enumerate().any(|(k, &l)| {
        let (t, _) = seg.edge(nx, k);
        #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
        let free = cap.length(usize::from(l), t as sc_grid::Tile);
        (i64::from(cur.get(usize::from(l), t)) << TRACK_FRAC_BITS) > free
    })
}

/// A net's runs and the layer of each of their edges.
struct Assigned {
    segs: Vec<Seg>,
    layers: Vec<Vec<u8>>,
}

/// Assigns the 2D routes of `plane` to layers: the maze routes of every net with a route, and
/// the demand they put on `cur`. `pin_layer` is the layer the pins are on (below 0: under the
/// lowest layer, the stack from there is left to the lengths).
pub(crate) fn assign(
    grid: &RouteGrid,
    plane: &Plane,
    pin_layer: i32,
    cur: &DemandMap,
) -> MazeStore {
    let (nx, _) = plane.side();
    let nets = plane.nets();
    let routed = |ni: usize| {
        let net = &nets[ni];
        net.npins > 0 && net.tps.iter().any(|t| t.route.len() > 1)
    };
    let mut all: Vec<Option<Assigned>> = (0..nets.len()).map(|_| None).collect();
    let assign_net = |ni: usize| {
        let segs = segments(plane, ni);
        let mut layers = Vec::with_capacity(segs.len());
        for s in &segs {
            let l = solve(grid, cur, nx, s);
            put(grid, cur, nx, s, &l, true);
            layers.push(l);
        }
        Assigned { segs, layers }
    };
    for (ni, slot) in all.iter_mut().enumerate() {
        if routed(ni) {
            *slot = Some(assign_net(ni));
        }
    }
    for _ in 0..ROUNDS {
        let mut changed = false;
        for (ni, slot) in all.iter_mut().enumerate() {
            let Some(a) = slot else { continue };
            if !a
                .segs
                .iter()
                .zip(&a.layers)
                .any(|(s, l)| over(grid, cur, nx, s, l))
            {
                continue;
            }
            for (s, l) in a.segs.iter().zip(&a.layers) {
                put(grid, cur, nx, s, l, false);
            }
            let fresh = assign_net(ni);
            changed |= fresh.layers != a.layers;
            *slot = Some(fresh);
        }
        if !changed {
            break;
        }
    }
    emit(plane, &all, pin_layer)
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
        for (s, layers) in a.segs.iter().zip(&a.layers) {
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
