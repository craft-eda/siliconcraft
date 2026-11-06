//! The trial placement: a floorplan and a coarse global placement of the whole hierarchy that
//! live in a [`PlacementOverlay`] and never in the design, and the command `place.trial` that
//! reports one.
//!
//! The steps are `sc_floorplan::init_flat` (utilisation, aspect ratio and margin from
//! `synth.wire.*`), the tap cells of `synth.wire.tap_master` on the trial rows
//! (`sc_floorplan::tap::trial_taps`, the positions of `floorplan.tapcells`, kept free as hard
//! placement blockages of the overlay), `PlaceModel::build_overlay` and the `place.global`
//! solver (`sc_place::global`) with the coarse stop `synth.wire.overflow_stop` under the work
//! budget `synth.wire.work_per_cell` times the cells (the note `PLC0408` when it ends the run; a
//! block design also takes `place.global.cgp_overflow_stop` from `synth.wire.overflow_stop`);
//! every other knob
//! of the solver is that of `place.global` and `place.mlg`. Cells are not legalised: a trial
//! position is the rounded output of the solver. Movable macros are placed as movable
//! (mixed-size flow of the solver). See the design page "Slack and wire models".
//!
//! Nothing is committed: the functions take a [`Snapshot`], the design keeps its epoch and gets
//! no `placed` fact, no die, no row and no I/O pin.
//!
//! Memory: the model and the solver state of one run, which are freed when the function
//! returns, plus the overlay, 12 bytes per instance slot and a row and a pin table. Time: one
//! global placement at a coarse stop.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_core::geom::{Point, Rect};
use sc_db::{PlacementOverlay, Snapshot};
use sc_floorplan::tap::TapParams;
use sc_floorplan::{InitParams, IoPins, MacroMode, init_flat};
use sc_kernel::{Backend, Ctx, Env, round_dbu};
use sc_pins::PinRequest;
use sc_place::knobs::{PlaceGlobalKnobs, PlaceMlgKnobs};
use sc_place::{Init, ObjSrc, PlaceModel, global, hpwl};
use sc_synth::WireTrialKnobs;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    sc_api::command::Registry::add_knobs(reg, WireTrialKnobs::defs());
    reg.add(Box::new(PlaceTrialCmd));
}

/// A trial placement and what it cost.
#[derive(Debug)]
pub struct TrialPlacement {
    /// The floorplan and the position of every instance of the trial.
    pub overlay: PlacementOverlay,
    /// The iterations of the solver.
    pub iters: usize,
    /// The solver work units charged (the unit of `synth.wire.work_per_cell`).
    pub work: u64,
    /// The density overflow of the result.
    pub overflow: f64,
    /// The half-perimeter wirelength of the trial positions, in database units.
    pub hpwl_dbu: f64,
    /// The number of instances placed.
    pub cells: u64,
    /// The tap cells and end caps of the trial floorplan, kept free as blockages.
    pub taps: u64,
}

/// The one name of a list knob of the trial, or none; `code` is the error for more.
fn one_name(
    list: &[String],
    knob: &str,
    code: sc_api::diag::Code,
) -> Result<Option<String>, Diagnostic> {
    match list {
        [] => Ok(None),
        [one] => Ok(Some(one.clone())),
        more => Err(Diagnostic::new(
            code,
            format!(
                "parameter synth.wire.{knob} is a list of {} names; it must be at most one",
                more.len()
            ),
        )),
    }
}

/// The movable instances of `model`: the cells that the work budget is counted in.
fn movable_cells(model: &PlaceModel) -> u64 {
    (0..model.objs.len())
        .filter(|&i| model.objs.movable[i] && matches!(model.objs.src[i], ObjSrc::Inst(_)))
        .count() as u64
}

/// The work budget of a trial of `cells` cells at `per_cell` units each, at least one unit (0
/// would be no budget).
#[must_use]
pub fn trial_budget(per_cell: u64, cells: u64) -> u64 {
    per_cell.saturating_mul(cells).max(1)
}

/// Places the design of `snap` coarsely into an overlay.
///
/// The design must be uniquified (`PLC0003`, `FLP0044` otherwise) and have a library set.
///
/// # Errors
/// The errors of `init_flat` (`FLP*`: a bad `synth.wire.*` value, no site or layer, a block
/// instance of no use), of `PlaceModel::build_overlay` and of the solver (`PLC*`), and `KRN0002`
/// and `KRN0003` from the job. Nothing is changed on an error either.
#[allow(
    clippy::many_single_char_names,
    reason = "knobs k, design d, result r, coordinates x, y"
)]
pub fn trial_placement(
    snap: &Snapshot,
    k: &WireTrialKnobs,
    env: &mut Env,
) -> Result<TrialPlacement, Diagnostic> {
    env.backend("place", &[Backend::Cpu])?;
    let d = &snap.design;
    let params = InitParams {
        utilisation: k.utilisation,
        aspect_ratio: k.aspect_ratio,
        core_margin_um: k.margin_um,
        site: one_name(&k.site, "site", sc_synth::codes::SYN0708)?,
        pins: PinRequest {
            horizontal: k.io_layers_horizontal.clone(),
            vertical: k.io_layers_vertical.clone(),
            ..PinRequest::default()
        },
        io_pins: IoPins::Even,
        macros: Some(MacroMode::Movable),
        tracks: None,
    };
    let _trial = env.live.phase("trial");
    let plan = init_flat(snap, &params)?;
    for n in &plan.notes {
        env.emit(n.clone());
    }
    let mut overlay = plan.overlay(d.insts.len() as usize, d.generation);
    let taps = trial_taps(snap, &mut overlay, k, env)?;
    let (model, notes) = PlaceModel::build_overlay(snap, &overlay, &env.job)?;
    for n in notes {
        env.emit(n);
    }
    let mut gk = PlaceGlobalKnobs::from_values(&env.knobs)?.global_knobs();
    gk.mlg = PlaceMlgKnobs::from_values(&env.knobs)?.mlg_knobs();
    gk.overflow_stop = k.overflow_stop;
    // The trial stops on the overflow, or on the work budget; a mixed-size run takes the same
    // stop for its second phase.
    gk.cgp_overflow_stop = k.overflow_stop;
    let per_cell = u64::try_from(k.work_per_cell).unwrap_or(u64::MAX);
    gk.work_per_cell = per_cell;
    gk.work_budget = trial_budget(per_cell, movable_cells(&model));
    let r = global(&model, Init::Center, &gk, None, env)?;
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
        if let ObjSrc::Inst(inst) = model.objs.src[i] {
            overlay.place(inst, *at, model.objs.orient[i]);
            cells += 1;
        }
    }
    let wire = hpwl(&model, &pos, &model.objs.orient);
    Ok(TrialPlacement {
        overlay,
        iters: r.iters,
        work: r.work,
        overflow: r.tau,
        hpwl_dbu: wire.dbu(),
        cells,
        taps,
    })
}

/// The tap cells and end caps of `synth.wire.tap_master` on the rows of `overlay`, added to it
/// as hard placement blockages (the area of each cell at its place); the count. None without a
/// tap master. Serial and linear in the rows and the taps: one pass, as `floorplan.tapcells`.
///
/// # Errors
/// `SYN0709` for a list of more than one name, and the errors of
/// `sc_floorplan::tap::trial_taps` (`FLP0032` for a bad master or distance).
fn trial_taps(
    snap: &Snapshot,
    overlay: &mut PlacementOverlay,
    k: &WireTrialKnobs,
    env: &mut Env,
) -> Result<u64, Diagnostic> {
    let Some(tap_master) = one_name(&k.tap_master, "tap_master", sc_synth::codes::SYN0709)? else {
        return Ok(0);
    };
    let libs = snap.design.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            sc_floorplan::codes::NO_LIBRARY,
            "the design has no library set",
        )
    })?;
    let p = TapParams {
        tap_master,
        distance_um: k.tap_distance_um,
        endcap_master: one_name(
            &k.tap_endcap_master,
            "tap_endcap_master",
            sc_synth::codes::SYN0709,
        )?,
        // The trial overlay has nothing placed yet, so nothing covers a position.
        cover: sc_floorplan::tap::TapCover::Placed,
    };
    let plan = sc_floorplan::tap::trial_taps(libs, overlay.rows(), &p)?;
    for n in &plan.notes {
        env.emit(n.clone());
    }
    // `trial_taps` places every cell inside a row, so its corners are coordinates.
    let rects: Vec<Rect> = plan
        .insts
        .iter()
        .map(|i| {
            let size = libs.master(i.cell).size;
            let (w, h) = if sc_core::geom::sideways(i.orient) {
                (size.y, size.x)
            } else {
                (size.x, size.y)
            };
            Rect {
                lo: i.at,
                hi: Point {
                    x: i.at.x.saturating_add(w),
                    y: i.at.y.saturating_add(h),
                },
            }
        })
        .collect();
    let n = rects.len() as u64;
    overlay.add_blockages(rects);
    Ok(n)
}

/// The parameters of `place.trial`: none. The knobs `synth.wire`, `place.global` and
/// `place.mlg` steer it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlaceTrialParams {}

/// The output of `place.trial`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct PlaceTrialed {
    /// The number of instances placed.
    pub cells: u64,
    /// The number of iterations.
    pub iters: u64,
    /// The solver work units charged (the unit of `synth.wire.work_per_cell`).
    pub work: u64,
    /// The density overflow of the result.
    pub overflow: f64,
    /// The half-perimeter wirelength of the trial positions, in database units.
    pub hpwl_dbu: f64,
    /// The width of the core in database units.
    pub core_width_dbu: i32,
    /// The height of the core in database units.
    pub core_height_dbu: i32,
    /// The number of rows of the trial floorplan.
    pub rows: u64,
    /// The tap cells and end caps of the trial floorplan (`synth.wire.tap_master`), kept free
    /// as blockages.
    pub taps: u64,
}

struct PlaceTrialCmd;

impl Command<Ctx> for PlaceTrialCmd {
    type Params = PlaceTrialParams;
    type Output = PlaceTrialed;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "place.trial",
            "Trial placement of the whole hierarchy, committed to nothing",
            CommandKind::Query,
            Stability::Experimental,
            &[
                "synth.wire",
                "place.global",
                "place.mlg",
                "kernel.backend.place",
            ],
            &[],
        )
        .with_description(
            "Plans a floorplan from the cell area of every module below the top (`synth.wire.utilisation`, `synth.wire.aspect_ratio`, `synth.wire.margin_um`, `synth.wire.site`, `synth.wire.io_layers_horizontal`, `synth.wire.io_layers_vertical`), places the tap cells and end caps of `synth.wire.tap_master` (with `synth.wire.tap_distance_um` and `synth.wire.tap_endcap_master`; none without a tap master) on the trial rows where `floorplan.tapcells` would and keeps their area free as blockages, and places the cells coarsely with the global placement solver (`place.global.*`, with the stop `synth.wire.overflow_stop` under the work budget `synth.wire.work_per_cell` per cell, which ends the run with the note `PLC0408` that names the overflow reached). Die, rows, I/O pins and positions are held in an overlay that the timing provider of synthesis reads for the wire model `trial`; the design keeps its epoch, gets no die, no row, no I/O pin and no `placed` fact. The positions are not legalised.\n\n\
            The design needs a library set and, when it has module instances, one instance per module (`design.uniquify`, `FLP0044`). Blocks are placed as movable macros. The I/O pins follow the pin rules of `floorplan.init` with every default (die edge, two tracks, corner keep-out), each default with the note `PIN0001`. An empty layer list is `PIN0005`; an empty `synth.wire.site` takes the only CORE site (`FLP0002` with several).\n\n\
            The output has the instances placed, the tap cells and end caps, the iterations, the work units charged, the overflow, the half-perimeter wirelength and the size of the core. The metrics are those of `place.global`.",
        )
        .with_examples(const { &[Example::flow(
            "Place a small design coarsely without committing it",
            r#"[knobs]
"synth.wire.site" = ["unithd"]
"synth.wire.io_layers_horizontal" = ["met3"]
"synth.wire.io_layers_vertical" = ["met2"]

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "trial"
command = "place.trial"
params = {}
"#,
        )] })
        .with_see_also(&["place.global", "floorplan.init"])
        .with_diagnostics(&["FLP0002", "FLP0032", "FLP0034", "FLP0044", "SYN0708", "SYN0709", "PIN0001", "PIN0002", "PIN0004", "PIN0005", "PIN0006", "PIN0007", "PLC0003", "PLC0401", "PLC0408", "KRN0002", "KRN0003"])
        .with_phases(&["trial"])
        .with_optional_phases(&["density", "global", "mlg", "filler", "cgp"])
        .with_progress(&[
            ("global", "iterations"),
            ("filler", "iterations"),
            ("cgp", "iterations"),
        ])
        .with_cancellable(true)
        .with_facts(&[Fact::Library, Fact::Netlist], &[], &[])
    }

    fn run(&self, ctx: &mut Ctx, _: PlaceTrialParams) -> Result<PlaceTrialed, Diagnostic> {
        let k = WireTrialKnobs::from_values(&ctx.env.knobs)?;
        let snap = ctx.db.snapshot();
        let t = trial_placement(&snap, &k, &mut ctx.env)?;
        ctx.env
            .events
            .metric(None, "place.trial.hpwl.dbu", t.hpwl_dbu);
        Ok(PlaceTrialed {
            cells: t.cells,
            iters: u64::try_from(t.iters).unwrap_or(u64::MAX),
            work: t.work,
            overflow: t.overflow,
            hpwl_dbu: t.hpwl_dbu,
            core_width_dbu: t.overlay.core_width(),
            core_height_dbu: t.overlay.core().hi.y - t.overlay.core().lo.y,
            rows: t.overlay.rows().len() as u64,
            taps: t.taps,
        })
    }
}
