//! Rip-up and reroute by maze under negotiated congestion: [`Mode::Full`](crate::Mode::Full)
//! of [`PatternRouter`].
//!
//! **Start.** The routes of the estimate (both pattern passes).
//!
//! **Iteration** `k` = 1, 2, ...:
//! 1. From the second iteration on, the history of every edge and layer that ended the
//!    iteration before with overflow grows by one (the history of NTHU-Route 2.0, which starts
//!    at 1 in the first iteration; it never falls).
//! 2. The cost is [`NthuCost`] of iteration `k`: base plus history times a present term that
//!    rises with the demand over the capacity, as published (see the module of the cost).
//! 3. Every net whose route crosses an overflowed edge and layer is ripped up and routed
//!    again by maze ([`crate::maze`]) inside the box of its pins grown by
//!    `route.global.margin + route.global.margin_growth * t` `GCell`s, at most
//!    `route.global.margin_max`, `t` the times it was routed by maze before (the bounded box of
//!    NTHU-Route 2.0 and NCTU-GR 2.0, grown on every reroute), shrunk to `route.maze.max_nodes`
//!    nodes. A net whose box of pins alone is larger keeps its route and is counted. The box
//!    also holds the box of the net's old maze route, so the old route lies inside it, and,
//!    when the route crossed a wall (an edge with no track) outside the `GCell`s of its pins,
//!    the box of that wall grown by the margin, so a way round lies inside it (a rule of ours:
//!    the published routers grow every box by a constant or with the length of the net, and
//!    a wall wider than the margin holds no way round in either; walls that do not fit the node
//!    bound at margin 0 are left out). Finding the walls walks the wall from each crossing not
//!    yet covered, in the parallel scan of the nets: work in proportion to the wall.
//! 4. The nets are taken in the order (half-perimeter of the box of their pins, net) and run by
//!    [`crate::schedule`]: disjoint regions for small nets, bulk-synchronous batches for large
//!    ones. The result does not depend on the thread count.
//!
//! **Serial parts.** Per iteration the merge of the new maze routes into the store (linear in
//! the maze routes) and the copy of the demand when the state improves (linear in the edges
//! and layers), both small next to the searches; the scans of the demand and of the routes run
//! in parallel over chunks.
//!
//! **Main stage** ends when no more than the share `route.global.main_overflow_share` of the
//! edge and layer pairs have overflow, or after `route.global.iterations` iterations (NTHU-Route 2.0 ends it at a
//! total overflow threshold or an iteration bound, TCAD 2010, p. 1934), or earlier when the least
//! overflow seen fell by less than `route.global.stall_share` over the last
//! `route.global.stall_window` iterations (a rule of ours: the cost of an iteration grows with
//! the boxes while the overflow stays).
//!
//! **Refinement stage** (TCAD 2010, p. 1934), at most `route.global.refine_iterations`
//! iterations while overflow is left. It differs from an iteration of the main stage in three
//! ways: every net on an overflowed edge and layer is ripped up, in the order of the most
//! overflowed edges crossed first (no order by box); an edge costs 1 if one more wire overflows
//! it and 0 otherwise ([`RefineCost`], with a length tie-break of our own, and a wall at the
//! blocked cost of the other stages); the box margin
//! grows by `route.global.refine_margin_growth` per iteration of the stage; every net runs in
//! regions (one after the other inside a region, as one-by-one routing), never in a bulk batch.
//! Inside a region the searches of the next `Negotiation::spec_window` nets run ahead in
//! parallel (see `PatternRouter::maze_unit`): the result is still one net at a time.
//! It ends earlier after `route.global.refine_patience` iterations without a better state. The best state seen is restored: the
//! least (total overflow, largest overflow of one edge and layer, demand plus the via weight
//! times the vias), which is our own order.
//!
//! **Memory** (the bound the code keeps): the history, 4 bytes per `GCell` and layer; one
//! more copy of the demand and of the maze routes for the best state; per net 1 byte of
//! reroute count; per maze-routed net 12 bytes of offsets, 8 per run and 6 per via, stored
//! once in net order and rebuilt after every iteration; per thread one [`MazeWork`] for the box
//! of the largest net it routed, at most `route.maze.max_nodes` nodes, kept in a pool for the
//! run (up to twice as many states run in the refinement stage: a thread that waits for the
//! searches of a window takes part in those of another unit); a bit per node of the box of each
//! net of a window of the speculation; 24 bytes per net of the schedule of an iteration.

#![allow(
    clippy::many_single_char_names,
    reason = "short names for nets, layers, tiles and sums"
)]

use std::sync::Mutex;

use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_api::progress::route_global_iter;
use craft_kernel::{Job, try_map, try_map_costed};
use rustc_hash::FxHashMap;

use crate::codes::{MAZE_TOO_LARGE, OVERFLOW_LEFT, SCHEDULE};
use crate::connection::{Kept, split};
use crate::cost::{CostModel, LogisticCost, MAX_HISTORY, NthuCost, RefineCost, UNIT};
use crate::grid::{GIdx, RouteGrid};
use crate::knobs::{RouteGlobalKnobs, RouteMazeKnobs};
use crate::maze::{GVia, MazeBox, MazeStats, MazeUnits, MazeWork, for_wire_demand, route_net_kept};
use crate::nthu::{Engine, NthuSettings};
use crate::pattern::{DpCtx, GridRun, LengthWork, NetLengths, for_demand, net_vias};
use crate::router::{NET_GRAIN, PatternRouter};
use crate::rows::{RowUnits, Track};
use crate::schedule::{Phase, PhaseKind, ScheduleParams, schedule};

/// The largest box side the refinement stage routes in regions: above any grid.
const REFINE_BULK_SIDE: u32 = 1 << 20;

/// The `GCell`s and layers per task of a scan of the demand.
const SCAN_GRAIN: usize = 1 << 16;

/// The nets of a window of the speculation (see `PatternRouter::maze_unit`): a constant, so
/// that the windows, and with them the counters, do not depend on the thread count.
pub const SPEC_WINDOW: usize = 16;

/// The settings of rip-up and reroute by maze (knobs `route.global.*` and `route.maze.*`).
#[derive(Clone, Debug)]
pub struct Negotiation {
    /// The base cost: the logistic cost of the estimate.
    pub base: LogisticCost,
    /// The most iterations of the main stage.
    pub iterations: u32,
    /// The share of the edge and layer pairs with overflow at or below which the main stage
    /// ends.
    pub main_share: f64,
    /// The most iterations of the refinement stage.
    pub refine_iterations: u32,
    /// Rip up the connections on overflow only, in the main stage.
    pub rip_connections: bool,
    /// The window of the stall rule of the main stage in iterations, 0 for none.
    pub stall_window: u32,
    /// The share of the least overflow by which it must fall over the window.
    pub stall_share: f64,
    /// The iterations of the refinement stage without a better state that end it, 0 for none.
    pub refine_patience: u32,
    /// The growth of the margin per iteration of the refinement stage, in `GCell`s.
    pub refine_margin_growth: GIdx,
    /// The margin of a box around the pins of a net, in `GCell`s.
    pub margin: GIdx,
    /// The growth of the margin per earlier maze route of the net, in `GCell`s.
    pub margin_growth: GIdx,
    /// The largest margin, in `GCell`s.
    pub margin_max: GIdx,
    /// The most nodes (`GCell`s times layers) of a box.
    pub max_nodes: u64,
    /// The `GCell`s a search may go beyond its start nodes and aim, on top of the net's margin.
    pub search_margin: GIdx,
    /// The maze schedule.
    pub schedule: ScheduleParams,
    /// The weight of a via in the order of states, in DBU of wire.
    pub via_weight: u64,
    /// The units and layer names of the loop rows.
    pub rows: RowUnits,
    /// The nets of a window of the speculation in the refinement stage: their searches run in
    /// parallel on the demand at the start of the window and each is kept when the earlier nets
    /// of the window changed nothing it read, so the routes are those of one net at a time
    /// whatever the value; 1 is one net at a time. Not a knob: a constant of the algorithm.
    pub spec_window: usize,
    /// The engine: the maze stage of this module or the 2D stage of [`crate::nthu`].
    pub engine: Engine,
    /// The settings of the 2D stage.
    pub nthu: NthuSettings,
    /// The settings of the `instantgr` engine.
    pub instantgr: crate::instantgr::InstantgrSettings,
}

/// Why the iterations stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// No overflow left.
    Clean,
    /// The refinement stage ran its `route.global.refine_iterations` with overflow left (the
    /// main stage before it ended as [`MainEnd`] says).
    Bound,
    /// A stage ended because its state stopped improving: the refinement stage after
    /// `route.global.refine_patience` iterations without a better state, or the main stage on
    /// the stall rule when no refinement iteration is set.
    Stall,
    /// Overflow is left but no net on it can be rerouted: every one spans more than
    /// `route.maze.max_nodes` nodes (note `RTE0010`).
    NoNet,
}

/// What ended the main stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MainEnd {
    /// The share of overflowed edge and layer pairs fell to `route.global.main_overflow_share`.
    Threshold,
    /// `route.global.iterations` iterations ran.
    Bound,
    /// The least overflow fell by less than `route.global.stall_share` over the last
    /// `route.global.stall_window` iterations.
    Stall,
    /// The `nthu` engine: the least overflow of the plane fell by less than
    /// `route.global.nthu_plateau` of its value over the last half of the iterations.
    Plateau,
}

/// The lanes of the bound on the speed-up of a barrier: a count for the report, not the thread
/// count of the run, so the figures do not depend on it.
const BOUND_LANES: u64 = 8;

/// The work of the phases of one kind in one iteration, by what the searches did (pops), never
/// by time: a measurement of what the schedule gives the threads.
///
/// A barrier is the end of a unit set that runs in parallel: a regions phase, or a round of a
/// bulk batch. `pops` over `span` is the most speed-up threads give; `pops` over `bound` is the
/// most they give on 8 lanes (per barrier, the larger of its largest unit and its
/// work over the lanes).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PhaseWork {
    /// The phases of the kind (bulk: the batches).
    pub phases: u64,
    /// The parallel units (regions: squares with work; bulk: searches, one per net and round).
    pub units: u64,
    /// The nets routed.
    pub nets: u64,
    /// The barriers (regions: one per phase; bulk: the rounds of all batches).
    pub rounds: u64,
    /// The nodes the searches took from their queues, retried routes included.
    pub pops: u64,
    /// The part of `pops` taken by the searches of their estimates.
    pub estimate_pops: u64,
    /// The sum over the barriers of the work of the longest chain of a unit.
    pub span: u64,
    /// The sum over the barriers of the larger of the largest unit and the work over 8 lanes.
    pub bound: u64,
    /// The sum over the nets of the nodes of their search box.
    pub box_nodes: u64,
    /// The most nodes of the box of one net.
    pub box_nodes_max: u64,
    /// The sum over the nets of the longer side of their box in `GCell`s.
    pub side_sum: u64,
    /// The longest side of the box of one net.
    pub side_max: u64,
    /// The searches of the speculation that were thrown away and made again (a net that read a
    /// multiplier an earlier net of its window changed).
    pub retried: u64,
    /// The nodes those searches took from their queues; not in `pops`.
    pub wasted: u64,
}

impl PhaseWork {
    /// Adds the box of a net of the phase.
    fn add_box(&mut self, bx: MazeBox, layers: usize) {
        let nodes = bx.nodes(layers);
        let (w, h) = bx.size();
        let side = u64::from(u32::try_from(w.max(h)).unwrap_or(u32::MAX));
        self.nets += 1;
        self.box_nodes += nodes;
        self.box_nodes_max = self.box_nodes_max.max(nodes);
        self.side_sum += side;
        self.side_max = self.side_max.max(side);
    }
}

/// The state after one iteration (0: the estimate).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct IterStat {
    /// The iteration.
    pub iteration: u32,
    /// The demand above the free track length, summed over the edges and layers, in DBU
    /// times 256.
    pub overflow: i128,
    /// The edge and layer pairs with overflow.
    pub overflowed: u64,
    /// The largest overflow of one edge and layer, in DBU times 256.
    pub max_overflow: i64,
    /// The demand of all edges and layers in DBU: one `GCell` length per crossed edge.
    pub demand: u64,
    /// The via levels of all routes.
    pub vias: u64,
    /// Whether the iteration is one of the refinement stage.
    pub refine: bool,
    /// The nets routed by maze in the iteration.
    pub rerouted: u64,
    /// The nets left on their route because their box of pins exceeds `max_nodes`.
    pub skipped: u64,
    /// The search work.
    pub maze: MazeStats,
    /// The sum over the phases of the search work on the longest chain of a unit: the work on
    /// one thread that no count of threads removes. `maze.pops` over this is the most speed-up.
    /// A unit that looks ahead (the refinement stage) has its searches in a window as one step
    /// of the size of the largest, and the searches it makes at their turn in full.
    pub span: u64,
    /// The routes of bulk batches that were thrown away and searched again.
    pub retries: u64,
    /// The work of the regions phases.
    pub regions: PhaseWork,
    /// The work of the bulk batches.
    pub bulk: PhaseWork,
}

/// What the rip-up and reroute did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NegotiationReport {
    /// Iteration 0 (the estimate) and every iteration run.
    pub iterations: Vec<IterStat>,
    /// The iteration whose state was kept.
    pub best: u32,
    /// Why it stopped.
    pub stop: Stop,
    /// What ended the main stage; `None` when the run ended inside it (clean, or no net left).
    pub main_end: Option<MainEnd>,
    /// The engine that ran, which decides the knobs the warning names.
    pub engine: Engine,
}

impl NegotiationReport {
    /// The state kept.
    #[must_use]
    pub fn kept(&self) -> &IterStat {
        &self.iterations[self.best as usize]
    }

    /// The iterations run after the estimate.
    #[must_use]
    pub fn runs(&self) -> u32 {
        u32::try_from(self.iterations.len().saturating_sub(1)).unwrap_or(u32::MAX)
    }

    /// The diagnostics of the run: the warning `RTE0009` when overflow is left, and the note
    /// `RTE0010` when a net was too large for the maze in some iteration (the largest count of
    /// one iteration). `units` gives the DBU per um of the overflow.
    #[must_use]
    pub fn diagnostics(&self, units: &RowUnits) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        let k = self.kept();
        if k.overflowed > 0 {
            let nthu = self.engine == Engine::Nthu;
            let why = match self.stop {
                Stop::Clean => "no overflow left".to_owned(),
                Stop::Stall if self.iterations.last().is_some_and(|s| s.refine) => {
                    let knob = if nthu {
                        "route.global.nthu_refine_patience"
                    } else {
                        "route.global.refine_patience"
                    };
                    format!("the refinement stage found no better state in `{knob}` iterations")
                }
                Stop::Stall => {
                    "the main stage ended on its stall rule (`route.global.stall_window`)"
                        .to_owned()
                }
                Stop::NoNet => {
                    "no net on overflow could be rerouted, each spans more than `route.maze.max_nodes` nodes"
                        .to_owned()
                }
                Stop::Bound if self.engine == Engine::Instantgr => {
                    "the instantgr engine routes every net once and does not reroute".to_owned()
                }
                Stop::Bound => {
                    let (iterations, refine) = if nthu {
                        ("route.global.nthu_iterations", "route.global.nthu_refine_iterations")
                    } else {
                        ("route.global.iterations", "route.global.refine_iterations")
                    };
                    let main = match self.main_end {
                        Some(MainEnd::Threshold) if nthu => {
                            "the main stage ended at `route.global.nthu_switch`".to_owned()
                        }
                        Some(MainEnd::Threshold) => {
                            "the main stage ended at `route.global.main_overflow_share`".to_owned()
                        }
                        Some(MainEnd::Stall) => {
                            "the main stage ended on its stall rule (`route.global.stall_window`)"
                                .to_owned()
                        }
                        Some(MainEnd::Plateau) => {
                            "the main stage ended on its plateau rule (`route.global.nthu_plateau`)"
                                .to_owned()
                        }
                        _ => format!("the main stage reached `{iterations}`"),
                    };
                    format!("{main}, the refinement stage reached `{refine}`")
                }
            };
            #[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
            let overflow = (k.overflow >> sc_grid::capacity::TRACK_FRAC_BITS) as f64;
            out.push(Diagnostic::new(
                OVERFLOW_LEFT,
                format!(
                    "global routing kept {:.3} um of overflow in {} edge and layer pairs after {} iterations ({why}); the state of iteration {} is kept",
                    units.um(overflow),
                    k.overflowed,
                    self.runs(),
                    self.best
                ),
            ));
        }
        let skipped = self.iterations.iter().map(|s| s.skipped).max().unwrap_or(0);
        if skipped > 0 {
            out.push(Diagnostic::new(
                MAZE_TOO_LARGE,
                format!(
                    "{skipped} nets on overflow span more than `route.maze.max_nodes` nodes and kept their route"
                ),
            ));
        }
        out
    }
}

impl Negotiation {
    /// The settings from the knobs, over the base cost `base`, with `via_weight` DBU per via
    /// in the order of states, and the units of the loop rows.
    #[must_use]
    pub fn from_knobs(
        g: &RouteGlobalKnobs,
        m: &RouteMazeKnobs,
        base: LogisticCost,
        via_weight: u64,
        rows: RowUnits,
    ) -> Negotiation {
        let u32_of = |v: i64| u32::try_from(v.max(0)).unwrap_or(u32::MAX);
        let gidx = |v: i64| GIdx::try_from(v.max(0)).unwrap_or(GIdx::MAX);
        Negotiation {
            base,
            iterations: u32_of(g.iterations),
            main_share: g.main_overflow_share,
            refine_iterations: u32_of(g.refine_iterations),
            rip_connections: g.rip_connections,
            stall_window: u32_of(g.stall_window),
            stall_share: g.stall_share,
            refine_patience: u32_of(g.refine_patience),
            refine_margin_growth: gidx(g.refine_margin_growth),
            margin: gidx(g.margin),
            margin_growth: gidx(g.margin_growth),
            margin_max: gidx(g.margin_max),
            max_nodes: u64::try_from(m.max_nodes.max(1)).unwrap_or(u64::MAX),
            search_margin: gidx(g.search_margin),
            schedule: ScheduleParams {
                region: u32_of(g.region),
                bulk_side: u32_of(g.bulk_side),
                bulk_nets: u32_of(g.bulk_nets),
            },
            via_weight,
            rows,
            spec_window: SPEC_WINDOW,
            engine: match g.engine.as_str() {
                "nthu" => Engine::Nthu,
                "instantgr" => Engine::Instantgr,
                _ => Engine::Maze,
            },
            #[allow(clippy::cast_precision_loss, reason = "a via cost far below 2^52")]
            instantgr: crate::instantgr::InstantgrSettings {
                overflow_tiles: g.instantgr_overflow,
                layer_overflow_tiles: Vec::new(),
                via_dbu: via_weight as f64,
                device: usize::try_from(g.instantgr_device.max(0)).unwrap_or(0),
                detours: g.instantgr_detours,
            },
            nthu: NthuSettings {
                iterations: u32_of(g.nthu_iterations),
                switch_tracks: g.nthu_switch,
                box_base: usize::try_from(g.nthu_box.max(0)).unwrap_or(0),
                refine_iterations: u32_of(g.nthu_refine_iterations),
                refine_box: usize::try_from(g.nthu_refine_box.max(0)).unwrap_or(0),
                refine_expand: usize::try_from(g.nthu_refine_expand.max(0)).unwrap_or(0),
                plateau: g.nthu_plateau,
                patience: u32_of(g.nthu_refine_patience),
            },
        }
    }

    /// The note `RTE0011` with the schedule in use.
    #[must_use]
    pub fn note(&self) -> Diagnostic {
        Diagnostic::new(
            SCHEDULE,
            format!(
                "rip-up and reroute: the main stage ends at a share {} of overflowed edge and layer pairs or after {} iterations, the refinement stage after {} more; the cost of NTHU-Route 2.0, box margin {} GCells growing by {} per reroute up to {} (by {} per iteration in the refinement stage), at most {} nodes per search, a search within {} GCells more than the net's margin, regions of {} GCells doubling per level up to boxes of {}, bulk batches of {} nets",
                self.main_share,
                self.iterations,
                self.refine_iterations,
                self.margin,
                self.margin_growth,
                self.margin_max,
                self.refine_margin_growth,
                self.max_nodes,
                self.search_margin,
                self.schedule.region,
                self.schedule.bulk_side,
                self.schedule.bulk_nets
            ),
        )
    }
}

/// The history of an edge and layer after one more iteration that ended with it overflowed: one
/// more (eq. (7) of NTHU-Route 2.0), held at [`MAX_HISTORY`].
fn grown(history: u32) -> u32 {
    history.saturating_add(UNIT).min(MAX_HISTORY)
}

/// The first part of the order of the nets of an iteration: the half-perimeter of the box of
/// the pins in the main stage (smaller nets first), and in the refinement stage the number of
/// overflowed edges the route crosses, the most first (non-increasing, TCAD 2010, p. 1934).
fn order_key(refine: bool, half_perimeter: u32, overflowed_edges: u32) -> u32 {
    if refine {
        u32::MAX - overflowed_edges
    } else {
        half_perimeter
    }
}

fn gidx_of(v: usize) -> GIdx {
    GIdx::try_from(v).unwrap_or(GIdx::MAX)
}

/// Whether the edge into tile `t` on layer `l` has no track: a wall (an obstruction). The
/// first tile of a row (column) of a horizontal (vertical) layer holds no edge and is no wall.
fn blocked(grid: &RouteGrid, l: usize, t: usize) -> bool {
    let (i, j) = grid.tiles().coords(t);
    let along = if grid.horizontal(l) { i } else { j };
    #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
    let tile = t as sc_grid::Tile;
    along > 0 && grid.cap().tracks(l, tile) == 0
}

/// The box of the wall on layer `l` through `GCell` `(i, j)`: the run of wall edges along its
/// row and the run along its column, from that `GCell` on. For a rectangular obstruction it is
/// the obstruction; the walk costs its width plus its height.
fn wall_of(grid: &RouteGrid, l: usize, (i, j): (usize, usize)) -> MazeBox {
    let g = grid.tiles();
    let wall = |a: usize, b: usize| blocked(grid, l, g.index(a, b));
    let (mut x0, mut x1, mut y0, mut y1) = (i, i, j, j);
    while x0 > 0 && wall(x0 - 1, j) {
        x0 -= 1;
    }
    while x1 + 1 < g.nx() && wall(x1 + 1, j) {
        x1 += 1;
    }
    while y0 > 0 && wall(i, y0 - 1) {
        y0 -= 1;
    }
    while y1 + 1 < g.ny() && wall(i, y1 + 1) {
        y1 += 1;
    }
    MazeBox {
        lo: (gidx_of(x0), gidx_of(y0)),
        hi: (gidx_of(x1), gidx_of(y1)),
    }
}

/// The box of the walls on the edges `walled` (layer, tile) that a route crossed, except those
/// at a `GCell` of a pin of `cells` (a pin in a wall connects through it); `None` for none.
/// `sorted` is scratch.
fn walls_crossed(
    grid: &RouteGrid,
    walled: &[(usize, usize)],
    cells: &[(GIdx, GIdx)],
    sorted: &mut Vec<(GIdx, GIdx)>,
) -> Option<MazeBox> {
    sorted.clear();
    sorted.extend_from_slice(cells);
    sorted.sort_unstable();
    let cell = |(a, b): (usize, usize)| (gidx_of(a), gidx_of(b));
    let mut wall: Option<MazeBox> = None;
    for &(l, t) in walled {
        let (i, j) = grid.tiles().coords(t);
        let prev = if grid.horizontal(l) {
            (i - 1, j)
        } else {
            (i, j - 1)
        };
        if sorted.binary_search(&cell((i, j))).is_ok()
            || sorted.binary_search(&cell(prev)).is_ok()
            || wall.is_some_and(|w| w.holds(cell((i, j))))
        {
            continue;
        }
        let w = wall_of(grid, l, (i, j));
        wall = Some(wall.map_or(w, |b| b.union(w)));
    }
    wall
}

/// The box of a net and its margin: at margin `m`, the pins `cells` grown by `m`, the box of
/// the old route and the walls crossed grown by `m`. A box above `max_nodes` shrinks its margin
/// from `m0`; when the walls do not fit at margin 0, the box goes without them (the old route
/// always fits: it lay in a box within the bound).
fn fitted_box(
    grid: &RouteGrid,
    (cells, route, wall): (&[(GIdx, GIdx)], Option<MazeBox>, Option<MazeBox>),
    m0: GIdx,
    max_nodes: u64,
) -> (GIdx, MazeBox) {
    let nl = grid.layers();
    let at = |m: GIdx, wall: Option<MazeBox>| {
        let mut b = MazeBox::around(cells, m, grid);
        if let Some(r) = route {
            b = b.union(r);
        }
        if let Some(w) = wall {
            b = b.union(w.grown(m, grid));
        }
        b
    };
    let fit = |wall: Option<MazeBox>| {
        let mut m = m0;
        let mut bx = at(m, wall);
        while m > 0 && bx.nodes(nl) > max_nodes {
            m -= 1;
            bx = at(m, wall);
        }
        (m, bx)
    };
    let (m, bx) = fit(wall);
    if wall.is_some() && bx.nodes(nl) > max_nodes {
        return fit(None);
    }
    (m, bx)
}

/// The box of the `GCell`s of a maze route; `None` for an empty route.
fn route_box(grid: &RouteGrid, runs: &[GridRun], vias: &[GVia]) -> Option<MazeBox> {
    let mut b: Option<MazeBox> = None;
    let mut add = |lo: (GIdx, GIdx), hi: (GIdx, GIdx)| {
        let n = MazeBox { lo, hi };
        b = Some(b.map_or(n, |o| o.union(n)));
    };
    for r in runs {
        if grid.horizontal(usize::from(r.layer)) {
            add((r.lo, r.line), (r.hi, r.line));
        } else {
            add((r.line, r.lo), (r.line, r.hi));
        }
    }
    for v in vias {
        add((v.x, v.y), (v.x, v.y));
    }
    b
}

/// The maze routes of the nets that have one, in net order: offsets into the runs and vias.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MazeStore {
    nets: Vec<u32>,
    roff: Vec<u32>,
    voff: Vec<u32>,
    runs: Vec<GridRun>,
    vias: Vec<GVia>,
}

/// A net of [`Routed`]: the net, its range of runs and its range of vias.
type RoutedNet = (u32, (usize, usize), (usize, usize));

/// New maze routes of one iteration: per net its runs and vias, as ranges into flat lists.
#[derive(Debug, Default)]
struct Routed {
    nets: Vec<RoutedNet>,
    runs: Vec<GridRun>,
    vias: Vec<GVia>,
}

fn off32(v: usize) -> u32 {
    u32::try_from(v).unwrap_or(u32::MAX)
}

impl MazeStore {
    /// The store of these routes: `(net, runs, vias)` with the nets ascending.
    #[must_use]
    pub fn from_routes<'a>(
        routes: impl IntoIterator<Item = (u32, &'a [GridRun], &'a [GVia])>,
    ) -> MazeStore {
        let mut out = MazeStore::default();
        for (net, runs, vias) in routes {
            out.push(net, runs, vias);
        }
        out
    }

    /// The nets, ascending.
    #[must_use]
    pub fn nets(&self) -> &[u32] {
        &self.nets
    }

    /// The route of `net`.
    #[must_use]
    pub fn get(&self, net: u32) -> Option<(&[GridRun], &[GVia])> {
        let k = self.nets.binary_search(&net).ok()?;
        Some((
            &self.runs[self.roff[k] as usize..self.roff[k + 1] as usize],
            &self.vias[self.voff[k] as usize..self.voff[k + 1] as usize],
        ))
    }

    /// The nets, runs and vias, for a fingerprint.
    #[must_use]
    pub fn parts(&self) -> (Vec<u32>, Vec<GridRun>, Vec<GVia>) {
        (self.nets.clone(), self.runs.clone(), self.vias.clone())
    }

    pub(crate) fn push(&mut self, net: u32, runs: &[GridRun], vias: &[GVia]) {
        if self.roff.is_empty() {
            self.roff.push(0);
            self.voff.push(0);
        }
        self.nets.push(net);
        self.runs.extend_from_slice(runs);
        self.vias.extend_from_slice(vias);
        self.roff.push(off32(self.runs.len()));
        self.voff.push(off32(self.vias.len()));
    }

    /// This store with the routes of `new` added or replaced.
    fn merged(&self, new: &mut Routed) -> MazeStore {
        new.nets.sort_unstable_by_key(|x| x.0);
        let mut out = MazeStore::default();
        let (mut a, mut b) = (0, 0);
        while a < self.nets.len() || b < new.nets.len() {
            let na = self.nets.get(a).copied().unwrap_or(u32::MAX);
            let nb = new.nets.get(b).map_or(u32::MAX, |x| x.0);
            if nb <= na {
                let (_, r, v) = new.nets[b];
                out.push(nb, &new.runs[r.0..r.1], &new.vias[v.0..v.1]);
                b += 1;
                if na == nb {
                    a += 1;
                }
            } else {
                let (r, v) = self.get(na).unwrap_or((&[], &[]));
                out.push(na, r, v);
                a += 1;
            }
        }
        out
    }
}

/// The sums of one scan of the demand.
#[derive(Clone, Debug, Default)]
pub(crate) struct Scan {
    pub(crate) overflow: i128,
    pub(crate) overflowed: u64,
    pub(crate) max: i64,
    pub(crate) demand: u64,
    /// The demand in DBU and the free track length in DBU times 256 of each layer.
    layers: Vec<(u64, i128)>,
}

/// The use of each layer in percent: demand over free track length.
#[allow(clippy::cast_precision_loss, reason = "a ratio for reporting")]
fn use_of(layers: &[(u64, i128)]) -> Vec<f64> {
    let frac = f64::from(1_u32 << sc_grid::capacity::TRACK_FRAC_BITS);
    layers
        .iter()
        .map(|&(d, c)| 100.0 * d as f64 * frac / c.max(1) as f64)
        .collect()
}

/// The figures of a row of the state `s`.
#[allow(
    clippy::cast_precision_loss,
    reason = "lengths and counts for reporting"
)]
fn figures(u: &RowUnits, s: &IterStat) -> [f64; 3] {
    let frac = f64::from(1_u32 << sc_grid::capacity::TRACK_FRAC_BITS);
    [
        u.um(s.overflow as f64 / frac),
        u.um(s.demand as f64),
        s.vias as f64,
    ]
}

/// Sends the row of iteration `it` and the detail of the use of the layers.
fn send_row(
    (live, track, u): (&Live, &Track, &RowUnits),
    (it, limit): (u32, u32),
    s: &IterStat,
    uses: &[f64],
) {
    let kind = route_global_iter();
    track.row(live, kind, (it, limit), &figures(u, s));
    let labels = u.labels(uses.len());
    live.detail(kind, it, Some(&labels), &uses[..labels.len()]);
}

/// A net to route by maze: the net, its order key, its box, its margin and its pins' `GCell`s.
struct Rip {
    net: u32,
    key: (u32, u32),
    bx: MazeBox,
    margin: GIdx,
    pins: Vec<(GIdx, GIdx)>,
    /// What stays of the route when only its overflowed connections are ripped up.
    kept: Option<Kept>,
}

/// What one unit of a maze phase gives back.
#[derive(Default)]
struct GroupOut {
    routed: Routed,
    vias_old: u64,
    vias_new: u64,
    stats: MazeStats,
    /// The pops of the search of each net routed, as `(net, pops)`.
    net_pops: Vec<(u32, u64)>,
    /// The speculative searches thrown away, and their pops.
    retried: u64,
    wasted: u64,
    /// The pops on the longest chain of the unit with as many threads as it likes, and with
    /// [`BOUND_LANES`]: the pops of the unit when it runs one net at a time.
    path: u64,
    path8: u64,
}

/// The search of a net of a window, made on the demand at the start of the window.
struct Spec {
    runs: Vec<GridRun>,
    vias: Vec<GVia>,
    stats: MazeStats,
    /// A bit per node of the box of the net: the nodes whose multiplier the search read.
    reads: Vec<u64>,
}

/// What a phase gives back.
#[derive(Default)]
struct PhaseOut {
    outs: Vec<GroupOut>,
    /// The work of the largest unit, summed over the rounds of a bulk batch.
    span: u64,
    /// The routes a bulk batch threw away.
    retries: u64,
    /// The barriers of the phase.
    rounds: u64,
    /// See [`PhaseWork::bound`].
    bound: u64,
    /// The units of the barriers.
    units: u64,
}

/// The work of a barrier on [`BOUND_LANES`] lanes at best: its largest unit `largest`, or its
/// total `sum` over the lanes.
fn barrier_bound(largest: u64, sum: u64) -> u64 {
    largest.max(sum.div_ceil(BOUND_LANES))
}

/// The epoch per `GCell` and layer of the last round of a bulk batch that added to it: 4 bytes
/// per `GCell` and layer, for the run.
struct Marks {
    mark: Vec<u32>,
    epoch: u32,
}

impl Marks {
    fn next(&mut self) -> u32 {
        if self.epoch == u32::MAX {
            self.mark.fill(0);
            self.epoch = 0;
        }
        self.epoch += 1;
        self.epoch
    }
}

/// What the units of an iteration share.
struct MazeEnv<'a> {
    /// A cancel of the job ends a unit before its next net (the iteration then ends in the
    /// error of its charge).
    job: &'a Job,
    live: &'a Live,
    ctx: &'a DpCtx<'a>,
    units: &'a MazeUnits,
    pool: &'a Mutex<Vec<MazeWork>>,
}

impl MazeEnv<'_> {
    fn take_work(&self) -> MazeWork {
        self.pool
            .lock()
            .map_or_else(|_| MazeWork::default(), |mut p| p.pop().unwrap_or_default())
    }

    fn give_work(&self, w: MazeWork) {
        if let Ok(mut p) = self.pool.lock() {
            p.push(w);
        }
    }
}

impl PatternRouter {
    /// The overflow and demand sums of the current demand; with `hist`, the history grown by one
    /// ([`UNIT`]) on every overflowed edge and layer as well.
    pub(crate) fn scan(
        &self,
        hist: Option<&[u32]>,
    ) -> Result<(Scan, Option<Vec<u32>>), Diagnostic> {
        let grid = &self.p.grid;
        let cap = grid.cap();
        let nt = grid.tiles().len();
        let total = grid.layers() * nt;
        let ids: Vec<usize> = (0..total.div_ceil(SCAN_GRAIN)).collect();
        let nl = grid.layers();
        let parts = try_map(&ids, |_, &c| {
            let mut s = Scan {
                layers: vec![(0, 0); nl],
                ..Scan::default()
            };
            let range = c * SCAN_GRAIN..((c + 1) * SCAN_GRAIN).min(total);
            let mut h = hist.map(|h| h[range.clone()].to_vec());
            for i in range.clone() {
                let (l, t) = (i / nt, i % nt);
                #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                let tile = t as sc_grid::Tile;
                let d = self.cur.get(l, t);
                s.demand += u64::from(d);
                let free = cap.length(l, tile);
                s.layers[l].0 += u64::from(d);
                s.layers[l].1 += i128::from(free);
                let o = (i64::from(d) << sc_grid::capacity::TRACK_FRAC_BITS) - free;
                if o > 0 {
                    s.overflow += i128::from(o);
                    s.overflowed += 1;
                    s.max = s.max.max(o);
                    if let Some(h) = h.as_mut() {
                        let k = i - range.start;
                        h[k] = grown(h[k]);
                    }
                }
            }
            Ok((s, h))
        })?;
        let mut s = Scan {
            layers: vec![(0, 0); nl],
            ..Scan::default()
        };
        let mut h = hist.map(|_| Vec::with_capacity(total));
        for (p, ph) in parts {
            for (a, b) in s.layers.iter_mut().zip(&p.layers) {
                a.0 += b.0;
                a.1 += b.1;
            }
            s.overflow += p.overflow;
            s.overflowed += p.overflowed;
            s.max = s.max.max(p.max);
            s.demand += p.demand;
            if let (Some(h), Some(ph)) = (h.as_mut(), ph) {
                h.extend_from_slice(&ph);
            }
        }
        Ok((s, h))
    }

    /// The nets whose final route crosses an overflowed edge and layer, in routing order,
    /// with their boxes; and the count of nets whose pins' box alone exceeds `max_nodes`.
    /// The order of the main stage is (half-perimeter of the box of the pins, net); with `refine`
    /// (the iteration of the refinement stage) it is the most overflowed edges crossed first,
    /// then the net, and the margin grows by the growth of the stage times the iteration on top of
    /// the growth by earlier reroutes.
    fn find_overflowed(
        &self,
        tries: &[u8],
        refine: Option<u32>,
    ) -> Result<(Vec<Rip>, u64), Diagnostic> {
        let grid = &self.p.grid;
        let neg = &self.p.negotiation;
        let cap = grid.cap();
        let nl = grid.layers();
        let over = |l: usize, t: usize| {
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
            let tile = t as sc_grid::Tile;
            (i64::from(self.cur.get(l, t)) << sc_grid::capacity::TRACK_FRAC_BITS)
                > cap.length(l, tile)
        };
        let over_edge = &over;
        let ids: Vec<usize> = (0..self.nets.div_ceil(NET_GRAIN)).collect();
        let parts = try_map(&ids, |_, &c| {
            let mut out = Vec::new();
            let mut skipped = 0_u64;
            let mut legs = Vec::new();
            let mut cells = Vec::new();
            let mut sorted = Vec::new();
            let mut walled = Vec::new();
            #[allow(
                clippy::needless_range_loop,
                reason = "the net index names the route too"
            )]
            for net in c * NET_GRAIN..((c + 1) * NET_GRAIN).min(self.nets) {
                let mut hits = 0_u32;
                walled.clear();
                let mut hit = |l: usize, t: usize| {
                    let o = over(l, t);
                    hits += u32::from(o);
                    if o && blocked(grid, l, t) {
                        walled.push((l, t));
                    }
                };
                let old = self.maze.get(off32(net));
                if let Some((runs, _)) = old {
                    for_wire_demand(grid, runs, |l, t, _| hit(l, t));
                } else {
                    self.with_route(net, |tree, recs| {
                        for_demand(grid, tree, recs, &mut legs, |l, t, _| hit(l, t));
                    });
                }
                if hits == 0 {
                    continue;
                }
                self.pin_cells(net, &mut cells);
                let own = MazeBox::around(&cells, 0, grid);
                if own.nodes(nl) > neg.max_nodes {
                    skipped += 1;
                    continue;
                }
                // The walls the route crossed outside the `GCell`s of its pins: the box below
                // covers each of them, so it holds a way round.
                let wall = walls_crossed(grid, &walled, &cells, &mut sorted);
                // The box of the old maze route: it lies in the box of the net's last search,
                // and the box never loses it, so the take-out stays inside the box.
                let route_box = old.and_then(|(runs, vias)| route_box(grid, runs, vias));
                // The refinement stage grows the margin by its own step per iteration on top of
                // the margin the net had at the end of the main stage (so its old route stays in
                // the box), and its cap grows with it.
                let step = u32::from(neg.refine_margin_growth).saturating_mul(refine.unwrap_or(0));
                let grow = u32::from(neg.margin_growth)
                    .saturating_mul(u32::from(tries[net]))
                    .saturating_add(step);
                let cap = u32::from(neg.margin_max.max(neg.margin)).saturating_add(step);
                let m0 =
                    GIdx::try_from((u32::from(neg.margin) + grow).min(cap)).unwrap_or(GIdx::MAX);
                let (m, bx) = fitted_box(grid, (&cells, route_box, wall), m0, neg.max_nodes);
                // A search reaches as far from its start and aim as the box reaches beyond the
                // pins, at least the margin.
                let m = m.max(bx.reach(own));
                let hp = u32::from(own.hi.0 - own.lo.0) + u32::from(own.hi.1 - own.lo.1);
                // Only the connections on overflow, from the second maze route of a net on.
                let kept = if neg.rip_connections && refine.is_none() {
                    self.maze
                        .get(off32(net))
                        .and_then(|(runs, vias)| split(grid, runs, vias, &cells, over_edge))
                } else {
                    None
                };
                out.push(Rip {
                    net: off32(net),
                    key: (order_key(refine.is_some(), hp, hits), off32(net)),
                    bx,
                    margin: m,
                    pins: cells.clone(),
                    kept,
                });
            }
            Ok((out, skipped))
        })?;
        let mut all = Vec::new();
        let mut skipped = 0;
        for (p, s) in parts {
            all.extend(p);
            skipped += s;
        }
        craft_kernel::sort_by_key(&mut all, |r| r.key);
        Ok((all, skipped))
    }

    /// Takes the route of `r` out of the demand; its via levels.
    fn take_out(
        &self,
        r: &Rip,
        legs: &mut Vec<crate::grid::Leg>,
        lengths: &mut NetLengths,
        lw: &mut LengthWork,
        touch: &mut dyn FnMut(usize, usize, i64),
    ) -> u64 {
        let grid = &self.p.grid;
        if let Some((old_runs, old_vias)) = self.maze.get(r.net) {
            for_wire_demand(grid, old_runs, |l, t, len| {
                self.cur.sub(l, t, len);
                touch(l, t, len);
            });
            crate::maze::wire_lengths(
                grid,
                old_runs,
                old_vias,
                &r.pins,
                self.p.pin_layer,
                lengths,
                lw,
            );
            lengths.vias
        } else {
            self.with_route(r.net as usize, |tree, recs| {
                for_demand(grid, tree, recs, legs, |l, t, len| {
                    self.cur.sub(l, t, len);
                    touch(l, t, len);
                });
                net_vias(tree, recs, self.p.pin_layer)
            })
        }
    }

    /// The demand of the stored route of `r` per layer and tile (`layer * tiles + tile`), in DBU.
    fn route_keys(&self, r: &Rip, nt: usize) -> FxHashMap<u32, i64> {
        let grid = &self.p.grid;
        let mut out: FxHashMap<u32, i64> = FxHashMap::default();
        let mut add = |l: usize, t: usize, len: i64| {
            *out.entry(u32::try_from(l * nt + t).unwrap_or(u32::MAX))
                .or_default() += len;
        };
        if let Some((old_runs, _)) = self.maze.get(r.net) {
            for_wire_demand(grid, old_runs, &mut add);
        } else {
            let mut legs = Vec::new();
            self.with_route(r.net as usize, |tree, recs| {
                for_demand(grid, tree, recs, &mut legs, &mut add);
            });
        }
        out
    }

    /// The searches of the nets of one window, in parallel, each on the demand as it is now
    /// (nobody changes it until they are all done) but with the multipliers of the tiles of the
    /// net's own old route as they are once that route is out. They record the nodes whose
    /// multiplier they read.
    fn spec_window(&self, rip: &[Rip], nets: &[u32], env: &MazeEnv<'_>) -> Vec<Option<Spec>> {
        let grid = &self.p.grid;
        let nt = grid.tiles().len();
        let nl = grid.layers();
        let tg = grid.tiles();
        let made = try_map(nets, |_, &k| {
            let r = &rip[k as usize];
            let mut work = env.take_work();
            let own: Vec<(usize, GIdx, GIdx, u32)> = self
                .route_keys(r, nt)
                .into_iter()
                .filter_map(|(key, len)| {
                    let (l, t) = (key as usize / nt, key as usize % nt);
                    let (x, y) = tg.coords(t);
                    let d = i64::from(self.cur.get(l, t)) - len;
                    let m = env.ctx.unit_at(l, t, u32::try_from(d.max(0)).unwrap_or(0));
                    Some((l, GIdx::try_from(x).ok()?, GIdx::try_from(y).ok()?, m))
                })
                .collect();
            work.set_own(r.bx, nl, &own);
            work.record_reads(true);
            let mut runs = Vec::new();
            let mut vias = Vec::new();
            let stats = route_net_kept(
                env.ctx,
                env.units,
                (
                    r.bx,
                    r.margin.saturating_add(self.p.negotiation.search_margin),
                ),
                &r.pins,
                r.kept.as_ref(),
                &mut work,
                &mut runs,
                &mut vias,
            );
            let reads = work.take_reads();
            work.record_reads(false);
            work.clear_own();
            env.give_work(work);
            Ok(Some(Spec {
                runs,
                vias,
                stats,
                reads,
            }))
        });
        made.unwrap_or_default()
    }

    /// Whether the search `spec` of net `r`, made on the demand at the start of its window with
    /// its own old route out, is the search of one net at a time: the demand has `delta` more
    /// than at the start of the window on the tiles of `changed` (what the earlier nets of the
    /// window put in and took out) and the old route of `r` is out already, and no node it read
    /// has another multiplier now. A search is a function of the multipliers it reads.
    fn spec_valid(
        &self,
        spec: &Spec,
        r: &Rip,
        changed: &FxHashMap<u32, i64>,
        env: &MazeEnv<'_>,
    ) -> bool {
        let tg = self.p.grid.tiles();
        let nt = tg.len();
        let (bw, bh) = r.bx.size();
        let cells = bw * bh;
        let (x0, y0) = (usize::from(r.bx.lo.0), usize::from(r.bx.lo.1));
        for (&key, &delta) in changed {
            if delta == 0 {
                continue;
            }
            let (l, t) = (key as usize / nt, key as usize % nt);
            let (x, y) = tg.coords(t);
            if x < x0 || y < y0 || x - x0 >= bw || y - y0 >= bh {
                continue;
            }
            let node = l * cells + (y - y0) * bw + (x - x0);
            if spec
                .reads
                .get(node >> 6)
                .is_none_or(|w| w >> (node & 63) & 1 == 0)
            {
                continue;
            }
            let now = i64::from(self.cur.get(l, t));
            let at = |d: i64| env.ctx.unit_at(l, t, u32::try_from(d.max(0)).unwrap_or(0));
            if at(now) != at(now - delta) {
                return false;
            }
        }
        true
    }

    /// Adds the route of net `r` to what a unit gives back, and its via levels to `out`.
    fn record_route(
        &self,
        out: &mut GroupOut,
        r: &Rip,
        runs: &[GridRun],
        vias: &[GVia],
        (lengths, lw): (&mut NetLengths, &mut LengthWork),
    ) {
        crate::maze::wire_lengths(
            &self.p.grid,
            runs,
            vias,
            &r.pins,
            self.p.pin_layer,
            lengths,
            lw,
        );
        out.vias_new += lengths.vias;
        let rd = &mut out.routed;
        let r0 = rd.runs.len();
        let v0 = rd.vias.len();
        rd.runs.extend_from_slice(runs);
        rd.vias.extend_from_slice(vias);
        rd.nets
            .push((r.net, (r0, rd.runs.len()), (v0, rd.vias.len())));
    }

    /// One unit of a phase: for a region, its nets one after the other; for a bulk batch, one
    /// net whose route was taken out before and whose new route the batch adds (`region`
    /// false).
    ///
    /// With `window` above 1 (the refinement stage) a region runs ahead: the searches of the
    /// next `window` nets run in parallel on the demand at the start of the window, each with
    /// its own old route out, and the nets are then taken in order. The route of a net is its
    /// speculative search when no node that search read has another multiplier than it would
    /// have with the earlier nets of the window done, else the net is searched again at its
    /// turn. Either way it is the route of one net at a time, so the result does not depend on
    /// the window or the threads. Serial part: the take-out and add of each net and the check,
    /// the length of its routes and of the tiles the earlier nets of the window changed.
    /// Memory: one search state per search running, a bit per node of the box of the nets of a
    /// window.
    fn maze_unit(
        &self,
        rip: &[Rip],
        nets: &[u32],
        env: &MazeEnv<'_>,
        region: bool,
        window: usize,
    ) -> GroupOut {
        let grid = &self.p.grid;
        let nt = grid.tiles().len();
        let mut out = GroupOut::default();
        let mut work = env.take_work();
        let mut legs = Vec::new();
        let mut runs = Vec::new();
        let mut vias = Vec::new();
        let mut lengths = NetLengths::default();
        let mut lw = LengthWork::default();
        let spec_on = region && window > 1 && nets.len() > 1;
        let mut ready: Vec<Option<Spec>> = Vec::new();
        let mut changed: FxHashMap<u32, i64> = FxHashMap::default();
        for (idx, &k) in nets.iter().enumerate() {
            if env.job.is_cancelled() {
                // The nets before this one are done and in the store; the phase ends in the
                // error of the charge that follows.
                break;
            }
            let r = &rip[k as usize];
            if spec_on && idx % window == 0 {
                let end = (idx + window).min(nets.len());
                ready = self.spec_window(rip, &nets[idx..end], env);
                changed.clear();
                // The searches of the window: the most and the sum of their pops.
                let ahead = ready.iter().flatten().fold((0_u64, 0_u64), |a, s| {
                    (a.0.max(s.stats.pops), a.1 + s.stats.pops)
                });
                out.path += ahead.0;
                out.path8 += barrier_bound(ahead.0, ahead.1);
            }
            let mut moved: Vec<(u32, i64)> = Vec::new();
            if region {
                out.vias_old +=
                    self.take_out(r, &mut legs, &mut lengths, &mut lw, &mut |l, t, len| {
                        env.units.refresh(env.ctx, l, t);
                        if spec_on {
                            moved.push((u32::try_from(l * nt + t).unwrap_or(u32::MAX), -len));
                        }
                    });
            }
            let mut kept = None;
            if spec_on && let Some(spec) = ready.get_mut(idx % window).and_then(Option::take) {
                if self.spec_valid(&spec, r, &changed, env) {
                    kept = Some(spec);
                } else {
                    out.retried += 1;
                    out.wasted += spec.stats.pops;
                }
            }
            let searched_here = kept.is_none();
            let s = if let Some(spec) = kept {
                runs = spec.runs;
                vias = spec.vias;
                spec.stats
            } else {
                route_net_kept(
                    env.ctx,
                    env.units,
                    (
                        r.bx,
                        r.margin.saturating_add(self.p.negotiation.search_margin),
                    ),
                    &r.pins,
                    r.kept.as_ref(),
                    &mut work,
                    &mut runs,
                    &mut vias,
                )
            };
            out.stats.pops += s.pops;
            out.stats.estimate_pops += s.estimate_pops;
            out.stats.saturated += s.saturated;
            out.net_pops.push((r.net, s.pops));
            if searched_here {
                out.path += s.pops;
                out.path8 += s.pops;
            }
            if region {
                for_wire_demand(grid, &runs, |l, t, len| {
                    self.cur.add(l, t, len);
                    env.units.refresh(env.ctx, l, t);
                    if spec_on {
                        moved.push((u32::try_from(l * nt + t).unwrap_or(u32::MAX), len));
                    }
                });
            }
            for (key, len) in moved {
                *changed.entry(key).or_default() += len;
            }
            self.record_route(&mut out, r, &runs, &vias, (&mut lengths, &mut lw));
        }
        env.give_work(work);
        out
    }

    /// One bulk batch: rips up all its nets, then in rounds all pending nets search on the
    /// frozen demand and their routes are added in order; a route that would overflow a `GCell`
    /// and layer with room at the start of the round, to which an earlier route of the round
    /// added, stays pending for the next round.
    /// The first net of a round always keeps its route, so the rounds end. Adding is serial and
    /// costs the length of the routes.
    fn maze_bulk(
        &self,
        rip: &[Rip],
        nets: &[u32],
        env: &MazeEnv<'_>,
        marks: &mut Marks,
    ) -> Result<PhaseOut, Diagnostic> {
        let grid = &self.p.grid;
        let cap = grid.cap();
        let nt = grid.tiles().len();
        let take = env.live.phase("take_out");
        let old = try_map(nets, |_, &k| {
            let (mut legs, mut lengths, mut lw) =
                (Vec::new(), NetLengths::default(), LengthWork::default());
            let mut touched = Vec::new();
            let vias = self.take_out(
                &rip[k as usize],
                &mut legs,
                &mut lengths,
                &mut lw,
                &mut |l, t, _| touched.push((l, t)),
            );
            Ok((vias, touched))
        })?;
        drop(take);
        // The tiles the routes left are made again once all of them are out: two nets may
        // share one.
        let refresh = env.live.phase("refresh");
        for (_, touched) in &old {
            for &(l, t) in touched {
                env.units.refresh(env.ctx, l, t);
            }
        }
        drop(refresh);
        let mut out = PhaseOut::default();
        out.outs.push(GroupOut {
            vias_old: old.iter().map(|o| o.0).sum(),
            ..GroupOut::default()
        });
        let mut pending: Vec<u32> = nets.to_vec();
        while !pending.is_empty() {
            // The searches start by falling estimated work, so the longest does not start last.
            let nl = grid.layers();
            let work = |&k: &u32| {
                let r = &rip[k as usize];
                r.bx.nodes(nl) * (r.pins.len() as u64).saturating_sub(1).max(1)
            };
            let search = env.live.phase("search");
            let outs = try_map_costed(&pending, work, |i, _| {
                env.job.check()?;
                Ok(self.maze_unit(rip, &pending[i..=i], env, false, 1))
            })?;
            drop(search);
            let _add = env.live.phase("add");
            let epoch = marks.next();
            let mut largest = 0;
            let mut sum = 0;
            let mut left = Vec::new();
            out.rounds += 1;
            out.units += outs.len() as u64;
            for (o, &k) in outs.into_iter().zip(&pending) {
                largest = largest.max(o.stats.pops);
                sum += o.stats.pops;
                let mut clash = false;
                for_wire_demand(grid, &o.routed.runs, |l, t, len| {
                    #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                    let tile = t as sc_grid::Tile;
                    let after = i64::from(self.cur.get(l, t)) + len;
                    clash |= marks.mark[l * nt + t] == epoch
                        && (after << sc_grid::capacity::TRACK_FRAC_BITS) > cap.length(l, tile);
                });
                if clash {
                    left.push(k);
                    out.retries += 1;
                    out.outs.push(GroupOut {
                        stats: o.stats,
                        ..GroupOut::default()
                    });
                    continue;
                }
                for_wire_demand(grid, &o.routed.runs, |l, t, len| {
                    #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
                    let tile = t as sc_grid::Tile;
                    let k = l * nt + t;
                    // A `GCell` and layer full before this round was in the view of every
                    // search: it never makes a route search again.
                    if marks.mark[k] != epoch
                        && (i64::from(self.cur.get(l, t)) << sc_grid::capacity::TRACK_FRAC_BITS)
                            < cap.length(l, tile)
                    {
                        marks.mark[k] = epoch;
                    }
                    self.cur.add(l, t, len);
                    env.units.refresh(env.ctx, l, t);
                });
                out.outs.push(o);
            }
            out.span += largest;
            out.bound += barrier_bound(largest, sum);
            pending = left;
        }
        Ok(out)
    }

    /// Runs one phase; what its units give back, in unit order.
    fn maze_phase(
        &self,
        rip: &[Rip],
        order: &[u32],
        phase: &Phase,
        env: &MazeEnv<'_>,
        marks: &mut Marks,
        window: usize,
    ) -> Result<PhaseOut, Diagnostic> {
        let nets = |u: &(u32, u32)| &order[u.0 as usize..u.1 as usize];
        match phase.kind {
            PhaseKind::Regions => {
                // The units are started by falling estimated work, the nodes of the boxes of
                // their nets times the searches of a net (its pins less one), so a long unit
                // does not start last and leave the other threads idle.
                let nl = self.p.grid.layers();
                let work = |u: &(u32, u32)| {
                    nets(u)
                        .iter()
                        .map(|&k| {
                            let r = &rip[k as usize];
                            r.bx.nodes(nl) * (r.pins.len() as u64).saturating_sub(1).max(1)
                        })
                        .sum::<u64>()
                };
                let outs = try_map_costed(&phase.units, work, |_, u| {
                    env.job.check()?;
                    Ok(self.maze_unit(rip, nets(u), env, true, window))
                })?;
                // The chain of a unit that looks ahead is its windows and its searches made at
                // their turn; its work is what its searches took, thrown away or kept.
                let span = outs.iter().map(|o| o.path).max().unwrap_or(0);
                let span8 = outs.iter().map(|o| o.path8).max().unwrap_or(0);
                let sum = outs.iter().map(|o| o.stats.pops + o.wasted).sum();
                Ok(PhaseOut {
                    units: outs.len() as u64,
                    outs,
                    span,
                    retries: 0,
                    rounds: 1,
                    bound: barrier_bound(span8, sum),
                })
            }
            PhaseKind::Bulk => {
                self.maze_bulk(rip, phase.units.first().map_or(&[], nets), env, marks)
            }
        }
    }

    /// Rip-up and reroute by maze, by the module docs, from the current routes.
    ///
    /// # Errors
    /// `RTE0005` for a demand beyond its range, a spent budget or a cancel.
    #[allow(
        clippy::too_many_lines,
        reason = "the iterations, the batches and the best state in one place"
    )]
    pub(crate) fn negotiate(
        &mut self,
        job: &Job,
        live: &Live,
        main_end: &mut dyn FnMut(&MazeStore, &[u8]),
    ) -> Result<(), Diagnostic> {
        match self.p.negotiation.engine {
            Engine::Nthu => return self.negotiate_nthu(job, live, main_end),
            Engine::Instantgr => return self.negotiate_instantgr(job),
            Engine::Maze => {}
        }
        let track = Track::default();
        let r = self.negotiate_rows(job, live, &track, main_end);
        if r.is_err() {
            track.stop(live, route_global_iter(), "failed");
        }
        r
    }

    /// [`Self::negotiate`] with the rows of `track`: iteration 0 is the estimate, each
    /// iteration that reroutes sends its row and the layer detail, and the way out of the loop
    /// is the stop. The figures are those of the scan the iteration makes anyway.
    ///
    /// Serial: rows go out from the loop, one thread, in iteration order; the scan that makes
    /// the figures is parallel as before and adds one pair per layer to a chunk.
    #[allow(
        clippy::too_many_lines,
        reason = "the iterations, the batches, the best state and the rows in one place"
    )]
    fn negotiate_rows(
        &mut self,
        job: &Job,
        live: &Live,
        track: &Track,
        on_main_end: &mut dyn FnMut(&MazeStore, &[u8]),
    ) -> Result<(), Diagnostic> {
        let neg = self.p.negotiation.clone();
        let nl = self.p.grid.layers();
        let nt = self.p.grid.tiles().len();
        let mut hist = vec![0_u32; nl * nt];
        let mut tries = if self.stages.keep_tries && self.tries.len() == self.nets {
            self.tries.clone()
        } else {
            vec![0_u8; self.nets]
        };
        let (start_refine, end_after_main) = (self.stages.start_refine, self.stages.end_after_main);
        // The pops of the last search of each net: the work the schedule expects of it.
        let mut last_pops = vec![0_u32; self.nets];
        let mut vias = self.totals()?.vias;
        let score = |s: &Scan, vias: u64| {
            (
                s.overflow,
                s.max,
                s.demand.saturating_add(vias.saturating_mul(neg.via_weight)),
            )
        };
        let stat = |k: u32, s: &Scan, vias: u64| IterStat {
            iteration: k,
            overflow: s.overflow,
            overflowed: s.overflowed,
            max_overflow: s.max,
            demand: s.demand,
            vias,
            ..IterStat::default()
        };
        // The search states, one per running thread; their content does not reach a result.
        let pool = Mutex::new(Vec::new());
        let mut marks = Marks {
            mark: vec![0; nl * nt],
            epoch: 0,
        };
        let (mut last, _) = self.scan(None)?;
        let mut iterations = vec![stat(0, &last, vias)];
        let limit = neg.iterations.saturating_add(neg.refine_iterations);
        let env = (live, track, &neg.rows);
        let mut best_use = use_of(&last.layers);
        send_row(env, (0, limit), &iterations[0], &best_use);
        // The best state: its score, iteration, demand and maze routes.
        let mut best = (
            score(&last, vias),
            0_u32,
            self.cur.copy(),
            self.maze.clone(),
        );
        // The threshold of the main stage in pairs, rounded down.
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            clippy::cast_precision_loss,
            reason = "a share of a count, rounded down"
        )]
        let main_pairs = (neg.main_share * (nl * nt) as f64).floor() as u64;
        let mut stop = Stop::Bound;
        let mut stall_end = false;
        let mut main_end = None;
        let (mut k, mut main_done, mut round) = (0_u32, start_refine, 0_u32);
        // The least overflow after each iteration, for the stall rule, and the iteration the
        // main stage ended at.
        let mut floor = vec![best.0.0];
        let mut main_at = 0_u32;
        if start_refine {
            main_end = Some(MainEnd::Bound);
        }
        loop {
            if last.overflowed == 0 {
                break;
            }
            if !main_done {
                let w = neg.stall_window as usize;
                let stalled = w > 0 && floor.len() > w && {
                    let (then, now) = (floor[floor.len() - 1 - w], floor[floor.len() - 1]);
                    // The fall over the window is below its share of the start: `then - now`
                    // is at most `share * then`, in floats, the share being a rate.
                    #[allow(clippy::cast_precision_loss, reason = "a ratio of two sums")]
                    let fall = (then - now) as f64;
                    #[allow(clippy::cast_precision_loss, reason = "a ratio of two sums")]
                    let base = then as f64;
                    fall < neg.stall_share * base
                };
                if k >= neg.iterations || last.overflowed <= main_pairs || stalled {
                    main_done = true;
                    main_at = k;
                    main_end = Some(if k >= neg.iterations {
                        MainEnd::Bound
                    } else if last.overflowed <= main_pairs {
                        MainEnd::Threshold
                    } else {
                        MainEnd::Stall
                    });
                    on_main_end(&best.3, &tries);
                    if end_after_main {
                        break;
                    }
                }
            }
            if main_done {
                if round >= neg.refine_iterations {
                    if main_end == Some(MainEnd::Stall) {
                        stall_end = true;
                    }
                    break;
                }
                if neg.refine_patience > 0 && k - best.1.max(main_at) >= neg.refine_patience {
                    stall_end = true;
                    break;
                }
                round += 1;
            }
            k += 1;
            let refine = main_done;
            // One phase per iteration on the thread of the step: the search and the scans run
            // in parallel inside it, one path whatever the number of iterations.
            let _iteration = live.phase("iteration");
            let rip_up = live.phase("rip_up");
            // The history of the first iteration is 1 everywhere: the overflow of the estimate
            // counts only from the second. The refinement stage has none.
            if !refine
                && k > 1
                && let (_, Some(h)) = self.scan(Some(&hist))?
            {
                hist = h;
            }
            let (rip, skipped) = self.find_overflowed(&tries, refine.then_some(round))?;
            drop(rip_up);
            let cost: Box<dyn CostModel> = if refine {
                Box::new(RefineCost::new(&neg.base))
            } else {
                Box::new(NthuCost::new(&neg.base, k))
            };
            let units = MazeUnits::new(&self.p.grid, cost.as_ref());
            if rip.is_empty() {
                // Nothing to reroute: the iteration is recorded with the nets it had to skip, so
                // that `RTE0010` reports them, and has its row (the figures do not change).
                let idle = IterStat {
                    refine,
                    skipped,
                    ..stat(k, &last, vias)
                };
                iterations.push(idle);
                send_row(env, (k, limit), &idle, &use_of(&last.layers));
                stop = Stop::NoNet;
                break;
            }
            let mut routed = Routed::default();
            let mut maze = MazeStats::default();
            let mut span = 0;
            let mut retries = 0;
            let (mut regions, mut bulk) = (PhaseWork::default(), PhaseWork::default());
            {
                let _maze = live.phase("maze");
                let ctx = DpCtx {
                    grid: &self.p.grid,
                    cost: cost.as_ref(),
                    demand: Some(&self.cur),
                    history: Some(&hist),
                    pin_layer: self.p.pin_layer,
                    own: None,
                    z: false,
                };
                let cache_phase = live.phase("cost_cache");
                let units = units.clone().with_cache(&ctx)?;
                drop(cache_phase);
                let env = MazeEnv {
                    job,
                    live,
                    ctx: &ctx,
                    units: &units,
                    pool: &pool,
                };
                let boxes: Vec<MazeBox> = rip.iter().map(|r| r.bx).collect();
                // The refinement stage runs every net in regions, one after the other in each: the
                // cost of an edge there is flat, so nets of a bulk batch that search on frozen
                // demand all take the same free edge and overflow it.
                let sched = if refine {
                    ScheduleParams {
                        bulk_side: REFINE_BULK_SIDE,
                        ..neg.schedule
                    }
                } else {
                    neg.schedule
                };
                // The work expected of a net: its pops the last time, or for a net not searched
                // yet a quarter of its box nodes per search.
                let work: Vec<u64> = rip
                    .iter()
                    .map(|r| match last_pops[r.net as usize] {
                        0 => r.bx.nodes(nl) * (r.pins.len() as u64).saturating_sub(1).max(1) / 4,
                        p => u64::from(p),
                    })
                    .collect();
                // The speculation of the refinement stage; the main stage routes its regions
                // one net at a time inside a unit, the units being the parallel part.
                let window = if refine { neg.spec_window } else { 1 };
                let plan = {
                    let _plan = live.phase("plan");
                    schedule(&boxes, &work, sched)
                };
                for phase in &plan.phases {
                    let done = {
                        let _kind = live.phase(match phase.kind {
                            PhaseKind::Regions => "regions",
                            PhaseKind::Bulk => "bulk",
                        });
                        self.maze_phase(&rip, &plan.order, phase, &env, &mut marks, window)?
                    };
                    let mut pops = 0;
                    span += done.span;
                    retries += done.retries;
                    let work_of = match phase.kind {
                        PhaseKind::Regions => &mut regions,
                        PhaseKind::Bulk => &mut bulk,
                    };
                    work_of.phases += 1;
                    work_of.units += done.units;
                    work_of.rounds += done.rounds;
                    work_of.span += done.span;
                    work_of.bound += done.bound;
                    for u in &phase.units {
                        for &k in &plan.order[u.0 as usize..u.1 as usize] {
                            work_of.add_box(rip[k as usize].bx, nl);
                        }
                    }
                    for o in done.outs {
                        for &(n, p) in &o.net_pops {
                            last_pops[n as usize] = u32::try_from(p).unwrap_or(u32::MAX);
                        }
                        let (r0, v0) = (routed.runs.len(), routed.vias.len());
                        routed.runs.extend_from_slice(&o.routed.runs);
                        routed.vias.extend_from_slice(&o.routed.vias);
                        for (n, r, v) in o.routed.nets {
                            routed
                                .nets
                                .push((n, (r0 + r.0, r0 + r.1), (v0 + v.0, v0 + v.1)));
                        }
                        vias = vias.saturating_sub(o.vias_old) + o.vias_new;
                        pops += o.stats.pops;
                        work_of.pops += o.stats.pops;
                        work_of.estimate_pops += o.stats.estimate_pops;
                        work_of.retried += o.retried;
                        work_of.wasted += o.wasted;
                        maze.pops += o.stats.pops;
                        maze.estimate_pops += o.stats.estimate_pops;
                        maze.saturated += o.stats.saturated;
                    }
                    {
                        let _check = live.phase("check");
                        self.cur.check()?;
                    }
                    job.charge(pops)?;
                }
            }
            // The reroutes of the refinement stage do not count: the margin of a net there grows
            // by the step of the stage alone.
            if !refine {
                for r in &rip {
                    let t = &mut tries[r.net as usize];
                    *t = t.saturating_add(1);
                }
            }
            let merge = live.phase("merge");
            self.maze = self.maze.merged(&mut routed);
            drop(merge);
            let scan_phase = live.phase("scan");
            let (s, _) = self.scan(None)?;
            drop(scan_phase);
            let it_stat = IterStat {
                refine,
                rerouted: rip.len() as u64,
                skipped,
                maze,
                span,
                retries,
                regions,
                bulk,
                ..stat(k, &s, vias)
            };
            iterations.push(it_stat);
            let uses = use_of(&s.layers);
            send_row(env, (k, limit), &it_stat, &uses);
            let now = score(&s, vias);
            if now < best.0 {
                let _copy = live.phase("best_copy");
                best = (now, k, self.cur.copy(), self.maze.clone());
                best_use = uses;
            }
            floor.push(best.0.0);
            last = s;
        }
        if stall_end {
            stop = Stop::Stall;
        }
        if last.overflowed == 0 {
            stop = Stop::Clean;
        }
        let (_, at, cur, maze) = best;
        if iterations.last().is_some_and(|s| s.iteration != at) {
            self.cur = cur;
            self.maze = maze;
        }
        self.tries = tries;
        // The state kept is not that of the last row: one more row of its figures at the
        // iteration of the last row, then the stop.
        let (shown_of, kept_of) = (
            track.last().map(|n| iterations[n as usize]),
            iterations[at as usize],
        );
        if let Some(shown) = track.last()
            && shown != at
            && shown_of.is_some_and(|w| {
                (w.overflow, w.demand, w.vias) != (kept_of.overflow, kept_of.demand, kept_of.vias)
            })
        {
            send_row(env, (shown, limit), &iterations[at as usize], &best_use);
        }
        let code = match stop {
            Stop::Clean => "clean",
            Stop::NoNet => "no_net",
            Stop::Stall => "stall",
            Stop::Bound if main_end == Some(MainEnd::Threshold) && neg.refine_iterations == 0 => {
                "share"
            }
            Stop::Bound => "limit",
        };
        track.stop(live, route_global_iter(), code);
        self.report = Some(NegotiationReport {
            iterations,
            best: at,
            stop,
            main_end,
            engine: Engine::Maze,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{MAX_HISTORY, UNIT, grown, order_key};

    #[test]
    fn the_history_grows_by_one_per_overflowed_iteration_and_is_held() {
        assert_eq!(grown(0), UNIT);
        assert_eq!(grown(3 * UNIT), 4 * UNIT);
        assert_eq!(grown(MAX_HISTORY), MAX_HISTORY);
        assert_eq!(grown(u32::MAX), MAX_HISTORY);
    }

    #[test]
    fn the_refinement_order_is_the_most_overflowed_edges_first_and_the_main_order_the_smallest_box()
    {
        let mut nets = [(7_u32, 1_u32), (3, 5), (9, 2), (4, 5)];
        nets.sort_by_key(|&(hp, hits)| order_key(true, hp, hits));
        assert_eq!(nets.map(|n| n.1), [5, 5, 2, 1]);
        nets.sort_by_key(|&(hp, hits)| order_key(false, hp, hits));
        assert_eq!(nets.map(|n| n.0), [3, 4, 7, 9]);
    }
}
