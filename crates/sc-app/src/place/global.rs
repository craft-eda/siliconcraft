//! `place.global`: electrostatic global placement with Nesterov's method, and mixed-size
//! placement with macro legalisation for a design with movable macros.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_core::geom::Point;
use craft_db::PlaceStatus;
use craft_kernel::{Backend, Ctx, round_dbu};
use sc_grid::capacity::{CapacityMap, Demand, overflow_stats};
use sc_grid::usable::UsableBase;
use sc_place::codes::{ROUTABILITY_DEFAULT_OFF, ROUTABILITY_NO_LIBRARY, ROUTABILITY_UNSUPPORTED};
use sc_place::knobs::{PlaceGlobalKnobs, PlaceMlgKnobs, PlaceRoutabilityKnobs, PlaceTimingKnobs};
use sc_place::rudy::{DEMAND_FRAC_BITS, rudy};
use sc_place::{
    GpResult, Init, NetWeigher, ObjSrc, PlaceModel, Route, global, global_routable, hpwl,
};
use sc_route::host::{usable_at, usable_base};
use sc_timing::{TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::provision::PatternProvision;
use super::timing_weights::{self, TimerWeigher};

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    craft_api::command::Registry::add_knobs(reg, PlaceGlobalKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, PlaceMlgKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, PlaceTimingKnobs::defs());
    craft_api::command::Registry::add_knobs(reg, PlaceRoutabilityKnobs::defs());
    reg.add(Box::new(PlaceGlobalCmd));
}

/// Where `place.global` starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum GlobalInit {
    /// Every movable cell at the centre of the region with a little Gaussian noise.
    Center,
    /// The committed positions.
    Current,
    /// The committed positions, kept where their bins are not over-full: the start for a
    /// placement that was spread before and then changed where it stands.
    Incremental,
}

/// The parameters of `place.global`.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceGlobalParams {
    /// Where to start. There is no default.
    pub init: GlobalInit,
    /// The side of a square tile in microns for the congestion map of `place.routability`, the
    /// grid cell of the router. Needed with `place.routability.enabled`. With all of `tile_um`,
    /// `min_layer` and `max_layer` the capacity map is built, also with routability off, and the
    /// output has `congestion_overflow`.
    #[serde(default)]
    pub tile_um: Option<f64>,
    /// The lowest routing layer that carries capacity, by its library name. Needed with
    /// `place.routability.enabled`.
    #[serde(default)]
    pub min_layer: Option<String>,
    /// The highest routing layer that carries capacity, by its library name. Needed with
    /// `place.routability.enabled`.
    #[serde(default)]
    pub max_layer: Option<String>,
}

/// The output of `place.global`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlaceGlobalized {
    /// The number of movable objects placed.
    pub cells: u64,
    /// The number of movable macros (objects taller than a row) legalised by annealing.
    pub macros: u64,
    /// The number of iterations.
    pub iters: u64,
    /// The density overflow of the result.
    pub overflow: f64,
    /// The half-perimeter wirelength of the committed positions, in database units.
    pub hpwl_dbu: f64,
    /// The largest density of a bin of the placer's own density model at its last charge:
    /// the fixed, movable and filler charge over the bin area (1 is a full bin), in the final
    /// phase of a mixed-size run. 0 for a design with no movable object.
    pub peak_density: f64,
    /// The RUDY wire demand above the free track capacity of the result, summed over the
    /// tiles, in um, as `place.congestion` gives it (`overflow_um`). `null` unless the step
    /// gives `tile_um`, `min_layer` and `max_layer`.
    pub congestion_overflow: Option<f64>,
}

struct PlaceGlobalCmd;

/// Emits the notes of the model. Whether the run is timed: `want_timing` (the knob is on and the
/// design has constraints) and every connected port has its I/O pin, since the timer needs a place
/// for every pin. Without the pins the run is untimed, with the note `PLC0808`.
fn emit_model_notes(
    ctx: &mut Ctx,
    notes: Vec<Diagnostic>,
    want_timing: bool,
) -> Result<bool, Diagnostic> {
    let unplaced = if want_timing {
        timing_weights::ports_unplaced(&notes)
    } else {
        None
    };
    for n in notes {
        ctx.env.emit(n);
    }
    let timed = want_timing && unplaced.is_none();
    if timed {
        ctx.env.backend("sta", &[Backend::Cpu])?;
    }
    if let Some(n) = unplaced {
        ctx.env.emit(n);
    }
    Ok(timed)
}

impl Command<Ctx> for PlaceGlobalCmd {
    type Params = PlaceGlobalParams;
    type Output = PlaceGlobalized;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "place.global",
            "Global placement of the movable cells",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "place.global",
                "place.mlg",
                "place.timing",
                "place.routability",
                "route.estimate",
                "timing",
                "wire",
                "kernel.backend.place",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "Places the movable standard cells by minimising a smooth wirelength plus a density penalty (ePlace, Lu et al., ACM TODAES 2015) with Nesterov's method. A design with a movable object taller than a row, a macro, is placed in mixed size (ePlace-MS, Lu et al., IEEE TCAD 2015): the macros are legalised by annealing and then fixed while the standard cells are placed again.\n\n\
            `init` is `center` (every cell at the centre of the region with a little noise), `current` (the committed positions) or `incremental` (the committed positions of a placement that was spread before and then changed where it stands, as by `optimize`: the cells in bins that are not over-full stay near where they are, and the over-full bins are spread). With `incremental` the fillers fill the whole whitespace and the cells keep their sizes, so `place.global.target_density` and the routability passes are not read; the fillers first move alone for `place.global.filler_iters` iterations, and the first penalty factor balances the wirelength and the density force of the cells in bins that are not over-full (`PLC0421` gives the overflow of the start, the iterations and how far the cells moved; a movable standard cell of several rows is placed like any cell, and a design with a movable block, an object taller than a row that is no standard cell, is `PLC0422`). A run from committed positions that are at the stop already moves nothing (`PLC0420`): a placement whose result is placed again, with the I/O pins placed in between, stops early (`place.global.overflow_stop` 0.5). The run stops when the density overflow is at most `place.global.overflow_stop`, or after `place.global.max_iters` iterations (`PLC0401`).\n\n\
            A design with a movable object taller than a row is placed in mixed size: every object is placed to `place.global.overflow_stop`, the macros are legalised by simulated annealing with the knobs `place.mlg.*` (`PLC0502` if macros still overlap, `PLC0503` for a macro that cannot sit on the rows), `place.global.filler_iters` iterations place the fillers alone, and the standard cells are placed again with the macros fixed, to `place.global.cgp_overflow_stop` (`PLC0504` at the iteration limit). The macros are committed on rows and sites. Their metrics are `place.mlg.*`, `place.global.filler.*` and `place.global.cgp.*`.\n\n\
            The metrics `place.global.hpwl`, `place.global.overflow`, `place.global.lambda` and `place.global.backtracks` carry the iteration number. `place.global.work` is the work of the solver in work units, and `place.hpwl.dbu` is the wirelength of the committed positions.\n\n\
            With `place.timing.enabled` the nets are weighted by timing criticality (DREAMPlace 4.0, Liao et al., DATE 2022 and IEEE TCAD 2023). From the first iteration that starts at a density overflow of at most `place.timing.start_overflow` (and not before iteration `place.timing.start_iter`) on, every `place.timing.interval` iterations, the placement is timed with the Steiner wire model (whatever `timing.wire` says; the `timing.*` and `wire.*` knobs apply), and the log weight of each net moves by a velocity that mixes the old velocity (`place.timing.alpha`) and the criticality of the net: only the worst share of the constrained nets (`place.timing.net_share`) is critical, from 0 at the slack of the best net outside the share to 1 at the worst slack. A weight stops at `place.timing.weight_max`. The metrics `place.timing.wns`, `place.timing.tns`, `place.timing.weighted`, `place.timing.capped`, `place.timing.critical`, `place.timing.threshold` and `place.timing.rank` (the mean weight of the nets with criticality 0.9 or more over that of the nets with criticality 0.45 to 0.55) carry the iteration (in mixed size the second phase uses `place.timing.cgp.` instead of `place.timing.`, and the schedule restarts there). `place.timing.work` is the work of the timer, which `place.global.work` and the work budget include. A design with no constraints is placed without weights and gives the note `PLC0807`; `PLC0802`, `PLC0803` (no phase reached `start_iter`), `PLC0805` (no iteration from there on started at `start_overflow`) and `PLC0806` (every update saw a worst setup slack of zero or more) warn when no weight can change, and `PLC0804` notes that a `timing.wire` set to `none` is not used. The timer reads the `timing` and `wire` knobs of the step. A port with no I/O pin has no place for the timer: the run stops with `TIM0401`, so the pins are placed first (`floorplan.place_pins`). With `place.routability.enabled` too, every inflation round times again at the positions it starts from.\n\n\
            With `place.routability.enabled` the run follows the routability passes of OpenROAD `gpl` (RePlAce, Cheng et al., IEEE TCAD 2019, section V-C and V-D, and the `gpl` source). Whenever these passes are enabled and `overflow_stop` is below `place.routability.check_overflow`, whether or not a pass then runs (a run with RC below `target_rc` at the check keeps the sizes), the density model and the fillers see the pin density area adjustment of `gpl`: a movable cell with more than two signal pins takes the area its pins ask for at the mean pin density of the movable cells (linear scale from 0.95 to 1.2, whole units about the centre; `PLC0414`, or `PLC0415` when the grown area does not fit the target density); legalisation and the wire model keep the true size, and `place.routability.budget` is a share of the movable area at the adjusted sizes. The run goes to the density overflow `place.routability.check_overflow`, pauses with the whole state of the loop and measures the congestion there: the pattern estimate of the global router (`route.estimate`: the knobs `route.estimate.*` and `timing.pd_*` apply) of the placement over the routing layers from `min_layer` to `max_layer` on tiles of `tile_um` (all three params are needed, `PLC0410` without them, `PLC0413` without a library), per layer, against the usable capacity of the router (blockers out, the cell pins as static demand, the capacity `route.global` plans on, counted again for every placement). The use of a tile is the summed demand over the summed capacity of the edges into it. Only tiles with a movable cell centre and a blockage below 0.8 are scored and inflated. The congestion measure RC is the mean of the mean utilisation of the 0.5, 1, 2 and 5 percent most utilised tiles (RePlAce Eq. 14, every weight 1). While RC is at or above `place.routability.target_rc` a pass changes the area ratio of every cell by the momentum rule with deflation (Differentiable Net-Moving and Local Congestion Mitigation, section III-B): the congestion of a cell is `max(0, u - 1)` of the tile of its centre, its step is `momentum` times the last step plus `1 - momentum` times the congestion (the first step is the congestion), a cell now in a tile with a congestion above 0 and below the mean that was in one above the mean deflates (a cell that moves to a tile with no congestion keeps the momentum of its last step), and the ratio stays between `ratio_min` and `ratio_max` and does not multiply across passes. One factor cuts the growth of all cells so that the net area of a pass, less the area that deflation frees, is at most `pass_area` of the core and at most what is left of `budget` of the movable area before the first pass; the fillers follow the net area and, once they are used up, the target density rises to what cells and fillers fill of the whitespace (at most `max_density`); the next pass goes on from the placement just measured with the placement state of the start taken again at the new sizes (Xplace-Route: the penalty factor, the smoothing and the optimiser; the values are those of the first start) and runs to the check again. The passes end at `target_rc` (the run then goes on from the check as it is), `max_rounds`, `stall_rounds` passes without a relative gain of `stall_gain` in RC, a spent budget, `max_density` or a pass that changes no size; the state of the pass with the lowest routing cost (the wire cost of Xplace-Route, Eq. 26b: the demand above the capacity of every edge of every layer times the wire width of the layer) among the passes with an RC of at most 1.2 times the lowest one comes back and the run goes on from that pass (its sizes and its placement) to `overflow_stop`. `PLC0412` summarises the passes; the metrics `place.routability.rc`, `place.routability.cost`, `place.routability.freed` (the area deflation frees) and `place.routability.shrunk` (the cells that shrink) carry the pass number. `PLC0416` gives the wire ratio of each pass: the exact HPWL of the positions the pass measured over the usable routing capacity of the global router (the capacity `route.global` works on with the same layers and tile, see `place.check`). The knobs are checked (`PLC0409`) whenever `place.routability.enabled` is on. A design with a movable macro is `PLC0410`.\n\n\
            Positions are rounded to database units and committed with status `Placed`. Orientations do not change. The result is not legal: run `place.legalize` next. The run gives the same bits at any thread count. A failed or cancelled run changes nothing.",
        )
        .with_examples(const { &[
            Example::script(
                "Place a small design from the centre",
                r"lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
floorplan.init -utilisation 0.5 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
place.global -init center -label global
",
            ),
            Example::script(
                "Weight the nets by timing criticality",
                r"knob set place.timing.enabled true
knob set place.timing.interval 10
knob set diag.policy {TIM0304 allow}
lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
io.read_sdc -files crates/sc-app/help/data/flat_tight.sdc -label constraints
floorplan.init -utilisation 0.5 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
place.global -init center -label global
",
            ),
        ]})
        .with_plain_strings(&["min_layer", "max_layer"])
        .with_see_also(&["place.legalize", "place.check", "floorplan.init"])
        .with_diagnostics(&["PLC0401", "PLC0420", "PLC0421", "PLC0422", "PLC0402", "PLC0403", "PLC0409", "PLC0410", "PLC0412", "PLC0413", "PLC0416", "PLC0417", "PLC0904", "PLC0905", "PLC0906", "PLC0502", "PLC0503", "PLC0504", "PLC0802", "PLC0803", "PLC0804", "PLC0805", "PLC0806", "PLC0807", "KRN0002", "KRN0003"])
        .with_phases(&["model", "density", "global", "commit"])
        .with_optional_phases(&["timer", "mlg", "filler", "cgp", "congestion.estimate.rudy", "congestion.estimate.pattern", "congestion.estimate.global"])
        .with_progress(&[
            ("global", "iterations"),
            ("filler", "iterations"),
            ("cgp", "iterations"),
        ])
        .with_summary(&["place.hpwl.dbu", "place.global.overflow"])
        .with_undoable(true)
        .with_cancellable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Floorplan],
            &[Fact::Placed],
            &[Fact::Legal, Fact::Parasitics, Fact::ClockTree, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: PlaceGlobalParams) -> Result<PlaceGlobalized, Diagnostic> {
        let mut knobs = PlaceGlobalKnobs::from_values(&ctx.env.knobs)?.global_knobs();
        knobs.rows = true;
        knobs.mlg = PlaceMlgKnobs::from_values(&ctx.env.knobs)?.mlg_knobs();
        knobs.routability = PlaceRoutabilityKnobs::from_values(&ctx.env.knobs)?.routability_knobs();
        knobs.routability.check_if_enabled()?;
        let timing = PlaceTimingKnobs::from_values(&ctx.env.knobs)?;
        ctx.env.backend("place", &[Backend::Cpu])?;
        let snap = ctx.db.snapshot();
        // Timing weights need constraints: without them the run is untimed, with a note.
        let unconstrained = if timing.enabled {
            timing_weights::unconstrained(&snap)
        } else {
            None
        };
        if let Some(n) = unconstrained.as_ref() {
            ctx.env.emit(n.clone());
        }
        let (model, notes) = {
            let _p = ctx.env.live.phase("model");
            PlaceModel::build(&snap, &ctx.env.job)?
        };
        let timed = emit_model_notes(ctx, notes, timing.enabled && unconstrained.is_none())?;
        let work0 = ctx.env.job.progress().done;
        let mut weigher = if timed {
            let _p = ctx.env.live.phase("timer");
            let t = TimingKnobs::from_values(&ctx.env.knobs)?;
            let w = WireKnobs::from_values(&ctx.env.knobs)?;
            Some(TimerWeigher::new(
                &snap,
                &model,
                &timing,
                &t,
                &w,
                &ctx.env.job,
            )?)
        } else {
            None
        };
        let init = start_of(p.init, &mut knobs);
        default_routability(ctx, &p, &snap, &model, &mut knobs);
        let dynamic = weigher.as_mut().map(|w| w as &mut dyn NetWeigher);
        let routable = knobs.routability.rounds_for(knobs.overflow_stop);
        let tiles_given = p.tile_um.is_some() && p.min_layer.is_some() && p.max_layer.is_some();
        // The blockers of the capacity are built once, for the passes and for the congestion of
        // the result. The pins of the cells are counted per placement (`UsableBase::at`).
        let mut base = if routable || tiles_given {
            Some(capacity(&snap, &model, &p, &mut ctx.env)?)
        } else {
            None
        };
        let mut provision: Option<PatternProvision> = None;
        let r = if routable && let (Some(b), Some(tile_um)) = (base.take(), p.tile_um) {
            // The map of the passes is the router's estimate on the usable capacity, per layer.
            let prov =
                provision.insert(PatternProvision::new(&ctx.env, &snap, &model, b, tile_um)?);
            let mut route = Route::new(prov)?;
            global_routable(&model, init, &knobs, dynamic, &mut route, &mut ctx.env)?
        } else {
            global(&model, init, &knobs, dynamic, &mut ctx.env)?
        };
        if let Some(p) = provision.as_mut() {
            for n in p.take_notes() {
                ctx.env.emit(n);
            }
        }
        if let Some(w) = weigher.as_mut() {
            w.report(&mut ctx.env, &weighted_phases(&r));
        }
        let work = ctx.env.job.progress().done - work0;
        let (pos, cells) = rounded(&model, &r);
        let wire = hpwl(&model, &pos, &model.objs.orient);
        let congestion_overflow = if tiles_given {
            let basis = (provision.as_ref(), base.as_ref());
            result_overflow(&ctx.env.job, &model, &pos, basis)?
        } else {
            None
        };

        if cells > 0 {
            commit(ctx, &model, &pos)?;
        }
        #[allow(
            clippy::cast_precision_loss,
            reason = "a count for a metric, far below 2^53"
        )]
        ctx.env
            .events
            .metric(None, "place.global.work", work as f64);
        ctx.env.events.metric(None, "place.hpwl.dbu", wire.dbu());
        Ok(PlaceGlobalized {
            cells,
            macros: r
                .mixed
                .as_ref()
                .map_or(0, |s| u64::try_from(s.mlg.macros).unwrap_or(u64::MAX)),
            iters: u64::try_from(r.iters).unwrap_or(u64::MAX),
            overflow: r.tau,
            hpwl_dbu: wire.dbu(),
            peak_density: r.peak_density,
            congestion_overflow,
        })
    }
}

/// The positions of the model with the movable objects at the rounded result `r`, and their count.
fn rounded(model: &PlaceModel, r: &GpResult) -> (Vec<Point>, u64) {
    let mut pos = model.objs.at.clone();
    let mut cells = 0_u64;
    for (i, at) in pos.iter_mut().enumerate() {
        if !model.objs.movable[i] {
            continue;
        }
        // `global` clamps every position into the region, whose corners are DBU, and stops
        // with PLC0403 on any non-finite state, so every position rounds.
        let (x, y) = (round_dbu(r.x[i]), round_dbu(r.y[i]));
        debug_assert!(
            x.is_some() && y.is_some(),
            "a clamped finite position rounds"
        );
        *at = Point {
            x: x.unwrap_or(at.x),
            y: y.unwrap_or(at.y),
        };
        cells += 1;
    }
    (pos, cells)
}

/// Commits the positions of the movable objects with status `Placed`; the clock trees go, their
/// sinks move. One transaction, dropped unpublished on an error.
fn commit(ctx: &mut Ctx, model: &PlaceModel, pos: &[Point]) -> Result<(), Diagnostic> {
    let _p = ctx.env.live.phase("commit");
    let mut t = ctx.db.begin();
    let applied = (|| {
        sc_ctree::drop_for_placement(&mut t, "place.global")?;
        for (i, src) in model.objs.src.iter().enumerate() {
            if let (ObjSrc::Inst(inst), true) = (src, model.objs.movable[i]) {
                t.place(*inst, pos[i], model.objs.orient[i], PlaceStatus::Placed)?;
            }
        }
        Ok::<(), craft_db::DbError>(())
    })();
    applied.map_err(Diagnostic::from)?;
    let _ = t.commit("place.global");
    Ok(())
}

/// The overflow of the result `pos` against the usable capacity of its pins: the capacity of
/// the provision of the passes, else of the base of the blockers; `None` without either.
fn result_overflow(
    job: &craft_kernel::Job,
    model: &PlaceModel,
    pos: &[Point],
    (provision, base): (Option<&PatternProvision>, Option<&UsableBase>),
) -> Result<Option<f64>, Diagnostic> {
    let view = sc_place::rudy::ModelView::new(model, pos, &model.objs.orient);
    let cap = match (provision, base) {
        (Some(p), _) => p.capacity_at(&view)?,
        (None, Some(b)) => usable_at(b, &view, &mut Vec::new())?.cap,
        (None, None) => return Ok(None),
    };
    congestion_overflow(job, model, pos, cap.grid(), &cap).map(Some)
}

/// The RUDY demand above the capacity of the placement `pos`, summed over the tiles, in um (the
/// `overflow_um` of `place.congestion`). RUDY is parallel per net and the stats per tile, both
/// sized by the design.
fn congestion_overflow(
    job: &craft_kernel::Job,
    model: &PlaceModel,
    pos: &[Point],
    grid: &sc_grid::TileGrid,
    cap: &CapacityMap,
) -> Result<f64, Diagnostic> {
    let map = rudy(model, pos, &model.objs.orient, grid)?;
    job.charge(model.net_count() as u64)?;
    let demand = Demand {
        values: &map.demand,
        frac_bits: DEMAND_FRAC_BITS,
    };
    Ok(overflow_stats(cap, demand, model.dbu_per_um).overflow_um)
}

/// The start of the engine for the param `init`. An incremental start takes no routability pass
/// and no target density (`PLC0421`): `knobs` become those of `GlobalKnobs::incremental`.
fn start_of(init: GlobalInit, knobs: &mut sc_place::knobs::GlobalKnobs) -> Init {
    match init {
        GlobalInit::Center => Init::Center,
        GlobalInit::Current => Init::Current,
        GlobalInit::Incremental => {
            *knobs = knobs.incremental();
            Init::Incremental
        }
    }
}

/// The blockers of the capacity of the params, built once: the layers from `min_layer` to
/// `max_layer` and their free tracks over the tiles of `tile_um` without the blockers. The cell
/// pins are static demand once a placement is given ([`UsableBase::at`]). The notes of the layers
/// and the blockers are emitted.
///
/// The routability passes are on by default; a run that cannot take them (no grid in the step, no
/// library, a movable macro) goes without and says why (`PLC0419`). A value given to the knob is
/// never resolved: the run that cannot take it is an error.
fn default_routability(
    ctx: &mut Ctx,
    p: &PlaceGlobalParams,
    snap: &craft_db::Snapshot,
    model: &PlaceModel,
    knobs: &mut sc_place::knobs::GlobalKnobs,
) {
    if !knobs.routability.enabled || ctx.env.knobs.is_given("place.routability.enabled") {
        return;
    }
    let tiles = p.tile_um.is_some() && p.min_layer.is_some() && p.max_layer.is_some();
    let why = if !tiles {
        Some("the step gives no `tile_um`, `min_layer` and `max_layer` for the congestion map")
    } else if snap.design.libs.is_none() {
        Some("no library is loaded, so there are no routing layers")
    } else if (0..model.objs.len()).any(|i| model.objs.movable[i] && model.objs.multi_row[i]) {
        Some("the design has a movable macro (mixed-size placement)")
    } else {
        None
    };
    if let Some(why) = why {
        knobs.routability.enabled = false;
        ctx.env.emit(Diagnostic::new(
            ROUTABILITY_DEFAULT_OFF,
            format!("place.routability.enabled is not given and the run goes without the routability passes: {why}"),
        ));
    }
}

/// # Errors
/// `PLC0410` without `tile_um`, `min_layer` and `max_layer`, `PLC0413` without a library; the
/// errors of the grid, the layers and the capacity.
fn capacity(
    snap: &craft_db::Snapshot,
    model: &PlaceModel,
    p: &PlaceGlobalParams,
    env: &mut craft_kernel::Env,
) -> Result<UsableBase, Diagnostic> {
    let (Some(tile_um), Some(min), Some(max)) = (p.tile_um, &p.min_layer, &p.max_layer) else {
        return Err(Diagnostic::new(
            ROUTABILITY_UNSUPPORTED,
            "place.routability.enabled is on and the step gives no `tile_um`, `min_layer` and `max_layer` for the congestion map",
        ));
    };
    let _p = env.live.phase("model");
    if snap.design.libs.is_none() {
        return Err(Diagnostic::new(
            ROUTABILITY_NO_LIBRARY,
            "place.routability.enabled is on and no library is loaded, so there are no routing layers",
        ));
    }
    usable_base(
        env,
        &snap.design,
        model.dbu_per_um,
        (tile_um, min, max),
        false,
        &mut Vec::new(),
    )
}

/// The solver phases that have a net weigher, with the metric prefix and the iterations of
/// each: the only phase of a plain run, or mGP and cGP in mixed size.
fn weighted_phases(r: &GpResult) -> Vec<(&'static str, usize)> {
    match &r.mixed {
        Some(m) => vec![
            ("place.global", m.mgp_iters),
            ("place.global.cgp", m.cgp_iters),
        ],
        None => vec![("place.global", r.iters)],
    }
}

#[cfg(test)]
mod tests {
    use craft_api::command::CommandKind;
    use craft_api::diag::Diagnostic;
    use craft_api::fact::Fact;
    use craft_api::knob::Knobs;
    use craft_db::{Db, PlaceStatus};
    use craft_kernel::Ctx;
    use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
    use sc_place::knobs::{PlaceGlobalKnobs, PlaceMlgKnobs, PlaceTimingKnobs};
    use sc_timing::{TimingKnobs, WireKnobs};
    use serde_json::{Value, json};

    use crate::Registry;
    use craft_cmd_base::BuildId;

    fn standard() -> Registry {
        Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
    }

    fn ctx() -> Ctx {
        let mut ctx = Ctx::new(Db::new());
        for d in LibFitKnobs::defs()
            .into_iter()
            .chain(LibSyntheticKnobs::defs())
            .chain(PlaceGlobalKnobs::defs())
            .chain(PlaceMlgKnobs::defs())
            .chain(sc_place::knobs::PlaceRoutabilityKnobs::defs())
            .chain(PlaceTimingKnobs::defs())
            .chain(TimingKnobs::defs())
            .chain(WireKnobs::defs())
            .chain(sc_timing::HfnKnobs::defs())
            .chain([
                craft_kernel::backend_knob("place"),
                craft_kernel::backend_knob("sta"),
            ])
        {
            ctx.env.knobs.insert(d.name, d.default);
        }
        ctx.env.step = "global".into();
        ctx
    }

    fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
        reg.command(id).unwrap().run_json(ctx, p)
    }

    /// The tiny Bookshelf design, loaded into a fresh context.
    fn loaded(reg: &Registry) -> (Ctx, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = ctx();
        let f = |ext: &str| {
            craft_testdata::bookshelf_tiny()
                .join(format!("tiny.{ext}"))
                .display()
                .to_string()
        };
        run(
            reg,
            "io.read_bookshelf",
            &mut ctx,
            json!({
                "nodes": f("nodes"), "nets": f("nets"), "pl": f("pl"), "scl": f("scl"),
                "wts": f("wts"), "sclib": dir.path().join("t.sclib").display().to_string(),
            }),
        )
        .unwrap();
        let _ = ctx.env.events.take_sorted();
        (ctx, dir)
    }

    fn events(ctx: &mut Ctx) -> (Vec<Diagnostic>, Vec<craft_api::event::Metric>) {
        let (d, m) = ctx.env.events.take_sorted();
        (d.into_iter().map(|(_, _, d)| d).collect(), m)
    }

    #[test]
    fn global_contract() {
        let reg = standard();
        let cmd = reg.command("place.global").unwrap();
        let m = cmd.meta();
        assert_eq!(m.kind, CommandKind::Mutation);
        assert!(m.undoable && m.cancellable);
        assert_eq!(
            m.knobs,
            [
                "place.global",
                "place.mlg",
                "place.timing",
                "place.routability",
                "route.estimate",
                "timing",
                "wire",
                "kernel.backend.place",
                "kernel.backend.sta",
            ]
        );
        assert!(m.inputs.is_empty() && m.outputs.is_empty());
        assert_eq!(m.requires, [Fact::Library, Fact::Netlist, Fact::Floorplan]);
        assert_eq!(m.provides, [Fact::Placed]);
        assert_eq!(
            m.invalidates,
            [
                Fact::Legal,
                Fact::Parasitics,
                Fact::ClockTree,
                Fact::GlobalRouted
            ]
        );
        assert_eq!(cmd.params_schema()["required"], json!(["init"]));

        let (mut ctx, _dir) = loaded(&reg);
        for bad in [json!({}), json!({"init": "random"}), json!({"init": null})] {
            let e = run(&reg, "place.global", &mut ctx, bad).unwrap_err();
            assert_eq!(e.code().as_str(), "API0001");
        }
        let out = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
        let (diags, met) = events(&mut ctx);
        // The tiny design hits the backtracking limit once (PLC0402, a warning) and has no
        // constraints, so timing-driven placement, on by default, is skipped with the note
        // PLC0807; the target density and the routability passes are not given, so the notes
        // PLC0418 (the density of the rule) and PLC0419 (no grid in the step) say what was taken;
        // nothing else.
        assert!(
            diags
                .iter()
                .all(|d| ["PLC0402", "PLC0807", "PLC0418", "PLC0419"].contains(&d.code().as_str())),
            "{diags:?}"
        );
        for code in ["PLC0418", "PLC0419"] {
            assert!(diags.iter().any(|d| d.code().as_str() == code), "{code}");
        }
        assert_eq!(
            diags
                .iter()
                .filter(|d| d.code().as_str() == "PLC0807")
                .count(),
            1,
            "{diags:?}"
        );
        assert_eq!(out["cells"], 8);
        assert_eq!(out["macros"], 0);
        assert!(out["overflow"].as_f64().unwrap() <= 0.1);
        let hpwl = met.iter().find(|m| m.name == "place.hpwl.dbu").unwrap();
        assert_eq!(out["hpwl_dbu"].as_f64().unwrap(), hpwl.value);
        assert_eq!(ctx.env.backends["place"], "cpu");
        // Every movable cell is placed inside the region, with its orientation kept (a5 is
        // `FS` in the file).
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        for i in 0..d.insts.len() {
            let name = &*d.inst_name(i);
            if name.starts_with('a') {
                assert_eq!(*d.insts.status.get(i), PlaceStatus::Placed, "{name}");
                assert!((0..=20).contains(d.insts.x.get(i)), "{name}");
                assert!((0..=10).contains(d.insts.y.get(i)), "{name}");
            }
            if name == "a5" {
                assert_eq!(*d.insts.orient.get(i), craft_core::geom::Orient::FS);
            }
        }
    }

    #[test]
    fn metrics_stream_has_iterations() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let out = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
        let (_, met) = events(&mut ctx);
        let iters = out["iters"].as_u64().unwrap();
        assert!(iters > 0);
        for name in [
            "place.global.hpwl",
            "place.global.overflow",
            "place.global.lambda",
            "place.global.backtracks",
        ] {
            let got: Vec<u32> = met
                .iter()
                .filter(|m| m.name == name)
                .map(|m| m.iter.unwrap())
                .collect();
            let want: Vec<u32> = (1..=u32::try_from(iters).unwrap()).collect();
            assert_eq!(got, want, "{name}");
        }
        let last = met
            .iter()
            .rev()
            .find(|m| m.name == "place.global.overflow")
            .unwrap();
        assert_eq!(last.value, out["overflow"].as_f64().unwrap());
        // The work is whole iterations.
        let work = met.iter().find(|m| m.name == "place.global.work").unwrap();
        assert!(work.value > 0.0 && work.iter.is_none());
        #[allow(clippy::cast_precision_loss, reason = "a small count")]
        let iters = iters as f64;
        assert_eq!(work.value % iters, 0.0);
    }

    #[test]
    fn cancel_leaves_epoch() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let before = ctx.db.snapshot();
        ctx.env.job.cancel();
        let e = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap_err();
        assert_eq!(e.code().as_str(), "KRN0003");
        let after = ctx.db.snapshot();
        assert_eq!(before.epoch, after.epoch);
        assert!(before.design.content_eq(&after.design));
    }

    #[test]
    fn budget_exhausted_is_krn0002_and_leaves_epoch() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        // One full run gives the work of one iteration.
        ctx.env.job = craft_kernel::Job::new(None);
        let out = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
        let iters = out["iters"].as_u64().unwrap();
        assert!(iters >= 3, "{iters}");
        let per = ctx.env.job.progress().done / iters;
        ctx.db.undo().unwrap();
        let _ = events(&mut ctx);
        let before = ctx.db.snapshot();
        // A budget of two iterations stops in the third.
        ctx.env.job = craft_kernel::Job::new(Some(2 * per));
        let e = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap_err();
        assert_eq!(e.code().as_str(), "KRN0002");
        assert_eq!(ctx.env.job.progress().done, 3 * per);
        let after = ctx.db.snapshot();
        assert_eq!(before.epoch, after.epoch);
        assert!(before.design.content_eq(&after.design));
        // The two iterations that ran streamed their metrics; no final HPWL.
        let (_, met) = events(&mut ctx);
        assert!(!met.iter().any(|m| m.name == "place.hpwl.dbu"));
    }

    #[test]
    fn undo_restores_columns() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let before = ctx.db.snapshot();
        run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
        let done = ctx.db.snapshot();
        assert_ne!(before.epoch, done.epoch);
        assert!(!before.design.content_eq(&done.design));
        ctx.db.undo().unwrap();
        let back = ctx.db.snapshot();
        assert!(before.design.content_eq(&back.design));
        // The same run again gives the same placement.
        run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
        assert!(done.design.content_eq(&ctx.db.snapshot().design));
    }

    #[test]
    fn routability_without_a_grid_is_plc0410_and_leaves_epoch() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        ctx.env.knobs.insert(
            "place.routability.enabled".into(),
            craft_api::knob::KnobValue::Bool(true),
        );
        ctx.env.knobs.mark_given("place.routability.enabled");
        let before = ctx.db.snapshot();
        let e = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0410");
        assert!(e.message.contains("tile_um"), "{}", e.message);
        let after = ctx.db.snapshot();
        assert_eq!(before.epoch, after.epoch);
        assert!(before.design.content_eq(&after.design));
        // With the stop above the check overflow the rounds cannot run, and no grid is needed.
        ctx.env.knobs.insert(
            "place.global.overflow_stop".into(),
            craft_api::knob::KnobValue::Float(0.5),
        );
        run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    }

    #[test]
    fn routability_knobs_are_checked_when_on_even_without_rounds() {
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let set = |ctx: &mut Ctx, k: &str, v: craft_api::knob::KnobValue| {
            ctx.env.knobs.insert(k.into(), v);
        };
        set(
            &mut ctx,
            "place.routability.enabled",
            craft_api::knob::KnobValue::Bool(true),
        );
        set(
            &mut ctx,
            "place.routability.budget",
            craft_api::knob::KnobValue::Float(0.0),
        );
        // The stop is above the check overflow: no rounds and no grid needed, still PLC0409.
        set(
            &mut ctx,
            "place.global.overflow_stop",
            craft_api::knob::KnobValue::Float(0.5),
        );
        let e = run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0409");
        assert!(e.message.starts_with("budget"), "{}", e.message);
    }

    #[test]
    fn routability_without_a_library_is_plc0413() {
        let reg = standard();
        let (ctx, _dir) = loaded(&reg);
        let mut snap = ctx.db.snapshot();
        let (model, _) = super::PlaceModel::build(&snap, &ctx.env.job).unwrap();
        snap.design.libs = None;
        let p = super::PlaceGlobalParams {
            init: super::GlobalInit::Center,
            tile_um: Some(10.0),
            min_layer: Some("met1".into()),
            max_layer: Some("met4".into()),
        };
        let mut env = craft_kernel::Env::default();
        let e = super::capacity(&snap, &model, &p, &mut env).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0413");
        assert!(e.message.contains("no library"), "{}", e.message);
    }

    #[test]
    fn incremental_start_reads_no_routability_knob_and_says_what_it_did() {
        // With the passes asked for and no grid in the step, a start from `center` is `PLC0410`
        // (the test above). The incremental start does not read the knob: it runs, and the
        // tiny design, spread as loaded, stays where it is.
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        ctx.env.knobs.insert(
            "place.routability.enabled".into(),
            craft_api::knob::KnobValue::Bool(true),
        );
        ctx.env.knobs.mark_given("place.routability.enabled");
        let before = ctx.db.snapshot();
        let _ = ctx.env.events.take_sorted();
        let out = run(
            &reg,
            "place.global",
            &mut ctx,
            json!({"init": "incremental"}),
        )
        .unwrap();
        assert_eq!(out["iters"], 0);
        let (d, _) = ctx.env.events.take_sorted();
        let codes: Vec<String> = d
            .iter()
            .map(|(_, _, d)| d.code().as_str().to_owned())
            .collect();
        assert!(codes.iter().any(|c| c == "PLC0421"), "{codes:?}");
        assert!(!codes.iter().any(|c| c == "PLC0419"), "{codes:?}");
        let note = &d
            .iter()
            .find(|(_, _, d)| d.code().as_str() == "PLC0421")
            .unwrap()
            .2;
        assert!(
            note.message
                .ends_with("no cell moved; cells moved 0.0 DBU on average and at most 0.0 DBU"),
            "{}",
            note.message
        );
        let after = ctx.db.snapshot();
        let (d0, d1) = (&before.design, &after.design);
        for i in 0..d0.insts.len() {
            assert_eq!(d0.insts.x.get(i), d1.insts.x.get(i));
            assert_eq!(d0.insts.y.get(i), d1.insts.y.get(i));
        }
    }

    #[test]
    fn current_start_keeps_a_spread_placement() {
        // The tiny design as loaded is spread: its overflow is already at most 0.1, so the run
        // from the committed positions stops at once and commits them with status `Placed`.
        let reg = standard();
        let (mut ctx, _dir) = loaded(&reg);
        let before = ctx.db.snapshot();
        let out = run(&reg, "place.global", &mut ctx, json!({"init": "current"})).unwrap();
        assert_eq!(out["iters"], 0);
        let after = ctx.db.snapshot();
        let (d0, d1) = (&before.design, &after.design);
        for i in 0..d0.insts.len() {
            assert_eq!(d0.insts.x.get(i), d1.insts.x.get(i));
            assert_eq!(d0.insts.y.get(i), d1.insts.y.get(i));
        }
    }
}
