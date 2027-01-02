//! The trial placement: a floorplan and a coarse global placement of the whole hierarchy that
//! live in a [`PlacementOverlay`] and never in the design, and the command `place.trial` that
//! reports one.
//!
//! The steps are `sc_floorplan::init_flat` (utilisation, aspect ratio and margin from
//! `synth.wire.*`), the tap cells of `synth.wire.tap_master` on the trial rows
//! (`sc_floorplan::tap::trial_taps`, the positions of `floorplan.tapcells`, kept free as hard
//! placement blockages of the overlay; with a movable macro they go in after the solver has
//! legalised the macros, like `floorplan.tapcells` with `cover = "fixed"`), `PlaceModel::build_overlay` and the `place.global`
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

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs as _;
use craft_core::geom::{Point, Rect};
use craft_db::{BlockFrame, BlockFrames, FramePin, MasterRef, PlacementOverlay, Snapshot};
use craft_kernel::{Backend, Env, round_dbu};
use sc_floorplan::tap::TapParams;
use sc_floorplan::{InitParams, IoPins, MacroMode, init_flat, init_flat_blocks};
use sc_pins::PinRequest;
use sc_place::knobs::{GlobalKnobs, PlaceGlobalKnobs, PlaceMlgKnobs};
use sc_place::{Init, ObjSrc, PinOrigin, PlaceModel, global, global_with, hpwl};
use sc_synth::WireTrialKnobs;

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
    code: craft_api::diag::Code,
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
/// The design must be uniquified (`DB0225` otherwise) and have a library set.
///
/// # Errors
/// The errors of `init_flat` (`FLP*`: a bad `synth.wire.*` value, no site or layer, a block
/// instance of no use), of `PlaceModel::build_overlay` and of the solver (`PLC*`), and `KRN0002`
/// and `KRN0003` from the job. Nothing is changed on an error either.
pub fn trial_placement(
    snap: &Snapshot,
    k: &WireTrialKnobs,
    env: &mut Env,
) -> Result<TrialPlacement, Diagnostic> {
    trial_core(snap, k, env, None)
}

/// [`trial_placement`] for a top with blocks (`design.block`) that several instances may share:
/// the blocks are not walked. Each instance of a block is a movable macro of the footprint of its
/// frame (`frames`, by module; [`block_frame`] makes one from a copy of the block), placed and
/// legalised on the rows with the other cells, with its pins on the edge of the footprint. The
/// die and the core hold the cells of the top and the footprints at the utilisation of the
/// trial. After the solver the overlay has the place of every cut pin
/// ([`PlacementOverlay::set_block_pins`], set before any move) so that a placed timer with cut
/// blocks reads them. A design with no block gives [`trial_placement`] byte for byte.
///
/// # Errors
/// As [`trial_placement`]; `FLP0166` and `PLC0019` for an instance of a block with no frame.
pub fn trial_placement_blocks(
    snap: &Snapshot,
    k: &WireTrialKnobs,
    env: &mut Env,
    frames: &BlockFrames,
) -> Result<TrialPlacement, Diagnostic> {
    trial_core(snap, k, env, Some(frames))
}

#[allow(clippy::many_single_char_names, reason = "knobs k, design d, result r")]
fn trial_core(
    snap: &Snapshot,
    k: &WireTrialKnobs,
    env: &mut Env,
    frames: Option<&BlockFrames>,
) -> Result<TrialPlacement, Diagnostic> {
    env.backend("place", &[Backend::Cpu])?;
    let d = &snap.design;
    let params = trial_params(k, k.aspect_ratio)?;
    let _trial = env.live.phase("trial");
    // Block instances are macros of the trial only when the design has a block.
    let frames = frames.filter(|_| craft_db::hier::block_flags(d).is_some());
    let plan = match frames {
        Some(f) => init_flat_blocks(snap, &params, f)?,
        None => init_flat(snap, &params)?,
    };
    for n in &plan.notes {
        env.emit(n.clone());
    }
    let mut overlay = plan.overlay(d.insts.len() as usize, d.generation);
    // Without a macro the taps go in before the solver, as blockages. With one they go in after
    // the macros are placed: before that, area outside the row segments counts as macro
    // overlap and no macro can be legal (`PLC0502`).
    let rules = tap_rules(snap, k)?;
    let mut late = rules.is_some() && has_macro(snap, &overlay, frames.is_some());
    let mut taps = 0_u64;
    if let (Some((libs, p)), true) = (&rules, late) {
        // A bad master or distance is found before the solver runs, not after it.
        tap_rects(libs, overlay.rows(), &[], p)?;
    }
    let build = |overlay: &PlacementOverlay, env: &Env| match frames {
        Some(f) => PlaceModel::build_overlay_blocks(snap, overlay, &env.job, f),
        None => PlaceModel::build_overlay(snap, overlay, &env.job),
    };
    let (mut model, mut notes) = if late {
        build(&overlay, env)?
    } else {
        add_early_taps(&mut overlay, rules.as_ref(), env, &mut taps)?;
        build(&overlay, env)?
    };
    // `has_macro` looks at every instance; the model only at those below the top. Without a macro
    // in the model the solver never asks for the taps, so they go in before it.
    if late && !(0..model.objs.len()).any(|i| model.objs.movable[i] && model.objs.multi_row[i]) {
        late = false;
        add_early_taps(&mut overlay, rules.as_ref(), env, &mut taps)?;
        (model, notes) = build(&overlay, env)?;
    }
    for n in notes {
        env.emit(n);
    }
    let gk = trial_global_knobs(k, &model, env)?;
    let mut late_rects: Vec<Rect> = Vec::new();
    let mut late_notes: Vec<Diagnostic> = Vec::new();
    let r = if let (Some((libs, p)), true) = (&rules, late) {
        let rows = overlay.rows();
        let mut after = |macros: &[Rect]| -> Result<Vec<Rect>, Diagnostic> {
            let (rects, notes) = tap_rects(libs, rows, macros, p)?;
            late_rects.clone_from(&rects);
            late_notes = notes;
            Ok(rects)
        };
        global_with(&model, Init::Center, &gk, None, Some(&mut after), env)?
    } else {
        global(&model, Init::Center, &gk, None, env)?
    };
    for n in late_notes {
        env.emit(n);
    }
    taps += late_rects.len() as u64;
    overlay.add_blockages(late_rects);
    let (pos, cells) = place_all(d, &model, (&r.x, &r.y), &mut overlay, frames.is_some());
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

/// Rounds the positions of the solver into the overlay: the position of every movable object,
/// the pin table of the block instances first (it is part of the floorplan and is set before the
/// first move), then the place of each instance. Returns the positions and the instances placed.
fn place_all(
    d: &craft_db::Design,
    model: &PlaceModel,
    (x, y): (&[f64], &[f64]),
    overlay: &mut PlacementOverlay,
    blocks: bool,
) -> (Vec<Point>, u64) {
    let mut pos = model.objs.at.clone();
    for (i, at) in pos.iter_mut().enumerate() {
        if !model.objs.movable[i] {
            continue;
        }
        // `global` clamps every position into the region, whose corners are DBU, and stops
        // with PLC0403 on any non-finite state, so every position rounds.
        let (px, py) = (round_dbu(x[i]), round_dbu(y[i]));
        debug_assert!(
            px.is_some() && py.is_some(),
            "a clamped finite position rounds"
        );
        *at = Point {
            x: px.unwrap_or(at.x),
            y: py.unwrap_or(at.y),
        };
    }
    if blocks {
        overlay.set_block_pins(block_pin_points(d, model, &pos));
    }
    let mut cells = 0_u64;
    for (i, at) in pos.iter().enumerate() {
        if model.objs.movable[i]
            && let ObjSrc::Inst(inst) = model.objs.src[i]
        {
            overlay.place(inst, *at, model.objs.orient[i]);
            cells += 1;
        }
    }
    (pos, cells)
}

/// The place of each pin of a block instance (an object with a pin of the frame), from the
/// place of its macro, its orientation and the pin offset on its edge.
fn block_pin_points(
    d: &craft_db::Design,
    model: &PlaceModel,
    pos: &[Point],
) -> Vec<(craft_core::id::PinId, Point)> {
    let mut out = Vec::new();
    for (i, (src, base)) in model.objs.src.iter().zip(pos).enumerate() {
        let ObjSrc::Inst(inst) = *src else {
            continue;
        };
        if !matches!(*d.insts.master.get(inst.raw()), MasterRef::Module(_)) {
            continue;
        }
        for &slot in model.obj_pins.row(i) {
            let PinOrigin::Inst(pin) = model.pin_origin[slot as usize] else {
                continue;
            };
            let off2 = model.pin_off2(i, slot as usize, model.objs.orient[i]);
            let at = |c: i32, o: i64| i32::try_from(i64::from(c) + o.div_euclid(2)).unwrap_or(c);
            out.push((
                pin,
                Point {
                    x: at(base.x, off2[0]),
                    y: at(base.y, off2[1]),
                },
            ));
        }
    }
    out
}

/// The floorplan parameters of the trial: `synth.wire.*` at aspect ratio `aspect`, the even I/O
/// pins and movable macros.
fn trial_params(k: &WireTrialKnobs, aspect: f64) -> Result<InitParams, Diagnostic> {
    Ok(InitParams {
        utilisation: Some(k.utilisation),
        aspect_ratio: Some(aspect),
        core_margin_um: Some(k.margin_um),
        die_um: None,
        core_um: None,
        site: one_name(&k.site, "site", sc_synth::codes::SYN0708)?,
        pins: PinRequest {
            horizontal: k.io_layers_horizontal.clone(),
            vertical: k.io_layers_vertical.clone(),
            ..PinRequest::default()
        },
        io_pins: IoPins::Even,
        macros: Some(MacroMode::Movable),
        tracks: None,
    })
}

/// The frame of a block in the trial of its top, from the trial floorplan of a copy of the block
/// (`snap` is a snapshot whose top module is the block, as `craft_db::BlockCopy` makes it).
///
/// The footprint is the core of that floorplan: a square (aspect ratio 1) of the cell area of
/// the block over the utilisation of the trial, a whole number of sites wide and of rows tall.
/// Each pin is the even I/O pin of that floorplan projected onto the nearest edge of the
/// footprint, as an offset from its lower-left corner. The solver does not run: the frame is a
/// function of the area and the ports of the block. Cost: one pass over the instances and the
/// ports of the block.
///
/// # Errors
/// The errors of `init_flat` for the block (`FLP*`, `PIN*`, `FLP0007` for a block with no cell)
/// and `FLP0002` when the floorplan of the block has no row with a site of the library.
#[allow(
    clippy::many_single_char_names,
    reason = "knobs k, design d, footprint w and h, coordinates x and y"
)]
pub fn block_frame(snap: &Snapshot, k: &WireTrialKnobs) -> Result<BlockFrame, Diagnostic> {
    let d = &snap.design;
    let plan = init_flat(snap, &trial_params(k, 1.0)?)?;
    let libs = d.libs.as_deref().ok_or_else(|| {
        Diagnostic::new(
            sc_floorplan::codes::NO_LIBRARY,
            "the design has no library set",
        )
    })?;
    let site = plan
        .rows
        .first()
        .and_then(|r| libs.site(&r.site))
        .map(|s| libs.sites()[s.index()].size)
        .ok_or_else(|| {
            Diagnostic::new(
                sc_floorplan::codes::SITE,
                "the floorplan of the block has no row with a site",
            )
        })?;
    let up = |len: i32, step: i32| -> i32 {
        if step <= 0 {
            len
        } else {
            len.saturating_add(step - 1) / step * step
        }
    };
    let (w, h) = (
        up(plan.core.width().try_into().unwrap_or(i32::MAX), site.x),
        up(plan.core.height().try_into().unwrap_or(i32::MAX), site.y),
    );
    let mut pins: Vec<FramePin> = plan
        .io
        .iter()
        .map(|io| {
            let (x, y) = (
                (io.at.x - plan.core.lo.x).clamp(0, w),
                (io.at.y - plan.core.lo.y).clamp(0, h),
            );
            // The nearest edge; a tie goes left, right, bottom, top.
            let edges = [(x, 0), (w - x, 1), (y, 2), (h - y, 3)];
            let (_, edge) = edges.iter().copied().min_by_key(|e| e.0).unwrap_or((0, 0));
            let at = match edge {
                0 => Point { x: 0, y },
                1 => Point { x: w, y },
                2 => Point { x, y: 0 },
                _ => Point { x, y: h },
            };
            FramePin {
                name: d
                    .names
                    .get(d.ports.name.get(io.port.raw()).raw())
                    .to_string(),
                bit: d.ports.bit_of(io.port),
                at,
            }
        })
        .collect();
    pins.sort_by(|a, b| (&a.name, a.bit).cmp(&(&b.name, b.bit)));
    Ok(BlockFrame {
        footprint: Point { x: w, y: h },
        pins,
    })
}

fn trial_global_knobs(
    k: &WireTrialKnobs,
    model: &PlaceModel,
    env: &Env,
) -> Result<GlobalKnobs, Diagnostic> {
    let mut gk = PlaceGlobalKnobs::from_values(&env.knobs)?.global_knobs();
    gk.mlg = PlaceMlgKnobs::from_values(&env.knobs)?.mlg_knobs();
    gk.overflow_stop = k.overflow_stop;
    // The trial stops on the overflow, or on the work budget; a mixed-size run takes the same
    // stop for its second phase.
    gk.cgp_overflow_stop = k.overflow_stop;
    let per_cell = u64::try_from(k.work_per_cell).unwrap_or(u64::MAX);
    gk.work_per_cell = per_cell;
    gk.work_budget = trial_budget(per_cell, movable_cells(model));
    gk.macro_legalize_fallback = true;
    Ok(gk)
}

/// The tap rules of the trial: the library set and the parameters, or none without a tap master.
///
/// # Errors
/// `SYN0709` for a list of more than one name, `FLP0001` (no library) when there is none.
fn tap_rules<'a>(
    snap: &'a Snapshot,
    k: &WireTrialKnobs,
) -> Result<Option<(&'a craft_db::LibSet, TapParams)>, Diagnostic> {
    let Some(tap_master) = one_name(&k.tap_master, "tap_master", sc_synth::codes::SYN0709)? else {
        return Ok(None);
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
        // As `floorplan.tapcells` with `cover = "fixed"`: the macros are placed and fixed when
        // the taps go in, the cells are not, so a tap may land where a cell is.
        cover: sc_floorplan::tap::TapCover::Fixed,
    };
    Ok(Some((libs, p)))
}

/// The area of each tap cell and end cap of `synth.wire.tap_master` on the rows, as rectangles
/// (the notes of the plan with them). `covers` are the placed macros, which no tap lands on.
/// Serial and linear in the rows and the taps: one pass, as `floorplan.tapcells`.
///
/// # Errors
/// The errors of `sc_floorplan::tap::trial_taps` (`FLP0032` for a bad master or distance).
fn tap_rects(
    libs: &craft_db::LibSet,
    rows: &[craft_db::OverlayRow],
    covers: &[Rect],
    p: &TapParams,
) -> Result<(Vec<Rect>, Vec<Diagnostic>), Diagnostic> {
    let plan = sc_floorplan::tap::trial_taps(libs, rows, covers, p)?;
    // `trial_taps` places every cell inside a row, so its corners are coordinates.
    let rects = plan
        .insts
        .iter()
        .map(|i| {
            let size = libs.master(i.cell).size;
            let (w, h) = if craft_core::geom::sideways(i.orient) {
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
    Ok((rects, plan.notes))
}

/// The taps as blockages of `overlay`, before the solver; their count is added to `taps`.
fn add_early_taps(
    overlay: &mut PlacementOverlay,
    rules: Option<&(&craft_db::LibSet, TapParams)>,
    env: &mut Env,
    taps: &mut u64,
) -> Result<(), Diagnostic> {
    if let Some((libs, p)) = rules {
        let (rects, notes) = tap_rects(libs, overlay.rows(), &[], p)?;
        for n in notes {
            env.emit(n);
        }
        *taps += rects.len() as u64;
        overlay.add_blockages(rects);
    }
    Ok(())
}

/// Whether the design has an instance taller than a row of `overlay`: a movable macro, which the
/// solver places and legalises before the taps go in.
fn has_macro(snap: &Snapshot, overlay: &PlacementOverlay, blocks: bool) -> bool {
    let d = &snap.design;
    let Some(libs) = d.libs.as_deref() else {
        return false;
    };
    let height = overlay
        .rows()
        .first()
        .and_then(|r| libs.site(&r.site))
        .map_or(0, |s| libs.sites()[s.index()].size.y);
    let cut = if blocks {
        craft_db::hier::block_flags(d)
    } else {
        None
    };
    (0..d.insts.len()).any(|i| {
        *d.insts.alive.get(i)
            && match *d.insts.master.get(i) {
                MasterRef::LibCell(c) => libs.master(c).size.y > height,
                // An instance of a block of a trial with frames is a macro; any other module
                // is walked and holds its own cells.
                MasterRef::Module(m) => cut.as_ref().is_some_and(|c| c[m.index()]),
            }
    })
}
