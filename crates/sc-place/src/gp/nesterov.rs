//! The global placement solver: Nesterov's method with Lipschitz steplength prediction and
//! backtracking on the objective `f = W + lambda N` (ePlace15 Eq. 15).
//!
//! # The method
//!
//! ePlaceMS15 Algorithm 1 (section V-B, p. 7) is Nesterov's method (NES83 Eqs. 3 to 5, p. 372)
//! with the steplength of Algorithm 2 (section V-D, p. 8). The variables are the lower-left
//! corners of the movable objects and the fillers (the set `V'_m`); fixed objects never move.
//! With the major solution `u`, the reference solution `v` and `a_0 = 1`:
//!
//! 1. `alpha = |v_k - v_k-1| / |g(v_k) - g(v_k-1)|`, the inverse of the Lipschitz prediction
//!    (ePlace15 Eq. 29, ePlaceMS15 Eq. 21), with `g` the preconditioned gradient;
//! 2. `u_k+1 = v_k - alpha g(v_k)`, `a_k+1 = (1 + sqrt(4 a_k^2 + 1)) / 2`,
//!    `v_k+1 = u_k+1 + (a_k - 1)(u_k+1 - u_k) / a_k+1`;
//! 3. backtracking (Algorithm 2, lines 4 to 8): while
//!    `eps alpha > |v_k+1 - v_k| / |g(v_k+1) - g(v_k)|`, set `alpha` to that ratio and redo
//!    step 2. At most `max_backtracks` times; the last try is taken when the limit is hit, and the count of such
//!    iterations is the warning `PLC0402` at the end. The gradient at the accepted `v_k+1` is
//!    reused in the next iteration (ePlaceMS15 p. 8), so an iteration without backtracking
//!    evaluates the gradient once.
//!
//! Algorithm 2, line 4, prints the test as `alpha > eps |v_k+1 - v_k| / |g(v_k+1) - g(v_k)|`.
//! Line 5 sets `alpha` to that ratio, so once the ratio settles the printed test with
//! `eps = 0.95` holds for ever and the loop never ends (we measured it: almost every iteration
//! ran into the limit). The text beside it calls `eps` the factor "to encourage earlier return
//! of function `BkTrk` thus prevent over-backtracking", which is the test `eps alpha > ratio`:
//! backtrack only when the ratio fell below 95 percent of `alpha`. That is the form we use, and
//! the one of `OpenROAD` `gpl` (`NesterovBase::nesterovUpdateStepLength`).
//!
//! NES83 (Eq. 3) starts from an arbitrary `z` for the first steplength. We take
//! `z = v_0 - z_step g(v_0)` with the knob `z_step`, the form of `OpenROAD` `gpl`
//! (`NesterovBase::updateInitialPrevSLPCoordi`, `initialPrevCoordiUpdateCoef` = 100, BSD-3).
//! The default 10 is ours (proposed), from a measurement on adaptec1 at 10, 100 and 1000
//! (design page `global-placement`).
//!
//! Every step is clamped so that each object stays inside the region (ours; [`super::init`]).
//!
//! # The preconditioner
//!
//! ePlace15 Eq. 33 (section 5.3, p. A:20): the gradient of object `i` is divided by
//! `|E_i| + lambda q_i`, with `|E_i|` the number of nets of the object (Eq. 31) and `q_i` its
//! area (Eq. 32). ePlace15 defines the density, the potential and the field on the `m` by `m`
//! grid (Eqs. 21 to 24, pp. A:12 and A:13: `x` and `y` run over `[0, m - 1]`), while
//! [`super::density`] uses physical frequencies, so its field is the grid field divided by the
//! bin size and our `lambda` (balanced by Eq. 35) is the paper's divided by it. The density
//! term of the divisor is therefore `lambda q_i b_w` in `x` and `lambda q_i b_h` in `y`, with
//! `b_w` and `b_h` the bin width and height: the term of Eq. 33 in the paper's units. A filler
//! has no net, and its divisor can be far below 1 while `lambda` is small; each divisor is
//! therefore floored at 1 (ours; `OpenROAD` `gpl` uses the same floor, `minPreconditioner`).
//!
//! # The schedules and the stop
//!
//! `lambda_0` by ePlace15 Eq. 35, `lambda *= mu` per iteration by DP21 Eq. 18 with the HPWL
//! change of the reference solution, `gamma(tau)` by ePlace15 Eq. 38 ([`super::schedule`]). The
//! solver stops when the overflow `tau` of the reference solution is at most `overflow_stop`
//! and returns that solution (ePlace15 Algorithm 3, lines 12 and 13, p. A:24), or after
//! `max_iters` iterations with the warning `PLC0401`. A `work_budget` (units of [`work_per_iter`],
//! 0 is none) also ends it, after the last whole iteration that fits, with the note `PLC0408`.
//!
//! # Phases
//!
//! One run of the method is `descend` on a list of variables, from the positions in the state,
//! with its own stop, first penalty factor, buffering iterations and metric prefix. A design
//! without movable macros is one phase over the movable objects and the fillers; the mixed-size
//! flow ([`crate::mixed`]) runs three phases on the same state.
//!
//! # The incremental start
//!
//! [`Init::Incremental`] is for a placement that was spread before and then changed where it
//! stands (cells resized, buffers added): it keeps the cells of the bins that are not over-full
//! near where they are and spreads the rest. It is the start of cGP after macro legalisation
//! (ePlaceMS15 section VIII, pp. 10 and 11), which also goes on from a placement whose density
//! changed in places, with the parts of it that need no state of the run before:
//!
//! 1. The knobs are those of [`GlobalKnobs::incremental`]: the fillers fill the whole whitespace
//!    (target density 1) and the cells keep their sizes. A filler then stands wherever no cell
//!    does, so a cell cannot move without pushing a filler: the fillers hold the placement, and
//!    only a bin with more cell area than it has room pushes cells out (ours; at the target
//!    density of the placement before, the whitespace the fillers leave lets the wirelength pull
//!    the cells together first, measured on the design page `global-placement`).
//! 2. The stop test comes before the first step (ePlace15 Algorithm 3, line 12): committed
//!    positions at or below `overflow_stop` are returned as they are (`PLC0420`).
//! 3. The fillers, scattered at random, move alone for `filler_iters` iterations with the cells
//!    fixed (the filler-only placement of ePlaceMS15 section VIII, p. 10), so that they stand in
//!    the whitespace before a cell feels them.
//! 4. The first penalty factor is ePlace15 Eq. 35 taken over the cells whose centre is in a bin
//!    that is not over-full (`Solver::spread_lambda`; ours). cGP takes the last penalty factor
//!    of mGP; a later command has none, and Eq. 35 over every variable is too low here, because
//!    the density force of the over-full bins is the larger part of its denominator: the
//!    wirelength then pulls the spread cells together before the penalty grows back. Over the
//!    cells that should stay, the ratio is the factor at which their two forces are in balance.
//!    When those cells have no wirelength force or no density force, Eq. 35 over all variables
//!    is taken, and the note says so. `lambda0_scale` scales the factor as it does at any start.
//!
//! Then the method runs as from any start, with the net weights of the weigher. No routability
//! pass runs. A movable standard cell of several rows is a cell here: it is a variable of the
//! one phase, and at density 1 its charge is its area (below 1 the other starts scale the charge
//! of every movable object taller than a row by `rho_t`, the rule of a macro, and legalise it by
//! annealing). A design with a movable block (an object taller than a row that is no standard
//! cell, [`RowFit::NotCell`]) is refused (`PLC0422`): macro legalisation by annealing keeps no
//! placement. The note `PLC0421` gives what the start did.
//!
//! # Bits
//!
//! The wirelength and density terms do not depend on the thread count. Vector updates write
//! each element from its own inputs (`for_chunks_mut`), and every norm is a `tree_reduce` with
//! `GRAIN`, so the whole run is bit-identical at any thread count.

use craft_api::diag::Diagnostic;
use craft_core::geom::Rect;
use craft_db::row_fit::RowFit;
use craft_kernel::{Env, GRAIN, Job, TaskKey, for_chunks_mut, tree_reduce};

use crate::codes::{
    BAD_WEIGHTS, INCREMENTAL_MACRO, INCREMENTAL_START, MAX_BACKTRACKS, MAX_ITERS, NO_DBU_PER_UM,
    NON_FINITE_STATE, ROUTABILITY_UNSUPPORTED, START_SPREAD, WORK_BUDGET,
};
use crate::gp::density::Density;
use crate::gp::init::{Init, bounds, start};
use crate::gp::routability::Route;
use crate::gp::rows::{Figures, RowPlan, RowTrack};
use crate::gp::schedule::{buffered_mu, gamma_scaled, lambda0, scaled_change};
use crate::gp::{GpState, PinIndex, filler, wa_indexed};
use crate::hpwl::hpwl_f64;
use crate::knobs::GlobalKnobs;
use crate::mixed::MixedStats;
use crate::model::PlaceModel;
use crate::weights::{NetWeigher, incident_weight};

/// The result of global placement.
#[derive(Clone, Debug, PartialEq)]
pub struct GpResult {
    /// The lower-left `x` of every object of the model; fixed objects keep their snapshot
    /// positions.
    pub x: Vec<f64>,
    /// The lower-left `y` of every object of the model.
    pub y: Vec<f64>,
    /// The number of iterations run, of all phases of a mixed-size run.
    pub iters: usize,
    /// The density overflow of the result (ePlace15 Eq. 37).
    pub tau: f64,
    /// The largest density of a bin (fixed, movable and filler charge, as
    /// [`Density::density`]) at the last charge of the solver, in the final phase of a
    /// mixed-size run; 0 for a design with no movable object.
    pub peak_density: f64,
    /// The number of backtracks of each iteration, of all phases of a mixed-size run in order.
    pub backtracks: Vec<u32>,
    /// The phases of a mixed-size run; `None` for a design without a movable macro.
    pub mixed: Option<MixedStats>,
    /// The work units charged by the iterations of all phases ([`work_per_iter`] each).
    pub work: u64,
}

/// The work units of one iteration: nets, objects and fillers, and bins.
#[must_use]
pub fn work_per_iter(m: &PlaceModel, objects: usize, bins: usize) -> u64 {
    let n = m.nets.items.len() + objects + bins * bins;
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// The iterations that fit a work budget of `budget` units (0 is none), at least 0.
#[must_use]
pub fn budget_iters(budget: u64, per_iter: u64) -> usize {
    if budget == 0 {
        usize::MAX
    } else {
        usize::try_from(budget / per_iter.max(1)).unwrap_or(usize::MAX)
    }
}

/// Global placement of the movable objects of `m` from `init`. See the module docs.
///
/// A design with a movable object taller than a row (a macro) runs the mixed-size flow of
/// [`crate::mixed`] instead: mGP, macro legalisation, filler-only placement and cGP.
///
/// The fillers start at uniform random points from `env.rng(TaskKey(0))`, the centre start draws
/// from `env.rng(TaskKey(1))`. `weigher`, when given, is asked for net weights once before the
/// first gradient and at the start of every iteration it says is due ([`NetWeigher::due`]).
/// Metrics per iteration (with the iteration number, from 1): `place.global.hpwl` (DBU, of the
/// reference solution), `place.global.overflow`, `place.global.lambda` and
/// `place.global.backtracks`. Work: `env.job` gets the total [`work_per_iter`] times `max_iters`,
/// or times the iterations that `work_budget` allows when they are fewer, and one charge of
/// [`work_per_iter`] per iteration. With a `work_budget` the run stops after the last whole
/// iteration that fits it, with the note `PLC0408` when the overflow is above the stop (and not
/// `PLC0401`).
///
/// A model with no movable object returns the snapshot positions after 0 iterations.
///
/// # Errors
///
/// - `PLC0406` and `PLC0312` for knobs out of range.
/// - `PLC0407` for movable objects in a model with no DBU per micron (no library).
/// - `PLC0311`, `PLC0314` and `PLC0315` from the fillers and the density model.
/// - `PLC0403` when a position, a gradient, the steplength or the penalty factor is not finite.
/// - `PLC0405` for weights that are not one finite value of at least 1 per net, and any error
///   of the weigher.
/// - The errors of [`crate::mixed::run`] for a design with a movable macro.
/// - `KRN0002` and `KRN0003` from the job.
pub fn global(
    m: &PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    weigher: Option<&mut dyn NetWeigher>,
    env: &mut Env,
) -> Result<GpResult, Diagnostic> {
    global_with(m, init, knobs, weigher, None, env)
}

/// The blockages that a mixed-size run adds once its macros are legal: asked with the
/// rectangles of the legalised macros, it returns the rectangles to cut out of the row space.
pub type AfterMacros<'a> = &'a mut dyn FnMut(&[Rect]) -> Result<Vec<Rect>, Diagnostic>;

/// [`global`] with `after_macros`, which a design with a movable macro asks once mLG has legalised
/// the macros (see [`crate::mixed::run`]); the rectangles it returns are cut out of the row space
/// of the standard cell placement that follows. A design without a movable macro never asks.
///
/// # Errors
/// As [`global`], and any error of `after_macros`.
pub fn global_with(
    m: &PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    weigher: Option<&mut dyn NetWeigher>,
    after_macros: Option<AfterMacros<'_>>,
    env: &mut Env,
) -> Result<GpResult, Diagnostic> {
    inner(m, init, knobs, weigher, after_macros, None, env)
}

/// [`global`] with inflation rounds by the congestion of `route` (see [`super::routability`]),
/// when [`RoutabilityKnobs::rounds_for`](crate::knobs::RoutabilityKnobs::rounds_for); without it,
/// [`global`].
///
/// # Errors
/// As [`global`], the errors of the rounds, and `PLC0410` for a design with a movable macro or
/// with a net weigher.
pub fn global_routable(
    m: &PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    weigher: Option<&mut dyn NetWeigher>,
    route: &mut Route<'_>,
    env: &mut Env,
) -> Result<GpResult, Diagnostic> {
    let route = knobs
        .routability
        .rounds_for(knobs.overflow_stop)
        .then_some(route);
    inner(m, init, knobs, weigher, None, route, env)
}

/// The run of [`global_with`] and [`global_routable`]; a run that failed after its first row
/// ends its loop with the stop `diverged` or `failed`.
fn inner(
    m: &PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    weigher: Option<&mut dyn NetWeigher>,
    after_macros: Option<AfterMacros<'_>>,
    route: Option<&mut Route<'_>>,
    env: &mut Env,
) -> Result<GpResult, Diagnostic> {
    let track = RowTrack::new(knobs.rows);
    let r = inner_tracked(m, init, knobs, weigher, after_macros, route, &track, env);
    if let Err(e) = &r {
        track.fail(&env.live, e);
    }
    r
}

/// `knobs` with the target density of the default rule when the knobs ask for it
/// (`GlobalKnobs::density_auto`), and the note `PLC0418` that says what was taken.
fn resolve_density(m: &PlaceModel, knobs: &GlobalKnobs, env: &mut Env) -> GlobalKnobs {
    if !knobs.density_auto {
        return *knobs;
    }
    let (density, uniform) = filler::default_density(m);
    env.emit(Diagnostic::new(
        crate::codes::DENSITY_DEFAULT,
        format!(
            "place.global.target_density is not given: {density:.4} taken (the density of the reference flow, 0.60, raised to the uniform density {uniform:.4} plus 0.01 when the cells would not fit)"
        ),
    ));
    GlobalKnobs {
        target_density: density,
        density_auto: false,
        ..*knobs
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "the arguments of `inner` and the row track"
)]
fn inner_tracked(
    m: &PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    weigher: Option<&mut dyn NetWeigher>,
    after_macros: Option<AfterMacros<'_>>,
    route: Option<&mut Route<'_>>,
    track: &RowTrack,
    env: &mut Env,
) -> Result<GpResult, Diagnostic> {
    knobs.check_solver()?;
    knobs.check_density()?;
    let incremental = init == Init::Incremental;
    let kept;
    let knobs = if incremental {
        kept = knobs.incremental();
        &kept
    } else {
        knobs
    };
    let route = route.filter(|_| !incremental);
    let resolved = resolve_density(m, knobs, env);
    let knobs = &resolved;
    let n = m.objs.len();
    if m.dbu_per_um == 0 && m.objs.movable.iter().any(|&v| v) {
        return Err(Diagnostic::new(
            NO_DBU_PER_UM,
            "the design has no database units per micron (no library), so `hpwl_ref_um` has no length in DBU",
        ));
    }
    knobs.routability.check_if_enabled()?;
    if route.is_some() {
        let why = if (0..n).any(|i| m.objs.movable[i] && m.objs.multi_row[i]) {
            Some("the design has a movable macro (mixed-size placement)")
        } else {
            None
        };
        if let Some(why) = why {
            return Err(Diagnostic::new(
                ROUTABILITY_UNSUPPORTED,
                format!("place.routability.enabled is on and {why}"),
            ));
        }
    }
    let macros = (0..n)
        .filter(|&i| m.objs.movable[i] && m.objs.multi_row[i])
        .count();
    if incremental {
        // A standard cell of several rows spreads like any cell (at density 1 its charge is its
        // area); only a block cannot be kept.
        let blocks = (0..n)
            .filter(|&i| {
                m.objs.movable[i] && m.objs.multi_row[i] && m.objs.fit[i] == RowFit::NotCell
            })
            .count();
        if blocks > 0 {
            return Err(Diagnostic::new(
                INCREMENTAL_MACRO,
                format!(
                    "`init` is `incremental` and the design has {blocks} movable blocks taller than a row"
                ),
            ));
        }
    } else if macros > 0 {
        return crate::mixed::run_with(m, init, knobs, weigher, after_macros, track, env);
    }
    flat(m, init, knobs, weigher, route, track, env)
}

/// The run of a design without a movable macro: one phase over the movable objects and the
/// fillers, after the filler-only placement of an incremental start. `knobs` are resolved.
fn flat(
    m: &PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    weigher: Option<&mut dyn NetWeigher>,
    route: Option<&mut Route<'_>>,
    track: &RowTrack,
    env: &mut Env,
) -> Result<GpResult, Diagnostic> {
    let incremental = init == Init::Incremental;
    let job = env.job.clone();
    job.check()?;
    let snapshot = GpState::new(m, 0);
    if snapshot.movable.is_empty() {
        return Ok(GpResult {
            x: snapshot.x,
            y: snapshot.y,
            iters: 0,
            tau: 0.0,
            peak_density: 0.0,
            backtracks: Vec::new(),
            mixed: None,
            work: 0,
        });
    }
    if knobs.pin_density() {
        env.emit(super::pin_density::note(&super::pin_density::adjust(
            m, knobs,
        )));
    }
    let (mut s, _) = setup(m, init, knobs, env)?;
    let per_iter = work_per_iter(m, s.st.x.len(), s.density.bins());
    let cap = budget_iters(knobs.work_budget, per_iter);
    let max_iters = knobs.max_iters.min(cap);
    // The filler-only iterations of an incremental start count against the work budget.
    let fill_max = if incremental {
        knobs.filler_iters.min(cap)
    } else {
        0
    };
    job.set_total(
        per_iter
            .saturating_mul(u64::try_from(max_iters.saturating_add(fill_max)).unwrap_or(u64::MAX)),
    );
    let mut hits = Hits::default();
    let mut kept = None;
    if incremental {
        let from = (s.st.x.clone(), s.st.y.clone());
        let (next, tau0, fill) = settle_fillers(s, per_iter, fill_max, knobs, env)?;
        s = next;
        if let Some(f) = &fill {
            hits.add(f, 0);
        }
        kept = Some(Kept {
            from,
            tau0,
            fill: fill.map_or(0, |f| f.iters),
        });
    }
    let fill = kept.as_ref().map_or(0, |k| k.fill);
    let max_iters = max_iters.min(cap.saturating_sub(fill));
    let phase = Phase {
        stop: knobs.overflow_stop,
        max_iters,
        lambda: if incremental {
            First::Spread
        } else {
            First::Balanced
        },
        buffer: 0,
        prefix: "place.global",
        per_iter,
        iter_base: 0,
        pass: false,
        rows: Some(track.plan(0, true)),
    };
    let mut weigher = weigher;
    let d = if let Some(route) = route {
        super::routability::run(&mut s, m, route, &phase, &mut weigher, knobs, env)?.0
    } else {
        let _p = env.live.phase("global");
        descend(&mut s, &phase, &mut weigher, knobs, env)?
    };
    track.finish(&env.live, d.tau, knobs.overflow_stop, cap < knobs.max_iters);
    hits.add(&d, fill);
    hits.emit(knobs, env);
    if d.iters == 0 && init != Init::Center && d.tau <= knobs.overflow_stop {
        env.emit(start_spread_note(d.tau, knobs));
    }
    if let Some(k) = &kept {
        env.emit(incremental_note(&s, k, &d, knobs));
    }
    if d.tau > knobs.overflow_stop {
        env.emit(above_stop_note(cap, &d, knobs));
    }
    // The iterations of the result are those of the cells; the work has the fillers too.
    let work = per_iter.saturating_mul(u64::try_from(d.iters + fill).unwrap_or(u64::MAX));
    Ok(s.result(d.iters, d.tau, d.backtracks, None, work))
}

/// The filler-only placement of an incremental start (module docs, step 3): when the overflow of
/// the start is above the stop, the fillers move alone for `filler_iters` iterations with every
/// cell fixed, at most `max_iters` of them (the work budget). Returns the solver over the same
/// variables, the overflow of the start and the descent of the fillers, if they ran.
fn settle_fillers<'a>(
    mut s: Solver<'a>,
    per_iter: u64,
    max_iters: usize,
    knobs: &GlobalKnobs,
    env: &mut Env,
) -> Result<(Solver<'a>, f64, Option<Descent>), Diagnostic> {
    let v = s.positions();
    let tau = s.charge(&v)?;
    let fillers: Vec<usize> = s.st.fillers.clone().collect();
    if tau <= knobs.overflow_stop || fillers.is_empty() || max_iters == 0 {
        return Ok((s, tau, None));
    }
    let all = s.live.clone();
    let mut f = s.relive(fillers);
    let _p = env.live.phase("filler");
    let d = descend(
        &mut f,
        &Phase {
            stop: f64::NEG_INFINITY,
            max_iters,
            // A filler has no net, so the factor only scales a gradient whose step the
            // steplength prediction normalises (as in `crate::mixed`).
            lambda: First::Given(1.0),
            buffer: 0,
            prefix: "place.global.filler",
            per_iter,
            iter_base: 0,
            pass: false,
            rows: None,
        },
        &mut None,
        knobs,
        env,
    )?;
    Ok((f.relive(all), tau, Some(d)))
}

/// The start of an incremental run, for its note.
struct Kept {
    /// The positions of the start, `x` and `y` of every object and filler.
    from: (Vec<f64>, Vec<f64>),
    /// The overflow of the start.
    tau0: f64,
    /// The filler-only iterations run.
    fill: usize,
}

/// The note of a run that ended above its stop: `PLC0408` when the work budget cut it, else the
/// warning `PLC0401`.
fn above_stop_note(cap: usize, d: &Descent, knobs: &GlobalKnobs) -> Diagnostic {
    if cap < knobs.max_iters {
        work_budget_note(
            "global placement",
            "overflow_stop",
            d.iters,
            d.tau,
            knobs.overflow_stop,
            knobs,
        )
    } else {
        max_iters_warning(d.iters, d.tau, knobs)
    }
}

/// The note `PLC0421` of an incremental start `kept`, with the descent `d` of the cells.
fn incremental_note(s: &Solver<'_>, kept: &Kept, d: &Descent, knobs: &GlobalKnobs) -> Diagnostic {
    let (from, tau0, fill) = ((&kept.from.0, &kept.from.1), kept.tau0, kept.fill);
    // One pass over the movable objects, once per run.
    let (mut sum, mut max) = (0.0_f64, 0.0_f64);
    for &i in &s.st.movable {
        let dist = (s.st.x[i] - from.0[i]).abs() + (s.st.y[i] - from.1[i]).abs();
        sum += dist;
        max = max.max(dist);
    }
    #[allow(clippy::cast_precision_loss, reason = "a count far below 2^53")]
    let mean = sum / s.st.movable.len().max(1) as f64;
    let first = match d.first {
        _ if d.iters == 0 => "no cell moved".to_owned(),
        Some(n) => format!("first penalty factor from {n} cells in bins that are not over-full"),
        None => "first penalty factor from all cells (the cells in bins that are not over-full have no wirelength force or no density force)".to_owned(),
    };
    Diagnostic::new(
        INCREMENTAL_START,
        format!(
            "incremental start at overflow {tau0:.4} (overflow_stop {}): {fill} iterations of the fillers alone, {} of the cells to overflow {:.4}, {first}; cells moved {mean:.1} DBU on average and at most {max:.1} DBU",
            knobs.overflow_stop, d.iters, d.tau
        ),
    )
}

/// The fillers, the density model and the start of a run: the solver over the movable objects
/// and the fillers, and the filler plan.
pub(crate) fn setup<'a>(
    m: &'a PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    env: &Env,
) -> Result<(Solver<'a>, filler::FillerPlan), Diagnostic> {
    let _p = env.live.phase("density");
    let plan = filler::plan(m, knobs)?;
    let density = Density::new(m, &plan, knobs)?;
    let mut st = GpState::new(m, plan.count);
    filler::scatter(&plan, &m.region, &mut st, &mut env.rng(TaskKey(0)));
    start(m, init, knobs, &mut st, &mut env.rng(TaskKey(1)));
    let live: Vec<usize> = st
        .movable
        .iter()
        .copied()
        .chain(st.fillers.clone())
        .collect();
    Ok((Solver::new(m, st, density, &plan, live), plan))
}

/// One run of the solver over the variables of a [`Solver`].
pub(crate) struct Phase<'p> {
    /// The overflow at which it stops.
    pub(crate) stop: f64,
    /// The most iterations.
    pub(crate) max_iters: usize,
    /// The first penalty factor.
    pub(crate) lambda: First,
    /// The buffering iterations at the start, in which `lambda` is multiplied by
    /// `lambda_boost` instead of `mu` (ePlaceMS15 section VIII).
    pub(crate) buffer: usize,
    /// The prefix of the metric names.
    pub(crate) prefix: &'p str,
    /// The work units of one iteration.
    pub(crate) per_iter: u64,
    /// The iterations of the run before this phase, added to the iteration number of its
    /// metrics (routability rounds run several descents in one phase).
    pub(crate) iter_base: usize,
    /// The descent is an inflation pass that goes on from a restarted state: the weigher is
    /// told ([`NetWeigher::pass`]).
    pub(crate) pass: bool,
    /// The rows of the descent (`place.global.iter`); `None` sends none.
    pub(crate) rows: Option<RowPlan<'p>>,
}

/// The first penalty factor of a [`Phase`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum First {
    /// ePlace15 Eq. 35 over the variables, times `lambda0_scale`.
    Balanced,
    /// This value (the last one of the phase before, ePlaceMS15 section VIII).
    Given(f64),
    /// Eq. 35 over the cells in bins that are not over-full ([`Solver::spread_lambda`]), for an
    /// incremental start; Eq. 35 over the variables when those cells have no wirelength force or
    /// no density force. Times `lambda0_scale` in both cases.
    Spread,
}

/// What a [`Phase`] did.
pub(crate) struct Descent {
    /// The cells that gave the first penalty factor of a [`First::Spread`] phase; `None` for
    /// another phase, for a resumed one and when Eq. 35 over the variables was taken.
    pub(crate) first: Option<usize>,
    pub(crate) iters: usize,
    pub(crate) tau: f64,
    pub(crate) backtracks: Vec<u32>,
    /// The penalty factor after the last iteration.
    pub(crate) lambda: f64,
    /// The iterations that hit the backtracking limit, and the first of them (from 1).
    pub(crate) hits: usize,
    pub(crate) first_hit: usize,
    /// The accepted steplength of the last iteration (`z_step` before the first).
    pub(crate) step: f64,
}

/// The backtracking limit hits of a run, for the one warning `PLC0402`.
#[derive(Default)]
pub(crate) struct Hits {
    count: usize,
    first: usize,
    iters: usize,
}

impl Hits {
    /// Adds the hits of a phase that starts after `offset` iterations of the run.
    pub(crate) fn add(&mut self, d: &Descent, offset: usize) {
        if d.hits > 0 && self.count == 0 {
            self.first = offset + d.first_hit;
        }
        self.count += d.hits;
        self.iters = offset + d.iters;
    }

    /// Emits `PLC0402` when a phase hit the limit.
    pub(crate) fn emit(&self, knobs: &GlobalKnobs, env: &mut Env) {
        if self.count > 0 {
            env.emit(Diagnostic::new(
                MAX_BACKTRACKS,
                format!(
                    "steplength backtracking reached its limit of {} in {} of {} iterations, first at iteration {}",
                    knobs.max_backtracks, self.count, self.iters, self.first
                ),
            ));
        }
    }
}

/// Runs Nesterov's method on the variables of `s` from their positions in `s.st` until the
/// overflow is at most `phase.stop` or after `phase.max_iters` iterations, and leaves the
/// result in `s.st`. Warnings are the caller's.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one loop that follows Algorithms 1 and 2 line by line, with their symbols"
)]
pub(crate) fn descend(
    s: &mut Solver<'_>,
    phase: &Phase<'_>,
    weigher: &mut Option<&mut dyn NetWeigher>,
    knobs: &GlobalKnobs,
    env: &mut Env,
) -> Result<Descent, Diagnostic> {
    descend_with(s, phase, None, None, weigher, knobs, env).map(|(d, _)| d)
}

/// The loop state of a [`descend_with`] that paused, to go on from the same iteration. It is a
/// whole snapshot: positions, momentum, gradients, penalty factor and weights, so a run can go
/// on from it any number of times.
#[derive(Clone)]
pub(crate) struct Resume {
    u: Vec<[f64; 2]>,
    v: Vec<[f64; 2]>,
    v_prev: Vec<[f64; 2]>,
    g_v: Vec<[f64; 2]>,
    g_prev: Vec<[f64; 2]>,
    a: f64,
    tau: f64,
    gam: f64,
    lambda: f64,
    hpwl_prev: f64,
    iters: usize,
    /// The net weights in force.
    weights: Option<Vec<f64>>,
    /// The state of the weigher at the pause ([`NetWeigher::save`]).
    weigher: Option<std::rc::Rc<dyn std::any::Any>>,
}

impl Resume {
    /// The iteration the run paused at (the count a resumed run goes on from).
    pub(crate) fn iters(&self) -> usize {
        self.iters
    }
}

/// [`descend`] that stops early at the overflow `pause` (above `phase.stop`) and returns the
/// state it stopped in, and that goes on from such a state: with `resume` it skips the start and
/// continues the iteration count (`Descent::iters` of a resumed run is the total, and the
/// iterations of `phase.max_iters` count from the first run). A run without a pause and a run
/// paused and resumed give the same bits, also with a net weigher: the weights in force and
/// the state of the weigher ([`NetWeigher::save`]) are part of the state, so a resume after
/// rounds goes on as the plain run would.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one loop that follows Algorithms 1 and 2 line by line, with their symbols"
)]
pub(crate) fn descend_with(
    s: &mut Solver<'_>,
    phase: &Phase<'_>,
    pause: Option<f64>,
    resume: Option<Resume>,
    weigher: &mut Option<&mut dyn NetWeigher>,
    knobs: &GlobalKnobs,
    env: &mut Env,
) -> Result<(Descent, Option<Resume>), Diagnostic> {
    let job = env.job.clone();
    let (bw, bh) = s.density.bin_size();
    let w_b = bw.max(bh);
    let names =
        ["hpwl", "overflow", "lambda", "backtracks"].map(|n| format!("{}.{n}", phase.prefix));

    let mut weights: Option<Vec<f64>>;
    let mut out = Descent {
        first: None,
        iters: 0,
        tau: 0.0,
        backtracks: Vec::new(),
        lambda: 0.0,
        hits: 0,
        first_hit: 0,
        step: knobs.z_step,
    };
    let (mut v, mut v_prev, mut g_v, mut g_prev, mut u, mut a);
    let (mut tau, mut gam, mut lambda, mut hpwl_prev, mut iters);
    if let Some(r) = resume {
        (v, v_prev, g_v, g_prev, u, a) = (r.v, r.v_prev, r.g_v, r.g_prev, r.u, r.a);
        (tau, gam, lambda, hpwl_prev, iters) = (r.tau, r.gam, r.lambda, r.hpwl_prev, r.iters);
        weights = r.weights;
        if let Some(w) = weights.as_deref() {
            s.apply_weights(w);
        }
        if let (Some(w), Some(state)) = (weigher.as_deref_mut(), r.weigher.as_deref()) {
            w.restore(state);
        }
        if let (Some(w), true) = (weigher.as_deref_mut(), phase.pass) {
            w.pass();
        }
        s.put(&v);
    } else {
        // Iteration 0: the start, its gradient, lambda_0 and the first reference point z.
        v = s.positions();
        if let Some(w) = weigher.as_deref_mut() {
            w.phase(phase.prefix);
            w.iter_base(phase.iter_base);
        }
        weights = s.weights(weigher, 0, &v, &job)?;
        tau = s.charge(&v)?;
        gam = gamma_scaled(tau, w_b, knobs.gamma_scale);
        s.wire(gam, weights.as_deref())?;
        lambda = match phase.lambda {
            First::Given(l) => l,
            First::Balanced => lambda0(&s.gw, &s.gn) * knobs.lambda0_scale,
            First::Spread => match s.spread_lambda() {
                Some((l, cells)) => {
                    out.first = Some(cells);
                    l * knobs.lambda0_scale
                }
                None => lambda0(&s.gw, &s.gn) * knobs.lambda0_scale,
            },
        };
        finite(lambda, 0, "the penalty factor")?;
        g_v = s.precondition(lambda);
        s.check_gradient(&g_v, 0)?;
        hpwl_prev = s.hpwl();
        out.tau = tau;
        out.lambda = lambda;
        if let Some(rows) = phase.rows.filter(RowPlan::starts) {
            let start = Figures {
                overflow: tau,
                hpwl_dbu: hpwl_prev,
                lambda,
                step: knobs.z_step,
            };
            rows.row(
                &env.live,
                0,
                phase.max_iters,
                phase.stop,
                s.m.dbu_per_um,
                &start,
            );
        }
        if tau <= phase.stop || phase.max_iters == 0 {
            s.put(&v);
            return Ok((out, None));
        }
        v_prev = s.step(&v, &g_v, knobs.z_step);
        s.check_positions(&v_prev, 0)?;
        s.charge(&v_prev)?;
        s.wire(gam, weights.as_deref())?;
        g_prev = s.precondition(lambda);
        s.check_gradient(&g_prev, 0)?;

        u = v.clone();
        a = 1.0_f64;
        iters = 0;
    }
    let mut paused = None;
    while iters < phase.max_iters {
        let k = iters;
        iters += 1;
        if weigher.as_deref_mut().is_some_and(|w| w.due(iters, tau)) {
            s.put(&v);
            weights = s.weights(weigher, iters, &v, &job)?;
        }
        job.charge(phase.per_iter)?;
        let a_next = f64::midpoint(1.0, libm::sqrt(4.0 * a * a + 1.0));
        let coef = (a - 1.0) / a_next;
        let mut alpha = s.dist(&v, &v_prev) / s.dist(&g_v, &g_prev);
        finite(alpha, iters, "the steplength")?;
        let mut tries = 0_u32;
        let (u_hat, v_hat, g_hat) = loop {
            let u_hat = s.step(&v, &g_v, alpha);
            let v_hat = s.momentum(&u_hat, &u, coef);
            s.check_positions(&v_hat, iters)?;
            tau = s.charge(&v_hat)?;
            s.wire(gam, weights.as_deref())?;
            let g_hat = s.precondition(lambda);
            s.check_gradient(&g_hat, iters)?;
            let reference = s.dist(&v_hat, &v) / s.dist(&g_hat, &g_v);
            // A NaN ratio (no change of the gradient) accepts the try.
            let shrink = knobs.backtrack_eps * alpha > reference;
            if !shrink {
                break (u_hat, v_hat, g_hat);
            }
            if tries as usize >= knobs.max_backtracks {
                if out.hits == 0 {
                    out.first_hit = iters;
                }
                out.hits += 1;
                break (u_hat, v_hat, g_hat);
            }
            alpha = reference;
            finite(alpha, iters, "the steplength")?;
            tries += 1;
        };
        out.backtracks.push(tries);
        u = u_hat;
        v_prev = std::mem::replace(&mut v, v_hat);
        g_prev = std::mem::replace(&mut g_v, g_hat);
        a = a_next;

        let hpwl = s.hpwl();
        let p = scaled_change(hpwl - hpwl_prev, s.m.dbu_per_um, knobs);
        hpwl_prev = hpwl;
        lambda *= buffered_mu(p, k, phase.buffer, knobs);
        finite(lambda, iters, "the penalty factor")?;
        gam = gamma_scaled(tau, w_b, knobs.gamma_scale);
        out.step = alpha;
        let it = u32::try_from(phase.iter_base + iters).unwrap_or(u32::MAX);
        env.events.metric(Some(it), &names[0], hpwl);
        env.events.metric(Some(it), &names[1], tau);
        env.events.metric(Some(it), &names[2], lambda);
        env.events.metric(Some(it), &names[3], f64::from(tries));
        env.live.progress(
            u64::from(it),
            u64::try_from(phase.max_iters).unwrap_or(u64::MAX),
        );
        if let Some(rows) = phase.rows {
            let now = Figures {
                overflow: tau,
                hpwl_dbu: hpwl,
                lambda,
                step: alpha,
            };
            rows.row(
                &env.live,
                iters,
                phase.max_iters,
                phase.stop,
                s.m.dbu_per_um,
                &now,
            );
        }
        if tau <= phase.stop {
            break;
        }
        if pause.is_some_and(|p| tau <= p) {
            paused = Some(Resume {
                u: u.clone(),
                v: v.clone(),
                v_prev: v_prev.clone(),
                g_v: g_v.clone(),
                g_prev: g_prev.clone(),
                a,
                tau,
                gam,
                lambda,
                hpwl_prev,
                iters,
                weights: weights.clone(),
                weigher: weigher
                    .as_deref()
                    .and_then(NetWeigher::save)
                    .map(std::rc::Rc::from),
            });
            break;
        }
    }
    s.put(&v);
    out.iters = iters;
    out.tau = tau;
    out.lambda = lambda;
    Ok((out, paused))
}

/// The note of a run from committed positions that are at the stop already.
fn start_spread_note(tau: f64, knobs: &GlobalKnobs) -> Diagnostic {
    Diagnostic::new(
        START_SPREAD,
        format!(
            "global placement ran no iteration: the committed positions have an overflow of \
             {tau}, at most overflow_stop {}, so no cell moved",
            knobs.overflow_stop
        ),
    )
}

/// The warning `PLC0401`.
pub(crate) fn max_iters_warning(iters: usize, tau: f64, knobs: &GlobalKnobs) -> Diagnostic {
    Diagnostic::new(
        MAX_ITERS,
        format!(
            "global placement stopped after {iters} iterations (max_iters) at overflow {tau}, above overflow_stop {}",
            knobs.overflow_stop
        ),
    )
}

/// The note `PLC0408` for a phase `what` that stopped at the work budget above its stop `knob`.
pub(crate) fn work_budget_note(
    what: &str,
    knob: &str,
    iters: usize,
    tau: f64,
    stop: f64,
    knobs: &GlobalKnobs,
) -> Diagnostic {
    let per_cell = if knobs.work_per_cell == 0 {
        String::new()
    } else {
        format!(" ({} per cell)", knobs.work_per_cell)
    };
    Diagnostic::new(
        WORK_BUDGET,
        format!(
            "{what} stopped at the work budget of {} units{per_cell} after {iters} iterations at overflow {tau}, above {knob} {stop}",
            knobs.work_budget
        ),
    )
}

/// `PLC0403` unless `v` is finite.
fn finite(v: f64, iter: usize, what: &str) -> Result<(), Diagnostic> {
    if v.is_finite() {
        Ok(())
    } else {
        Err(Diagnostic::new(
            NON_FINITE_STATE,
            format!("{what} is not finite ({v}) at iteration {iter}"),
        ))
    }
}

/// The solver state that does not change between iterations, with the gradient buffers.
pub(crate) struct Solver<'a> {
    m: &'a PlaceModel,
    pub(crate) st: GpState,
    pub(crate) density: Density,
    /// The variables: a subset of the movable objects and the fillers, ascending.
    live: Vec<usize>,
    /// `0..live.len()`, the items of every reduction.
    idx: Vec<u32>,
    /// The lowest and highest lower-left corner of each variable.
    lo: Vec<[f64; 2]>,
    hi: Vec<[f64; 2]>,
    /// `|E_i|` and `q_i` of each variable (ePlace15 Eqs. 31 and 32).
    deg: Vec<f64>,
    q: Vec<f64>,
    /// The sum of the weights of the nets of each variable, which replaces `|E_i|` in the
    /// preconditioner while net weights are in force (DP4-22 Eqs. 13 to 15, p. 942).
    deg_w: Option<Vec<f64>>,
    /// The wirelength and density gradients of the last evaluation, per variable.
    gw: Vec<[f64; 2]>,
    gn: Vec<[f64; 2]>,
    /// The gradient buffers over all objects and fillers.
    full_w: Vec<[f64; 2]>,
    full_n: Vec<[f64; 2]>,
    /// Where each pin slot sits in the net table, built once: the model does not change.
    pins: PinIndex,
    /// The filler size, for the bounds.
    filler: (f64, f64),
}

impl<'a> Solver<'a> {
    /// The solver over the variables `live` with the fillers of `plan`.
    pub(crate) fn new(
        m: &'a PlaceModel,
        st: GpState,
        density: Density,
        plan: &filler::FillerPlan,
        live: Vec<usize>,
    ) -> Self {
        Self::build(m, st, density, (plan.w, plan.h), live)
    }

    /// The same state with other variables.
    pub(crate) fn relive(self, live: Vec<usize>) -> Self {
        Self::build(self.m, self.st, self.density, self.filler, live)
    }

    #[allow(
        clippy::many_single_char_names,
        reason = "the symbols of ePlace15 Eq. 33"
    )]
    fn build(
        m: &'a PlaceModel,
        st: GpState,
        density: Density,
        filler: (f64, f64),
        live: Vec<usize>,
    ) -> Self {
        let first_filler = st.fillers.start;
        let size = |i: usize| -> (f64, f64) {
            if i >= first_filler {
                filler
            } else {
                let (w, h) = m.objs.size(i, m.objs.orient[i]);
                (f64::from(w), f64::from(h))
            }
        };
        // Nets per object: each net counts once, however many pins the object has on it.
        let nets = incident_weight(m, None);
        let mut lo = Vec::with_capacity(live.len());
        let mut hi = Vec::with_capacity(live.len());
        let mut deg = Vec::with_capacity(live.len());
        let mut q = Vec::with_capacity(live.len());
        for &i in &live {
            let (w, h) = size(i);
            let [l, u] = bounds(&m.region, w, h);
            lo.push(l);
            hi.push(u);
            deg.push(if i < first_filler { nets[i] } else { 0.0 });
            let (qw, qh) = if i < first_filler {
                density.size(i)
            } else {
                (w, h)
            };
            q.push(qw * qh);
        }
        let total = st.x.len();
        let count = u32::try_from(live.len()).unwrap_or(u32::MAX);
        Self {
            m,
            st,
            density,
            idx: (0..count).collect(),
            lo,
            hi,
            deg,
            q,
            deg_w: None,
            gw: vec![[0.0; 2]; live.len()],
            gn: vec![[0.0; 2]; live.len()],
            full_w: vec![[0.0; 2]; total],
            full_n: vec![[0.0; 2]; total],
            pins: PinIndex::new(m),
            live,
            filler,
        }
    }

    /// Takes the two gradients of a snapshot again at the sizes, fillers and target density the
    /// density model has now, and the overflow and smoothing with them. The first step of a
    /// run that goes on from the snapshot is the steplength `|v - v_prev| / |g_v - g_prev|` and
    /// its backtracking test `|v_hat - v| / |g_hat - g_v|` (ePlace15 Algorithm 2 lines 5 and
    /// 12): both read the gradient change of two points of one density field. A snapshot taken
    /// before [`Density::inflate`] holds gradients of the old field, so `g_hat - g_v` carries
    /// the change of the field and the test shrinks the step to the backtracking limit.
    ///
    /// # Errors
    ///
    /// `PLC0403` for a non-finite state, and the errors of the density model.
    pub(crate) fn refresh(
        &mut self,
        r: &mut Resume,
        knobs: &GlobalKnobs,
    ) -> Result<(), Diagnostic> {
        let (bw, bh) = self.density.bin_size();
        if let Some(w) = r.weights.as_deref() {
            self.apply_weights(w);
        }
        r.tau = self.charge(&r.v)?;
        r.gam = gamma_scaled(r.tau, bw.max(bh), knobs.gamma_scale);
        self.wire(r.gam, r.weights.as_deref())?;
        r.g_v = self.precondition(r.lambda);
        self.check_gradient(&r.g_v, r.iters)?;
        self.charge(&r.v_prev)?;
        self.wire(r.gam, r.weights.as_deref())?;
        r.g_prev = self.precondition(r.lambda);
        self.check_gradient(&r.g_prev, r.iters)?;
        self.put(&r.v);
        Ok(())
    }

    /// Takes the sizes of the density model after [`Density::inflate`]: the area of each
    /// variable (the preconditioner) and the bounds of the fillers, which shrank. Objects keep
    /// the bounds of their true size.
    /// Takes the placement state of the start again at the positions of `r` and the sizes now in
    /// force: the penalty factor from the gradients (`lambda_0` times `lambda0_scale`), the
    /// smoothing from the overflow, no momentum (`u = v`, `a = 1`) and the reference point
    /// `v_prev = v - z_step g`, with the gradients at both. Xplace-Route re-initialises the density
    /// weight, the WA coefficient and the optimiser after each inflation (TCAD, section VII-C); it
    /// gives no values, these are those of our own start.
    ///
    /// # Errors
    ///
    /// `PLC0403` for a non-finite state, and the errors of the density model.
    pub(crate) fn reinit(&mut self, r: &mut Resume, knobs: &GlobalKnobs) -> Result<(), Diagnostic> {
        let (bw, bh) = self.density.bin_size();
        if let Some(w) = r.weights.as_deref() {
            self.apply_weights(w);
        }
        r.tau = self.charge(&r.v)?;
        r.gam = gamma_scaled(r.tau, bw.max(bh), knobs.gamma_scale);
        self.wire(r.gam, r.weights.as_deref())?;
        r.lambda = lambda0(&self.gw, &self.gn) * knobs.lambda0_scale;
        finite(r.lambda, r.iters, "the penalty factor")?;
        r.g_v = self.precondition(r.lambda);
        self.check_gradient(&r.g_v, r.iters)?;
        r.hpwl_prev = self.hpwl();
        r.u = r.v.clone();
        r.a = 1.0;
        r.v_prev = self.step(&r.v, &r.g_v, knobs.z_step);
        self.check_positions(&r.v_prev, r.iters)?;
        self.charge(&r.v_prev)?;
        self.wire(r.gam, r.weights.as_deref())?;
        r.g_prev = self.precondition(r.lambda);
        self.check_gradient(&r.g_prev, r.iters)?;
        self.put(&r.v);
        Ok(())
    }

    pub(crate) fn resize(&mut self) {
        let (density, live) = (&self.density, &self.live);
        let first = self.st.fillers.start;
        for_chunks_mut(&mut self.q, GRAIN, |start, chunk| {
            for (k, q) in chunk.iter_mut().enumerate() {
                let (w, h) = density.size(live[start + k]);
                *q = w * h;
            }
        });
        let region = &self.m.region;
        let mut b = vec![[[0.0; 2]; 2]; live.len()];
        for_chunks_mut(&mut b, GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                let i = live[start + k];
                if i >= first {
                    let (w, h) = density.size(i);
                    *o = bounds(region, w, h);
                }
            }
        });
        let (lo, hi) = (&mut self.lo, &mut self.hi);
        for_chunks_mut(lo, GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                if live[start + k] >= first {
                    *o = b[start + k][0];
                }
            }
        });
        for_chunks_mut(hi, GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                if live[start + k] >= first {
                    *o = b[start + k][1];
                }
            }
        });
    }

    /// The number of variables.
    pub(crate) fn len(&self) -> usize {
        self.live.len()
    }

    /// The first penalty factor of an incremental start and the number of cells it is taken
    /// over: ePlace15 Eq. 35 over the objects among the variables whose centre is in a bin with
    /// a density of fixed and movable charge of at most 1 (the fillers left out), from the
    /// gradients of the last evaluation. `None` when those cells have no wirelength force or no
    /// density force.
    ///
    /// One serial pass over the variables, once per run (an iteration makes several such
    /// passes), summed in variable order, so the bits do not depend on the thread count.
    fn spread_lambda(&self) -> Option<(f64, usize)> {
        let fixed = self.density.fixed_density();
        let movable = self.density.movable_density();
        let first_filler = self.st.fillers.start;
        let (mut wire, mut dens, mut cells) = (0.0_f64, 0.0_f64, 0_usize);
        for (k, &i) in self.live.iter().enumerate() {
            if i >= first_filler {
                continue;
            }
            let (w, h) = self.density.size(i);
            let b = self
                .density
                .bin_at(self.st.x[i] + w / 2.0, self.st.y[i] + h / 2.0);
            if fixed[b] + movable[b] <= 1.0 {
                wire += self.gw[k][0].abs() + self.gw[k][1].abs();
                dens += self.gn[k][0].abs() + self.gn[k][1].abs();
                cells += 1;
            }
        }
        (wire > 0.0 && dens > 0.0).then(|| (wire / dens, cells))
    }

    /// The variables as the state holds them.
    fn positions(&self) -> Vec<[f64; 2]> {
        self.live
            .iter()
            .map(|&i| [self.st.x[i], self.st.y[i]])
            .collect()
    }

    /// Writes the variables into the state.
    pub(crate) fn put(&mut self, v: &[[f64; 2]]) {
        for (k, &i) in self.live.iter().enumerate() {
            self.st.x[i] = v[k][0];
            self.st.y[i] = v[k][1];
        }
    }

    /// The weights of the weigher for the positions `v`, checked.
    fn weights(
        &mut self,
        weigher: &mut Option<&mut dyn NetWeigher>,
        iter: usize,
        v: &[[f64; 2]],
        job: &Job,
    ) -> Result<Option<Vec<f64>>, Diagnostic> {
        let Some(w) = weigher.as_deref_mut() else {
            return Ok(None);
        };
        self.put(v);
        let weights = w.weights(iter, &self.st.x, &self.st.y, self.m, job)?;
        let nets = self.m.net_count();
        if weights.len() != nets {
            return Err(Diagnostic::new(
                BAD_WEIGHTS,
                format!("{} net weights for {nets} nets", weights.len()),
            ));
        }
        if let Some((net, wt)) = weights
            .iter()
            .enumerate()
            .find(|(_, w)| !(w.is_finite() && **w >= 1.0))
        {
            return Err(Diagnostic::new(
                BAD_WEIGHTS,
                format!("net {net} has the weight {wt}, not finite and at least 1"),
            ));
        }
        self.apply_weights(&weights);
        Ok(Some(weights))
    }

    /// The sum of the weights of the nets of each variable, for the preconditioner.
    fn apply_weights(&mut self, weights: &[f64]) {
        let sums = incident_weight(self.m, Some(weights));
        let first_filler = self.st.fillers.start;
        self.deg_w = Some(
            self.live
                .iter()
                .map(|&i| if i < first_filler { sums[i] } else { 0.0 })
                .collect(),
        );
    }

    /// Charges the density model with the positions `v`, solves the field and keeps the
    /// density gradient. Returns the overflow.
    fn charge(&mut self, v: &[[f64; 2]]) -> Result<f64, Diagnostic> {
        self.put(v);
        self.density.charge(self.m, &self.st)?;
        self.density.field_only();
        self.density.gradient(&self.st, &mut self.full_n);
        let (live, full) = (&self.live, &self.full_n);
        for_chunks_mut(&mut self.gn, GRAIN, |start, chunk| {
            for (k, g) in chunk.iter_mut().enumerate() {
                *g = full[live[start + k]];
            }
        });
        Ok(self.density.overflow())
    }

    /// The wirelength gradient at the positions of the last [`Solver::charge`].
    fn wire(&mut self, gam: f64, weights: Option<&[f64]>) -> Result<(), Diagnostic> {
        wa_indexed(
            self.m,
            &self.pins,
            [&self.st.x, &self.st.y],
            gam,
            weights,
            &mut self.full_w,
            GRAIN,
        )?;
        let (live, full) = (&self.live, &self.full_w);
        for_chunks_mut(&mut self.gw, GRAIN, |start, chunk| {
            for (k, g) in chunk.iter_mut().enumerate() {
                *g = full[live[start + k]];
            }
        });
        Ok(())
    }

    /// The preconditioned gradient of the last evaluation (ePlace15 Eq. 33 with the density term
    /// in grid units, floored at 1; see the module docs).
    fn precondition(&self, lambda: f64) -> Vec<[f64; 2]> {
        let mut g = vec![[0.0; 2]; self.live.len()];
        let (gw, gn, q) = (&self.gw, &self.gn, &self.q);
        let deg = self.deg_w.as_ref().unwrap_or(&self.deg);
        let (bw, bh) = self.density.bin_size();
        for_chunks_mut(&mut g, GRAIN, |start, chunk| {
            for (k, out) in chunk.iter_mut().enumerate() {
                let i = start + k;
                let dx = (deg[i] + lambda * q[i] * bw).max(1.0);
                let dy = (deg[i] + lambda * q[i] * bh).max(1.0);
                *out = [
                    (gw[i][0] + lambda * gn[i][0]) / dx,
                    (gw[i][1] + lambda * gn[i][1]) / dy,
                ];
            }
        });
        g
    }

    /// `|a - b|`, by a fixed tree.
    fn dist(&self, a: &[[f64; 2]], b: &[[f64; 2]]) -> f64 {
        let sq = tree_reduce(
            &self.idx,
            GRAIN,
            |c| {
                c.iter()
                    .map(|&k| {
                        let k = k as usize;
                        let (dx, dy) = (a[k][0] - b[k][0], a[k][1] - b[k][1]);
                        dx * dx + dy * dy
                    })
                    .sum::<f64>()
            },
            |x, y| x + y,
        )
        .unwrap_or(0.0);
        libm::sqrt(sq)
    }

    /// `base - alpha dir`, clamped into the region.
    fn step(&self, base: &[[f64; 2]], dir: &[[f64; 2]], alpha: f64) -> Vec<[f64; 2]> {
        let mut out = vec![[0.0; 2]; base.len()];
        let (lo, hi) = (&self.lo, &self.hi);
        for_chunks_mut(&mut out, GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                let i = start + k;
                for d in 0..2 {
                    o[d] = clamp(base[i][d] - alpha * dir[i][d], lo[i][d], hi[i][d]);
                }
            }
        });
        out
    }

    /// `u_hat + coef (u_hat - u)`, clamped into the region.
    fn momentum(&self, u_hat: &[[f64; 2]], u: &[[f64; 2]], coef: f64) -> Vec<[f64; 2]> {
        let mut out = vec![[0.0; 2]; u.len()];
        let (lo, hi) = (&self.lo, &self.hi);
        for_chunks_mut(&mut out, GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                let i = start + k;
                for d in 0..2 {
                    o[d] = clamp(
                        u_hat[i][d] + coef * (u_hat[i][d] - u[i][d]),
                        lo[i][d],
                        hi[i][d],
                    );
                }
            }
        });
        out
    }

    /// `PLC0403` naming the first variable whose position is not finite.
    fn check_positions(&self, v: &[[f64; 2]], iter: usize) -> Result<(), Diagnostic> {
        match v
            .iter()
            .position(|p| !(p[0].is_finite() && p[1].is_finite()))
        {
            None => Ok(()),
            Some(k) => Err(Diagnostic::new(
                NON_FINITE_STATE,
                format!(
                    "the position of {} is not finite ({}, {}) at iteration {iter}",
                    self.name(k),
                    v[k][0],
                    v[k][1]
                ),
            )),
        }
    }

    /// `PLC0403` naming the first variable whose gradient is not finite.
    fn check_gradient(&self, g: &[[f64; 2]], iter: usize) -> Result<(), Diagnostic> {
        match g
            .iter()
            .position(|p| !(p[0].is_finite() && p[1].is_finite()))
        {
            None => Ok(()),
            Some(k) => Err(Diagnostic::new(
                NON_FINITE_STATE,
                format!(
                    "the gradient of {} is not finite ({}, {}) at iteration {iter}",
                    self.name(k),
                    g[k][0],
                    g[k][1]
                ),
            )),
        }
    }

    /// The name of variable `k`: the object, or the filler number.
    fn name(&self, k: usize) -> String {
        let i = self.live[k];
        if i < self.st.fillers.start {
            format!("object {}", self.m.objs.name[i])
        } else {
            format!("filler {}", i - self.st.fillers.start)
        }
    }

    /// The HPWL of the positions of the last [`Solver::charge`], in DBU.
    pub(crate) fn hpwl(&self) -> f64 {
        hpwl_f64(self.m, &self.st.x, &self.st.y, &self.m.objs.orient)
    }

    /// The result: the objects of the model as the state holds them, fillers dropped.
    pub(crate) fn result(
        mut self,
        iters: usize,
        tau: f64,
        backtracks: Vec<u32>,
        mixed: Option<MixedStats>,
        work: u64,
    ) -> GpResult {
        let n = self.m.objs.len();
        self.st.x.truncate(n);
        self.st.y.truncate(n);
        GpResult {
            x: self.st.x,
            y: self.st.y,
            iters,
            tau,
            peak_density: self.density.density().into_iter().fold(0.0, f64::max),
            backtracks,
            mixed,
            work,
        }
    }
}

/// `v` clamped to `[lo, hi]`; NaN stays NaN (`lo <= hi` always holds, see [`bounds`]).
fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::float_cmp,
        reason = "tests; exact hand values"
    )]

    use super::*;
    use crate::test_common::{Parts, design, model, nets, nodes, obj, pl, scl};

    /// A weigher that returns the same weights every time.
    struct Fixed(Vec<f64>);

    impl NetWeigher for Fixed {
        fn weights(
            &mut self,
            _iter: usize,
            _x: &[f64],
            _y: &[f64],
            _m: &PlaceModel,
            _job: &Job,
        ) -> Result<Vec<f64>, Diagnostic> {
            Ok(self.0.clone())
        }
    }

    /// The four-object model of `incident_weight_hand_values` (tests/it/global.rs): the nets of
    /// a are {0}, of b {0, 1, 4}, of c {0, 3}, of d {1, 3, 4}; net 2 has one pin.
    fn four() -> PlaceModel {
        let parts = Parts {
            nodes: nodes(&[
                ("a", 2, 2, false),
                ("b", 2, 2, false),
                ("c", 2, 2, false),
                ("d", 2, 2, false),
            ]),
            nets: nets(&[
                &[("a", 0.0, 0.0), ("b", 0.0, 0.0), ("c", 0.0, 0.0)],
                &[("b", 0.0, 0.0), ("d", 0.0, 0.0)],
                &[("a", 0.0, 0.0)],
                &[("c", 0.0, 0.0), ("d", 0.0, 0.0)],
                &[("b", 0.0, 0.0), ("b", 1.0, 0.0), ("d", 0.0, 0.0)],
            ]),
            pl: pl(&[
                ("a", 0, 0, false),
                ("b", 10, 4, false),
                ("c", 3, 8, false),
                ("d", 7, 2, false),
            ]),
            scl: scl(&[(0, 2, 1, 0, 40)]),
        };
        model(&design(&parts)).0
    }

    /// The preconditioned gradient of the four objects for the gradient `[8, 8]` of every
    /// variable, no density term and `lambda` 0: `8 / max(sum, 1)` per object (DP4-22 Eq. 15).
    fn precondition_of(s: &mut Solver<'_>, w: &mut Fixed) -> [[f64; 2]; 4] {
        let v = s.positions();
        let mut weigher: Option<&mut dyn NetWeigher> = Some(w);
        s.weights(&mut weigher, 0, &v, &Job::new(None)).unwrap();
        pick(s)
    }

    fn pick(s: &mut Solver<'_>) -> [[f64; 2]; 4] {
        s.gw = vec![[8.0, 8.0]; s.live.len()];
        s.gn = vec![[0.0, 0.0]; s.live.len()];
        let g = s.precondition(0.0);
        ["a", "b", "c", "d"].map(|n| {
            let k = s.live.iter().position(|&i| i == obj(s.m, n)).unwrap();
            g[k]
        })
    }

    #[test]
    fn the_preconditioner_divides_by_the_weight_sum() {
        let m = four();
        let env = Env::default();
        let (mut s, _) = setup(&m, Init::Center, &GlobalKnobs::default(), &env).unwrap();
        // No weigher: the number of nets, 1, 3, 2 and 3 (ePlace15 Eq. 31).
        let got = pick(&mut s);
        assert_eq!(
            got,
            [[8.0, 8.0], [8.0 / 3.0; 2], [4.0, 4.0], [8.0 / 3.0; 2]]
        );
        // Weights 1 to 5: sums a 1, b 1 + 2 + 5 = 8, c 1 + 4 = 5, d 2 + 4 + 5 = 11.
        let got = precondition_of(&mut s, &mut Fixed(vec![1.0, 2.0, 3.0, 4.0, 5.0]));
        assert_eq!(
            got,
            [[8.0, 8.0], [1.0, 1.0], [1.6, 1.6], [8.0 / 11.0, 8.0 / 11.0]]
        );
        // The fillers have no nets: their divisor is the floor 1.
        let first = s.st.fillers.start;
        let f = s.live.iter().position(|&i| i >= first).unwrap();
        assert_eq!(s.precondition(0.0)[f], [8.0, 8.0]);
        // After `relive` the sums are those of the next call, not the old ones: a 5,
        // b 5 + 4 + 1 = 10, c 5 + 2 = 7, d 4 + 2 + 1 = 7.
        let live = s.live.clone();
        let mut s = s.relive(live);
        let got = precondition_of(&mut s, &mut Fixed(vec![5.0, 4.0, 3.0, 2.0, 1.0]));
        assert_eq!(
            got,
            [
                [1.6, 1.6],
                [0.8, 0.8],
                [8.0 / 7.0, 8.0 / 7.0],
                [8.0 / 7.0, 8.0 / 7.0]
            ]
        );
    }

    #[test]
    fn a_refreshed_snapshot_holds_the_gradients_of_the_sizes_it_goes_on_with() {
        let m = four();
        let knobs = GlobalKnobs::default();
        let mut env = Env::default();
        let (mut s, _) = setup(&m, Init::Center, &knobs, &env).unwrap();
        let phase = Phase {
            stop: -1.0,
            max_iters: 50,
            lambda: First::Balanced,
            buffer: 0,
            prefix: "place.global",
            per_iter: 1,
            iter_base: 0,
            pass: false,
            rows: None,
        };
        let (_, paused) = descend_with(
            &mut s,
            &phase,
            Some(10.0),
            None,
            &mut None,
            &knobs,
            &mut env,
        )
        .unwrap();
        let snap = paused.unwrap();
        // The cells grow to twice the area and the fillers shrink to nothing.
        s.density.inflate(&m, &[2.0, 2.0, 2.0, 2.0]);
        s.density.set_fillers(0);
        s.resize();
        let mut fresh = snap.clone();
        s.refresh(&mut fresh, &knobs).unwrap();
        assert_ne!(
            fresh.g_v, snap.g_v,
            "the gradient of the old sizes is replaced"
        );
        assert_ne!(fresh.g_prev, snap.g_prev);
        // The gradient at `v` is the one a fresh evaluation of the new model gives.
        let tau = s.charge(&snap.v).unwrap();
        s.wire(fresh.gam, None).unwrap();
        assert_eq!(fresh.g_v, s.precondition(snap.lambda));
        assert_eq!(fresh.tau, tau);
        assert_eq!(fresh.lambda, snap.lambda, "the penalty factor stays");
        assert_eq!(fresh.v, snap.v);
    }

    #[test]
    fn a_reinitialised_state_is_the_state_of_the_start_at_the_new_sizes() {
        let m = four();
        let knobs = GlobalKnobs::default();
        let mut env = Env::default();
        let (mut s, _) = setup(&m, Init::Center, &knobs, &env).unwrap();
        let phase = Phase {
            stop: -1.0,
            max_iters: 50,
            lambda: First::Balanced,
            buffer: 0,
            prefix: "place.global",
            per_iter: 1,
            iter_base: 0,
            pass: false,
            rows: None,
        };
        let (_, paused) = descend_with(
            &mut s,
            &phase,
            Some(10.0),
            None,
            &mut None,
            &knobs,
            &mut env,
        )
        .unwrap();
        let state = paused.unwrap();
        s.density.inflate(&m, &[2.0, 2.0, 2.0, 2.0]);
        s.density.set_fillers(0);
        s.resize();
        let mut r = state.clone();
        s.reinit(&mut r, &knobs).unwrap();
        // The positions stay; the momentum is gone and the reference point is the one of the
        // start, `v - z_step g`.
        assert_eq!(r.v, state.v);
        assert_eq!(r.u, state.v);
        assert_eq!(r.a, 1.0);
        assert_eq!(r.v_prev, s.step(&r.v, &r.g_v, knobs.z_step));
        assert_ne!(r.v_prev, state.v_prev);
        // The penalty factor and the smoothing are those of a start at these sizes and
        // positions.
        let (bw, bh) = s.density.bin_size();
        let tau = s.charge(&state.v).unwrap();
        assert_eq!(r.tau, tau);
        assert_eq!(r.gam, gamma_scaled(tau, bw.max(bh), knobs.gamma_scale));
        s.wire(r.gam, None).unwrap();
        assert_eq!(
            r.lambda,
            lambda0(&s.gw, &s.gn) * knobs.lambda0_scale,
            "the penalty factor is taken again"
        );
        assert_ne!(r.lambda, state.lambda);
        assert_eq!(r.g_v, s.precondition(r.lambda));
    }
}
