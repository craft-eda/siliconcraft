//! Mixed-size global placement: a design with movable macros (objects taller than a row).
//!
//! ePlaceMS15 (Lu et al., IEEE TCAD 2015) section III and Fig. 1 (p. 3): after the start,
//!
//! 1. mGP places every movable object, standard cells and macros, with the fillers, by the
//!    Nesterov solver of [`crate::gp`] until the overflow is at most `overflow_stop` (10
//!    percent, section III);
//! 2. the fillers are removed, the standard cells stay where mGP left them, and mLG
//!    ([`mlg`], section VII) legalises the macros by simulated annealing;
//! 3. the macros are fixed, the fillers are put back at uniform random points
//!    (`Env::rng(TaskKey(2))`) and moved alone for `filler_iters` iterations (20, section VIII,
//!    p. 10) so that they leave the macros;
//! 4. cGP places the standard cells with the fillers until the overflow is at most
//!    `cgp_overflow_stop` (7 percent, section III). Its penalty factor starts from the last one
//!    of mGP and is multiplied by `lambda_boost` (1.1) in each of its first `m` iterations,
//!    `m` the mGP iteration count over `buffer_div` (10), section VIII, p. 11; then the
//!    schedule of [`crate::gp::schedule::mu`] follows.
//!
//! The filler-only phase starts from the last penalty factor of mGP too (ours; the paper does
//! not say, and a filler has no net, so the penalty factor only scales a gradient whose step the
//! steplength prediction normalises). Its overflow is that of the cells and macros, which it
//! does not move, so it always runs `filler_iters` iterations. The HPWL does not change in it
//! (fillers have no pins), so the scaled change `p` is 0 and `mu` is `mu_max` (1.05) in every
//! filler-only iteration; that penalty factor is not carried into cGP, which starts from the
//! last one of mGP. When mGP stops at `max_iters` instead of `overflow_stop`, the buffering
//! count still is `mgp_iters / buffer_div` (300 at the default 3000): we do not cap it (ours,
//! stated), because cGP stops at `cgp_overflow_stop` and its 1.1 per iteration grows the
//! penalty factor until the cells spread; on ISPD 2005 bigblue3 mGP converges, so the case
//! does not arise there. Macros sit on rows and sites
//! when mLG ends (ours: row legalisation then keeps them as obstacles). The fillers keep the
//! count and size of mGP (the macros keep their charge, scaled by `rho_t`, when fixed). mLG
//! uses the unweighted HPWL; a net weigher is asked in mGP and cGP only.
//!
//! A `work_budget` bounds the iterations of mGP and cGP together; the filler phase and mLG
//! always run in full. The note `PLC0408` names the overflow of the result.
//!
//! Metrics: mGP as [`crate::gp::global`] (`place.global.*`), the filler-only phase as
//! `place.global.filler.*`, cGP as `place.global.cgp.*` (each with its own iteration numbers
//! from 1), and mLG as [`mlg::legalize_macros`] (`place.mlg.*`). Work: the job gets the total
//! of `2 min(max_iters, budget iterations) + filler_iters` iterations of
//! [`crate::gp::nesterov::work_per_iter`] and the annealing moves of `outer_iters` mLG
//! iterations; each iteration and each batch of
//! [`mlg::MLG_CHARGE_BATCH`] moves is charged before it runs.
//!
//! No code of another placer was read for this module.

pub mod mlg;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Point, Rect};
use craft_kernel::{Env, TaskKey, round_dbu};

use crate::codes::CGP_MAX_ITERS;
use crate::gp::AfterMacros;
use crate::gp::filler;
use crate::gp::init::Init;
use crate::gp::nesterov::{
    Descent, First, GpResult, Hits, Phase, budget_iters, descend, max_iters_warning, setup,
    work_budget_note, work_per_iter,
};
use crate::gp::rows::RowTrack;
use crate::knobs::GlobalKnobs;
use crate::model::PlaceModel;
use crate::weights::NetWeigher;

pub use mlg::MlgStats;

/// The phases of a mixed-size run.
#[derive(Clone, Debug, PartialEq)]
pub struct MixedStats {
    /// The iterations of mGP.
    pub mgp_iters: usize,
    /// The overflow at the end of mGP.
    pub mgp_tau: f64,
    /// What macro legalisation did.
    pub mlg: MlgStats,
    /// The iterations of the filler-only phase.
    pub filler_iters: usize,
    /// The buffering iterations of cGP.
    pub cgp_buffer: usize,
    /// The iterations of cGP.
    pub cgp_iters: usize,
}

/// The buffering iterations of cGP after `mgp_iters` iterations of mGP: `mgp_iters /
/// buffer_div`, rounded down (ePlaceMS15 section VIII, p. 11).
#[must_use]
pub fn buffer_iters(mgp_iters: usize, knobs: &GlobalKnobs) -> usize {
    mgp_iters / knobs.buffer_div.max(1)
}

/// Mixed-size global placement of `m` from `init`; see the module docs. [`crate::gp::global`]
/// calls it for a design with a movable macro. `after_macros` is asked with the legal macro
/// boxes once mLG ends and returns what to keep free of cells from then on (see
/// [`crate::gp::global_with`]); its cost is one pass over the rows and the fixed charge.
///
/// # Errors
///
/// - `PLC0501` for a mixed-size knob out of range, and `PLC0503` for a macro that cannot sit on
///   the rows, both before any work.
/// - `PLC0502` when mLG leaves macros overlapping.
/// - The errors of [`crate::gp::global`].
pub fn run(
    m: &PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    weigher: Option<&mut dyn NetWeigher>,
    after_macros: Option<AfterMacros<'_>>,
    env: &mut Env,
) -> Result<GpResult, Diagnostic> {
    let track = RowTrack::new(knobs.rows);
    let r = run_with(m, init, knobs, weigher, after_macros, &track, env);
    if let Err(e) = &r {
        track.fail(&env.live, e);
    }
    r
}

/// [`run`] that reports its rows through `track`; the caller says how the loop failed.
#[allow(
    clippy::too_many_lines,
    clippy::too_many_arguments,
    reason = "the four phases of ePlaceMS15 Fig. 1 in order, and the row track"
)]
pub(crate) fn run_with(
    m: &PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    weigher: Option<&mut dyn NetWeigher>,
    after_macros: Option<AfterMacros<'_>>,
    track: &RowTrack,
    env: &mut Env,
) -> Result<GpResult, Diagnostic> {
    let macros = (0..m.objs.len())
        .filter(|&i| m.objs.movable[i] && m.objs.multi_row[i])
        .count();
    let moves = knobs
        .mlg
        .outer_iters
        .saturating_mul(knobs.mlg.sa_iters)
        .saturating_mul(macros);
    let as_u64 = |v: usize| u64::try_from(v).unwrap_or(u64::MAX);
    let mut weigher = weigher;
    // The job total: mGP and cGP at most `mgp_max` iterations each, the filler phase and the
    // mLG moves.
    let Mgp {
        mut s,
        plan,
        per_iter,
        cap,
        mgp,
        budget_cut: mgp_budget_cut,
    } = mgp(
        m,
        init,
        knobs,
        &mut weigher,
        track,
        env,
        |per_iter, mgp_max| {
            let iters = mgp_max.saturating_mul(2).saturating_add(knobs.filler_iters);
            per_iter
                .saturating_mul(as_u64(iters))
                .saturating_add(as_u64(moves))
        },
    )?;
    let mut hits = Hits::default();
    hits.add(&mgp, 0);

    // mLG: the macros, with the standard cells where mGP left them and no fillers.
    let phase = env.live.phase("mlg");
    let legal = mlg::legalize_macros_with(
        m,
        &s.st.x,
        &s.st.y,
        s.density.bins(),
        &knobs.mlg,
        knobs.macro_legalize_fallback,
        env,
    )?;
    for i in 0..m.objs.len() {
        if m.objs.movable[i] && m.objs.multi_row[i] {
            s.st.x[i] = legal.x[i];
            s.st.y[i] = legal.y[i];
        }
    }
    // What the caller keeps free once the macros are placed (the tap cells of a trial) is cut
    // out of the row space of the fillers and of cGP: the fixed charge is taken again.
    if let Some(after) = after_macros {
        let mut boxes: Vec<Rect> = Vec::new();
        for i in (0..m.objs.len()).filter(|&i| m.objs.movable[i] && m.objs.multi_row[i]) {
            // mLG puts the macros on sites inside the core, so both positions round.
            let Some(b) = macro_box(m, i, s.st.x[i], s.st.y[i]) else {
                return Err(Diagnostic::new(
                    crate::codes::NON_FINITE_STATE,
                    format!("the position of macro {i} after legalisation is not a coordinate"),
                ));
            };
            boxes.push(b);
        }
        let extra = after(&boxes)?;
        if !extra.is_empty() {
            s.density.recut(&m.segments_with(&extra), m.rows.height)?;
        }
    }

    drop(phase);
    // The fillers again, alone.
    let phase = env.live.phase("filler");
    filler::scatter(&plan, &m.region, &mut s.st, &mut env.rng(TaskKey(2)));
    let fillers: Vec<usize> = s.st.fillers.clone().collect();
    let mut s = s.relive(fillers);
    let fill = if s.len() > 0 {
        descend(
            &mut s,
            &Phase {
                iter_base: 0,
                pass: false,
                stop: f64::NEG_INFINITY,
                max_iters: knobs.filler_iters,
                lambda: First::Given(mgp.lambda),
                buffer: 0,
                prefix: "place.global.filler",
                per_iter,
                rows: None,
            },
            &mut None,
            knobs,
            env,
        )?
    } else {
        idle(mgp.tau, mgp.lambda)
    };
    drop(phase);
    hits.add(&fill, mgp.iters);

    // cGP: the standard cells and the fillers, with the macros fixed.
    let phase = env.live.phase("cgp");
    let live: Vec<usize> =
        s.st.movable
            .iter()
            .copied()
            .filter(|&i| !m.objs.multi_row[i])
            .chain(s.st.fillers.clone())
            .collect();
    let mut s = s.relive(live);
    // Not capped when mGP stopped at max_iters (see the module docs).
    let buffer = buffer_iters(mgp.iters, knobs);
    let cgp_cap = if knobs.work_budget == 0 {
        usize::MAX
    } else {
        cap.saturating_sub(mgp.iters.saturating_add(fill.iters))
    };
    let cgp_max = knobs.max_iters.min(cgp_cap);
    let cgp = if s.len() > 0 {
        descend(
            &mut s,
            &Phase {
                iter_base: 0,
                pass: false,
                stop: knobs.cgp_overflow_stop,
                max_iters: cgp_max,
                lambda: First::Given(mgp.lambda),
                buffer,
                prefix: "place.global.cgp",
                per_iter,
                // The iterations go on from those of mGP and the fillers. The start row is
                // the state after macro legalisation and the fillers, which differs from the
                // last row of mGP (and is the only row of a cGP that ends at its start).
                rows: Some(track.plan(mgp.iters + fill.iters, true)),
            },
            &mut weigher,
            knobs,
            env,
        )?
    } else {
        idle(fill.tau, mgp.lambda)
    };
    drop(phase);
    hits.add(&cgp, mgp.iters + fill.iters);
    track.finish(
        &env.live,
        cgp.tau,
        knobs.cgp_overflow_stop,
        mgp_budget_cut || cgp_max < knobs.max_iters,
    );
    hits.emit(knobs, env);
    if cgp.tau > knobs.cgp_overflow_stop && mgp_budget_cut {
        env.emit(work_budget_note(
            "global placement",
            "cgp_overflow_stop",
            mgp.iters,
            cgp.tau,
            knobs.cgp_overflow_stop,
            knobs,
        ));
    } else if cgp.tau > knobs.cgp_overflow_stop && cgp_max < knobs.max_iters {
        env.emit(work_budget_note(
            "the global placement of the standard cells after macro legalisation",
            "cgp_overflow_stop",
            cgp.iters,
            cgp.tau,
            knobs.cgp_overflow_stop,
            knobs,
        ));
    } else if cgp.tau > knobs.cgp_overflow_stop {
        env.emit(Diagnostic::new(
            CGP_MAX_ITERS,
            format!(
                "the global placement of the standard cells after macro legalisation stopped after {} iterations (max_iters) at overflow {}, above cgp_overflow_stop {}",
                cgp.iters, cgp.tau, knobs.cgp_overflow_stop
            ),
        ));
    }
    let stats = MixedStats {
        mgp_iters: mgp.iters,
        mgp_tau: mgp.tau,
        mlg: legal.stats,
        filler_iters: fill.iters,
        cgp_buffer: buffer,
        cgp_iters: cgp.iters,
    };
    let mut backtracks = mgp.backtracks;
    backtracks.extend(fill.backtracks);
    backtracks.extend(cgp.backtracks);
    Ok(s.result(
        mgp.iters + fill.iters + cgp.iters,
        cgp.tau,
        backtracks,
        Some(stats),
        per_iter.saturating_mul(as_u64(mgp.iters + fill.iters + cgp.iters)),
    ))
}

/// The state after mGP: the solver, the filler plan, the work of one iteration, the iterations
/// of the work budget, what mGP did and whether the budget ended it.
#[allow(
    clippy::struct_field_names,
    reason = "what mGP did, in the state after mGP"
)]
struct Mgp<'a> {
    s: crate::gp::nesterov::Solver<'a>,
    plan: filler::FillerPlan,
    per_iter: u64,
    cap: usize,
    mgp: Descent,
    budget_cut: bool,
}

/// The checks, the start and mGP of a mixed-size run, shared by [`run`] and [`prototype`]:
/// every movable object and the fillers until the overflow is at most `overflow_stop`.
/// `total(per_iter, mgp_max)` gives the work total of the job. The warning `PLC0401` when mGP
/// stops at `max_iters` is emitted here; a stop at the work budget is the caller's to note.
fn mgp<'a>(
    m: &'a PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    weigher: &mut Option<&mut dyn NetWeigher>,
    track: &RowTrack,
    env: &mut Env,
    total: impl FnOnce(u64, usize) -> u64,
) -> Result<Mgp<'a>, Diagnostic> {
    knobs.check_solver()?;
    knobs.check_density()?;
    knobs.check_mixed()?;
    mlg::check_macros(m)?;
    env.job.check()?;
    let (mut s, plan) = setup(m, init, knobs, env)?;
    let per_iter = work_per_iter(m, s.st.x.len(), s.density.bins());
    // A work budget bounds the iterations of mGP and cGP together; the filler phase is fixed.
    let cap = budget_iters(knobs.work_budget, per_iter);
    let mgp_max = knobs.max_iters.min(cap);
    env.job.set_total(total(per_iter, mgp_max));
    let phase = env.live.phase("global");
    let mgp = descend(
        &mut s,
        &Phase {
            iter_base: 0,
            pass: false,
            stop: knobs.overflow_stop,
            max_iters: mgp_max,
            lambda: First::Balanced,
            buffer: 0,
            prefix: "place.global",
            per_iter,
            rows: Some(track.plan(0, true)),
        },
        weigher,
        knobs,
        env,
    )?;
    drop(phase);
    let budget_cut = mgp.tau > knobs.overflow_stop && cap < knobs.max_iters;
    if mgp.tau > knobs.overflow_stop && !budget_cut {
        env.emit(max_iters_warning(mgp.iters, mgp.tau, knobs));
    }
    Ok(Mgp {
        s,
        plan,
        per_iter,
        cap,
        mgp,
        budget_cut,
    })
}

/// mGP alone: the standard cells and the movable macros of `m` placed together with the
/// fillers from `init` until the overflow is at most `overflow_stop`, as the first phase of
/// [`run`]; no macro legalisation and no cGP, so the macros may overlap. It is the mixed-size
/// prototype of a macro placer. The job total is `min(max_iters, budget iterations)`
/// iterations; a stop at the work budget is the note `PLC0408`. `mixed` of the result is
/// `None`.
///
/// # Errors
/// As [`run`] before and in mGP: `PLC0501`, `PLC0503` and the errors of the solver.
pub fn prototype(
    m: &PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    env: &mut Env,
) -> Result<GpResult, Diagnostic> {
    let track = RowTrack::new(knobs.rows);
    let r = prototype_with(m, init, knobs, &track, env);
    if let Err(e) = &r {
        track.fail(&env.live, e);
    }
    r
}

fn prototype_with(
    m: &PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    track: &RowTrack,
    env: &mut Env,
) -> Result<GpResult, Diagnostic> {
    let as_u64 = |v: usize| u64::try_from(v).unwrap_or(u64::MAX);
    let Mgp {
        s,
        per_iter,
        mgp,
        budget_cut,
        ..
    } = mgp(
        m,
        init,
        knobs,
        &mut None,
        track,
        env,
        |per_iter, mgp_max| per_iter.saturating_mul(as_u64(mgp_max)),
    )?;
    track.finish(&env.live, mgp.tau, knobs.overflow_stop, budget_cut);
    let mut hits = Hits::default();
    hits.add(&mgp, 0);
    hits.emit(knobs, env);
    if budget_cut {
        env.emit(work_budget_note(
            "the mixed-size prototype",
            "overflow_stop",
            mgp.iters,
            mgp.tau,
            knobs.overflow_stop,
            knobs,
        ));
    }
    Ok(s.result(
        mgp.iters,
        mgp.tau,
        mgp.backtracks,
        None,
        per_iter.saturating_mul(as_u64(mgp.iters)),
    ))
}

/// The box of macro `obj` of `m` with its lower-left corner at `(px, py)` rounded to DBU, or none
/// when a coordinate does not round.
fn macro_box(m: &PlaceModel, obj: usize, px: f64, py: f64) -> Option<Rect> {
    let (width, height) = m.objs.size(obj, m.objs.orient[obj]);
    let lo = Point {
        x: round_dbu(px)?,
        y: round_dbu(py)?,
    };
    Some(Rect {
        lo,
        hi: Point {
            x: lo.x.saturating_add(width),
            y: lo.y.saturating_add(height),
        },
    })
}

/// A phase with no variable: nothing ran.
fn idle(tau: f64, lambda: f64) -> Descent {
    Descent {
        first: None,
        iters: 0,
        tau,
        backtracks: Vec::new(),
        lambda,
        hits: 0,
        first_hit: 0,
        step: 0.0,
    }
}
