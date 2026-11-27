//! `route.estimate`: Steiner trees, 3D pattern routing with layer assignment on the `grid cell`
//! grid, and the congestion map and per-layer lengths it gives.

use std::fmt::Write as _;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_core::names::NameLookup as _;
use sc_db::library::model::LayerKind;
use sc_format::IO0002;
use sc_grid::capacity::{CapacityMap, Demand, LayerInput, TRACK_FRAC_BITS, overflow_stats};
use sc_grid::congestion::{
    CongestionEstimator as _, CostClass, DirtySet, LayerDetail, Need, admits,
};
use sc_grid::layers::{RoutingLayer, blockers, routing_layers};
use sc_grid::resource::ResourceModel;
use sc_kernel::{Ctx, try_map};
use sc_place::rudy::ModelView;
use sc_place::{PlaceModel, hpwl};
use sc_route::PatternEstimator;
use sc_route::codes::{ESTIMATE_NEEDS, PIN_LAYER};
use sc_route::reserve::{Reserve, local_use, reserve_capacity, reserve_uniform};
use sc_route::{
    LogisticCost, Negotiation, PatternDp, RouteEstimateKnobs, RouteGlobalKnobs, RouteGrid,
    RouteMazeKnobs, RouterParts, SteinerTopology,
};
use sc_steiner::SteinerKnobs;
use sc_timing::TimingKnobs;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::place::maps::{PeakTile, TopOut, die, die_grid, top_metrics, top_out};
use crate::place::wire_ratio::{Capacities, ratio, show};
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(RouteEstimateCmd));
}

/// The parameters of `route.estimate`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RouteEstimateParams {
    /// The side of a square grid cell in microns, rounded to whole database units. There is no
    /// default.
    pub tile_um: f64,
    /// The lowest routing layer that carries wires, by its library name.
    pub min_layer: String,
    /// The highest routing layer that carries wires, by its library name.
    pub max_layer: String,
    /// A tab-separated file of every grid cell: column, row, lower-left corner, demand and
    /// capacity summed over the layers, then the free tracks and the demand of each layer.
    /// Nothing is written without it.
    #[serde(default)]
    pub map_out: Option<String>,
    /// A tab-separated file of every net with a tree edge, in net order: name, pins, tree
    /// edges, the wire length, the length between grid cell centres, the straight runs on the
    /// grid, the vias, then the length between grid cell centres of each layer. Lengths in DBU.
    /// Nothing is written without it.
    #[serde(default)]
    pub nets_out: Option<String>,
}

/// One routing layer of the estimate.
#[derive(Debug, Serialize, JsonSchema)]
pub struct EstimateLayer {
    /// The layer name.
    pub name: String,
    /// `horizontal` or `vertical`: the direction of its tracks and wires.
    pub direction: String,
    /// The wire length on the layer in um.
    pub wirelength_um: f64,
    /// The via levels that reach the layer from below (the pin layer under the lowest routing
    /// layer counts as a layer): the sum over the layers is `vias` of the output.
    pub vias: u64,
    /// The wire demand of the edges on the layer in um: one grid cell length per crossed edge
    /// (wire inside one grid cell crosses no edge and is not demand).
    pub demand_um: f64,
    /// The free track length of the layer in um.
    pub capacity_um: f64,
    /// The demand above the free track length, summed over the grid cells of the layer, in um.
    pub overflow_um: f64,
    /// The grid cells whose demand on the layer is above their free track length.
    pub overflow_gcells: u64,
    /// The track length of the layer inside the core in um, before blockers and reserve.
    pub raw_capacity_um: f64,
    /// The demand over the free track length of the layer; `null` without capacity.
    pub demand_ratio: Option<f64>,
    /// The 95th percentile of the use (demand over free track length) of the grid cells with
    /// capacity on the layer.
    pub p95_use: f64,
    /// The largest use of a grid cell on the layer.
    pub peak_use: f64,
}

/// The output of `route.estimate`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RouteEstimated {
    /// The grid cell side in database units, after `route.estimate.coarsen`.
    pub gcell_dbu: i64,
    /// The columns of the grid.
    pub columns: u64,
    /// The rows of the grid.
    pub rows: u64,
    /// The routing layers, lowest first.
    pub layers: Vec<EstimateLayer>,
    /// The nets with at least one tree edge.
    pub nets_routed: u64,
    /// The tree edges.
    pub tree_edges: u64,
    /// The nets that the rip-up pass routed again.
    pub nets_ripped: u64,
    /// The wire length of all layers in um.
    pub wirelength_um: f64,
    /// The wire length between grid cell centres in um: the pieces of the routes from grid
    /// cell centre to grid cell centre, a piece that two tree edges of a net share counted
    /// once. The length a router that keeps grid cell coordinates only measures.
    pub grid_wirelength_um: f64,
    /// The straight runs of the routes on the grid: maximal pieces on one layer and row or
    /// column, split where a via of the net meets the layer.
    pub runs: u64,
    /// The length between grid cell centres plus one grid cell side per straight run, in um:
    /// the length of a global router that counts half a grid cell at both ends of every run.
    pub run_wirelength_um: f64,
    /// The via levels: one per layer crossed at each bend and in each stack at a tree node.
    pub vias: u64,
    /// The demand of all edges and layers in um: one grid cell length per crossed edge.
    pub demand_um: f64,
    /// The free track length of all grid cells and layers in um.
    pub capacity_um: f64,
    /// The demand above the free track length per grid cell and layer, summed, in um.
    pub overflow_um: f64,
    /// The grid cell and layer pairs whose demand is above their free track length.
    pub overflow_gcell_layers: u64,
    /// Summed over the layers: the demand above the free track length, summed over the
    /// grid cells, in um.
    pub overflow_2d_um: f64,
    /// Summed over the layers: the grid cells whose demand is above their free track length.
    pub overflow_2d_gcells: u64,
    /// Summed over the layers: the largest demand over capacity of a grid cell with capacity.
    pub peak_utilisation: f64,
    /// Where it is, the first grid cell in row order on a tie.
    pub peak_utilisation_tile: PeakTile,
    /// Summed over the layers: the 0.5, 1, 2 and 5 percent of the grid cells with capacity with
    /// the highest utilisation, their mean demand over capacity (the shares of ACE).
    pub top: Vec<TopOut>,
    /// The half-perimeter wirelength of the placement in um, as `place.check` measures it.
    pub hpwl_um: f64,
    /// The track length of all layers inside the core in um, before blockers and reserve.
    pub raw_capacity_um: f64,
    /// The HPWL over the usable capacity (`capacity_um`); `null` without capacity.
    pub wire_ratio: Option<f64>,
    /// The demand over the usable capacity; `null` without capacity.
    pub demand_ratio: Option<f64>,
    /// The demand over the HPWL; `null` without wire.
    pub detour_factor: Option<f64>,
}

/// What `route.estimate` reads of a provider: the demand of every layer, at the cost of a step.
const ESTIMATE_NEED: Need = Need {
    layers: LayerDetail::PerLayer,
    max_cost: CostClass::PerStep,
};

/// Refuses a provider that cannot give what `route.estimate` reads (`RTE0048`).
fn check_estimator(meta: &sc_grid::congestion::EstimatorMeta) -> Result<(), Diagnostic> {
    if admits(meta, &ESTIMATE_NEED) {
        return Ok(());
    }
    Err(Diagnostic::new(
        ESTIMATE_NEEDS,
        format!(
            "the estimator `{}` gives {:?} demand at cost {:?} and `route.estimate` needs {:?} demand at cost {:?} or below",
            meta.id, meta.layers, meta.cost, ESTIMATE_NEED.layers, ESTIMATE_NEED.max_cost
        ),
    ))
}

/// The rows of grid cells per task of the map file.
const ROWS_PER_TASK: usize = 64;

/// The map file: a header, then one line per grid cell in tile order.
fn map_text(
    cap: &CapacityMap,
    names: &[String],
    demand: &[Vec<u32>],
    sum: &[i64],
) -> Result<String, Diagnostic> {
    let g = cap.grid();
    let lengths = cap.lengths();
    let dirs: Vec<&str> = cap
        .layers()
        .iter()
        .map(|l| if l.horizontal { "h" } else { "v" })
        .collect();
    let dirs = dirs.join("\t");
    let mut head = format!(
        "# per grid cell and layer the values are those of the edge from the previous cell along the layer (the left edge on a horizontal layer, the lower edge on a vertical one; 0 capacity in the first column or row); demand: DBU of wire times 2^0; capacity: DBU of free track over all layers times 2^{TRACK_FRAC_BITS}; layers: free tracks times 2^{TRACK_FRAC_BITS}, then the demand in DBU; x, y: the lower-left corner in DBU\n# directions\t{dirs}\n# extent\t{} {}\ncolumn\trow\tx\ty\tdemand\tcapacity",
        g.area().hi.x,
        g.area().hi.y,
    );
    for n in names {
        let _ = write!(head, "\t{n}");
    }
    for n in names {
        let _ = write!(head, "\t{n}.demand");
    }
    head.push('\n');
    let chunks: Vec<usize> = (0..g.ny().div_ceil(ROWS_PER_TASK)).collect();
    let parts = try_map(&chunks, |_, &c| {
        let mut t = String::new();
        for j in c * ROWS_PER_TASK..((c + 1) * ROWS_PER_TASK).min(g.ny()) {
            for i in 0..g.nx() {
                let k = g.index(i, j);
                let at = g.tile(i, j).lo;
                let _ = write!(
                    t,
                    "{i}\t{j}\t{}\t{}\t{}\t{}",
                    at.x, at.y, sum[k], lengths[k]
                );
                for l in cap.layers() {
                    let _ = write!(t, "\t{}", l.tracks[k]);
                }
                for d in demand {
                    let _ = write!(t, "\t{}", d[k]);
                }
                t.push('\n');
            }
        }
        Ok(t)
    })?;
    Ok(head + &parts.concat())
}

/// The nets per task of the net file.
const NETS_PER_TASK: usize = 1024;

/// The net file: a comment with the units, a header, then one line per net with a tree edge,
/// in net order.
fn nets_text(
    router: &sc_route::PatternRouter,
    model: &PlaceModel,
    d: &sc_db::Design,
    names: &[String],
    (dbu, side): (u32, i64),
) -> Result<String, Diagnostic> {
    let mut head = format!(
        "# lengths in DBU at {dbu} per um; grid cell side {side} DBU\nnet\tpins\tedges\tlength\tgrid_length\truns\tvias"
    );
    for n in names {
        let _ = write!(head, "\t{n}");
    }
    head.push('\n');
    let n = router.net_count();
    let chunks: Vec<usize> = (0..n.div_ceil(NETS_PER_TASK)).collect();
    let parts = try_map(&chunks, |_, &c| {
        let mut t = String::new();
        let mut l = sc_route::pattern::NetLengths::default();
        let mut work = sc_route::pattern::LengthWork::default();
        for net in c * NETS_PER_TASK..((c + 1) * NETS_PER_TASK).min(n) {
            let edges = router.with_route(net, |_, r| r.len());
            if edges == 0 {
                continue;
            }
            router.net_lengths(net, &mut l, &mut work);
            let id = sc_core::id::NetId::new(u32::try_from(net).unwrap_or(u32::MAX));
            let _ = write!(t, "{}", d.name(*d.nets.name.get(id.raw())));
            if let Some(b) = d.nets.bit_of(id) {
                let _ = write!(t, "[{b}]");
            }
            let _ = write!(
                t,
                "\t{}\t{edges}\t{}\t{}\t{}\t{}",
                model.nets.row(net).len(),
                l.length.iter().sum::<u64>(),
                l.grid_length(),
                l.runs,
                l.vias
            );
            for v in &l.grid {
                let _ = write!(t, "\t{v}");
            }
            t.push('\n');
        }
        Ok(t)
    })?;
    Ok(head + &parts.concat())
}

#[allow(clippy::cast_precision_loss, reason = "a length for reporting")]
pub(crate) fn um(dbu: i128, frac_bits: u32, dbu_per_um: u32) -> f64 {
    dbu as f64 / f64::from(1_u32 << frac_bits) / f64::from(dbu_per_um)
}

struct RouteEstimateCmd;

impl Command<Ctx> for RouteEstimateCmd {
    type Params = RouteEstimateParams;
    type Output = RouteEstimated;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "route.estimate",
            "Estimate routing: Steiner trees, pattern routes with layers, congestion map",
            CommandKind::Query,
            Stability::Experimental,
            &["route.estimate", "timing"],
            &[],
        )
        .with_outputs(&["map_out", "nets_out"])
        .with_optional_phases(&["congestion.estimate.pattern"])
        .with_plain_strings(&["min_layer", "max_layer"])
        .with_description(
            "Lays a grid of square GCells of `tile_um` microns over the die (merged by `route.estimate.coarsen`) and counts the routing capacity of each GCell on the routing layers from `min_layer` to `max_layer`, as `place.congestion` does. Each net gets the Steiner tree of the timer's `steiner` wire model on its pins (`timing.pd_degree`, `timing.pd_alpha`). Each tree edge is routed on the grid as an L shape, or as one straight piece when its ends share a row or column, with the layer of each piece chosen by dynamic programming over the tree: the cost is the wire length times a factor that rises as a GCell runs out of free tracks (`route.estimate.congestion_weight`, `route.estimate.slope`), plus `route.estimate.via_gcells` per via level at bends and in the via stack at each tree node, the pin layer included.\n\n\
            The first pass routes every net against the capacity alone. The nets that cross an edge between two GCells whose demand on a layer is then above its free track length (the smaller of the free tracks of its two GCells) are routed again, in order of their box size, against the demand of all the others, with Z shapes as well when `route.estimate.z` is on. Pins are taken on the lowest routing layer of the library (note `RTE0007`).\n\n\
            The output gives per layer the wire length, the demand, the capacity and the overflow, the via count, the nets routed again, and on the layers summed the overflow, the peak utilisation (demand over capacity) and the mean utilisation of the 0.5, 1, 2 and 5 percent of the GCells with the highest one. The metrics are `route.estimate.wirelength_um`, `route.estimate.grid_wirelength_um` (the length between GCell centres, a piece two tree edges of a net share counted once), `route.estimate.runs` (the straight runs on the grid, split where a via meets the layer), `route.estimate.run_wirelength_um` (the length between GCell centres plus one GCell side per run, the length a global router reports when it counts half a GCell at both ends of every run), `route.estimate.vias`, `route.estimate.ripped`, `route.estimate.overflow_um`, `route.estimate.overflow_gcells`, `route.estimate.peak_utilisation`, `route.estimate.top_0_5` to `route.estimate.top_5`, `route.estimate.demand_um` and `route.estimate.capacity_um`. Demand is one GCell length per crossed edge.\n\n\
            The usable capacity (`capacity_um`) is the free track length of the layers as the router counts it: the edges between GCells, blockers taken out, merged by `route.estimate.coarsen`, the reserve of `route.estimate.reserve_*` applied. The raw capacity (`raw_capacity_um`) is the track length inside the core before blockers and reserve. The output and the note `RTE0045` give the wire ratio (the half-perimeter wirelength of the placement over the usable capacity, the one `place.check` measures), the demand ratio (demand over usable capacity) and the detour factor (demand over the half-perimeter wirelength), also as the metrics `route.estimate.hpwl_um`, `route.estimate.raw_capacity_um`, `route.estimate.wire_ratio`, `route.estimate.demand_ratio` and `route.estimate.detour_factor`. Each layer has its demand ratio, the 95th percentile and the peak of the use of its GCells (demand over free track length of the edge) and its raw capacity, one note `RTE0046` per layer.\n\n\
            `map_out` writes every GCell to a tab-separated file (capacity and demand are those of the edge from the previous GCell along each layer) and `nets_out` every net with its lengths, runs and vias. The result is the same at any thread count. It changes no design state.",
        )
        .with_examples(const { &[
            Example::flow(
                "The routing estimate of a placed DEF on GCells of 6.9 um over met1 to met5",
                r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "place"
command = "io.read_placed_def"
params = { def = "crates/sc-io/testdata/def/sky130_flat.def" }

[[step]]
path = "estimate"
command = "route.estimate"
params = { tile_um = 6.9, min_layer = "met1", max_layer = "met5" }
"#,
            ),
        ]})
        .with_see_also(&["place.congestion", "place.rudy"])
        .with_diagnostics(&[
            "GRD0001", "GRD0002", "GRD0003", "GRD0004", "GRD0005", "GRD0006", "GRD0011",
            "GRD0012", "GRD0013", "GRD0014", "GRD0015", "GRD0016", "GRD0017", "RTE0001",
            "RTE0002",
            "RTE0003", "RTE0004", "RTE0005", "RTE0007", "RTE0045", "RTE0046", "PLC0001", "IO0002",
        ])
        .with_summary(&["route.estimate.wirelength_um", "route.estimate.overflow_um"])
        .with_facts(&[Fact::Library, Fact::Netlist, Fact::Floorplan, Fact::Placed], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, p: RouteEstimateParams) -> Result<RouteEstimated, Diagnostic> {
        let snap = ctx.db.snapshot();
        let mut prep = prepare(ctx, &snap, &p, None)?;
        let view = model_view(&prep.model);
        let meta = prep.est.meta();
        check_estimator(&meta)?;
        {
            let _p = ctx.env.live.phase(meta.phase);
            prep.est
                .update(&view, DirtySet::All, &prep.res, &ctx.env.job)?;
        }
        summarize(ctx, "route.estimate", &prep, &snap.design, &p)
    }
}

/// What `route.estimate` and `route.global` share: the router over the capacity of the grid,
/// the placement model it reads and the routing layers.
pub(super) struct Prepared {
    /// The provider `pattern` over the router of the step.
    pub est: PatternEstimator,
    /// The resource model: the capacity the router plans with.
    pub res: ResourceModel,
    pub model: PlaceModel,
    pub layers: Vec<RoutingLayer>,
    pub dbu: u32,
}

/// The placed nets of `model`.
pub(super) fn model_view(model: &PlaceModel) -> ModelView<'_> {
    ModelView::new(model, &model.objs.at, &model.objs.orient)
}

/// Builds the router of `p` on the snapshot: the layers, the capacity (coarsened by
/// `route.estimate.coarsen`), the costs and the trees, and the negotiation of `full`
/// (the `route.global` and `route.maze` knobs when `full` is given, else their defaults,
/// which the estimate never reads). Emits the notes of the model, the layers and the pins.
pub(super) fn prepare(
    ctx: &mut Ctx,
    snap: &sc_db::Snapshot,
    p: &RouteEstimateParams,
    full: Option<(RouteGlobalKnobs, RouteMazeKnobs)>,
) -> Result<Prepared, Diagnostic> {
    let knobs = RouteEstimateKnobs::from_values(&ctx.env.knobs)?;
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    let d = &snap.design;
    let (model, notes) = PlaceModel::build(snap, &ctx.env.job)?;
    let dbu = model.dbu_per_um;
    for n in notes {
        ctx.env.emit(n);
    }
    let Capacity { layers, cap } = usable_capacity(
        ctx,
        snap,
        &model,
        (p.tile_um, &p.min_layer, &p.max_layer),
        true,
    )?;
    let Some(libs) = d.libs.clone() else {
        return Err(Diagnostic::new(
            sc_grid::codes::NOT_A_ROUTING_LAYER,
            "no library is loaded, so there are no routing layers",
        ));
    };
    // The pins: on the lowest routing layer of the library, as an index into the layers
    // of the estimate (below 0 when it is under `min_layer`).
    let all = libs.layers();
    let routing: Vec<usize> = (0..all.len())
        .filter(|&i| all[i].kind == LayerKind::Routing)
        .collect();
    let first = layers[0].id.index();
    let below = routing.iter().take_while(|&&i| i < first).count();
    let pin_layer = -i32::try_from(below).unwrap_or(i32::MAX);
    let res = ResourceModel::new(cap);
    // The router plans on the edge capacity of the model: one capacity, one use function.
    let grid = RouteGrid::from_model(&res)?;
    let via_dbu = via_cost_dbu(knobs.via_gcells, p.tile_um, knobs.coarsen, dbu);
    let (extra, no_r) = layer_extra(all, &layers, knobs.layer_r_weight);
    if !no_r.is_empty() {
        ctx.env.emit(Diagnostic::new(
            sc_route::codes::LAYER_NO_R,
            format!(
                "the routing layers {} have no resistance, so wire costs the same on every layer",
                no_r.join(", ")
            ),
        ));
    }
    let base =
        LogisticCost::new(knobs.congestion_weight, knobs.slope, via_dbu).with_layer_extra(extra);
    let (gk, mk) = full.unwrap_or_default();
    let negotiation =
        Negotiation::from_knobs(&gk, &mk, base.clone(), via_dbu, row_units(&layers, dbu));
    let router = PatternEstimator::pattern(RouterParts {
        grid,
        cost: Box::new(base),
        topology: Box::new(SteinerTopology::new(SteinerKnobs::new(
            usize::try_from(tk.pd_degree).unwrap_or(usize::MAX),
            tk.pd_alpha,
        ))?),
        assign: Box::new(PatternDp),
        pin_layer,
        z: knobs.z,
        window: sc_route::router::WINDOW,
        negotiation,
    });
    Ok(Prepared {
        est: router,
        res,
        model,
        layers,
        dbu,
    })
}

/// The units of the loop rows of routing: the DBU per um and the layer names, lowest first.
fn row_units(layers: &[RoutingLayer], dbu: u32) -> sc_route::RowUnits {
    sc_route::RowUnits {
        dbu_per_um: dbu,
        layers: layers.iter().map(|l| l.name.clone()).collect(),
    }
}

/// The usable capacity: the routing layers of a step and the capacity map the global router
/// works on.
pub(crate) struct Capacity {
    /// The routing layers from the lowest to the highest, with their tracks.
    pub layers: Vec<RoutingLayer>,
    /// The free tracks of the grid (blockers taken out, merged by `route.estimate.coarsen`, the
    /// share that `route.estimate.reserve_*` keeps for pins and local wiring taken out).
    pub cap: CapacityMap,
}

/// The capacity that `route.estimate`, `route.global` and the wire ratio of `place.check` read:
/// the layers from `min` to `max`, the free tracks of a grid of `tile_um` `GCell`s over the die
/// without the blockers, coarsened and reserved by the knobs `route.estimate.*`. Emits the
/// notes of the layers and the blockers, and the note `RTE0007` with `pin_note`.
///
/// # Errors
/// The errors of the die, the grid, the layers and the capacity.
pub(crate) fn usable_capacity(
    ctx: &mut Ctx,
    snap: &sc_db::Snapshot,
    model: &PlaceModel,
    (tile_um, min, max): (f64, &str, &str),
    pin_note: bool,
) -> Result<Capacity, Diagnostic> {
    let knobs = RouteEstimateKnobs::from_values(&ctx.env.knobs)?;
    let d = &snap.design;
    let area = die(d)?;
    let Some(libs) = d.libs.clone() else {
        return Err(Diagnostic::new(
            sc_grid::codes::NOT_A_ROUTING_LAYER,
            format!("no library is loaded, so `{min}` is not a routing layer"),
        ));
    };
    let (layers, layer_notes) = routing_layers(d, &libs, area, min, max)?;
    let fine = die_grid(d, tile_um, model.dbu_per_um)?;
    for n in layer_notes {
        ctx.env.emit(n);
    }
    if pin_note {
        let all = libs.layers();
        if let Some(first) = all.iter().find(|l| l.kind == LayerKind::Routing) {
            ctx.env.emit(Diagnostic::new(
                PIN_LAYER,
                format!(
                    "pins are taken on `{}`, the lowest routing layer of the library",
                    first.name
                ),
            ));
        }
    }
    let ids: Vec<_> = layers.iter().map(|l| l.id).collect();
    let (shapes, shape_notes) = blockers(d, &libs, &ids)?;
    for n in shape_notes {
        ctx.env.emit(n);
    }
    ctx.env
        .job
        .charge(shapes.iter().map(|s| s.len() as u64).sum())?;
    let inputs: Vec<LayerInput<'_>> = layers
        .iter()
        .zip(&shapes)
        .map(|(l, s)| LayerInput {
            id: l.id,
            tracks: &l.tracks,
            shapes: s,
        })
        .collect();
    let mut cap = CapacityMap::build(&fine, &inputs)?;
    ctx.env.job.charge((fine.len() * layers.len()) as u64)?;
    let factor = usize::try_from(knobs.coarsen).unwrap_or(1);
    if factor > 1 {
        cap = cap.coarsen(factor, factor);
    }
    apply_reserve(ctx, &knobs, &layers, model, &mut cap)?;
    Ok(Capacity { layers, cap })
}

/// Takes the capacity pins and local wiring will use out of `cap` (the soft capacity of
/// `route.estimate.reserve_*`), on the grid of `cap`; notes it as `RTE0034`.
fn apply_reserve(
    ctx: &mut Ctx,
    knobs: &RouteEstimateKnobs,
    layers: &[RoutingLayer],
    model: &PlaceModel,
    cap: &mut CapacityMap,
) -> Result<(), Diagnostic> {
    let names: Vec<&str> = layers.iter().map(|l| l.name.as_str()).collect();
    let mut on = vec![knobs.reserve_layers.is_empty(); layers.len()];
    for want in &knobs.reserve_layers {
        let Some(i) = names.iter().position(|n| n == want) else {
            return Err(Diagnostic::new(
                sc_route::codes::RESERVE_LAYER,
                format!(
                    "`{want}` in `route.estimate.reserve_layers` is not a routing layer of the estimate ({})",
                    names.join(", ")
                ),
            ));
        };
        on[i] = true;
    }
    if knobs.reserve_max >= 1.0 && knobs.reserve_min >= 1.0 {
        return Ok(());
    }
    if knobs.reserve_min > knobs.reserve_max {
        return Err(Diagnostic::new(
            sc_route::codes::RESERVE_ORDER,
            format!(
                "`route.estimate.reserve_min` ({}) is above `reserve_max` ({})",
                knobs.reserve_min, knobs.reserve_max
            ),
        ));
    }
    let r = Reserve {
        max: knobs.reserve_max,
        min: knobs.reserve_min,
        mid: knobs.reserve_mid,
        slope: knobs.reserve_slope,
        rudy_weight: knobs.reserve_rudy_weight,
        layers: on,
    };
    // Uniform share: no pin or wire counts, no congestion, no ratio array.
    let counts = if r.min >= r.max {
        reserve_uniform(cap, &r);
        None
    } else {
        let view = model_view(model);
        let used = local_use(cap.grid(), &view)?;
        reserve_capacity(cap, &used, &r);
        Some((
            used.pins.iter().map(|&p| u128::from(p)).sum::<u128>(),
            used.wire.iter().map(|&w| u128::from(w)).sum::<u128>()
                >> sc_route::reserve::WIRE_FRAC_BITS,
        ))
    };
    let on: Vec<&str> = names
        .iter()
        .zip(&r.layers)
        .filter(|&(_, &o)| o)
        .map(|(n, _)| *n)
        .collect();
    let what = match counts {
        Some((pins, wire)) => format!(
            "{pins} pins and {wire} DBU of wire spread over the nets; logistic ratio around {} with slope {}",
            r.mid, r.slope
        ),
        None => "the same share in every GCell".to_owned(),
    };
    ctx.env.emit(Diagnostic::new(
        sc_route::codes::RESERVE,
        format!(
            "the capacity of {} keeps {} to {} of its free tracks ({what})",
            on.join(", "),
            r.min,
            r.max,
        ),
    ));
    Ok(())
}

/// The cost of one via level in DBU of wire: `via_gcells` sides of the `GCell` of the grid routed.
fn via_cost_dbu(via_gcells: f64, tile_um: f64, coarsen: i64, dbu_per_um: u32) -> u64 {
    #[allow(clippy::cast_precision_loss, reason = "a small factor")]
    let side_um = tile_um * coarsen as f64;
    let v = (via_gcells * side_um * f64::from(dbu_per_um)).round_ties_even();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a knob of at most 10000 GCell sides"
    )]
    let v = v.max(0.0) as u64;
    v
}

/// What one DBU of wire costs more on each routing layer, `weight * R / Rmax` in `1/256`, and the
/// layers without a resistance. With such a layer, or with weight 0, the term is off.
fn layer_extra(
    all: &[sc_db::library::model::Layer],
    layers: &[sc_grid::layers::RoutingLayer],
    weight: f64,
) -> (Vec<u32>, Vec<String>) {
    if weight <= 0.0 {
        return (Vec::new(), Vec::new());
    }
    let no_r: Vec<String> = layers
        .iter()
        .filter(|l| !all[l.id.index()].r_kohm_per_um.is_some_and(|r| r > 0.0))
        .map(|l| format!("`{}`", l.name))
        .collect();
    if !no_r.is_empty() {
        return (Vec::new(), no_r);
    }
    let r: Vec<f64> = layers
        .iter()
        .map(|l| all[l.id.index()].r_kohm_per_um.unwrap_or(0.0))
        .collect();
    let top = r.iter().copied().fold(0.0, f64::max);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a small positive cost, below the range of the knob times 256"
    )]
    let extra = r
        .iter()
        .map(|v| (weight * v / top * f64::from(sc_route::cost::UNIT)).round_ties_even() as u32)
        .collect();
    (extra, Vec::new())
}

/// The output of a routed `prep` and its metrics under `prefix` (`route.estimate` or
/// `route.global`); writes the files `p` asks for.
#[allow(
    clippy::too_many_lines,
    reason = "the layers, the map and the output in order"
)]
pub(super) fn summarize(
    ctx: &mut Ctx,
    prefix: &str,
    prep: &Prepared,
    d: &sc_db::Design,
    p: &RouteEstimateParams,
) -> Result<RouteEstimated, Diagnostic> {
    let (router, model, layers, dbu) = (prep.est.router(), &prep.model, &prep.layers, prep.dbu);
    let totals = router.totals()?;
    let grid = router.grid();
    let cap = grid.cap();
    let g = cap.grid();
    let nl = grid.layers();
    let dv = prep.est.demand();
    // The demand of a router is a `u32` per tile; the view lends it as `u64`.
    let demand: Vec<Vec<u32>> = (0..nl)
        .map(|l| {
            dv.slice(l)
                .iter()
                .map(|&v| u32::try_from(v).unwrap_or(u32::MAX))
                .collect()
        })
        .collect();
    let mut sum = vec![0_i64; g.len()];
    let caps = Capacities::from_edges(layers, cap, model.region, dbu)?;
    let mut layers_out = Vec::with_capacity(nl);
    let (mut over_all, mut over_cnt, mut dem_all) = (0_i128, 0_u64, 0_i128);
    for (l, dl) in demand.iter().enumerate() {
        let (mut over, mut cnt, mut dem) = (0_i128, 0_u64, 0_i128);
        for (t, &v) in dl.iter().enumerate() {
            sum[t] += i64::from(v);
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_TILES")]
            let len = cap.length(l, t as sc_grid::Tile);
            let o = (i128::from(v) << TRACK_FRAC_BITS) - i128::from(len);
            if o > 0 {
                over += o;
                cnt += 1;
            }
            dem += i128::from(v);
        }
        over_all += over;
        over_cnt += cnt;
        dem_all += dem;
        let used = prep.res.layer_use(dv, l);
        let usable_um = um(cap.free_total(l), TRACK_FRAC_BITS, dbu);
        layers_out.push(EstimateLayer {
            raw_capacity_um: caps.raw_um(&caps.layers[l]),
            demand_ratio: ratio(um(dem, 0, dbu), usable_um),
            p95_use: used.p95,
            peak_use: used.peak,
            name: layers[l].name.clone(),
            direction: if grid.horizontal(l) {
                "horizontal"
            } else {
                "vertical"
            }
            .to_owned(),
            wirelength_um: um(i128::from(totals.length[l]), 0, dbu),
            vias: totals.via_layers[l],
            demand_um: um(dem, 0, dbu),
            capacity_um: um(cap.free_total(l), TRACK_FRAC_BITS, dbu),
            overflow_um: um(over, TRACK_FRAC_BITS, dbu),
            overflow_gcells: cnt,
        });
    }
    let s = overflow_stats(
        cap,
        Demand {
            values: &sum,
            frac_bits: 0,
        },
        dbu,
    );
    if let Some(out) = &p.map_out {
        let names: Vec<String> = layers.iter().map(|l| l.name.clone()).collect();
        let text = map_text(cap, &names, &demand, &sum)?;
        std::fs::write(out, text)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {out}: {e}")))?;
    }
    if let Some(out) = &p.nets_out {
        let names: Vec<String> = layers.iter().map(|l| l.name.clone()).collect();
        let (side, _) = g.pitch().unwrap_or_default();
        let text = nets_text(router, model, d, &names, (dbu, i64::from(side)))?;
        std::fs::write(out, text)
            .map_err(|e| Diagnostic::new(IO0002, format!("cannot write {out}: {e}")))?;
    }
    let wirelength_um = um(i128::from(totals.length.iter().sum::<u64>()), 0, dbu);
    let (side, _) = g.pitch().unwrap_or_default();
    let run_wirelength_um = um(
        i128::from(totals.grid_length) + i128::from(totals.runs) * i128::from(side),
        0,
        dbu,
    );
    let overflow_um = um(over_all, TRACK_FRAC_BITS, dbu);
    let ripped = router.ripped().len() as u64;
    let mut metric =
        |name: &str, v: f64| ctx.env.events.metric(None, &format!("{prefix}.{name}"), v);
    metric("wirelength_um", wirelength_um);
    metric(
        "grid_wirelength_um",
        um(i128::from(totals.grid_length), 0, dbu),
    );
    #[allow(clippy::cast_precision_loss, reason = "counts")]
    {
        metric("vias", totals.vias as f64);
        metric("ripped", ripped as f64);
        metric("overflow_gcells", over_cnt as f64);
    }
    metric("overflow_um", overflow_um);
    metric("peak_utilisation", s.peak_utilisation);
    for (t, name) in s.top.iter().zip(top_metrics(prefix)) {
        ctx.env.events.metric(None, &name, t.mean);
    }
    let mut metric =
        |name: &str, v: f64| ctx.env.events.metric(None, &format!("{prefix}.{name}"), v);
    metric("demand_um", s.demand_um);
    #[allow(clippy::cast_precision_loss, reason = "a count")]
    metric("runs", totals.runs as f64);
    metric("run_wirelength_um", run_wirelength_um);
    metric("capacity_um", s.capacity_um);
    let hpwl_um = hpwl(model, &model.objs.at, &model.objs.orient).dbu() / f64::from(dbu);
    let demand_total_um = um(dem_all, 0, dbu);
    let raw_capacity_um = caps.raw_sum_um(None);
    let wire_ratio = ratio(hpwl_um, s.capacity_um);
    let demand_ratio = ratio(demand_total_um, s.capacity_um);
    let detour_factor = ratio(demand_total_um, hpwl_um);
    metric("hpwl_um", hpwl_um);
    metric("raw_capacity_um", raw_capacity_um);
    for (name, v) in [
        ("wire_ratio", wire_ratio),
        ("demand_ratio", demand_ratio),
        ("detour_factor", detour_factor),
    ] {
        if let Some(v) = v {
            ctx.env.events.metric(None, &format!("{prefix}.{name}"), v);
        }
    }
    ctx.env.emit(Diagnostic::new(
        sc_route::codes::DEMAND_SUMMARY,
        format!(
            "wire ratio {} (HPWL {hpwl_um:.0} um), demand ratio {} (demand {demand_total_um:.0} um), detour factor {}, over usable capacity {:.0} um (raw {raw_capacity_um:.0} um)",
            show(wire_ratio),
            show(demand_ratio),
            show(detour_factor),
            s.capacity_um,
        ),
    ));
    for l in &layers_out {
        ctx.env.emit(Diagnostic::new(
            sc_route::codes::DEMAND_LAYER,
            format!(
                "{} ({}): demand {:.0} um over usable {:.0} um (raw {:.0}) is {}, GCell use p95 {:.3} peak {:.3}, overflow {:.1} um in {} GCells",
                l.name,
                &l.direction[..1],
                l.demand_um,
                l.capacity_um,
                l.raw_capacity_um,
                show(l.demand_ratio),
                l.p95_use,
                l.peak_use,
                l.overflow_um,
                l.overflow_gcells,
            ),
        ));
    }
    Ok(RouteEstimated {
        hpwl_um,
        raw_capacity_um,
        wire_ratio,
        demand_ratio,
        detour_factor,
        gcell_dbu: i64::from(side),
        columns: g.nx() as u64,
        rows: g.ny() as u64,
        layers: layers_out,
        nets_routed: totals.routed,
        tree_edges: totals.edges,
        nets_ripped: ripped,
        wirelength_um,
        grid_wirelength_um: um(i128::from(totals.grid_length), 0, dbu),
        runs: totals.runs,
        run_wirelength_um,
        vias: totals.vias,
        demand_um: um(dem_all, 0, dbu),
        capacity_um: s.capacity_um,
        overflow_um,
        overflow_gcell_layers: over_cnt,
        overflow_2d_um: s.overflow_um,
        overflow_2d_gcells: s.overflow_tiles as u64,
        peak_utilisation: s.peak_utilisation,
        peak_utilisation_tile: PeakTile::of(g, s.peak_utilisation_tile, dbu),
        top: top_out(&s.top),
    })
}

#[cfg(test)]
mod tests {
    use sc_core::geom::Point;
    use sc_core::id::LayerId;
    use sc_db::library::model::{Layer, LayerKind};
    use sc_grid::capacity::TrackLayer;
    use sc_grid::layers::RoutingLayer;

    use super::{check_estimator, layer_extra, via_cost_dbu};

    #[test]
    fn route_estimate_refuses_a_summed_map_and_a_sign_off_cost() {
        use sc_grid::congestion::{CostClass, EstimatorMeta, LayerDetail, UpdateKind};
        let meta = |layers, cost| EstimatorMeta {
            id: "stub",
            layers,
            update: UpdateKind::Rebuild,
            cost,
            phase: "congestion.estimate.pattern",
        };
        assert!(check_estimator(&meta(LayerDetail::PerLayer, CostClass::InLoop)).is_ok());
        let e = check_estimator(&meta(LayerDetail::Summed, CostClass::InLoop)).unwrap_err();
        assert_eq!(e.code().as_str(), "RTE0048");
        assert_eq!(
            e.message,
            "the estimator `stub` gives Summed demand at cost InLoop and `route.estimate` needs PerLayer demand at cost PerStep or below"
        );
        let e = check_estimator(&meta(LayerDetail::PerLayer, CostClass::SignOff)).unwrap_err();
        assert!(e.message.contains("at cost SignOff"), "{}", e.message);
    }

    fn layer(name: &str, r: Option<f64>) -> Layer {
        Layer {
            name: name.to_owned(),
            kind: LayerKind::Routing,
            direction: None,
            pitch: Point { x: 1, y: 1 },
            offset: Point { x: 0, y: 0 },
            width: 1,
            r_kohm_per_um: r,
            c_ff_per_um: None,
            via_r_kohm: None,
        }
    }

    fn routing(all: &[Layer]) -> Vec<RoutingLayer> {
        all.iter()
            .enumerate()
            .map(|(k, l)| RoutingLayer {
                id: LayerId::new(u32::try_from(k).unwrap_or(0)),
                name: l.name.clone(),
                tracks: TrackLayer {
                    horizontal: k % 2 == 0,
                    patterns: Vec::new(),
                    bloat: 0,
                },
                from_pitch: false,
            })
            .collect()
    }

    #[test]
    fn the_term_of_a_layer_follows_its_resistance() {
        let all = [
            layer("a", Some(0.8)),
            layer("b", Some(0.2)),
            layer("c", Some(0.05)),
        ];
        // 0.5 * R / 0.8 in 1/256.
        assert_eq!(
            layer_extra(&all, &routing(&all), 0.5),
            (vec![128, 32, 8], Vec::new())
        );
        // Weight 0 is off, with no note.
        assert_eq!(
            layer_extra(&all, &routing(&all), 0.0),
            (Vec::new(), Vec::new())
        );
    }

    #[test]
    fn a_layer_without_a_resistance_turns_the_term_off_and_is_named() {
        let all = [
            layer("a", Some(0.8)),
            layer("b", None),
            layer("c", Some(0.0)),
        ];
        assert_eq!(
            layer_extra(&all, &routing(&all), 0.5),
            (Vec::new(), vec!["`b`".to_owned(), "`c`".to_owned()])
        );
    }

    #[test]
    fn the_via_cost_scales_with_the_grid() {
        assert_eq!(via_cost_dbu(0.435, 6.9, 1, 1000), 3002);
        assert_eq!(via_cost_dbu(0.435, 0.57, 1, 1000), 248);
        // Coarsening doubles the side.
        assert_eq!(via_cost_dbu(0.435, 6.9, 2, 1000), 6003);
        assert_eq!(via_cost_dbu(0.0, 6.9, 1, 1000), 0);
    }
}
