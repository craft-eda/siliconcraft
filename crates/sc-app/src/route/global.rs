//! `route.global`: the routing estimate, then 3D maze rip-up and reroute under negotiated
//! congestion, stored as the `groute` extension.

use std::sync::Arc;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_kernel::Ctx;
use sc_route::{RouteGlobalKnobs, RouteMazeKnobs, Stop};
use schemars::JsonSchema;
use serde::Serialize;

use super::estimate::{
    Prepared, RouteEstimateParams, RouteEstimated, model_view, prepare, scope_of, summarize,
};
use sc_route::groute::{GViaRow, GWire, Groute, GrouteCapacity, GrouteGrid, GrouteLayer};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(RouteGlobalCmd));
}

/// One iteration of rip-up and reroute (0: the estimate).
#[derive(Debug, Serialize, JsonSchema)]
pub struct GlobalIteration {
    /// The iteration.
    pub iteration: u32,
    /// The demand above the free track length, summed over the edges and layers, in um.
    pub overflow_um: f64,
    /// The edge and layer pairs with overflow.
    pub overflow_gcell_layers: u64,
    /// The demand of all edges and layers in um: one grid cell length per crossed edge.
    pub demand_um: f64,
    /// The via levels.
    pub vias: u64,
    /// Whether the iteration is one of the refinement stage.
    pub refine: bool,
    /// The nets routed by maze in the iteration.
    pub rerouted: u64,
    /// The nodes the maze searches took from their queues.
    pub maze_pops: u64,
    /// The sum over the phases of the iteration of the nodes of their largest parallel unit:
    /// `maze_pops` over this is the most speed-up from threads.
    pub maze_span: u64,
    /// The routes of bulk batches that were thrown away and searched again.
    pub maze_retries: u64,
}

/// The output of `route.global`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RouteGlobalOut {
    /// The final routes, in the form of `route.estimate`.
    #[serde(flatten)]
    pub routes: RouteEstimated,
    /// `clean` (no overflow left), `bound` (the refinement stage ran its
    /// `route.global.refine_iterations`; the main stage before it ended at its threshold or at
    /// `route.global.iterations`) or `no_net` (overflow is left on nets that all span more than
    /// `route.maze.max_nodes` nodes).
    pub stop: String,
    /// The iteration whose state is kept (0: the estimate).
    pub kept_iteration: u32,
    /// The nets whose final route is a maze route.
    pub nets_maze: u64,
    /// The estimate and every iteration.
    pub iterations: Vec<GlobalIteration>,
}

/// The metrics `route.global.iter.regions.*` and `route.global.iter.bulk.*` of each iteration:
/// the work of the searches of each kind of phase (counts, never times).
fn phase_work_metrics(ev: &mut sc_api::event::EventBuf, iterations: &[sc_route::IterStat]) {
    for s in iterations {
        let k = Some(s.iteration);
        for (kind, w) in [("regions", &s.regions), ("bulk", &s.bulk)] {
            let fields = [
                ("phases", w.phases),
                ("units", w.units),
                ("nets", w.nets),
                ("rounds", w.rounds),
                ("pops", w.pops),
                ("estimate_pops", w.estimate_pops),
                ("span", w.span),
                ("bound", w.bound),
                ("box_nodes", w.box_nodes),
                ("box_nodes_max", w.box_nodes_max),
                ("side_sum", w.side_sum),
                ("side_max", w.side_max),
                ("retried", w.retried),
                ("wasted", w.wasted),
            ];
            #[allow(clippy::cast_precision_loss, reason = "counts")]
            for (name, v) in fields {
                ev.metric(k, &format!("route.global.iter.{kind}.{name}"), v as f64);
            }
        }
    }
}

struct RouteGlobalCmd;

#[allow(
    clippy::cast_precision_loss,
    reason = "lengths and counts for reporting"
)]
fn um(v: f64, dbu: u32) -> f64 {
    v / f64::from(dbu)
}

/// The stored route of every net of `prep` with at least two pins.
fn stored(prep: &Prepared, capacity: GrouteCapacity) -> Groute {
    let r = prep.est.router();
    let g = r.grid();
    let [ax, ay] = g.tiles().axis();
    let mut out = Groute::new(GrouteGrid {
        xs: ax.edges().to_vec(),
        ys: ay.edges().to_vec(),
        layers: prep
            .layers
            .iter()
            .enumerate()
            .map(|(l, x)| GrouteLayer {
                name: x.name.clone(),
                horizontal: g.horizontal(l),
            })
            .collect(),
        pin_layer: r.pin_layer(),
        capacity: Some(capacity),
    });
    let (mut runs, mut vias, mut pins) = (Vec::new(), Vec::new(), Vec::new());
    let mut wires: Vec<GWire> = Vec::new();
    let mut vrows: Vec<GViaRow> = Vec::new();
    for net in 0..r.net_count() {
        r.pin_cells(net, &mut pins);
        if pins.len() < 2 {
            continue;
        }
        pins.sort_unstable();
        pins.dedup();
        r.wires(net, &mut runs, &mut vias);
        wires.clear();
        wires.extend(runs.iter().map(|w| (w.layer, w.line, w.lo, w.hi)));
        vrows.clear();
        vrows.extend(vias.iter().map(|v| (v.layer, v.x, v.y)));
        out.push(
            u32::try_from(net).unwrap_or(u32::MAX),
            &wires,
            &vrows,
            &pins,
        );
    }
    out
}

impl Command<Ctx> for RouteGlobalCmd {
    type Params = RouteEstimateParams;
    type Output = RouteGlobalOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.global",
            "Global routing: the estimate, then maze rip-up and reroute under negotiated congestion",
            CommandKind::Mutation,
            Stability::Experimental,
            &["route.estimate", "route.global", "route.maze", "timing"],
            &[],
        )
        .with_outputs(&["map_out", "nets_out"])
        .with_plain_strings(&["min_layer", "max_layer"])
        .with_description(
            "Routes every net on the grid of `route.estimate` (square GCells of `tile_um` microns over the routing layers from `min_layer` to `max_layer`) and stores the result in the design. It starts from the routes of the estimate: Steiner trees, pattern routes with layers by dynamic programming and one pattern rip-up pass (see `route.estimate` and its knobs).\n\n\
            Then each iteration rips up every net whose route crosses an edge between two GCells whose demand on a layer is above its free track length and routes it again by A* search over the GCells and layers of a box around its pins (`route.global.margin`, grown by `route.global.margin_growth` per earlier maze route of the net, at most `route.maze.max_nodes` nodes), one pin at a time from the tree built so far, each search within the net's margin plus `route.global.search_margin` of its start and its aim. A wire step costs the cost of NTHU-Route 2.0: a base cost that falls with the iteration plus the history of its edge times a penalty that rises with the fifth power of the demand over the capacity (the negotiated congestion of PathFinder, in the published form with its constants). The history of an edge grows by one after each iteration that ended with it overflowed. Nets with a box side up to `route.global.bulk_side` run in parallel in disjoint squares of the grid (`route.global.region`, doubled per level, each in four shifted partitions), one after the other inside a square. Larger nets run in batches of `route.global.bulk_nets` that search on the same demand; a route that would overflow an edge that had room, because an earlier route of its round took the room, searches again. The result is the same at any thread count.\n\n\
            It stops when no overflow is left, after the main stage (`route.global.iterations`, or at most the share `route.global.main_overflow_share` of the edge and layer pairs with overflow) and the refinement stage (`route.global.refine_iterations`: every net on an overflowed edge rerouted at a cost of 1 per overflowed edge and 0 otherwise, the most overflowed edges crossed first inside a region of the maze schedule, which orders regions and phases itself), and keeps the best state seen (least overflow, then least largest overflow, then least wire plus vias at the via cost of the estimate). Overflow left is the warning `RTE0009`; the schedule in use is the note `RTE0011`; nets too large for one search keep their pattern route (note `RTE0010`).\n\n\
            The output has the fields of `route.estimate` for the final routes, the iteration kept and why it stopped, and per iteration the overflow, demand, vias and nets rerouted. Maze routes run from GCell centre to GCell centre, so their wire length per layer is their length between GCell centres. The metrics are those of `route.estimate` under `route.global.` and, per iteration, `route.global.iter.overflow_um`, `route.global.iter.demand_um`, `route.global.iter.vias`, `route.global.iter.rerouted`, `route.global.iter.maze_pops`, `route.global.iter.maze_span` and `route.global.iter.maze_retries`, and for the regions phases and the bulk batches of the iteration (`regions` and `bulk` in `route.global.iter.<kind>.<field>`) the work of the searches by what they did, never by time: `phases`, `units`, `nets`, `rounds`, `pops`, `estimate_pops` (the part of `pops` that the estimates of the searches took), `span` (the sum over the barriers of the work of the largest unit), `bound` (the sum over the barriers of the larger of the largest unit and the work over 8 lanes), `box_nodes`, `box_nodes_max`, `side_sum` and `side_max` (the search box of each net routed), and `retried` and `wasted` (the searches of the refinement stage thrown away by the speculation, and their pops, not counted in `pops`). The time of each part is in `phases.json`, under the phases `iteration` (`rip_up`, `maze` with `cost_cache`, `plan`, `regions` and `bulk` with `take_out`, `refresh`, `search` and `add` inside it, `check`, then `merge`, `scan`, `best_copy`). Demand (`route.global.iter.demand_um`, `route.global.demand_um`) is one GCell length per crossed edge. The wire ratio, the demand ratio and the detour factor of the final routes, and the demand, use and overflow of each layer, are in the output and in the notes `RTE0045` and `RTE0046`, with the metrics `route.global.wire_ratio`, `route.global.demand_ratio` and `route.global.detour_factor` (see `route.estimate`). The routes are stored as the `groute` extension and the command provides `global_routed`; `io.write_guides` writes them as route guides.",
        )
        .with_examples(const { &[
            Example::flow(
                "Global routing of a placed DEF on GCells of 6.9 um over met1 to met5",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }

[[step]]
path = "route"
command = "route.global"
params = { tile_um = 6.9, min_layer = "met1", max_layer = "met5" }
"#,
            ),
        ]})
        .with_see_also(&["route.estimate", "io.write_guides"])
        .with_diagnostics(&[
            "GRD0001", "GRD0002", "GRD0003", "GRD0004", "GRD0005", "GRD0006", "GRD0011",
            "GRD0012", "GRD0013", "GRD0014", "GRD0015", "GRD0016", "GRD0017", "RTE0001",
            "RTE0002", "RTE0003", "RTE0004", "RTE0005", "RTE0007", "RTE0009", "RTE0010",
            "RTE0011", "RTE0042", "RTE0045", "RTE0046", "PLC0001", "IO0002",
        ])
        .with_optional_phases(&[
            "iteration",
            "rip_up",
            "cost_cache",
            "maze",
            "plan",
            "regions",
            "bulk",
            "take_out",
            "refresh",
            "search",
            "add",
            "check",
            "merge",
            "scan",
            "best_copy",
        ])
        .with_undoable(true)
        .with_summary(&["route.global.wirelength_um", "route.global.overflow_um"])
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed],
            &[Fact::GlobalRouted],
            &[],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: RouteEstimateParams) -> Result<RouteGlobalOut, Diagnostic> {
        let gk = RouteGlobalKnobs::from_values(&ctx.env.knobs)?;
        let mk = RouteMazeKnobs::from_values(&ctx.env.knobs)?;
        let snap = ctx.db.snapshot();
        let scope = scope_of(&ctx.env, p.tile_um, &p.min_layer, &p.max_layer)?;
        let mut prep = prepare(&mut ctx.env, &snap, &scope, (gk, mk))?;
        let note = prep.est.router().negotiation_settings().note();
        ctx.env.emit(note);
        // The rows carry the lowest layers only when there are more than a row holds.
        let layers = prep.est.router().negotiation_settings().rows.layers.len();
        if let Some(n) = sc_route::rows::layers_note(layers) {
            ctx.env.emit(n);
        }
        let rep = {
            let view = model_view(&prep.model);
            prep.est
                .router_mut()
                .route_with(&view, &ctx.env.job, &ctx.env.live)?
        };
        let routes = summarize(ctx, "route.global", &prep.parts(), &snap.design, &p)?;
        let dbu = prep.dbu;
        for d in rep.diagnostics() {
            ctx.env.emit(d);
        }
        let frac = f64::from(1_u32 << sc_grid::capacity::TRACK_FRAC_BITS);
        #[allow(
            clippy::cast_precision_loss,
            reason = "lengths and counts for reporting"
        )]
        let iterations: Vec<GlobalIteration> = rep
            .iterations
            .iter()
            .map(|s| GlobalIteration {
                iteration: s.iteration,
                overflow_um: um(s.overflow as f64 / frac, dbu),
                overflow_gcell_layers: s.overflowed,
                demand_um: um(s.demand as f64, dbu),
                vias: s.vias,
                refine: s.refine,
                rerouted: s.rerouted,
                maze_pops: s.maze.pops,
                maze_span: s.span,
                maze_retries: s.retries,
            })
            .collect();
        for it in &iterations {
            let k = Some(it.iteration);
            let ev = &mut ctx.env.events;
            ev.metric(k, "route.global.iter.overflow_um", it.overflow_um);
            ev.metric(k, "route.global.iter.demand_um", it.demand_um);
            #[allow(clippy::cast_precision_loss, reason = "counts")]
            {
                ev.metric(k, "route.global.iter.vias", it.vias as f64);
                ev.metric(k, "route.global.iter.rerouted", it.rerouted as f64);
                ev.metric(k, "route.global.iter.maze_pops", it.maze_pops as f64);
                ev.metric(k, "route.global.iter.maze_span", it.maze_span as f64);
                ev.metric(k, "route.global.iter.maze_retries", it.maze_retries as f64);
            }
        }
        phase_work_metrics(&mut ctx.env.events, &rep.iterations);
        let nets_maze = prep.est.router().maze_nets().len() as u64;
        #[allow(clippy::cast_precision_loss, reason = "counts")]
        {
            let ev = &mut ctx.env.events;
            ev.metric(None, "route.global.iterations", f64::from(rep.runs()));
            ev.metric(None, "route.global.kept_iteration", f64::from(rep.best));
            ev.metric(None, "route.global.maze_nets", nets_maze as f64);
            let saturated: u64 = rep.iterations.iter().map(|s| s.maze.saturated).sum();
            ev.metric(None, "route.global.saturated", saturated as f64);
        }
        let capacity = GrouteCapacity::of(
            p.tile_um,
            &p.min_layer,
            &p.max_layer,
            &sc_route::RouteEstimateKnobs::from_values(&ctx.env.knobs)?,
            sc_route::groute::capacity_digest(prep.est.router().grid().cap()),
        );
        let value = stored(&prep, capacity);
        debug_assert_eq!(value.validate(), Ok(()));
        let mut t = ctx.db.begin();
        if let Err(e) = t.set_extension(Arc::new(value)) {
            drop(t);
            return Err(Diagnostic::from(e));
        }
        let _ = t.commit("route.global");
        Ok(RouteGlobalOut {
            routes,
            stop: match rep.stop {
                Stop::Clean => "clean",
                Stop::Bound => "bound",
                Stop::Stall => "stall",
                Stop::NoNet => "no_net",
            }
            .to_owned(),
            kept_iteration: rep.best,
            nets_maze,
            iterations,
        })
    }
}
