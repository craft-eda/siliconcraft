//! The timer of a repair command as an analysis of the manager: one parasitics estimator and one
//! timer, leased by the command for its whole run and kept for the next step.
//!
//! The first [`StepTimers::get`] builds the timer ([`Timer::from_db`]), every later call syncs it
//! with the commits and the moves since ([`Timer::sync`], which syncs the estimator). The
//! placement is the holder's (a trial overlay that grows with the buffers placed, or the
//! committed one), so it is no part of the key; the value remembers which of the two it was
//! last timed at. The key holds every knob the timer is built with, so a command with other
//! knob values never sees this value.
//!
//! Across steps: a value last timed at the committed placement stays when the next step names
//! it, as it is. The request that serves it syncs it ([`Analysis::sync`]: the partial mode of
//! `opt.rebuffer` ended, the timer and the estimator synced on the committed placement, the
//! pending propagation done), so the holder finds the timer a fresh build on that snapshot would
//! give, bit for bit (`tests/it/incremental.rs`, `step_timers`). A value last timed at a trial
//! overlay cannot be synced to the committed placement, and is built again. Every charge of the
//! timer goes to the meter ([`StepTimers::meter`], [`sc_kernel::Job::meter`]), in a step that
//! builds and in a step that reuses, so the work a step charges to its budget is the same either
//! way. The first [`StepTimers::get`] of a holder serves the notes of the timer again
//! ([`Timer::build_notes`] and the notes of its values).
//!
//! Memory: one timer and one estimator; [`Analysis::bytes`] counts the arrays of the timer
//! ([`Timer::value_bytes`]).

use sc_api::diag::Diagnostic;
use sc_core::id::Epoch;
use sc_db::{Db, DesignPlacement, PlacementView, Snapshot};
use sc_kernel::{Analysis, Env, Job, Refresh, Rollback};

use crate::drc::{DrcGuard, DrcNets, DrcReport, LimitMargin};
use crate::incr::IncrStats;
use crate::para::ParaStats;
use crate::{Estimator, Scenario, Timer, TimingKnobs, WireKnobs};

/// The configuration of the timer of a repair command, the same for every call.
pub struct StepCfg<'a> {
    /// The timer knobs.
    pub tk: &'a TimingKnobs,
    /// The wire knobs.
    pub wk: &'a WireKnobs,
    /// The fanout limit a net with none takes.
    pub fanout_fallback: Option<f64>,
    /// What the repair multiplies the limits by.
    pub margin: LimitMargin,
}

impl StepCfg<'_> {
    /// The key of the timers built from this configuration: `bound` is the load terminal count
    /// from which the estimator takes the strip bound of a wire, `per_call` the reference path
    /// of the tests (a new estimator and timer at every call). The fanout fallback and the limit
    /// margin are no part of the key: they steer the design-rule queries and no value of the
    /// timer, and every call sets them again, so commands that differ only in them share one
    /// timer.
    #[must_use]
    pub fn key(&self, bound: u32, per_call: bool) -> StepKey {
        StepKey {
            tk: self.tk.clone(),
            wk: self.wk.clone(),
            bound,
            per_call,
        }
    }
}

/// Every value a [`StepTimers`] is built with: the knobs of the key.
#[derive(Clone, Debug, PartialEq)]
pub struct StepKey {
    /// The timer knobs.
    pub tk: TimingKnobs,
    /// The wire knobs.
    pub wk: WireKnobs,
    /// The nets with at least this many load terminals get the strip bound of their wire
    /// (`Estimator::bounded`, `TIM0419`).
    pub bound: u32,
    /// A new estimator and timer at every call.
    pub per_call: bool,
}

/// The estimator and the timer of one command.
pub struct StepTimers {
    para: Estimator,
    timer: Option<Timer>,
    /// The reference path of the tests: a new estimator and a new timer at every call.
    per_call: bool,
    /// The statistics of the timer and of the estimator at the last record.
    seen: (IncrStats, ParaStats),
    /// The timers built since the value was made (one for the command; the reference path builds
    /// at every call).
    built: u64,
    epoch: Epoch,
    /// Whether the last call timed the committed placement of the database.
    committed: bool,
    /// Whether the next call serves the notes of the timer again: the value was given back by a
    /// holder, so the next holder has not seen them.
    notes_due: bool,
}

/// A timer on `snap` at the positions of `at` (the trial overlay, or the committed placement),
/// updated, with an estimator of its own made like `like`: the timer of the per-call path.
fn per_call_timer(
    snap: &Snapshot,
    at: &dyn PlacementView,
    like: &Estimator,
    cfg: &StepCfg<'_>,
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

impl std::fmt::Debug for StepTimers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StepTimers")
            .field("per_call", &self.per_call)
            .field("built", &self.built)
            .finish_non_exhaustive()
    }
}

impl StepTimers {
    /// No timer yet; `per_call` builds a new one at every call. The estimator gives the nets
    /// with at least `bound` load terminals the strip bound of their wire instead of a Steiner
    /// tree (`Estimator::bounded`, `TIM0419`).
    #[must_use]
    pub fn new(per_call: bool, bound: u32, epoch: Epoch) -> StepTimers {
        StepTimers {
            para: Estimator::bounded(bound),
            timer: None,
            per_call,
            seen: (IncrStats::default(), ParaStats::default()),
            built: 0,
            epoch,
            committed: false,
            notes_due: false,
        }
    }

    /// The view of `job` that every charge of a timer goes to: the meter of this analysis, never
    /// the budget of the step. A caller that reads the timer with a job of its own (`Timer::forward_ready`,
    /// `Timer::bring_partial`) passes this.
    #[must_use]
    pub fn meter(job: &Job) -> Job {
        job.meter(<StepTimers as Analysis>::NAME)
    }

    /// The timers built so far: 1 for a command that reads the timer many times.
    #[must_use]
    pub fn built(&self) -> u64 {
        self.built
    }

    /// The timer at the latest snapshot of `db` and the positions of `at`, and the notes of a
    /// build (of the build and of its full update); none after a sync. Values may be pending
    /// after a sync: read them through the guards of the timer. The work of the call is not
    /// recorded.
    ///
    /// # Errors
    /// The errors of the build, of its update and of `Timer::sync`.
    pub fn get(
        &mut self,
        db: &Db,
        at: &dyn PlacementView,
        cfg: &StepCfg<'_>,
        job: &Job,
    ) -> Result<(&mut Timer, Vec<Diagnostic>), Diagnostic> {
        let meter = StepTimers::meter(job);
        self.committed = at.id() == DesignPlacement::id_of(db.id());
        let r = obtain(
            &mut self.timer,
            &mut self.para,
            &mut self.seen,
            &mut self.built,
            &mut self.notes_due,
            self.per_call,
            db,
            at,
            cfg,
            &meter,
        )?;
        self.epoch = db.snapshot().epoch;
        Ok(r)
    }

    /// Takes the statistics of now as the start of the next record, without recording.
    pub fn settle_seen(&mut self) {
        self.seen = self.now();
    }

    fn now(&self) -> (IncrStats, ParaStats) {
        (
            self.timer
                .as_ref()
                .map_or_else(IncrStats::default, Timer::incr_stats),
            self.para.stats(),
        )
    }

    /// The statistics of the timer and of the estimator at the last record and now, for
    /// [`record_rows`], and the call that makes now the last record.
    pub fn take_record(&mut self) -> ((IncrStats, ParaStats), (IncrStats, ParaStats)) {
        let now = self.now();
        let was = std::mem::replace(&mut self.seen, now);
        (was, now)
    }

    /// A repair round: the timer at the latest snapshot of the database and the positions of
    /// `at` (phase `timing`), the design-rule check (phase `rules`, the forward pass only), and
    /// what the timer and the estimator did since the last record as the metrics
    /// `opt.buffer.repair.timer.*` of `round` (deterministic counts, never time). Returns the
    /// timer for reading, the notes of a build and the report.
    ///
    /// # Errors
    /// As [`StepTimers::get`] and `Timer::design_rules`.
    pub fn round(
        &mut self,
        env: &mut Env,
        db: &Db,
        at: &dyn PlacementView,
        cfg: &StepCfg<'_>,
        round: u32,
    ) -> Result<(DrcGuard<'_>, Vec<Diagnostic>, DrcReport), Diagnostic> {
        let timing = env.live.phase("timing");
        let meter = StepTimers::meter(&env.job);
        self.committed = at.id() == DesignPlacement::id_of(db.id());
        let (tm, notes) = obtain(
            &mut self.timer,
            &mut self.para,
            &mut self.seen,
            &mut self.built,
            &mut self.notes_due,
            self.per_call,
            db,
            at,
            cfg,
            &meter,
        )?;
        drop(timing);
        let rules = env.live.phase("rules");
        let guard = tm.drc_ready(Scenario(0))?;
        let rep = guard.design_rules(DrcNets::All);
        drop(rules);
        let now = (guard.incr_stats(), self.para.stats());
        record_rows(env, "opt.buffer.repair.timer", round, &self.seen, &now);
        self.seen = now;
        self.epoch = db.snapshot().epoch;
        // Every read of the round goes through `Ready`: the forward pass is up to date.
        Ok((guard, notes, rep))
    }

    /// Records the work of the timer and of the estimator since the last record as the
    /// metrics `prefix.*` of `round`.
    pub fn record(&mut self, env: &mut Env, prefix: &str, round: u32) {
        let (was, now) = self.take_record();
        record_rows(env, prefix, round, &was, &now);
    }
}

/// The timer at the latest snapshot of `db` and the positions of `at`, and the notes of a build
/// (of the build and of its full update), or of the first call of a step after one that kept the
/// value (the notes of the build, and those of the timer now); none after a sync. On the
/// per-call path, `seen` starts again at 0 with the new timer. The fields of [`StepTimers`]
/// come apart, so a caller can hold the timer and read the estimator.
#[allow(
    clippy::too_many_arguments,
    reason = "the fields of `StepTimers` borrowed apart, then the database, placement, knobs and job"
)]
fn obtain<'t>(
    timer: &'t mut Option<Timer>,
    para: &mut Estimator,
    seen: &mut (IncrStats, ParaStats),
    built: &mut u64,
    notes_due: &mut bool,
    per_call: bool,
    db: &Db,
    at: &dyn PlacementView,
    cfg: &StepCfg<'_>,
    job: &Job,
) -> Result<(&'t mut Timer, Vec<Diagnostic>), Diagnostic> {
    if per_call {
        let (t, notes) = per_call_timer(&db.snapshot(), at, para, cfg, job)?;
        *seen = (IncrStats::default(), ParaStats::default());
        *built += 1;
        return Ok((timer.insert(t), notes));
    }
    if let Some(t) = timer {
        // What steers the design-rule queries is the caller's, not the timer's.
        t.set_fanout_fallback(cfg.fanout_fallback);
        t.set_limit_margin(cfg.margin);
        t.sync(db, at, para, job)?;
        if std::mem::take(notes_due) {
            // The notes of the build are the timer's own (`Timer::build_notes`, made again by a
            // sync that builds again), then those of its values.
            let mut notes = t.build_notes().to_vec();
            notes.extend(t.notes()?.iter().cloned());
            return Ok((t, notes));
        }
        return Ok((t, Vec::new()));
    }
    let (mut t, mut notes) = Timer::from_db(db, at, para, cfg.tk, cfg.wk, job)?;
    t.set_fanout_fallback(cfg.fanout_fallback);
    t.set_limit_margin(cfg.margin);
    t.update_full(job)?;
    notes.extend(t.notes()?.iter().cloned());
    *built += 1;
    *notes_due = false;
    Ok((timer.insert(t), notes))
}

/// The work of the timer and of the estimator between two records, as the metrics
/// `prefix.<name>` of `round`: deterministic counts, never time.
pub fn record_rows(
    env: &mut Env,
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
        env.events
            .metric(Some(round), &format!("{prefix}.{name}"), v);
    }
}

impl Rollback for StepTimers {}

impl Analysis for StepTimers {
    const NAME: &'static str = "step_timers";
    const CROSSES_STEPS: bool = true;
    /// The value serves any command: the key is the knobs.
    type Scope = ();
    type Knobs = StepKey;

    fn build(db: &Db, _: &mut Env, (): &(), knobs: &StepKey) -> Result<StepTimers, Diagnostic> {
        Ok(StepTimers::new(
            knobs.per_call,
            knobs.bound,
            db.snapshot().epoch,
        ))
    }

    fn epoch(&self) -> Epoch {
        self.epoch
    }

    fn bytes(&self) -> u64 {
        self.timer.as_ref().map_or(0, Timer::value_bytes) + self.para.bytes()
    }

    /// Served as it is when it was given back at the epoch of the database, last read at the
    /// committed placement, and is not in the partial mode of `opt.rebuffer`, which leaves part of the forward frontier pending.
    fn current(&self, snap: &sc_db::Snapshot) -> bool {
        !self.per_call
            && self.committed
            && self.epoch == snap.epoch
            && self.timer.as_ref().is_some_and(|t| !t.is_partial())
    }

    /// The timer and the estimator are synced to the committed placement of `db`, charged to the
    /// meter, the partial mode ended and the propagation the sync left pending brought up to date,
    /// so the value is what a build and a full update on this snapshot give. A value that was
    /// never built, the reference path of the tests and a value last timed at a trial overlay
    /// are built again.
    fn sync(&mut self, db: &Db, env: &mut Env) -> Result<Refresh, Diagnostic> {
        let Some(timer) = self.timer.as_mut() else {
            return Ok(Refresh::Rebuild);
        };
        if self.per_call || !self.committed {
            return Ok(Refresh::Rebuild);
        }
        let snap = db.snapshot();
        let job = StepTimers::meter(&env.job);
        let at = DesignPlacement::of(db.id(), &snap);
        timer.end_partial(&job)?;
        timer.sync(db, &at, &mut self.para, &job)?;
        timer.update(&job)?;
        self.epoch = snap.epoch;
        // The work of this sync belongs to no round of the next step.
        self.seen = self.now();
        Ok(Refresh::Synced)
    }

    /// The next holder gets the notes of the timer again with its first call.
    fn settle(&mut self, _: Epoch) {
        self.notes_due = true;
    }
}
