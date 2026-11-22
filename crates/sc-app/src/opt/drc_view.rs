//! The design-rule check on a trial placement: a timer on the overlay with the cap of
//! high-fanout nets off, so every net has its wire and its real load, and the counts of
//! `Timer::design_rules` per class.
//!
//! `opt.buffer` keeps one placement, one parasitics estimator and one timer for the whole
//! command ([`Timers`]): the first call builds the timer, every later call syncs it with the
//! commits and the moves since (`Timer::sync`, which syncs the estimator). The repair queries
//! read the timer only through [`Ready`], which runs the forward pass to the end and holds the
//! timer borrowed while they read.
//!
//! The estimator gives a net with at least `timing.hfn.threshold` load terminals the strip bound
//! of its wire instead of a Steiner tree (`Estimator::bounded`): its cost is linear in the pins,
//! its length and load are at or above those of the minimum tree, and its Elmore delays bound
//! those of the strip tree itself, a real routing of the net. Constant nets have no wire model.
//!
//! Memory: one timer and one estimator for the command (their bounds are in `sc-timing`).

use std::ops::Deref;

use sc_api::diag::Diagnostic;
use sc_db::{Db, PlacementView, Snapshot};
use sc_kernel::{Ctx, Job};
use sc_timing::cons::DrcClass;
use sc_timing::drc::{DrcGuard, DrcReady};
use sc_timing::drc::{DrcNets, DrcReport};
use sc_timing::incr::IncrStats;
use sc_timing::{Estimator, ParaStats, Timer, TimingKnobs, WireKnobs};

/// The timer knobs of the stage: no buffered-net model (the timer is built without one), a wire
/// model only when positions exist, and the delays
/// and slews from the Liberty tables (`correlate`): estimate mode clamps the gain to the range
/// of its fit and so the slew of an overloaded driver, which a design-rule check must see. The
/// stage calculation of the trees and the repair (`Timer::stage_calc`) takes the mode of the
/// timer.
pub(super) fn knobs(tk: &TimingKnobs, placed: bool) -> TimingKnobs {
    let mut tk = tk.clone();
    if placed { "steiner" } else { "none" }.clone_into(&mut tk.wire);
    "correlate".clone_into(&mut tk.delay_calc);
    tk
}

/// A timer on `snap` at the positions of `at` (the trial overlay, or the committed placement),
/// updated, with an estimator of its own made like `like`: the timer of the per-call path of
/// [`Timers`].
///
/// # Errors
/// The errors of the build and of the update.
fn per_call_timer(
    snap: &Snapshot,
    at: &dyn PlacementView,
    like: &Estimator,
    cfg: &TimerCfg<'_>,
    job: &Job,
) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
    let (mut t, mut notes) =
        Timer::new_placed(snap, at, &mut like.fresh(), cfg.tk, cfg.wk, None, job)?;
    t.set_fanout_fallback(cfg.fanout_fallback);
    t.set_limit_margin(cfg.margin);
    t.update_full(job)?;
    notes.extend(t.notes()?.iter().cloned());
    Ok((t, notes))
}

/// The configuration of the timer of the stage, the same for every call.
pub(super) struct TimerCfg<'a> {
    pub tk: &'a TimingKnobs,
    pub wk: &'a WireKnobs,
    pub fanout_fallback: Option<f64>,
    /// What the repair multiplies the limits by.
    pub margin: sc_timing::drc::LimitMargin,
}

/// The estimator and the timer of one command.
pub(super) struct Timers {
    para: Estimator,
    timer: Option<Timer>,
    /// The reference path of the tests: a new estimator and a new timer at every call.
    per_call: bool,
    /// The statistics of the timer and of the estimator at the last record.
    seen: (IncrStats, ParaStats),
}

/// The timer of `timers` at the latest snapshot of `db` and the positions of `at`, and the notes
/// of a build (of the build and of its full update); none after a sync. On the per-call path,
/// `seen` starts again at 0 with the new timer. The fields of [`Timers`] come apart, so a caller
/// can hold the timer and read the estimator.
#[allow(
    clippy::too_many_arguments,
    reason = "the fields of `Timers` borrowed apart, then the database, placement, knobs and job"
)]
fn obtain<'t>(
    timer: &'t mut Option<Timer>,
    para: &mut Estimator,
    seen: &mut (IncrStats, ParaStats),
    per_call: bool,
    db: &Db,
    at: &dyn PlacementView,
    cfg: &TimerCfg<'_>,
    job: &Job,
) -> Result<(&'t mut Timer, Vec<Diagnostic>), Diagnostic> {
    if per_call {
        let (t, notes) = per_call_timer(&db.snapshot(), at, para, cfg, job)?;
        *seen = (IncrStats::default(), ParaStats::default());
        return Ok((timer.insert(t), notes));
    }
    if let Some(t) = timer {
        t.sync(db, at, para, job)?;
        return Ok((t, Vec::new()));
    }
    let (mut t, mut notes) = Timer::from_db(db, at, para, cfg.tk, cfg.wk, job)?;
    t.set_fanout_fallback(cfg.fanout_fallback);
    t.set_limit_margin(cfg.margin);
    t.update_full(job)?;
    notes.extend(t.notes()?.iter().cloned());
    Ok((timer.insert(t), notes))
}

impl Timers {
    /// No timer yet; `per_call` builds a new one at every call. The estimator gives the nets
    /// with at least `bound` load terminals the strip bound of their wire instead of a Steiner
    /// tree (`Estimator::bounded`, `TIM0419`): `opt.buffer` passes `timing.hfn.threshold`.
    pub(super) fn new(per_call: bool, bound: u32) -> Timers {
        Timers {
            para: Estimator::bounded(bound),
            timer: None,
            per_call,
            seen: (IncrStats::default(), ParaStats::default()),
        }
    }

    /// The timer at the latest snapshot of `db` and the positions of `at`, and the notes of a
    /// build (of the build and of its full update); none after a sync. Values may be pending
    /// after a sync: read them through [`Ready`]. The work of the call
    /// is not recorded (the trees).
    ///
    /// # Errors
    /// The errors of the build, of its update and of `Timer::sync`.
    pub(super) fn get(
        &mut self,
        db: &Db,
        at: &dyn PlacementView,
        cfg: &TimerCfg<'_>,
        job: &Job,
    ) -> Result<(&mut Timer, Vec<Diagnostic>), Diagnostic> {
        let r = obtain(
            &mut self.timer,
            &mut self.para,
            &mut self.seen,
            self.per_call,
            db,
            at,
            cfg,
            job,
        )?;
        Ok(r)
    }

    /// Takes the statistics of now as the start of the next record, without recording.
    pub(super) fn settle(&mut self) {
        self.seen = (
            self.timer
                .as_ref()
                .map_or_else(IncrStats::default, Timer::incr_stats),
            self.para.stats(),
        );
    }

    /// A repair round: the timer at the latest snapshot of the database and the positions of
    /// `at` (phase `timing`), the design-rule check (phase `rules`, the forward pass only), and
    /// what the timer and the estimator did since the last record as the metrics
    /// `opt.buffer.repair.timer.*` of `round` (deterministic counts, never time). Returns the
    /// timer for reading, the notes of a build and the report.
    ///
    /// # Errors
    /// As [`Timers::get`] and `Timer::design_rules`.
    pub(super) fn round(
        &mut self,
        ctx: &mut Ctx,
        at: &dyn PlacementView,
        cfg: &TimerCfg<'_>,
        round: u32,
    ) -> Result<(DrcGuard<'_>, Vec<Diagnostic>, DrcReport), Diagnostic> {
        let timing = ctx.env.live.phase("timing");
        let (tm, notes) = obtain(
            &mut self.timer,
            &mut self.para,
            &mut self.seen,
            self.per_call,
            &ctx.db,
            at,
            cfg,
            &ctx.env.job,
        )?;
        drop(timing);
        let rules = ctx.env.live.phase("rules");
        let guard = tm.drc_ready(sc_timing::Scenario(0))?;
        let rep = guard.design_rules(DrcNets::All);
        drop(rules);
        let now = (guard.incr_stats(), self.para.stats());
        record_rows(ctx, "opt.buffer.repair.timer", round, &self.seen, &now);
        self.seen = now;
        // Every read of the round goes through `Ready`: the forward pass is up to date.
        Ok((guard, notes, rep))
    }
}

/// The work of the timer and of the estimator between two records, as the metrics
/// `prefix.<name>` of `round`: deterministic counts, never time.
pub(super) fn record_rows(
    ctx: &mut Ctx,
    prefix: &str,
    round: u32,
    seen: &(IncrStats, ParaStats),
    now: &(IncrStats, ParaStats),
) {
    let (was, is) = (&seen.0, &now.0);
    let (para_was, para_is) = (&seen.1, &now.1);
    let rows = [
        ("rebuilds", was.rebuilds, is.rebuilds),
        ("rebuilds_no_log", was.rebuilds_no_log, is.rebuilds_no_log),
        (
            "rebuilds_library",
            was.rebuilds_library,
            is.rebuilds_library,
        ),
        (
            "rebuilds_constraints",
            was.rebuilds_constraints,
            is.rebuilds_constraints,
        ),
        (
            "rebuilds_topology",
            was.rebuilds_topology,
            is.rebuilds_topology,
        ),
        (
            "rebuilds_clock_network",
            was.rebuilds_clock_network,
            is.rebuilds_clock_network,
        ),
        (
            "rebuilds_resolution",
            was.rebuilds_resolution,
            is.rebuilds_resolution,
        ),
        ("renumbers", was.renumbers, is.renumbers),
        ("topology_patched", was.topology, is.topology),
        ("tag_changes", was.tag_changes, is.tag_changes),
        ("forward", was.forward, is.forward),
        ("arrival_only", was.arrival_only, is.arrival_only),
        ("backward", was.backward, is.backward),
        ("nets_rebuilt", para_was.nets_rebuilt, para_is.nets_rebuilt),
        ("nets_reused", para_was.nets_reused, para_is.nets_reused),
    ];
    for (name, old, new) in rows {
        #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
        let v = new.saturating_sub(old) as f64;
        ctx.env
            .events
            .metric(Some(round), &format!("{prefix}.{name}"), v);
    }
}

impl Timers {
    /// Records the work of the timer and of the estimator since the last record as the
    /// metrics `prefix.*` of `round`.
    pub(super) fn record(&mut self, ctx: &mut Ctx, prefix: &str, round: u32) {
        let now = (
            self.timer
                .as_ref()
                .map_or_else(IncrStats::default, Timer::incr_stats),
            self.para.stats(),
        );
        record_rows(ctx, prefix, round, &self.seen, &now);
        self.seen = now;
    }
}

/// A timer whose arrivals and slews are up to date. Made only by [`Ready::of`] from the guard of
/// `Timer::drc_ready`, which runs the forward pass to the end; it holds the timer borrowed, so no sync or edit comes between it and
/// the reads (`net_limits`, `net_stage`, the stage estimates), in a release build too.
#[derive(Clone, Copy)]
pub(super) struct Ready<'a>(DrcReady<'a>);

impl<'a> Ready<'a> {
    /// Runs `Timer::forward_ready` with `job` and takes the timer for the design-rule queries.
    ///
    /// # Errors
    /// The errors of `Timer::forward_ready` and `Timer::drc_ready`.
    pub(super) fn guard<'t>(tm: &'t mut Timer, job: &Job) -> Result<DrcGuard<'t>, Diagnostic> {
        tm.forward_ready(job)?;
        tm.drc_ready(sc_timing::Scenario(0))
    }

    /// The queries of a guard (the forward pass is up to date: `Timer::drc_ready` runs it).
    pub(super) fn of(guard: &'a DrcGuard<'_>) -> Ready<'a> {
        Ready(guard.ready())
    }

    /// The timer, for as long as it is lent.
    pub(super) fn timer(self) -> &'a Timer {
        self.0.timer()
    }
}

impl<'a> Deref for Ready<'a> {
    type Target = DrcReady<'a>;
    fn deref(&self) -> &DrcReady<'a> {
        &self.0
    }
}

/// The violations per class.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
pub struct DrcCounts {
    /// Pins above their transition limit.
    pub transition: u64,
    /// Nets above their capacitance limit.
    pub capacitance: u64,
    /// Nets above their fanout limit.
    pub fanout: u64,
}

impl DrcCounts {
    /// The counts of a report.
    pub(super) fn of(rep: &DrcReport) -> DrcCounts {
        let n = |c: DrcClass| rep.of(c).count() as u64;
        DrcCounts {
            transition: n(DrcClass::Transition),
            capacitance: n(DrcClass::Capacitance),
            fanout: n(DrcClass::Fanout),
        }
    }
}
