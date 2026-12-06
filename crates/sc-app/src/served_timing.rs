//! The timer of a served checkpoint: one timer per content id, built once from the snapshot with
//! the defaults of the timing knobs. The timing commands read it (`timing::timer`, through
//! `Env::provided` (by type)); nothing else is computed here.
//!
//! [`build`] runs one full update and keeps the timer in a [`TimerModel`]. Nothing here reads a
//! clock or starts a thread: the server owns the state machine around it (`sc-server::timing`). A
//! build is cancelled through its [`Job`]. The build uses the rayon pool, so it must not be
//! called from a pool thread that something waits on.
//!
//! Knobs: the checkpoint records no timing knobs, so a view has the defaults, `timing.wire =
//! steiner` when every instance is placed (the model needs a place for every pin, a partly placed
//! design would be `TIM0401`) and `none` otherwise (the timer has no routed parasitics), and the
//! values of `siliconcraft serve --set` on top. [`knobs_for`] gives them, so a command run with them times
//! what the timer timed.
//!
//! Sharing: the requests of a view use the timer one at a time. [`TimerModel::lease`] takes it
//! and a request that finds it taken is refused as busy, never queued.

use std::sync::{Mutex, MutexGuard, PoisonError};

use sc_api::diag::Diagnostic;
use sc_api::knob::{KnobValue, KnobValues, Knobs};
use sc_db::{Design, PlaceStatus, Snapshot};
use sc_kernel::Job;
use sc_timing::codes::NO_LIBRARY;
use sc_timing::{HfnKnobs, Timer, TimingKnobs, WireKnobs};

use crate::codes::SERVED_TIMING_NO_CLOCK;
use crate::registry::Registry;
use crate::timing::SummaryOut;

use sc_cmd_base::served::BuildError;

/// Another request holds the timer; ask again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Busy;

/// A built timer.
pub struct TimerModel {
    /// The timer, or `None` while a [`TimerLease`] holds it.
    timer: Mutex<Option<Timer>>,
    wire_model: String,
    /// The knobs the timer was built with: the defaults for the checkpoint, and the `siliconcraft serve --set` values on
    /// top. The commands of the view run with the same values, so they cannot disagree with the timer.
    knobs: KnobValues,
    /// The output of `timing.summary`, made once after the update: the timer never changes after
    /// the build (a `rerun` makes a new model), so the figures stay exact.
    summary: SummaryOut,
    /// A panic ended a lease: the timer was left out of its slot, half updated. The state of the
    /// view says `failed` (`APP1414`) and a `rerun` makes a new model.
    poisoned: std::sync::atomic::AtomicBool,
    /// Results kept for the life of the timer, by key (see [`TimerModel::cached`]).
    cache:
        Mutex<std::collections::BTreeMap<String, std::sync::Arc<dyn std::any::Any + Send + Sync>>>,
}

/// The timer of a model, taken out of it for the life of the lease and put back when the lease
/// is dropped (also on a panic). One lease at a time: a second `lease` finds the timer taken.
/// `R` is `&TimerModel` or `Arc<TimerModel>`; the lease of an `Arc` can be held while the
/// caller uses other things.
pub struct TimerLease<R: std::ops::Deref<Target = TimerModel>> {
    model: R,
    timer: Option<Timer>,
}

impl<R: std::ops::Deref<Target = TimerModel>> std::ops::Deref for TimerLease<R> {
    type Target = Timer;
    fn deref(&self) -> &Timer {
        self.timer
            .as_ref()
            .unwrap_or_else(|| unreachable!("a lease holds its timer"))
    }
}

impl<R: std::ops::Deref<Target = TimerModel>> std::ops::DerefMut for TimerLease<R> {
    fn deref_mut(&mut self) -> &mut Timer {
        self.timer
            .as_mut()
            .unwrap_or_else(|| unreachable!("a lease holds its timer"))
    }
}

impl<R: std::ops::Deref<Target = TimerModel>> Drop for TimerLease<R> {
    fn drop(&mut self) {
        // A panic in the middle of a lazy update may leave the timer half updated: the slot stays
        // empty, so every later request is refused as busy until a `rerun` makes a new model.
        if std::thread::panicking() {
            self.model
                .poisoned
                .store(true, std::sync::atomic::Ordering::SeqCst);
            return;
        }
        *lock(&self.model.timer) = self.timer.take();
    }
}

fn all_placed(d: &Design) -> bool {
    let mut any = false;
    for i in 0..d.insts.len() {
        if !*d.insts.alive.get(i) {
            continue;
        }
        if *d.insts.status.get(i) == PlaceStatus::Unplaced {
            return false;
        }
        any = true;
    }
    any
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The knob values of a served view: the defaults of the timing knobs, the wire model that fits
/// the placement, and the `siliconcraft serve --set` values `set` on top (the checkpoint records none). The
/// served timer is built with them and a command on the view runs with them, so a command times
/// what the timer times, whether or not the timer is built yet.
#[must_use]
pub fn knobs_for(snap: &Snapshot, set: &KnobValues) -> KnobValues {
    let mut v = default_knobs(wire_model_of(&snap.design));
    for (k, x) in set.iter() {
        v.insert(k.clone(), x.clone());
    }
    v
}

/// The names among `names` that nothing a view answers reads: no servable command of `reg` lists
/// them (or their namespace) in its knobs, and the timer does not read them (the timing, wire and
/// fanout knobs). Such a knob is accepted by `siliconcraft serve --set` and changes nothing.
#[must_use]
pub fn unread_knobs<'a>(reg: &Registry, names: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let metas: Vec<_> = reg
        .commands()
        .map(sc_api::command::ErasedCommand::meta)
        .filter(sc_api::command::CommandMeta::servable)
        .collect();
    let timer = default_knobs("none");
    names
        .into_iter()
        .filter(|n| {
            timer.get(n).is_none()
                && !metas
                    .iter()
                    .any(|m| m.knobs.iter().any(|ns| sc_api::knob::in_namespace(n, ns)))
        })
        .map(str::to_owned)
        .collect()
}

/// The name of the wire model among `knobs`.
fn wire_name(knobs: &KnobValues) -> String {
    match knobs.get("timing.wire") {
        Some(KnobValue::Str(s)) => s.clone(),
        _ => "none".to_owned(),
    }
}

fn wire_model_of(d: &Design) -> &'static str {
    if all_placed(d) { "steiner" } else { "none" }
}

fn default_knobs(wire: &str) -> KnobValues {
    let mut v = KnobValues::new();
    for d in TimingKnobs::defs()
        .into_iter()
        .chain(WireKnobs::defs())
        .chain(HfnKnobs::defs())
    {
        v.insert(d.name, d.default);
    }
    v.insert(
        "timing.wire".to_owned(),
        sc_api::knob::KnobValue::Str(wire.to_owned()),
    );
    v
}

fn classify(job: &Job, d: Diagnostic) -> BuildError {
    if job.is_cancelled() {
        BuildError::Cancelled
    } else if *d.code() == NO_LIBRARY {
        BuildError::Unavailable(d)
    } else {
        BuildError::Failed(d)
    }
}

/// Builds the timer of `snap` with `knobs` (from [`knobs_for`]) and runs one full update. `step` is
/// told the name of each phase before it starts.
///
/// # Errors
/// [`BuildError::Unavailable`] without a library set or without constraints (no clock gives
/// no endpoint a capture clock), [`BuildError::Cancelled`] after `job.cancel()`, else
/// [`BuildError::Failed`] with the diagnostic of the timer.
pub fn build(
    snap: &Snapshot,
    knobs: &KnobValues,
    job: &Job,
    step: &dyn Fn(&str),
) -> Result<TimerModel, BuildError> {
    if snap.design.libs.is_none() {
        return Err(BuildError::Unavailable(Diagnostic::new(
            NO_LIBRARY,
            "the checkpoint has no library set, so the timer has no timing data",
        )));
    }
    if sc_db::scenarios::timed_constraints(&snap.design)
        .cmds
        .is_empty()
    {
        return Err(BuildError::Unavailable(Diagnostic::new(
            SERVED_TIMING_NO_CLOCK,
            "the checkpoint has no timing constraints, so the design cannot be timed",
        )));
    }
    let wire_model = wire_name(knobs);
    let timing = TimingKnobs::from_values(knobs).map_err(BuildError::Failed)?;
    let wire = WireKnobs::from_values(knobs).map_err(BuildError::Failed)?;
    step("Building the timing graph");
    let (mut t, _notes) =
        Timer::new_buffered(snap, &timing, &wire, None, job).map_err(|d| classify(job, d))?;
    if t.resolved().clocks.is_empty() {
        return Err(BuildError::Unavailable(Diagnostic::new(
            SERVED_TIMING_NO_CLOCK,
            "the constraints define no clock, so the design cannot be timed",
        )));
    }
    step("Propagating arrivals");
    t.update_full(job).map_err(|d| classify(job, d))?;
    step("Summarising endpoints");
    let corner = snap
        .design
        .libs
        .as_ref()
        .map_or_else(String::new, |l| l.corner.clone());
    let summary = crate::timing::summarise(
        &mut t,
        wire_model.clone(),
        corner,
        sc_timing::Scenario::WORST,
    )
    .map_err(|d| classify(job, d))?;
    Ok(TimerModel {
        timer: Mutex::new(Some(t)),
        wire_model,
        knobs: knobs.clone(),
        summary,
        poisoned: std::sync::atomic::AtomicBool::new(false),
        cache: Mutex::new(std::collections::BTreeMap::new()),
    })
}

impl sc_cmd_base::served::ServedModel for TimerModel {
    fn ready_fields(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        m.insert("wire_model".to_owned(), self.wire_model.clone().into());
        m.insert(
            "knobs".to_owned(),
            serde_json::to_value(&self.knobs).unwrap_or(serde_json::Value::Null),
        );
        m
    }

    fn lost(&self) -> Option<sc_cmd_base::served::Lost> {
        self.poisoned().then_some(sc_cmd_base::served::Lost {
            code: crate::codes::SERVED_TIMER_LOST,
            line: "a request panicked while it used the timer, so the timer was dropped; run it again",
        })
    }

    fn into_any(self: std::sync::Arc<Self>) -> std::sync::Arc<dyn std::any::Any + Send + Sync> {
        self
    }

    fn provide(self: std::sync::Arc<Self>, _key: &str, into: &mut sc_kernel::provided::Provided) {
        into.put(self);
    }
}

impl TimerModel {
    /// The wire model of the timer: `steiner` or `none`.
    #[must_use]
    pub fn wire_model(&self) -> &str {
        &self.wire_model
    }

    /// The knobs the timer was built with.
    #[must_use]
    pub fn knobs(&self) -> &KnobValues {
        &self.knobs
    }

    /// Whether a panic ended a lease, so the timer is gone (`APP1414`).
    #[must_use]
    pub fn poisoned(&self) -> bool {
        self.poisoned.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// The output of `timing.summary`, made once by the build.
    #[must_use]
    pub fn summary(&self) -> &SummaryOut {
        &self.summary
    }

    /// The value kept under `key`, made by `build` the first time. The cache lives as long as the
    /// timer: a `rerun` makes a new model, so a value never outlives the numbers it was made from.
    /// `build` runs without the cache locked, so two first requests may both build it; the one
    /// that finishes first is kept, and both are equal.
    ///
    /// # Errors
    /// The error of `build`.
    pub fn cached<T: Send + Sync + 'static>(
        &self,
        key: &str,
        build: impl FnOnce() -> Result<T, Diagnostic>,
    ) -> Result<std::sync::Arc<T>, Diagnostic> {
        if let Some(v) = lock(&self.cache).get(key)
            && let Ok(v) = std::sync::Arc::clone(v).downcast::<T>()
        {
            return Ok(v);
        }
        let made = std::sync::Arc::new(build()?);
        let mut c = lock(&self.cache);
        let kept = c
            .entry(key.to_owned())
            .or_insert_with(|| made.clone() as std::sync::Arc<dyn std::any::Any + Send + Sync>);
        Ok(std::sync::Arc::clone(kept).downcast::<T>().unwrap_or(made))
    }

    /// Takes the timer for the life of the lease.
    ///
    /// # Errors
    /// [`Busy`] while another lease holds it; the caller asks again, never waits.
    pub fn lease<R: std::ops::Deref<Target = TimerModel>>(model: R) -> Result<TimerLease<R>, Busy> {
        let taken = lock(&model.timer).take();
        match taken {
            Some(timer) => Ok(TimerLease {
                model,
                timer: Some(timer),
            }),
            None => Err(Busy),
        }
    }

    /// Runs `f` with the timer taken. For tests of the busy answer.
    #[doc(hidden)]
    pub fn while_locked<R>(&self, f: impl FnOnce() -> R) -> R {
        let held = TimerModel::lease(self);
        let out = f();
        drop(held);
        out
    }
}
