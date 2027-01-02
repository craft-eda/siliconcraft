//! The engine: [`PlacedView`] (of `sc-grid`), the [`GlobalRouter`] trait and its first implementation,
//! [`PatternRouter`], the routing estimate.
//!
//! **Passes.**
//! 1. Every net gets its tree ([`TopologySource`]) and is routed with L shapes against the
//!    start costs, which depend on the capacity only ([`DpCtx::demand`] `None`). A net's
//!    first-pass route is then a pure function of its pins and the capacity, and the
//!    first-pass demand `D1` is the integer sum of all of them. Parallel over chunks of nets.
//! 2. The nets whose first-pass route crosses a `GCell` and layer that `D1` overflows (demand
//!    above the free track length), the set `R`, are ripped up and routed again with L and,
//!    with `z`, Z shapes against the current demand, one at a time in the fixed order (box
//!    half-perimeter in `GCell`s, then net index), starting from `D1`.
//!
//! **Determinism.** The second pass runs in batches: a batch is a run of nets of `R` in order
//! whose boxes are disjoint from each other and from every earlier net not yet routed (tested
//! on a bitmap of blocks of [`BLOCK`] by [`BLOCK`] `GCell`s, within a window of [`WINDOW`]
//! nets by default). A net reads and writes the demand inside its box only, so a batch routed in parallel
//! gives the same demand and routes as routing its nets one by one in order. Batch formation
//! reads no thread count. All demand is integer, added and taken atomically, so every result is
//! the same at any thread count.
//!
//! **Incremental update** ([`GlobalRouter::reroute`] in [`Mode::Estimate`]): the dirty nets'
//! first-pass demand is taken out of `D1`, they are routed again against the start costs and
//! added back; then `R` is found again and the second pass replayed over all of it from `D1`.
//! The state is then bit-identical to a full estimate on the same placement, whatever moves led
//! there. Finding `R` reads every first-pass route (parallel); the replay costs the nets of `R`.
//!
//! **Memory** (the bound the code keeps): the two demand maps, `D1` and the current demand, 4
//! bytes each per `GCell` and layer; per net 4 bytes of node offset, 4 of edge offset and 4 of
//! pin count; per tree node 8 bytes (the DBU point; the tree is kept so that a dirty net's old
//! demand can be taken out after its pins moved); per tree edge 8 bytes of edge and 6 of route
//! record; per net of `R` 4 bytes of offset and 6 per tree edge of its second route. Working
//! memory: per running task one [`Scratch`] (grows to `12 n L + 14 e L + 4 e (L^2 + 1)` bytes
//! for the largest net of the task, `n` nodes, `e` edges, `L` layers) and the tree of the net
//! being built; the second pass adds the block bitmap and its batch's records.

#![allow(
    clippy::many_single_char_names,
    reason = "short names for nets, chunks, layers and tiles"
)]

use std::collections::VecDeque;

use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_core::geom::Point;
use craft_kernel::{Job, sort_by_key, try_map};

use crate::codes::NET_COUNT;
use crate::cost::CostModel;
use crate::grid::{DemandMap, GIdx, RouteGrid};
use crate::maze::{GVia, wire_lengths};
use crate::negotiate::{MazeStore, Negotiation, NegotiationReport};
use crate::pattern::{
    DpCtx, EdgeRec, GridRun, LayerAssign, LengthWork, NetLengths, NetTree, OwnDemand, Scratch,
    for_demand, net_lengths, pattern_wires,
};
use crate::topology::TopologySource;
pub use sc_grid::congestion::PlacedView;

/// The nets per chunk of the first pass. A data partition, not derived from the thread count.
pub const NET_GRAIN: usize = 1024;

/// The side of a block of the batch bitmap of the pattern rip-up pass, in `GCell`s.
pub const BLOCK: usize = 8;

/// The nets of `R` a batch is formed from, by default.
pub const WINDOW: usize = 512;

/// The nets per task inside a batch.
pub(crate) const BATCH_GRAIN: usize = 16;

/// Forms batches of positions `0..n` of a fixed order: a batch is a run of positions in order,
/// within a window of the next `window` pending ones, whose boxes (in blocks of `block` by
/// `block` `GCell`s) are disjoint from each other and from the box of every earlier pending
/// position, so a batch equals routing its positions one by one in the order, at any window.
/// Positions that do not fit stay pending, in order. Reads no thread count.
pub(crate) struct Batcher {
    block: usize,
    bx: usize,
    used: Vec<bool>,
    marked: Vec<usize>,
    pending: VecDeque<usize>,
    deferred: Vec<usize>,
}

impl Batcher {
    pub(crate) fn new(grid: &RouteGrid, n: usize, block: usize) -> Batcher {
        let g = grid.tiles();
        let block = block.max(1);
        let (bx, by) = (g.nx().div_ceil(block), g.ny().div_ceil(block));
        Batcher {
            block,
            bx,
            used: vec![false; bx * by],
            marked: Vec::new(),
            pending: (0..n).collect(),
            deferred: Vec::new(),
        }
    }

    /// The next batch into `batch` (cleared first); false when no position is left.
    /// `boxes(k)` gives the lowest and highest `GCell` of position `k`.
    pub(crate) fn next(
        &mut self,
        boxes: impl Fn(usize) -> ((GIdx, GIdx), (GIdx, GIdx)),
        window: usize,
        batch: &mut Vec<usize>,
    ) -> bool {
        batch.clear();
        self.deferred.clear();
        if self.pending.is_empty() {
            return false;
        }
        let (bx, block) = (self.bx, self.block);
        for _ in 0..window.max(1) {
            let Some(k) = self.pending.pop_front() else {
                break;
            };
            let (lo, hi) = boxes(k);
            let (i0, i1) = (usize::from(lo.0) / block, usize::from(hi.0) / block);
            let (j0, j1) = (usize::from(lo.1) / block, usize::from(hi.1) / block);
            let free = (j0..=j1).all(|j| (i0..=i1).all(|i| !self.used[j * bx + i]));
            for j in j0..=j1 {
                for i in i0..=i1 {
                    if !self.used[j * bx + i] {
                        self.used[j * bx + i] = true;
                        self.marked.push(j * bx + i);
                    }
                }
            }
            if free {
                batch.push(k);
            } else {
                self.deferred.push(k);
            }
        }
        for &k in self.deferred.iter().rev() {
            self.pending.push_front(k);
        }
        for &m in &self.marked {
            self.used[m] = false;
        }
        self.marked.clear();
        true
    }
}

/// What a reroute does with the dirty nets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Pattern routing only, with the exact replay of the rip-up pass.
    Estimate,
    /// The estimate, then rip-up and reroute by maze under negotiated congestion
    /// ([`crate::negotiate`]) until no overflow is left or a bound is reached.
    Full,
}

/// A routing engine kept alive across placement and netlist moves.
///
/// The determinism contract: after any sequence of calls the state equals the state of one
/// full estimate on the final placement, at any thread count.
pub trait GlobalRouter {
    /// Routes the `dirty` nets again after their pins moved, and returns the nets whose final
    /// route changed, ascending. The first call (or a call on a router that has routed nothing)
    /// routes every net.
    ///
    /// # Errors
    /// `RTE0008` when a dirty net or the net count of the view does not match the router's;
    /// the errors of routing (`RTE0004`, `RTE0005`), a spent budget or a cancel.
    fn reroute(
        &mut self,
        view: &dyn PlacedView,
        dirty: &[u32],
        mode: Mode,
        job: &Job,
    ) -> Result<Vec<u32>, Diagnostic>;
}

/// The trees and first-pass routes of a chunk of nets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Chunk {
    /// Per net: node offset, edge offset (`n + 1` each) and pin count.
    node_off: Vec<u32>,
    edge_off: Vec<u32>,
    pins: Vec<u32>,
    nodes: Vec<Point>,
    edges: Vec<[u32; 2]>,
    rec: Vec<EdgeRec>,
}

impl Chunk {
    fn net(&self, k: usize) -> (&[Point], &[[u32; 2]], &[EdgeRec], usize) {
        let (n0, n1) = (self.node_off[k] as usize, self.node_off[k + 1] as usize);
        let (e0, e1) = (self.edge_off[k] as usize, self.edge_off[k + 1] as usize);
        (
            &self.nodes[n0..n1],
            &self.edges[e0..e1],
            &self.rec[e0..e1],
            self.pins[k] as usize,
        )
    }

    fn start() -> Chunk {
        Chunk {
            node_off: vec![0],
            edge_off: vec![0],
            ..Chunk::default()
        }
    }

    fn push(&mut self, nodes: &[Point], edges: &[[u32; 2]], rec: &[EdgeRec], pins: usize) {
        self.nodes.extend_from_slice(nodes);
        self.edges.extend_from_slice(edges);
        self.rec.extend_from_slice(rec);
        self.node_off.push(off32(self.nodes.len()));
        self.edge_off.push(off32(self.edges.len()));
        self.pins.push(off32(pins));
    }
}

fn off32(v: usize) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

/// The second-pass routes: the nets of `R` in routing order and their records.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Pass2 {
    nets: Vec<u32>,
    off: Vec<u32>,
    rec: Vec<EdgeRec>,
    /// `(net, position in nets)`, by net.
    by_net: Vec<(u32, u32)>,
}

impl Pass2 {
    fn get(&self, net: u32) -> Option<&[EdgeRec]> {
        let k = self.by_net.binary_search_by_key(&net, |x| x.0).ok()?;
        let p = self.by_net[k].1 as usize;
        Some(&self.rec[self.off[p] as usize..self.off[p + 1] as usize])
    }
}

/// The per-layer totals of the final routes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Totals {
    /// Wire length per layer in DBU ([`NetLengths::length`]).
    pub length: Vec<u64>,
    /// The length of the routes between `GCell` centres in DBU ([`NetLengths::grid`]): the
    /// length a global router that keeps `GCell` coordinates only measures.
    pub grid_length: u64,
    /// The straight runs of the routes on the grid ([`NetLengths::runs`]).
    pub runs: u64,
    /// Via levels.
    pub vias: u64,
    /// Via levels per layer ([`NetLengths::via_layers`]); the sum is `vias`.
    pub via_layers: Vec<u64>,
    /// Tree edges.
    pub edges: u64,
    /// Nets with at least one tree edge.
    pub routed: u64,
}

/// A fingerprint of a router: `D1`, the current demand, the nets of `R` in order, the
/// first-pass and the second-pass records, and the maze routes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    /// `D1`, layer by layer.
    pub d1: Vec<u32>,
    /// The current demand, layer by layer.
    pub cur: Vec<u32>,
    /// The nets of `R` in routing order.
    pub ripped: Vec<u32>,
    /// The first-pass records.
    pub first: Vec<EdgeRec>,
    /// The second-pass records.
    pub second: Vec<EdgeRec>,
    /// The maze-routed nets, ascending, their runs and their vias.
    pub maze: (Vec<u32>, Vec<GridRun>, Vec<GVia>),
}

/// Which nets the rip-up pass routes, and against what demand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Schedule {
    /// The nets that cross an overflowed edge after the first pass, against the first-pass
    /// demand of all the others.
    #[default]
    TwoPass,
    /// Every net, against the demand of the nets routed before it alone, as `InstantGR` orders
    /// its pattern routing (Xiao and others, TCAD 2026): the first pass gives the trees only.
    Live,
}

impl Schedule {
    /// The schedule a value of `route.estimate.schedule` names (`live`, else two passes).
    #[must_use]
    pub fn from_knob(v: &str) -> Schedule {
        if v == "live" {
            Schedule::Live
        } else {
            Schedule::TwoPass
        }
    }
}

/// The route of one net of [`PatternRouter::route_one`], in the form of a stored global route.
#[derive(Clone, Debug, Default)]
pub struct OneRoute {
    /// The wires.
    pub wires: Vec<crate::groute::GWire>,
    /// The vias.
    pub vias: Vec<crate::groute::GViaRow>,
    /// The `GCell` of each pin, sorted, without repeats.
    pub cells: Vec<(u16, u16)>,
}

/// The settings of a [`PatternRouter`].
pub struct RouterParts {
    /// The grid and capacity.
    pub grid: RouteGrid,
    /// The cost model.
    pub cost: Box<dyn CostModel>,
    /// The tree builder.
    pub topology: Box<dyn TopologySource>,
    /// The layer assignment.
    pub assign: Box<dyn LayerAssign>,
    /// The layer of the pins as an index into the routing layers (below 0 under the lowest).
    pub pin_layer: i32,
    /// Whether the rip-up pass tries Z shapes.
    pub z: bool,
    /// The nets of `R` a batch of the rip-up pass is formed from ([`WINDOW`] by default). It
    /// sets how much runs in parallel, never the result: 1 routes the nets one by one.
    pub window: usize,
    /// The schedule of the rip-up pass.
    pub schedule: Schedule,
    /// The settings of rip-up and reroute by maze ([`Mode::Full`]).
    pub negotiation: Negotiation,
}

/// The routing estimate of the module docs.
pub struct PatternRouter {
    pub(crate) p: RouterParts,
    pub(crate) nets: usize,
    chunks: Vec<Chunk>,
    d1: DemandMap,
    pub(crate) cur: DemandMap,
    pass2: Pass2,
    built: bool,
    /// The maze routes of [`Mode::Full`], which replace the pattern routes of their nets.
    pub(crate) maze: MazeStore,
    /// The report of the last rip-up and reroute.
    pub(crate) report: Option<NegotiationReport>,
    /// Which stages the next rip-up and reroute runs.
    pub(crate) stages: StageRun,
    /// The maze routes of each net taken by the stages so far, per net, as the margin of its box.
    pub(crate) tries: Vec<u8>,
    /// The layer of each pin where the view has pins on several layers
    /// ([`PatternRouter::set_pin_layers`]): the first pin of each net and the pin count at
    /// the end, and the layers.
    pub(crate) pin_layers: Option<(Vec<u32>, Vec<u8>)>,
}

/// The stage at which a rip-up and reroute starts and ends: the main stage, then the refinement
/// stage ([`crate::negotiate`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Pattern routing: the estimate.
    Initial,
    /// The main stage of rip-up and reroute.
    Main,
    /// The refinement stage.
    Refine,
}

/// The first and last stage of the next rip-up and reroute (default: main to refinement).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StageRun {
    pub(crate) start_refine: bool,
    pub(crate) end_after_main: bool,
    /// Start from the margin counts the router holds (a staged run), not from none.
    pub(crate) keep_tries: bool,
}

/// A net of `R` with its order key and `GCell` box.
#[derive(Clone, Copy, Debug)]
struct Ripped {
    key: (u32, u32),
    lo: (GIdx, GIdx),
    hi: (GIdx, GIdx),
}

impl PatternRouter {
    /// A router that has routed nothing.
    #[must_use]
    pub fn new(p: RouterParts) -> PatternRouter {
        let (nl, nt) = (p.grid.layers(), p.grid.tiles().len());
        PatternRouter {
            p,
            nets: 0,
            chunks: Vec::new(),
            d1: DemandMap::new(nl, nt),
            cur: DemandMap::new(nl, nt),
            pass2: Pass2::default(),
            built: false,
            maze: MazeStore::default(),
            report: None,
            stages: StageRun {
                start_refine: false,
                end_after_main: false,
                keep_tries: false,
            },
            tries: Vec::new(),
            pin_layers: None,
        }
    }

    /// Runs the stages from `from` (`Main` or `Refine`) to `to` (`Main` or `Refine`) of rip-up
    /// and reroute on the routes the router holds (after [`PatternRouter::estimate`] or
    /// [`PatternRouter::load_routes`]) and returns their report. `route_with` is `Main` to
    /// `Refine` after the estimate. When the main stage ends, `main_end` is called once with the
    /// maze routes of the state it keeps (the best so far) and the margin counts; it is not
    /// called when the run ends clean first or starts at `Refine`.
    ///
    /// # Errors
    /// As [`PatternRouter::estimate`]; `RTE0008` when `from` is after `to` or is `Initial`.
    pub fn route_stages(
        &mut self,
        job: &Job,
        live: &Live,
        from: Stage,
        to: Stage,
        main_end: &mut dyn FnMut(&MazeStore, &[u8]),
    ) -> Result<NegotiationReport, Diagnostic> {
        if from == Stage::Initial
            || to == Stage::Initial
            || (from == Stage::Refine && to == Stage::Main)
        {
            return Err(Diagnostic::new(
                NET_COUNT,
                "the stages of rip-up and reroute run from main or refine to main or refine, in order",
            ));
        }
        self.stages = StageRun {
            start_refine: from == Stage::Refine,
            end_after_main: to == Stage::Main,
            keep_tries: true,
        };
        let r = self.negotiate(job, live, main_end);
        self.stages = StageRun {
            start_refine: false,
            end_after_main: false,
            keep_tries: false,
        };
        r?;
        Ok(self.report.clone().unwrap_or(NegotiationReport {
            iterations: Vec::new(),
            best: 0,
            stop: crate::negotiate::Stop::Clean,
            main_end: None,
            engine: crate::nthu::Engine::Maze,
        }))
    }

    /// Replaces the maze routes with `routes` (after [`PatternRouter::estimate`], which gives
    /// the pins) and the demand with the demand of the routes; a net that `routes` lacks keeps
    /// its pattern route. `tries` is [`PatternRouter::tries`] of the router the routes were saved
    /// from, empty for none. The nets of `routes` are routed by maze from then on.
    pub fn load_routes(&mut self, routes: MazeStore, tries: &[u8]) {
        let (nl, nt) = (self.p.grid.layers(), self.p.grid.tiles().len());
        self.cur = DemandMap::new(nl, nt);
        let mut legs = Vec::new();
        for net in 0..self.nets {
            if let Some((runs, _)) = routes.get(off32(net)) {
                crate::maze::for_wire_demand(&self.p.grid, runs, |l, t, len| {
                    self.cur.add(l, t, len);
                });
            } else {
                self.with_route(net, |tree, recs| {
                    for_demand(&self.p.grid, tree, recs, &mut legs, |l, t, len| {
                        self.cur.add(l, t, len);
                    });
                });
            }
        }
        self.maze = routes;
        self.tries = if tries.len() == self.nets {
            tries.to_vec()
        } else {
            vec![0; self.nets]
        };
        self.report = None;
    }

    /// The count of maze routes of each net, which sets the margin of its search box.
    #[must_use]
    pub fn tries(&self) -> &[u8] {
        &self.tries
    }

    /// The report of the last rip-up and reroute by maze, if one ran since the last estimate.
    #[must_use]
    pub fn negotiation(&self) -> Option<&NegotiationReport> {
        self.report.as_ref()
    }

    /// The nets routed by maze, ascending.
    #[must_use]
    pub fn maze_nets(&self) -> &[u32] {
        self.maze.nets()
    }

    /// The `GCell`s of the pins of `net`, in pin order, into `out` (cleared first).
    pub fn pin_cells(&self, net: usize, out: &mut Vec<(GIdx, GIdx)>) {
        out.clear();
        let ch = &self.chunks[net / NET_GRAIN];
        let (n, _, _, p) = ch.net(net % NET_GRAIN);
        out.extend(
            n[..p.min(n.len())]
                .iter()
                .map(|&q| self.p.grid.cell(q, 0).unwrap_or((0, 0))),
        );
    }

    /// The final route of `net` as `GCell` wires and vias (sorted, without repeats), the form of
    /// a stored global route: the maze route, or the pattern route by [`pattern_wires`].
    pub fn wires(&self, net: usize, runs: &mut Vec<GridRun>, vias: &mut Vec<GVia>) {
        self.wires_in(&self.maze, net, runs, vias);
    }

    /// [`PatternRouter::wires`] with `maze` as the maze routes: a net that is not in it has its
    /// pattern route.
    pub fn wires_in(
        &self,
        maze: &MazeStore,
        net: usize,
        runs: &mut Vec<GridRun>,
        vias: &mut Vec<GVia>,
    ) {
        if let Some((r, v)) = maze.get(off32(net)) {
            runs.clear();
            runs.extend_from_slice(r);
            vias.clear();
            vias.extend_from_slice(v);
            return;
        }
        self.with_route(net, |t, recs| {
            pattern_wires(&self.p.grid, t, recs, self.p.pin_layer, runs, vias);
        });
    }

    /// Routes every net: the estimate, then rip-up and reroute by maze ([`Mode::Full`]).
    /// Returns the report of the rip-up and reroute.
    ///
    /// # Errors
    /// As [`PatternRouter::estimate`].
    pub fn route(
        &mut self,
        view: &dyn PlacedView,
        job: &Job,
    ) -> Result<NegotiationReport, Diagnostic> {
        self.route_with(view, job, &Live::none())
    }

    /// [`PatternRouter::route`] that opens the phase `iteration` on `live` for every rip-up and
    /// reroute iteration, with `rip_up`, `maze` and their parts inside it (see the phases of
    /// `route.global`).
    ///
    /// # Errors
    /// As [`PatternRouter::estimate`].
    pub fn route_with(
        &mut self,
        view: &dyn PlacedView,
        job: &Job,
        live: &Live,
    ) -> Result<NegotiationReport, Diagnostic> {
        self.seed(view, job, true)?;
        self.negotiate(job, live, &mut |_, _| {})?;
        Ok(self.report.clone().unwrap_or(NegotiationReport {
            iterations: Vec::new(),
            best: 0,
            stop: crate::negotiate::Stop::Clean,
            main_end: None,
            engine: crate::nthu::Engine::Maze,
        }))
    }

    /// The layer of the pins as an index into the routing layers.
    #[must_use]
    pub fn pin_layer(&self) -> i32 {
        self.p.pin_layer
    }

    /// The settings of rip-up and reroute.
    #[must_use]
    pub fn negotiation_settings(&self) -> &Negotiation {
        &self.p.negotiation
    }

    /// The grid.
    #[must_use]
    pub fn grid(&self) -> &RouteGrid {
        &self.p.grid
    }

    /// The current demand: the final routes.
    #[must_use]
    pub fn demand(&self) -> &DemandMap {
        &self.cur
    }

    /// The first-pass demand `D1`.
    #[must_use]
    #[doc(hidden)]
    pub fn first_demand(&self) -> &DemandMap {
        &self.d1
    }

    /// The nets of the rip-up pass in routing order.
    #[must_use]
    pub fn ripped(&self) -> &[u32] {
        &self.pass2.nets
    }

    /// Gives the routing layer of every pin, for a view whose pins are not all on the pin
    /// layer of the router: `start` has the first pin of each net and the pin count at the
    /// end, `layer` the layers in the order of [`PlacedView::pins`]. Only the `instantgr`
    /// engine reads it; the other engines take every pin on the pin layer.
    pub fn set_pin_layers(&mut self, start: Vec<u32>, layer: Vec<u8>) {
        self.pin_layers = Some((start, layer));
    }

    /// The number of nets.
    #[must_use]
    pub fn net_count(&self) -> usize {
        self.nets
    }

    /// Routes one net of `pins` (DBU, pin 0 the root) on its own against the demand the router
    /// holds now, and stores nothing: the tree of the topology source, the layers by the
    /// dynamic program of the estimate, the route as `GCell` wires and vias in `out`. The result
    /// depends on the pins and on the demand alone, so any number of nets may be routed in
    /// parallel, and the same net gives the same route until the router is estimated again.
    /// `own` names the net of the router that is routed again in place: its present route is
    /// left out of the demand the costs see (a local list, nothing shared is written), so the
    /// net does not meet itself; a net with no row in the router (one that a buffer splits off)
    /// passes `None`, or the net it comes from, whose route is the one that goes away.
    ///
    /// # Errors
    /// `RTE0004` for a pin outside the grid.
    pub fn route_one(
        &self,
        own: Option<usize>,
        pins: &[Point],
        scratch: &mut Scratch,
        out: &mut OneRoute,
    ) -> Result<(), Diagnostic> {
        out.wires.clear();
        out.vias.clear();
        out.cells.clear();
        if pins.len() < 2 {
            return Ok(());
        }
        let own_demand = own.filter(|&n| n < self.nets).map(|n| self.own_demand(n));
        let ctx = DpCtx {
            grid: &self.p.grid,
            cost: self.p.cost.as_ref(),
            demand: Some(self.demand()),
            history: None,
            pin_layer: self.p.pin_layer,
            own: own_demand.as_ref(),
            z: false,
        };
        let mut buf = Vec::new();
        let tree = self.p.topology.tree(pins, &mut buf);
        let mut cells = Vec::with_capacity(tree.nodes.len());
        for &p in &tree.nodes {
            cells.push(self.p.grid.cell(p, 0)?);
        }
        let edges: Vec<[u32; 2]> = tree.edges.iter().map(|&(a, b)| [a, b]).collect();
        let t = NetTree {
            nodes: &tree.nodes,
            cells: &cells,
            edges: &edges,
            pins: pins.len(),
        };
        let mut recs = Vec::new();
        self.p.assign.assign(&ctx, &t, scratch, &mut recs);
        let (mut runs, mut vias) = (Vec::new(), Vec::new());
        pattern_wires(
            &self.p.grid,
            &t,
            &recs,
            self.p.pin_layer,
            &mut runs,
            &mut vias,
        );
        out.wires
            .extend(runs.iter().map(|w| (w.layer, w.line, w.lo, w.hi)));
        out.vias.extend(vias.iter().map(|v| (v.layer, v.x, v.y)));
        for &p in pins {
            out.cells.push(self.p.grid.cell(p, 0)?);
        }
        out.cells.sort_unstable();
        out.cells.dedup();
        Ok(())
    }

    /// The demand of the present final route of `net`: its maze route, else its pattern route.
    fn own_demand(&self, net: usize) -> OwnDemand {
        let tiles = self.p.grid.tiles().len();
        let mut pieces = Vec::new();
        if let Some((runs, _)) = self.maze.get(off32(net)) {
            crate::maze::for_wire_demand(&self.p.grid, runs, |l, t, len| pieces.push((l, t, len)));
        } else {
            let mut legs = Vec::new();
            self.with_route(net, |tree, recs| {
                for_demand(&self.p.grid, tree, recs, &mut legs, |l, t, len| {
                    pieces.push((l, t, len));
                });
            });
        }
        OwnDemand::new(tiles, pieces)
    }

    /// Replaces the routes of the router by the stored routes of `g` (after
    /// [`PatternRouter::estimate`], which gives the pins) and the demand by theirs, as
    /// [`PatternRouter::load_routes`] does for maze routes: a net `g` lacks keeps its pattern
    /// route. `g` must be on the grid and layers of the router.
    pub fn load_stored(&mut self, g: &crate::groute::Groute) {
        let routes: Vec<(u32, Vec<GridRun>, Vec<GVia>)> = g
            .routes()
            .map(|r| {
                (
                    r.net,
                    r.wires
                        .iter()
                        .map(|&(layer, line, lo, hi)| GridRun {
                            layer,
                            line,
                            lo,
                            hi,
                        })
                        .collect(),
                    r.vias
                        .iter()
                        .map(|&(layer, x, y)| GVia { layer, x, y })
                        .collect(),
                )
            })
            .collect();
        let store = MazeStore::from_routes(
            routes
                .iter()
                .map(|(n, r, v)| (*n, r.as_slice(), v.as_slice())),
        );
        self.load_routes(store, &[]);
    }

    /// Routes every net of `view`: both passes.
    ///
    /// # Errors
    /// `RTE0004` for a pin outside the grid, `RTE0005` for a demand beyond its range, a spent
    /// budget or a cancel.
    pub fn estimate(&mut self, view: &dyn PlacedView, job: &Job) -> Result<(), Diagnostic> {
        self.first_pass(view, job)?;
        self.second_pass(job)?;
        self.built = true;
        Ok(())
    }

    /// Routes every net of `view` with the first pass only: the trees and their L shapes
    /// against no demand, no rip-up pass. For a caller that replaces every route right
    /// after, as the `instantgr` engine does, which reads the trees and no route.
    ///
    /// # Errors
    /// As [`PatternRouter::estimate`].
    pub fn estimate_first(&mut self, view: &dyn PlacedView, job: &Job) -> Result<(), Diagnostic> {
        self.first_pass(view, job)?;
        self.cur = self.d1.copy();
        self.maze = MazeStore::default();
        self.report = None;
        self.pass2 = Pass2::default();
        self.built = true;
        Ok(())
    }

    /// The estimate before a negotiation or on its own: the first pass only when the
    /// negotiation follows (`full`) and its engine replaces every route, the whole
    /// estimate otherwise.
    pub(crate) fn seed(
        &mut self,
        view: &dyn PlacedView,
        job: &Job,
        full: bool,
    ) -> Result<(), Diagnostic> {
        if full && self.p.negotiation.engine == crate::nthu::Engine::Instantgr {
            self.estimate_first(view, job)
        } else {
            self.estimate(view, job)
        }
    }

    fn first_pass(&mut self, view: &dyn PlacedView, job: &Job) -> Result<(), Diagnostic> {
        self.nets = view.net_count();
        self.tries.clear();
        let (nl, nt) = (self.p.grid.layers(), self.p.grid.tiles().len());
        self.d1 = DemandMap::new(nl, nt);
        let ids: Vec<usize> = (0..self.nets.div_ceil(NET_GRAIN)).collect();
        let none = Chunk::default();
        self.chunks = try_map(&ids, |_, &c| self.build_chunk(view, c, &none, None))?;
        self.d1.check()?;
        job.charge(self.chunks.iter().map(|c| c.edges.len() as u64).sum())?;
        Ok(())
    }

    /// The first pass of chunk `c`: every net when `dirty` is `None`, else the nets in
    /// `dirty` (ascending) and the others copied from `old`. New demand goes into `D1`.
    fn build_chunk(
        &self,
        view: &dyn PlacedView,
        c: usize,
        old: &Chunk,
        dirty: Option<&[u32]>,
    ) -> Result<Chunk, Diagnostic> {
        let ctx = DpCtx {
            grid: &self.p.grid,
            cost: self.p.cost.as_ref(),
            demand: None,
            history: None,
            pin_layer: self.p.pin_layer,
            own: None,
            z: false,
        };
        let mut out = Chunk::start();
        let mut pins = Vec::new();
        let mut buf = Vec::new();
        let mut cells = Vec::new();
        let mut edges = Vec::new();
        let mut recs = Vec::new();
        let mut scratch = Scratch::default();
        let mut legs = Vec::new();
        let lo = c * NET_GRAIN;
        for net in lo..((c + 1) * NET_GRAIN).min(self.nets) {
            if let Some(d) = dirty
                && d.binary_search(&off32(net)).is_err()
            {
                let (n, e, r, p) = old.net(net - lo);
                out.push(n, e, r, p);
                continue;
            }
            view.pins(net, &mut pins);
            if pins.len() < 2 {
                out.push(&pins, &[], &[], pins.len());
                continue;
            }
            let tree = self.p.topology.tree(&pins, &mut buf);
            cells.clear();
            for &p in &tree.nodes {
                cells.push(self.p.grid.cell(p, net)?);
            }
            edges.clear();
            edges.extend(tree.edges.iter().map(|&(a, b)| [a, b]));
            let t = NetTree {
                nodes: &tree.nodes,
                cells: &cells,
                edges: &edges,
                pins: pins.len(),
            };
            self.p.assign.assign(&ctx, &t, &mut scratch, &mut recs);
            for_demand(&self.p.grid, &t, &recs, &mut legs, |l, tile, len| {
                self.d1.add(l, tile, len);
            });
            out.push(&tree.nodes, &edges, &recs, pins.len());
        }
        Ok(out)
    }

    /// The `GCell`s of `nodes` into `cells`.
    fn cells_of(&self, nodes: &[Point], cells: &mut Vec<(GIdx, GIdx)>) {
        cells.clear();
        // The nodes were checked when the chunk was built.
        cells.extend(
            nodes
                .iter()
                .map(|&p| self.p.grid.cell(p, 0).unwrap_or((0, 0))),
        );
    }

    /// Calls `f` with the tree and first-pass records of `net`.
    pub(crate) fn with_first<R>(
        &self,
        net: usize,
        cells: &mut Vec<(GIdx, GIdx)>,
        f: impl FnOnce(&NetTree<'_>, &[EdgeRec]) -> R,
    ) -> R {
        let ch = &self.chunks[net / NET_GRAIN];
        let (n, e, r, p) = ch.net(net % NET_GRAIN);
        self.cells_of(n, cells);
        let t = NetTree {
            nodes: n,
            cells,
            edges: e,
            pins: p,
        };
        f(&t, r)
    }

    /// Calls `f` with the tree and the final pattern records of `net` (a net routed by maze
    /// gives the pattern route it had before; [`PatternRouter::wires`] gives its maze route).
    pub fn with_route<R>(&self, net: usize, f: impl FnOnce(&NetTree<'_>, &[EdgeRec]) -> R) -> R {
        let mut cells = Vec::new();
        let second = self.pass2.get(off32(net));
        self.with_first(net, &mut cells, |t, r1| f(t, second.unwrap_or(r1)))
    }

    /// The lengths of the final route of `net` into `out` ([`net_lengths`]); `work` is working
    /// memory.
    pub fn net_lengths(&self, net: usize, out: &mut NetLengths, work: &mut LengthWork) {
        if let Some((runs, vias)) = self.maze.get(off32(net)) {
            let mut pins = Vec::new();
            self.pin_cells(net, &mut pins);
            wire_lengths(&self.p.grid, runs, vias, &pins, self.p.pin_layer, out, work);
            return;
        }
        self.with_route(net, |tree, recs| {
            net_lengths(&self.p.grid, tree, recs, self.p.pin_layer, out, work);
        });
    }

    /// The nets of `R` with their keys, in routing order: the nets on an overflowed edge of
    /// `D1`, or every net with a tree edge under [`Schedule::Live`].
    fn find_ripped(&self) -> Result<Vec<(u32, Ripped)>, Diagnostic> {
        let every = self.p.schedule == Schedule::Live;
        let cap = self.p.grid.cap();
        let over = |l: usize, t: usize| {
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
            let tile = t as sc_grid::Tile;
            (i64::from(self.d1.get(l, t)) << sc_grid::capacity::TRACK_FRAC_BITS)
                > cap.length(l, tile)
        };
        let ids: Vec<usize> = (0..self.chunks.len()).collect();
        let parts = try_map(&ids, |_, &c| {
            let mut out = Vec::new();
            let mut cells = Vec::new();
            let mut legs = Vec::new();
            for k in 0..self.chunks[c].pins.len() {
                let net = c * NET_GRAIN + k;
                self.with_first(net, &mut cells, |t, r| {
                    let mut hit = every && !t.edges.is_empty();
                    if !every {
                        for_demand(&self.p.grid, t, r, &mut legs, |l, tile, _| {
                            hit |= over(l, tile);
                        });
                    }
                    if hit {
                        let mut lo = (GIdx::MAX, GIdx::MAX);
                        let mut hi = (0, 0);
                        for &(i, j) in t.cells {
                            lo = (lo.0.min(i), lo.1.min(j));
                            hi = (hi.0.max(i), hi.1.max(j));
                        }
                        let hp = u32::from(hi.0 - lo.0) + u32::from(hi.1 - lo.1);
                        out.push((
                            off32(net),
                            Ripped {
                                key: (hp, off32(net)),
                                lo,
                                hi,
                            },
                        ));
                    }
                });
            }
            Ok(out)
        })?;
        let mut all: Vec<(u32, Ripped)> = parts.concat();
        sort_by_key(&mut all, |x| x.1.key);
        Ok(all)
    }

    /// The rip-up pass over `R` from `D1`, or from no demand under [`Schedule::Live`]. Drops
    /// the maze routes.
    fn second_pass(&mut self, job: &Job) -> Result<(), Diagnostic> {
        let ripped = self.find_ripped()?;
        self.cur = match self.p.schedule {
            Schedule::TwoPass => self.d1.copy(),
            Schedule::Live => DemandMap::new(self.p.grid.layers(), self.p.grid.tiles().len()),
        };
        self.maze = MazeStore::default();
        self.report = None;
        let n = ripped.len();
        let mut recs_of: Vec<Option<(usize, usize)>> = vec![None; n];
        let mut flat: Vec<EdgeRec> = Vec::new();
        let mut batcher = Batcher::new(&self.p.grid, n, BLOCK);
        let mut batch: Vec<usize> = Vec::new();
        while batcher.next(
            |k| (ripped[k].1.lo, ripped[k].1.hi),
            self.p.window,
            &mut batch,
        ) {
            let groups: Vec<&[usize]> = batch.chunks(BATCH_GRAIN).collect();
            let routed = try_map(&groups, |_, grp| Ok(self.reroute_group(&ripped, grp)))?;
            let mut edges = 0_u64;
            for (grp, (recs, offs)) in groups.iter().zip(routed) {
                for (q, &k) in grp.iter().enumerate() {
                    let start = flat.len();
                    flat.extend_from_slice(&recs[offs[q]..offs[q + 1]]);
                    recs_of[k] = Some((start, flat.len()));
                    edges += (offs[q + 1] - offs[q]) as u64;
                }
            }
            self.cur.check()?;
            job.charge(edges)?;
        }
        // Store in routing order.
        let mut p2 = Pass2 {
            nets: Vec::with_capacity(n),
            off: Vec::with_capacity(n + 1),
            rec: Vec::with_capacity(flat.len()),
            by_net: Vec::with_capacity(n),
        };
        p2.off.push(0);
        for (k, (net, _)) in ripped.iter().enumerate() {
            let (a, b) = recs_of[k].unwrap_or((0, 0));
            p2.nets.push(*net);
            p2.rec.extend_from_slice(&flat[a..b]);
            p2.off.push(off32(p2.rec.len()));
            p2.by_net.push((*net, off32(k)));
        }
        sort_by_key(&mut p2.by_net, |x| x.0);
        self.pass2 = p2;
        Ok(())
    }

    /// Rips up and routes the nets `grp` (positions in `ripped`) one after the other against
    /// the current demand; their records and offsets. Under [`Schedule::Live`] the current
    /// demand never held their first routes, so nothing is ripped up.
    fn reroute_group(&self, ripped: &[(u32, Ripped)], grp: &[usize]) -> (Vec<EdgeRec>, Vec<usize>) {
        let ctx = DpCtx {
            grid: &self.p.grid,
            cost: self.p.cost.as_ref(),
            demand: Some(&self.cur),
            history: None,
            pin_layer: self.p.pin_layer,
            own: None,
            z: self.p.z,
        };
        let mut scratch = Scratch::default();
        let mut legs = Vec::new();
        let mut cells = Vec::new();
        let mut recs = Vec::new();
        let mut all = Vec::new();
        let mut offs = vec![0];
        let rip = self.p.schedule == Schedule::TwoPass;
        for &k in grp {
            let net = ripped[k].0 as usize;
            self.with_first(net, &mut cells, |t, r1| {
                if rip {
                    for_demand(&self.p.grid, t, r1, &mut legs, |l, tile, len| {
                        self.cur.sub(l, tile, len);
                    });
                }
                self.p.assign.assign(&ctx, t, &mut scratch, &mut recs);
                for_demand(&self.p.grid, t, &recs, &mut legs, |l, tile, len| {
                    self.cur.add(l, tile, len);
                });
            });
            all.extend_from_slice(&recs);
            offs.push(all.len());
        }
        (all, offs)
    }

    /// The totals of the final routes: length per layer, vias, edges and routed nets.
    ///
    /// # Errors
    /// None today; the parallel map is fallible.
    pub fn totals(&self) -> Result<Totals, Diagnostic> {
        let nl = self.p.grid.layers();
        let ids: Vec<usize> = (0..self.chunks.len()).collect();
        let parts = try_map(&ids, |_, &c| {
            let mut t = Totals {
                length: vec![0; nl],
                grid_length: 0,
                runs: 0,
                vias: 0,
                via_layers: vec![0; nl],
                edges: 0,
                routed: 0,
            };
            let mut l = NetLengths::default();
            let mut work = LengthWork::default();
            for k in 0..self.chunks[c].pins.len() {
                let net = c * NET_GRAIN + k;
                let edges = self.with_route(net, |_, recs| recs.len());
                if edges == 0 {
                    continue;
                }
                {
                    self.net_lengths(net, &mut l, &mut work);
                    for (a, b) in t.length.iter_mut().zip(&l.length) {
                        *a += b;
                    }
                    t.grid_length += l.grid_length();
                    t.runs += l.runs;
                    t.vias += l.vias;
                    for (a, b) in t.via_layers.iter_mut().zip(&l.via_layers) {
                        *a += b;
                    }
                    t.edges += edges as u64;
                    t.routed += 1;
                }
            }
            Ok(t)
        })?;
        let mut out = Totals {
            length: vec![0; nl],
            grid_length: 0,
            runs: 0,
            vias: 0,
            via_layers: vec![0; nl],
            edges: 0,
            routed: 0,
        };
        for t in parts {
            for (a, b) in out.length.iter_mut().zip(&t.length) {
                *a += b;
            }
            out.grid_length += t.grid_length;
            out.runs += t.runs;
            out.vias += t.vias;
            for (a, b) in out.via_layers.iter_mut().zip(&t.via_layers) {
                *a += b;
            }
            out.edges += t.edges;
            out.routed += t.routed;
        }
        Ok(out)
    }

    /// A fingerprint of the whole state, for tests: the trees, both routes of every net and
    /// both demand maps.
    #[must_use]
    pub fn state(&self) -> State {
        let nl = self.p.grid.layers();
        let d1: Vec<u32> = (0..nl).flat_map(|l| self.d1.layer(l)).collect();
        let cur: Vec<u32> = (0..nl).flat_map(|l| self.cur.layer(l)).collect();
        let rec1: Vec<EdgeRec> = self.chunks.iter().flat_map(|c| c.rec.clone()).collect();
        State {
            d1,
            cur,
            ripped: self.pass2.nets.clone(),
            first: rec1,
            second: self.pass2.rec.clone(),
            maze: self.maze.parts(),
        }
    }
}

impl GlobalRouter for PatternRouter {
    fn reroute(
        &mut self,
        view: &dyn PlacedView,
        dirty: &[u32],
        mode: Mode,
        job: &Job,
    ) -> Result<Vec<u32>, Diagnostic> {
        if !self.built {
            self.seed(view, job, mode == Mode::Full)?;
            if mode == Mode::Full {
                self.negotiate(job, &Live::none(), &mut |_, _| {})?;
            }
            return Ok((0..off32(self.nets)).collect());
        }
        let mut dirty: Vec<u32> = dirty.to_vec();
        dirty.sort_unstable();
        dirty.dedup();
        let n = view.net_count();
        if n != self.nets || dirty.last().is_some_and(|&d| d as usize >= n) {
            return Err(Diagnostic::new(
                NET_COUNT,
                format!(
                    "the router has {} nets; the view has {n} and the reroute names net {}",
                    self.nets,
                    dirty.last().copied().unwrap_or(0)
                ),
            ));
        }
        // Take the dirty nets' first-pass demand out of D1 before anything is added, so the
        // additions alone can reach the range check.
        let groups: Vec<&[u32]> = dirty
            .chunk_by(|a, b| *a as usize / NET_GRAIN == *b as usize / NET_GRAIN)
            .collect();
        try_map(&groups, |_, grp| {
            let mut cells = Vec::new();
            let mut legs = Vec::new();
            for &net in *grp {
                self.with_first(net as usize, &mut cells, |t, r| {
                    for_demand(&self.p.grid, t, r, &mut legs, |l, tile, len| {
                        self.d1.sub(l, tile, len);
                    });
                });
            }
            Ok(())
        })?;
        let ids: Vec<usize> = groups.iter().map(|g| g[0] as usize / NET_GRAIN).collect();
        let none = Chunk::default();
        let rebuilt = try_map(&ids, |q, &c| {
            self.build_chunk(
                view,
                c,
                self.chunks.get(c).unwrap_or(&none),
                Some(groups[q]),
            )
        })?;
        for (c, ch) in ids.into_iter().zip(rebuilt) {
            self.chunks[c] = ch;
        }
        self.d1.check()?;
        let old = std::mem::take(&mut self.pass2);
        let old_maze = std::mem::take(&mut self.maze);
        self.second_pass(job)?;
        if mode == Mode::Full {
            self.negotiate(job, &Live::none(), &mut |_, _| {})?;
        }
        // Changed: the dirty nets, and every net whose final route moved between the two
        // second passes.
        let mut changed = dirty.clone();
        let mut both: Vec<u32> = old.nets.iter().chain(&self.pass2.nets).copied().collect();
        both.sort_unstable();
        both.dedup();
        let mut cells = Vec::new();
        for net in both {
            if dirty.binary_search(&net).is_ok() {
                continue;
            }
            let (a, b) = (old.get(net), self.pass2.get(net));
            let same = self.with_first(net as usize, &mut cells, |_, r1| {
                a.unwrap_or(r1) == b.unwrap_or(r1)
            });
            if !same {
                changed.push(net);
            }
        }
        changed.sort_unstable();
        changed.dedup();
        // A net routed by maze before or after: its final route is the maze route, if any.
        let mut maze: Vec<u32> = old_maze
            .nets()
            .iter()
            .chain(self.maze.nets())
            .copied()
            .collect();
        maze.sort_unstable();
        maze.dedup();
        for net in maze {
            if dirty.binary_search(&net).is_ok() {
                continue;
            }
            let same = matches!(
                (old_maze.get(net), self.maze.get(net)),
                (Some(x), Some(y)) if x == y
            );
            match (same, changed.binary_search(&net)) {
                (true, Ok(k)) => {
                    changed.remove(k);
                }
                (false, Err(k)) => changed.insert(k, net),
                _ => {}
            }
        }
        Ok(changed)
    }
}
