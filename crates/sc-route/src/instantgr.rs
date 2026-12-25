//! The `instantgr` engine of `route.global`: the two routing stages of `InstantGR` (Xiao and
//! others, TCAD 2026) on a GPU, through the kernels of `sc-gpu`.
//!
//! The engine takes the trees of the estimate, merges the nodes of a tree that share a
//! `GCell`, orders the nets by the half-perimeter of their pins (largest first), packs them
//! into batches of nets whose trees share no `GCell` and routes the batches from the last to
//! the first on the device: every tree edge an L shape, the layers by the program over the
//! tree, against the demand of the batches before. The cost of the device is that of the ISPD
//! 2024 contest (Liang and others, ISPD 2024): wire length, vias and an exponential cost of
//! the demand over the capacity of an edge, with a via counted as demand on its layers.
//!
//! The second stage (`detours` of the settings) then takes the nets whose wires cross more
//! than 12 full edges, largest first, builds a detour graph for each (`detour.rs`) and routes
//! them again on the device, batch after batch, each against the demand of every other net.
//!
//! There is no CPU backend: without a device the engine is the error `RTE0053`.
//!
//! Not taken from the published router: the split of a net of more than 2000 pins, and the
//! choice among the access points of a pin (the view gives one point per pin). A net with a
//! tree node of more than 8 neighbours keeps its route of the first stage.

use sc_api::diag::Diagnostic;
use sc_gpu::{
    DetourNets, GpuError, PatternGrid, PatternNets, PatternRoutes, ROUTE_PER_PIN, Session,
};
use sc_grid::capacity::TRACK_FRAC_BITS;
use sc_kernel::{Job, try_map};

use crate::codes::{GPU_FAILED, GPU_NEEDED, NET_COUNT};
use crate::grid::{DemandMap, GIdx, RouteGrid};
use crate::maze::{GVia, for_wire_demand};
use crate::negotiate::{IterStat, MainEnd, MazeStore, NegotiationReport, Stop};
use crate::nthu::Engine;
use crate::pattern::GridRun;
use crate::router::PatternRouter;

mod detour;

/// The full edges a net may cross and keep its route of the first stage (the published
/// source).
const FULL_EDGES: i32 = 12;
/// The most nets of a batch of the second stage (the published source).
const DETOUR_BATCH: usize = 300_000;

/// The settings of the engine (knobs `route.global.instantgr_*`).
#[derive(Clone, Debug, PartialEq)]
pub struct InstantgrSettings {
    /// The weight of the overflow cost in `GCell` sides of wire: an edge at its capacity
    /// costs this much.
    pub overflow_tiles: f64,
    /// That weight per routing layer of the grid, where the layers differ; empty for
    /// `overflow_tiles` on every layer.
    pub layer_overflow_tiles: Vec<f64>,
    /// The cost of a via level in DBU of wire.
    pub via_dbu: f64,
    /// The device.
    pub device: usize,
    /// Whether the second stage runs: the nets on full edges again, over detour graphs.
    pub detours: bool,
}

/// A tree with one node per `GCell`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct CellTree {
    /// The `GCell`s of the nodes as `x * ny + y`, ascending.
    pub(crate) pos: Vec<i32>,
    /// The routing layer of the highest pin of each node, -1 for a node without a pin.
    pub(crate) layer: Vec<i32>,
    /// The neighbours of each node.
    pub(crate) adj: Vec<Vec<u32>>,
    /// The half-perimeter of the pins in `GCell`s.
    pub(crate) hpwl: i32,
}

fn find(par: &mut [u32], mut x: u32) -> u32 {
    while par[x as usize] != x {
        par[x as usize] = par[par[x as usize] as usize];
        x = par[x as usize];
    }
    x
}

fn int(v: usize) -> i32 {
    i32::try_from(v).unwrap_or(i32::MAX)
}

/// The tree of a net with the nodes of one `GCell` merged, and the edges that then close a
/// cycle dropped (the shortest edges are kept). The first `layers.len()` nodes are the pins,
/// on these layers. `None` for a net inside one `GCell`.
pub(crate) fn cell_tree(
    cells: &[(GIdx, GIdx)],
    edges: &[[u32; 2]],
    layers: &[u8],
    ny: usize,
) -> Option<CellTree> {
    let at = |c: (GIdx, GIdx)| int(usize::from(c.0) * ny + usize::from(c.1));
    let mut pos: Vec<i32> = cells.iter().map(|&c| at(c)).collect();
    pos.sort_unstable();
    pos.dedup();
    if pos.len() < 2 {
        return None;
    }
    let node = |c: (GIdx, GIdx)| u32::try_from(pos.binary_search(&at(c)).unwrap_or(0)).unwrap_or(0);
    let mut layer = vec![-1; pos.len()];
    let (mut lo, mut hi) = ((GIdx::MAX, GIdx::MAX), (0, 0));
    for (&c, &l) in cells.iter().zip(layers) {
        let at = &mut layer[node(c) as usize];
        *at = (*at).max(i32::from(l));
        lo = (lo.0.min(c.0), lo.1.min(c.1));
        hi = (hi.0.max(c.0), hi.1.max(c.1));
    }
    let mut list: Vec<(u32, u32, u32)> = Vec::with_capacity(edges.len());
    for e in edges {
        let (Some(&a), Some(&b)) = (cells.get(e[0] as usize), cells.get(e[1] as usize)) else {
            continue;
        };
        let (u, v) = (node(a), node(b));
        if u != v {
            let len = u32::from(a.0.abs_diff(b.0)) + u32::from(a.1.abs_diff(b.1));
            list.push((len, u.min(v), u.max(v)));
        }
    }
    list.sort_unstable();
    let mut par: Vec<u32> = (0..u32::try_from(pos.len()).unwrap_or(0)).collect();
    let mut adj = vec![Vec::new(); pos.len()];
    for &(_, u, v) in &list {
        let (pu, pv) = (find(&mut par, u), find(&mut par, v));
        if pu != pv {
            adj[u as usize].push(v);
            adj[v as usize].push(u);
            par[pu as usize] = pv;
        }
    }
    Some(CellTree {
        pos,
        layer,
        adj,
        hpwl: i32::from(hi.0.saturating_sub(lo.0)) + i32::from(hi.1.saturating_sub(lo.1)),
    })
}

/// A set of `GCell`s.
struct Marks(Vec<u64>);

impl Marks {
    fn get(&self, p: i32) -> bool {
        usize::try_from(p).is_ok_and(|p| self.0[p >> 6] >> (p & 63) & 1 != 0)
    }

    fn set(&mut self, p: i32) {
        if let Ok(p) = usize::try_from(p) {
            self.0[p >> 6] |= 1 << (p & 63);
        }
    }
}

/// The nodes of a tree and the corners of the L shapes of its edges.
fn tree_points(t: &CellTree, yn: i32, points: &mut Vec<i32>) {
    points.extend_from_slice(&t.pos);
    for (i, a) in t.adj.iter().enumerate() {
        let (xi, yi) = (t.pos[i] / yn, t.pos[i] % yn);
        for &j in a.iter().filter(|&&j| (j as usize) < i) {
            let (xj, yj) = (t.pos[j as usize] / yn, t.pos[j as usize] % yn);
            if xi != xj && yi != yj {
                points.push(xi * yn + yj);
                points.push(xj * yn + yi);
            }
        }
    }
}

/// The batches of the nets `order` (positions in `trees`): a net goes into the first batch
/// none of whose marked `GCell`s holds a node or a corner of its tree, and marks there both L
/// shapes of each of its edges and the `GCell`s beside its nodes and corners (the published
/// source marks those of the row below and of the columns beside, not of the row above).
pub(crate) fn batches(nx: usize, ny: usize, order: &[u32], trees: &[CellTree]) -> Vec<Vec<u32>> {
    let yn = int(ny);
    batches_of(nx, ny, order, trees, usize::MAX, |net, points| {
        tree_points(&trees[net as usize], yn, points);
    })
}

/// [`batches`] with the points of a net from `points_of` in place of the nodes and corners of
/// its tree, and at most `most` nets in a batch.
pub(crate) fn batches_of(
    nx: usize,
    ny: usize,
    order: &[u32],
    trees: &[CellTree],
    most: usize,
    points_of: impl Fn(u32, &mut Vec<i32>),
) -> Vec<Vec<u32>> {
    let words = nx * ny / 64 + 1;
    let (xn, yn) = (int(nx), int(ny));
    let mut out: Vec<Vec<u32>> = Vec::new();
    let mut seen: Vec<Marks> = Vec::new();
    let mut points: Vec<i32> = Vec::new();
    for &net in order {
        let t = &trees[net as usize];
        points.clear();
        points_of(net, &mut points);
        let b = (0..out.len())
            .find(|&b| out[b].len() < most && !points.iter().any(|&p| seen[b].get(p)))
            .unwrap_or_else(|| {
                out.push(Vec::new());
                seen.push(Marks(vec![0; words]));
                out.len() - 1
            });
        out[b].push(net);
        let m = &mut seen[b];
        for (i, a) in t.adj.iter().enumerate() {
            let (xi, yi) = (t.pos[i] / yn, t.pos[i] % yn);
            for &j in a.iter().filter(|&&j| (j as usize) < i) {
                let (xj, yj) = (t.pos[j as usize] / yn, t.pos[j as usize] % yn);
                for x in xi.min(xj)..=xi.max(xj) {
                    m.set(x * yn + yi);
                    m.set(x * yn + yj);
                }
                for y in yi.min(yj)..=yi.max(yj) {
                    m.set(xi * yn + y);
                    m.set(xj * yn + y);
                }
            }
        }
        for &p in &points {
            let (px, py) = (p / yn, p % yn);
            for (x, y) in [(px, py), (px - 1, py), (px + 1, py), (px, py - 1)] {
                if x >= 0 && x < xn && y >= 0 {
                    m.set(x * yn + y);
                }
            }
        }
    }
    out
}

/// The device layer of a node whose highest pin is on layer `pin` of the grid (-1 for none):
/// device layer 0 is layer `first`, a pin below it is on the lowest, a node without a pin on
/// layer `layers`.
fn device_layer(pin: i32, first: i32, layers: i32) -> i32 {
    if pin < 0 {
        layers
    } else {
        (pin - first).clamp(0, layers - 1)
    }
}

/// The nets of the device and which net of the router each is.
#[derive(Default)]
struct Flat {
    owner: Vec<u32>,
    pin_start: Vec<i32>,
    order: Vec<i32>,
    batch_start: Vec<u32>,
    node_start: Vec<i32>,
    nodes: Vec<i32>,
    parents: Vec<i32>,
}

impl Flat {
    /// The trees in the order of the batches, each depth first from its first node. Device
    /// layer 0 is layer `first` of the grid: a node with a pin is on the device layer of its
    /// pin (the lowest for a pin below it), any other on layer `layers`.
    fn new(
        owner: Vec<u32>,
        trees: &[CellTree],
        bat: &[Vec<u32>],
        plane: i32,
        first: i32,
        layers: i32,
        per_node: usize,
    ) -> Flat {
        let mut f = Flat {
            owner,
            pin_start: vec![0],
            batch_start: vec![0],
            node_start: vec![0],
            ..Flat::default()
        };
        for t in trees {
            // The slots of the route buffer: one per pin, and enough for the entries of a
            // node: 8 in the first stage; 16 in the second, where a tree node is up to 4
            // nodes of the route (the node or a mirror, the pin of a mirror, and two nodes
            // on the way from the parent), each a wire and a via stack.
            let pins = t.layer.iter().filter(|&&l| l >= 0).count();
            let slots = pins
                .max((per_node * t.pos.len() + 1).div_ceil(ROUTE_PER_PIN))
                .max(1);
            f.pin_start
                .push(f.pin_start[f.pin_start.len() - 1] + int(slots));
        }
        let mut stack: Vec<(u32, u32, i32)> = Vec::new();
        for b in bat {
            for &net in b {
                let t = &trees[net as usize];
                let base = f.nodes.len();
                stack.push((0, u32::MAX, -1));
                while let Some((x, par, par_idx)) = stack.pop() {
                    let idx = int(f.nodes.len() - base);
                    let pin = t.layer[x as usize];
                    let layer = device_layer(pin, first, layers);
                    f.nodes.push(t.pos[x as usize] + layer * plane);
                    f.parents.push(par_idx);
                    for &e in t.adj[x as usize].iter().rev() {
                        if e != par {
                            stack.push((e, x, idx));
                        }
                    }
                }
                f.order.push(int(net as usize));
                f.node_start.push(int(f.nodes.len()));
            }
            f.batch_start
                .push(u32::try_from(f.order.len()).unwrap_or(u32::MAX));
        }
        f
    }
}

/// The runs and vias of the route `r` of one net (pairs of device cells, without the count),
/// on the layers of the grid: device layer 0 is layer `first`. Runs of one layer and line that
/// overlap or touch become one.
pub(crate) fn wires_of(
    r: &[i32],
    nx: usize,
    ny: usize,
    first: usize,
    runs: &mut Vec<GridRun>,
    vias: &mut Vec<GVia>,
) {
    let plane = int(nx * ny);
    let yn = int(ny);
    let g = |v: i32| GIdx::try_from(v).unwrap_or(GIdx::MAX);
    let layer = |l: i32| u8::try_from(usize::try_from(l).unwrap_or(0) + first).unwrap_or(u8::MAX);
    for p in r.as_chunks::<2>().0 {
        let (la, lb) = (p[0] / plane, p[1] / plane);
        let (xa, ya) = (p[0] % plane / yn, p[0] % yn);
        let (xb, yb) = (p[1] % plane / yn, p[1] % yn);
        if la != lb {
            for l in la.min(lb)..la.max(lb) {
                vias.push(GVia {
                    layer: layer(l),
                    x: g(xa),
                    y: g(ya),
                });
            }
        } else if ya == yb && xa != xb {
            runs.push(GridRun {
                layer: layer(la),
                line: g(ya),
                lo: g(xa.min(xb)),
                hi: g(xa.max(xb)),
            });
        } else if xa == xb && ya != yb {
            runs.push(GridRun {
                layer: layer(la),
                line: g(xa),
                lo: g(ya.min(yb)),
                hi: g(ya.max(yb)),
            });
        }
    }
    runs.sort_unstable();
    let mut w = 0;
    for i in 0..runs.len() {
        let r = runs[i];
        if w > 0
            && runs[w - 1].layer == r.layer
            && runs[w - 1].line == r.line
            && r.lo <= runs[w - 1].hi
        {
            runs[w - 1].hi = runs[w - 1].hi.max(r.hi);
        } else {
            runs[w] = r;
            w += 1;
        }
    }
    runs.truncate(w);
    vias.sort_unstable();
    vias.dedup();
}

fn gpu_error(e: &GpuError) -> Diagnostic {
    match e {
        GpuError::NoKernels | GpuError::NoDevice(_) => Diagnostic::new(
            GPU_NEEDED,
            format!("the instantgr engine of `route.global.engine` needs a GPU: {e}"),
        ),
        GpuError::Invalid(_) | GpuError::Driver(_) => {
            Diagnostic::new(GPU_FAILED, format!("the instantgr engine failed: {e}"))
        }
    }
}

/// The grid of the device: the layers from `first` on.
struct DeviceGrid {
    first: usize,
    layers: usize,
    x_len: Vec<i32>,
    y_len: Vec<i32>,
    capacity: Vec<f32>,
    /// The side of a `GCell` in DBU that the costs are counted in.
    tile: f64,
}

#[allow(
    clippy::cast_precision_loss,
    reason = "track counts and lengths far below 2^24 and 2^52"
)]
fn device_grid(grid: &RouteGrid) -> Result<DeviceGrid, Diagnostic> {
    let tiles = grid.tiles();
    let (nx, ny) = (tiles.nx(), tiles.ny());
    let cap = grid.cap();
    let tracks = |l: usize, i: usize, j: usize| {
        cap.tracks(l, u32::try_from(tiles.index(i, j)).unwrap_or(u32::MAX))
    };
    // A layer without a track anywhere holds no wire: the device starts above the lowest ones.
    let free = |l: usize| (0..ny).any(|j| (0..nx).any(|i| tracks(l, i, j) > 0));
    let first = (0..grid.layers()).find(|&l| free(l)).unwrap_or(0);
    let layers = grid.layers() - first;
    if layers == 0 || layers > sc_gpu::MAX_LAYERS {
        return Err(Diagnostic::new(
            GPU_FAILED,
            format!(
                "the instantgr engine routes on 1 to {} layers; the grid has {layers} with a track",
                sc_gpu::MAX_LAYERS
            ),
        ));
    }
    if (first + 1..grid.layers()).any(|l| grid.horizontal(l) == grid.horizontal(l - 1)) {
        return Err(Diagnostic::new(
            GPU_FAILED,
            "the instantgr engine needs layers that alternate their direction",
        ));
    }
    let [ax, ay] = tiles.axis();
    let mid = |a: &sc_grid::tiles::Axis, c: usize| {
        i32::try_from(i64::midpoint(a.len(c), a.len(c + 1))).unwrap_or(i32::MAX)
    };
    let mut capacity = vec![0.0_f32; layers * nx * ny];
    let unit = (1_u32 << TRACK_FRAC_BITS) as f32;
    for l in 0..layers {
        let along_x = grid.horizontal(first + l);
        for i in 0..nx {
            for j in 0..ny {
                // The edge to the next cell is held by that cell in the grid of the router.
                let (ni, nj) = if along_x { (i + 1, j) } else { (i, j + 1) };
                if ni < nx && nj < ny {
                    capacity[(l * nx + i) * ny + j] = tracks(first + l, ni, nj) as f32 / unit;
                }
            }
        }
    }
    Ok(DeviceGrid {
        first,
        layers,
        x_len: (0..nx - 1).map(|c| mid(ax, c)).collect(),
        y_len: (0..ny - 1).map(|c| mid(ay, c)).collect(),
        capacity,
        tile: ax.len(0).min(ay.len(0)).max(1) as f64,
    })
}

/// Routes the trees on the device: the batches of the first stage, the nets of the device
/// and their routes.
fn device_routes(
    s: &InstantgrSettings,
    owner: Vec<u32>,
    trees: &[CellTree],
    grid: &PatternGrid<'_>,
    dev: &DeviceGrid,
    job: &Job,
) -> Result<(Flat, PatternRoutes), Diagnostic> {
    let (nx, ny) = (grid.nx, grid.ny);
    let mut order: Vec<u32> = (0..u32::try_from(trees.len()).unwrap_or(0)).collect();
    order.sort_by_key(|&n| (std::cmp::Reverse(trees[n as usize].hpwl), n));
    let mut bat = batches(nx, ny, &order, trees);
    bat.reverse();
    let flat = Flat::new(
        owner,
        trees,
        &bat,
        int(nx * ny),
        int(dev.first),
        int(dev.layers),
        if s.detours { 16 } else { 8 },
    );
    job.charge(flat.nodes.len() as u64)?;
    if flat.order.is_empty() {
        let none = PatternRoutes {
            routes: Vec::new(),
            wire_length: 0.0,
            overflow_cost: 0.0,
            vias: 0,
        };
        return Ok((flat, none));
    }
    let mut session = Session::open(
        s.device,
        grid,
        &PatternNets {
            pin_start: &flat.pin_start,
            order: &flat.order,
            batch_start: &flat.batch_start,
            node_start: &flat.node_start,
            nodes: &flat.nodes,
            parents: &flat.parents,
        },
    )
    .map_err(|e| gpu_error(&e))?;
    session.pattern().map_err(|e| gpu_error(&e))?;
    if s.detours {
        detours(&mut session, trees, (nx, ny), dev, job)?;
    }
    let routed = session.finish().map_err(|e| gpu_error(&e))?;
    Ok((flat, routed))
}

/// The second stage: the nets of `trees` on full edges again, over their detour graphs.
fn detours(
    session: &mut Session,
    trees: &[CellTree],
    (nx, ny): (usize, usize),
    dev: &DeviceGrid,
    job: &Job,
) -> Result<(), Diagnostic> {
    let c = session
        .congestion(0, FULL_EDGES)
        .map_err(|e| gpu_error(&e))?;
    let view = detour::View::new(&c.worst, nx, ny);
    let mut over: Vec<u32> = (0..u32::try_from(trees.len()).unwrap_or(0))
        .filter(|&n| {
            c.over.get(n as usize) == Some(&1)
                && trees[n as usize]
                    .adj
                    .iter()
                    .all(|a| a.len() <= sc_gpu::MAX_SLOTS)
        })
        .collect();
    over.sort_by_key(|&n| (std::cmp::Reverse(trees[n as usize].hpwl), n));
    let (first, layers) = (int(dev.first), int(dev.layers));
    let dags = try_map(&over, |_, &n| {
        let t = &trees[n as usize];
        let layer: Vec<i32> = t
            .layer
            .iter()
            .map(|&pin| device_layer(pin, first, layers))
            .collect();
        Ok(detour::dag(
            &detour::Tree {
                pos: &t.pos,
                layer: &layer,
                adj: &t.adj,
            },
            &view,
            nx,
            ny,
            dev.layers,
        ))
    })?;
    job.charge(dags.iter().map(|d| d.nodes.len() as u64).sum())?;
    // The position of each net in `over`, for its graph.
    let mut at = vec![u32::MAX; trees.len()];
    for (k, &n) in over.iter().enumerate() {
        at[n as usize] = u32::try_from(k).unwrap_or(u32::MAX);
    }
    let bat = batches_of(nx, ny, &over, trees, DETOUR_BATCH, |net, points| {
        points.extend_from_slice(&dags[at[net as usize] as usize].points);
    });
    let mut nets: Vec<i32> = Vec::new();
    let mut node_start: Vec<i32> = Vec::new();
    let mut flat = detour::Dag::default();
    for b in bat.iter().rev() {
        nets.clear();
        node_start.clear();
        node_start.push(0);
        flat.nodes.clear();
        flat.slots.clear();
        flat.par_start.clear();
        flat.par_start.push(0);
        flat.parents.clear();
        flat.par_slot.clear();
        for &n in b {
            let d = &dags[at[n as usize] as usize];
            let links = int(flat.parents.len());
            nets.push(int(n as usize));
            flat.nodes.extend_from_slice(&d.nodes);
            flat.slots.extend_from_slice(&d.slots);
            flat.par_start
                .extend(d.par_start[1..].iter().map(|&p| p + links));
            flat.parents.extend_from_slice(&d.parents);
            flat.par_slot.extend_from_slice(&d.par_slot);
            node_start.push(int(flat.nodes.len()));
        }
        session
            .detour(&DetourNets {
                nets: &nets,
                node_start: &node_start,
                nodes: &flat.nodes,
                slots: &flat.slots,
                parent_start: &flat.par_start,
                parents: &flat.parents,
                parent_slot: &flat.par_slot,
            })
            .map_err(|e| gpu_error(&e))?;
    }
    Ok(())
}

impl PatternRouter {
    /// The trees of the nets with more than one `GCell`, and the net of each. The pins are on
    /// the layers given to the router, else all on its pin layer.
    fn cell_trees(&self) -> Result<(Vec<u32>, Vec<CellTree>), Diagnostic> {
        let ny = self.p.grid.tiles().ny();
        let (mut owner, mut trees) = (Vec::new(), Vec::new());
        let mut cells = Vec::new();
        let given = self.pin_layers.as_ref();
        if given.is_some_and(|(start, layer)| {
            start.len() != self.nets + 1 || start.last().map(|&e| e as usize) != Some(layer.len())
        }) {
            return Err(Diagnostic::new(
                GPU_FAILED,
                "the pin layers given to the router do not match its nets",
            ));
        }
        let on_pin_layer = u8::try_from(self.p.pin_layer.max(0)).unwrap_or(0);
        let mut same: Vec<u8> = Vec::new();
        for net in 0..self.nets {
            let t = self.with_first(net, &mut cells, |t, _| {
                let layers = if let Some((start, layer)) = given {
                    let (a, b) = (start[net] as usize, start[net + 1] as usize);
                    layer.get(a..b).filter(|l| l.len() == t.pins)
                } else {
                    same.clear();
                    same.resize(t.pins, on_pin_layer);
                    Some(same.as_slice())
                };
                layers.map(|l| cell_tree(t.cells, t.edges, l, ny))
            });
            let Some(t) = t else {
                return Err(Diagnostic::new(
                    GPU_FAILED,
                    format!(
                        "the pin layers given to the router do not match the pins of net {net}"
                    ),
                ));
            };
            if let Some(t) = t {
                owner.push(u32::try_from(net).unwrap_or(u32::MAX));
                trees.push(t);
            }
        }
        Ok((owner, trees))
    }

    /// Routes every net on the device and keeps the routes as the maze routes of the router.
    ///
    /// # Errors
    /// `RTE0053` without a device or a build with kernels, `RTE0054` for a grid the kernels
    /// cannot take or an error of the device, a spent budget or a cancel.
    pub(crate) fn negotiate_instantgr(&mut self, job: &Job) -> Result<(), Diagnostic> {
        if self.stages.start_refine {
            return Err(Diagnostic::new(
                NET_COUNT,
                "the instantgr engine has one stage and cannot start at the refinement stage",
            ));
        }
        let s = self.p.negotiation.instantgr.clone();
        let (before, _) = self.scan(None)?;
        let grid = &self.p.grid;
        let (nx, ny) = (grid.tiles().nx(), grid.tiles().ny());
        if nx < 2 || ny < 2 {
            return Err(Diagnostic::new(
                GPU_FAILED,
                "the instantgr engine needs a grid of at least 2 by 2 GCells",
            ));
        }
        let dev = device_grid(grid)?;
        let weights = if s.layer_overflow_tiles.is_empty() {
            vec![s.overflow_tiles; grid.layers()]
        } else if s.layer_overflow_tiles.len() == grid.layers() {
            s.layer_overflow_tiles.clone()
        } else {
            return Err(Diagnostic::new(
                GPU_FAILED,
                format!(
                    "the instantgr engine has {} overflow weights for {} layers",
                    s.layer_overflow_tiles.len(),
                    grid.layers()
                ),
            ));
        };
        let (owner, trees) = self.cell_trees()?;
        let first_along_x = grid.horizontal(dev.first);
        let (flat, routed) = device_routes(
            &s,
            owner,
            &trees,
            &PatternGrid {
                layers: dev.layers,
                nx,
                ny,
                first_along_x,
                unit_wire: 1.0 / dev.tile,
                unit_via: s.via_dbu / dev.tile,
                overflow_weight: &weights[dev.first..],
                x_len: &dev.x_len,
                y_len: &dev.y_len,
                capacity: &dev.capacity,
            },
            &dev,
            job,
        )?;
        self.store_device_routes(&flat, &trees, &routed, dev.first)?;
        let (scan, _) = self.scan(None)?;
        let vias = self.totals()?.vias;
        let stat = |iteration: u32, s: &crate::negotiate::Scan, vias: u64| IterStat {
            iteration,
            overflow: s.overflow,
            overflowed: s.overflowed,
            max_overflow: s.max,
            demand: s.demand,
            vias,
            ..IterStat::default()
        };
        let clean = scan.overflowed == 0;
        self.report = Some(NegotiationReport {
            iterations: vec![stat(0, &before, 0), stat(1, &scan, vias)],
            best: 1,
            stop: if clean { Stop::Clean } else { Stop::Bound },
            main_end: if clean { None } else { Some(MainEnd::Bound) },
            engine: Engine::Instantgr,
        });
        Ok(())
    }

    /// Keeps the routes of the device as the maze routes and counts their demand. A pin below
    /// the first layer of the device gets the vias from its layer up to it.
    fn store_device_routes(
        &mut self,
        flat: &Flat,
        trees: &[CellTree],
        routed: &PatternRoutes,
        first: usize,
    ) -> Result<(), Diagnostic> {
        let grid = &self.p.grid;
        let (nx, ny) = (grid.tiles().nx(), grid.tiles().ny());
        let yn = int(ny);
        let mut store = MazeStore::default();
        let cur = DemandMap::new(grid.layers(), grid.tiles().len());
        let (mut runs, mut vias) = (Vec::new(), Vec::new());
        for (n, (&net, t)) in flat.owner.iter().zip(trees).enumerate() {
            let at = usize::try_from(flat.pin_start[n]).unwrap_or(0) * ROUTE_PER_PIN;
            let used = usize::try_from(routed.routes[at]).unwrap_or(1).max(1);
            runs.clear();
            vias.clear();
            for (&p, &pin) in t.pos.iter().zip(&t.layer) {
                let Ok(below) = usize::try_from(pin) else {
                    continue;
                };
                for l in below..first {
                    vias.push(GVia {
                        layer: u8::try_from(l).unwrap_or(u8::MAX),
                        x: GIdx::try_from(p / yn).unwrap_or(GIdx::MAX),
                        y: GIdx::try_from(p % yn).unwrap_or(GIdx::MAX),
                    });
                }
            }
            wires_of(
                &routed.routes[at + 1..at + used],
                nx,
                ny,
                first,
                &mut runs,
                &mut vias,
            );
            for_wire_demand(grid, &runs, |l, tile, len| cur.add(l, tile, len));
            store.push(net, &runs, &vias);
        }
        cur.check()?;
        self.maze = store;
        self.cur = cur;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
