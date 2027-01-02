//! The live handle: a step, its phases, units, counts and loop rows as `tracing` spans and
//! events, for a layer that routes them (terminal view, `stream.jsonl`).
//!
//! Nothing here is a result. A [`Live`] handle emits and returns nothing a pass can read, so
//! a pass cannot depend on whether anyone listens. Phases open and close at serial points
//! only, like `Job::charge`. The spans and events (the contract of the layer):
//!
//! - span `step`, target `sc::run`: `run`, `path`, `command`; made by [`Live::for_step`].
//! - span `phase`, target `sc::run`: `name`, `unit`, `total` (0 when unknown); child of
//!   the innermost open phase, otherwise `step`.
//! - span `unit`, target `sc::run`: `key`; child of the innermost open phase (or of `step`).
//! - event target `sc::count`: `done`, `total`.
//! - event target `sc::row`: `kind`, `iter`, `limit` (0 for none), `goal` (the target of
//!   the run, NaN for none), `n` (the number of values), `v0`..`v11`; or `kind`, `stop`; or
//!   `kind`, `bad = true` for a row or a stop that did not fit its kind.
//! - event target `sc::detail`: `kind`, `iter`, `labels` (joined with `,`, empty for none; a
//!   label holds no comma), `n`, `v0`..`v11`; or `kind`, `bad = true` for a detail that did
//!   not fit its kind.
//! - event target `sc::note`, debug level: `what`, `text`; for measurement runs, at most
//!   [`Live::NOTES`] a step ([`Live::note`]).
//! - event target `sc::metric`: `seq`, `task` (-1 for none), `iter` (-1 for none), `name`,
//!   `value`.
//!
//! Every span has an explicit parent and every event an explicit parent span, so a worker
//! thread needs no entered span.

use std::sync::{Arc, Mutex, PoisonError};

use tracing::Span;

use crate::progress::{Detail, Kind, MAX_FIELDS, check_row};

#[cfg(feature = "testing")]
pub mod testing;

struct Inner {
    step: String,
    /// The `step` span; the parent of the phases.
    span: Span,
    phases: &'static [&'static str],
    optional: &'static [&'static str],
    units: &'static [(&'static str, &'static str)],
    /// The unit and the done count of the last count event sent.
    sent: Mutex<(&'static str, u64)>,
    /// The open phases, outermost first, with their spans.
    open: Mutex<Vec<(&'static str, Span)>>,
    /// The notes sent so far ([`Live::note`]).
    notes: std::sync::atomic::AtomicU32,
}

impl Inner {
    /// The span a unit, a count or a row belongs to: the innermost open phase, else the step.
    fn parent(&self) -> Span {
        self.open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last()
            .map_or_else(|| self.span.clone(), |(_, s)| s.clone())
    }
}

/// The live handle of one step. Cheap to clone; clones share the open phases and the step
/// span, which closes when the last clone drops.
///
/// Phases open and close at serial points only, like `Job::charge`; a [`PhaseGuard`] is not
/// `Send`. [`Live::unit`] may be called from any thread.
#[derive(Clone, Default)]
pub struct Live {
    inner: Option<Arc<Inner>>,
}

/// A handle that does not keep the step open: it upgrades to the [`Live`] of its step while a
/// strong handle exists, and to [`Live::none`] after the step ended. A job holds this one, so a
/// clone of the job that outlives its step cannot hold the `step` span open.
#[derive(Clone, Default)]
pub struct LiveWeak {
    inner: Option<std::sync::Weak<Inner>>,
}

impl LiveWeak {
    /// The live handle of the step while it is open, else a handle that emits nothing.
    #[must_use]
    pub fn upgrade(&self) -> Live {
        Live {
            inner: self.inner.as_ref().and_then(std::sync::Weak::upgrade),
        }
    }
}

impl std::fmt::Debug for LiveWeak {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LiveWeak").finish_non_exhaustive()
    }
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Live")
            .field("active", &self.inner.is_some())
            .finish()
    }
}

/// The values of a row as the twelve `v` fields; missing ones are zero.
fn padded(values: &[f64]) -> [f64; MAX_FIELDS] {
    let mut v = [0.0; MAX_FIELDS];
    for (o, x) in v.iter_mut().zip(values) {
        *o = *x;
    }
    v
}

/// An event of `target` with `$extra` fields and the twelve value fields `v0`..`v11`.
macro_rules! values_event {
    ($parent:expr, $target:literal, [$($k:ident = $e:expr),*], $v:expr) => {
        tracing::event!(
            target: $target,
            parent: $parent,
            tracing::Level::INFO,
            $($k = $e,)*
            v0 = $v[0],
            v1 = $v[1],
            v2 = $v[2],
            v3 = $v[3],
            v4 = $v[4],
            v5 = $v[5],
            v6 = $v[6],
            v7 = $v[7],
            v8 = $v[8],
            v9 = $v[9],
            v10 = $v[10],
            v11 = $v[11],
        )
    };
}

/// Phases that the session opens around the work it does for a step, outside its command (so no
/// command lists them): `analyses`, the sync of the kept analysis values before the step.
pub const SESSION_PHASES: &[&str] = &["analyses"];

/// Phases of the timer (`sc-timing`), opened on the live handle of the job (`Job::live`) inside
/// whatever phase of the command is open, so no command lists them. Each is one entry of
/// `phases.json` under the phase it nests in.
pub const TIMER_PHASES: &[&str] = &[
    "pack",
    "graph",
    "constants",
    "resolve",
    "topo",
    "walk",
    "clock_trace",
    "exceptions",
    "assemble",
    "rebuild",
    "patch_res",
    "input",
    "case",
    "trace",
    "diff",
    "mark",
    "clocks",
    "tables",
    "wires",
    "scenarios",
    "delay",
    "clock_refresh",
    "pre_pass",
];

impl Live {
    /// The handle of the step `step` of run `run_id`, running `command`. It makes the `step`
    /// span (the session calls this once per step). `phases` are the phase names the command
    /// lists in its meta, `optional` the ones only some runs open and `units` the progress
    /// unit of each phase that has one.
    #[must_use]
    pub fn for_step(
        run_id: u64,
        step: String,
        command: &str,
        phases: &'static [&'static str],
        optional: &'static [&'static str],
        units: &'static [(&'static str, &'static str)],
    ) -> Live {
        let span = tracing::info_span!(
            target: "sc::run",
            "step",
            run = run_id,
            path = %step,
            command = %command
        );
        Live {
            inner: Some(Arc::new(Inner {
                step,
                span,
                phases,
                optional,
                units,
                sent: Mutex::new(("", 0)),
                open: Mutex::new(Vec::new()),
                notes: std::sync::atomic::AtomicU32::new(0),
            })),
        }
    }

    /// The most notes of [`Live::note`] a step sends.
    pub const NOTES: u32 = 64;

    /// Sends one debug note `what: text` for a measurement run, in the innermost open phase,
    /// when a subscriber records debug events of `sc::note`. At most [`Live::NOTES`] a step: the
    /// later ones are dropped, so the stream stays bounded however long the step runs.
    pub fn note(&self, what: &'static str, text: &str) {
        let Some(inner) = &self.inner else { return };
        if !tracing::enabled!(target: "sc::note", tracing::Level::DEBUG) {
            return;
        }
        if inner
            .notes
            .try_update(
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
                |n| (n < Self::NOTES).then_some(n + 1),
            )
            .is_err()
        {
            return;
        }
        tracing::event!(
            target: "sc::note",
            parent: &inner.parent(),
            tracing::Level::DEBUG,
            what,
            text
        );
    }

    /// The `step` span, for the runner to enter around the work of the step so the spans
    /// of the trace nest under it. A none handle gives `Span::none()`.
    #[must_use]
    pub fn step_span(&self) -> Span {
        self.inner
            .as_ref()
            .map_or_else(Span::none, |i| i.span.clone())
    }

    /// A handle that does not keep the step span open ([`LiveWeak`]).
    #[must_use]
    pub fn downgrade(&self) -> LiveWeak {
        LiveWeak {
            inner: self.inner.as_ref().map(Arc::downgrade),
        }
    }

    /// Whether the handle emits (it is not [`Live::none`]).
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.inner.is_some()
    }

    /// A handle that emits nothing: no span is made, every call is a branch.
    #[must_use]
    pub fn none() -> Live {
        Live { inner: None }
    }

    /// Reports that `done` of `total` are finished in the innermost open phase, in the unit
    /// its meta names. Call it from the serial points of the step or from workers, with a
    /// count that only grows (a late worker may report a lower `done`, which the thinning
    /// drops). Nothing is sent for a `total` of zero, and small steps are not sent: only the
    /// first call of a phase, every one percent and the end.
    ///
    /// # Panics
    ///
    /// In debug builds, if the handle has a phase list and the innermost open phase has no
    /// unit in the meta (or no phase is open).
    pub fn progress(&self, done: u64, total: u64) {
        let Some(inner) = &self.inner else { return };
        // Debug builds still check the meta, so a missing subscriber hides nothing.
        if !cfg!(debug_assertions) && !tracing::enabled!(target: "sc::count", tracing::Level::INFO)
        {
            return;
        }
        let phase = inner
            .open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last()
            .map(|(n, _)| *n);
        let unit = phase.and_then(|p| inner.units.iter().find(|(n, _)| *n == p).map(|u| u.1));
        debug_assert!(
            unit.is_some() || (inner.phases.is_empty() && inner.optional.is_empty()),
            "progress outside a phase with a unit in the meta of the command of step `{}`",
            inner.step
        );
        let Some(unit) = unit else { return };
        if total == 0 {
            return;
        }
        let done = done.min(total);
        {
            let mut sent = inner.sent.lock().unwrap_or_else(PoisonError::into_inner);
            let first = sent.0 != unit;
            let step = (total / 100).max(1);
            if !first && done != total && done < sent.1.saturating_add(step) {
                return;
            }
            *sent = (unit, done);
        }
        tracing::event!(
            target: "sc::count",
            parent: &inner.parent(),
            tracing::Level::INFO,
            done,
            total
        );
    }

    /// Opens the phase `name`, nested in the open ones. It ends when the guard drops. The
    /// total of the phase is unknown (0).
    ///
    /// # Panics
    ///
    /// In debug builds, if `name` is in neither phase list of the handle and not one of
    /// [`SESSION_PHASES`].
    pub fn phase(&self, name: &'static str) -> PhaseGuard {
        self.phase_total(name, 0)
    }

    /// Like [`Live::phase`], with `total` units of work known up front (0 when unknown).
    ///
    /// # Panics
    ///
    /// In debug builds, if `name` is in neither phase list of the handle and not one of
    /// [`SESSION_PHASES`].
    pub fn phase_total(&self, name: &'static str, total: u64) -> PhaseGuard {
        self.open_phase(name, name, total)
    }

    /// Opens the phase `name` of the pass occurrence `k` ([`Live::phase`] for the first, 0):
    /// the phase of the k-th occurrence is called `<name>.<k>`, so two occurrences of one pass
    /// in a pipeline make two phase entries. `name` is the phase the command declares. The
    /// numbered names are made once for each pair and kept (a pipeline names a pass a bounded
    /// number of times).
    ///
    /// # Panics
    ///
    /// In debug builds, if `name` is in neither phase list of the handle and not one of
    /// [`SESSION_PHASES`].
    pub fn phase_nth(&self, name: &'static str, k: u32) -> PhaseGuard {
        static NAMES: Mutex<Vec<(&'static str, u32, &'static str)>> = Mutex::new(Vec::new());
        if k == 0 {
            return self.phase(name);
        }
        let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
        let found = names
            .iter()
            .find(|(n, i, _)| *n == name && *i == k)
            .map(|(_, _, f)| *f);
        let full = if let Some(f) = found {
            f
        } else {
            let f: &'static str = Box::leak(format!("{name}.{k}").into_boxed_str());
            names.push((name, k, f));
            f
        };
        drop(names);
        self.open_phase(full, name, 0)
    }

    /// Opens the phase `name` (declared as `declared`) and enters it.
    fn open_phase(&self, name: &'static str, declared: &'static str, total: u64) -> PhaseGuard {
        let Some(span) = self.make_span(name, declared, total) else {
            return PhaseGuard {
                live: None,
                name,
                _span: None,
            };
        };
        self.enter_span(name, &span)
    }

    /// The span of a phase, not entered. `None` for a handle that emits nothing.
    fn make_span(&self, name: &'static str, declared: &'static str, total: u64) -> Option<Span> {
        let inner = self.inner.as_ref()?;
        debug_assert!(
            inner.phases.contains(&declared)
                || inner.optional.contains(&declared)
                || SESSION_PHASES.contains(&declared)
                || TIMER_PHASES.contains(&declared),
            "phase `{declared}` is not listed in the meta of the command of step `{}`",
            inner.step
        );
        let unit = inner
            .units
            .iter()
            .find(|(n, _)| *n == declared)
            .map_or("", |u| u.1);
        Some(tracing::info_span!(
            target: "sc::run",
            parent: &inner.parent(),
            "phase",
            name,
            unit,
            total
        ))
    }

    /// Enters `span` as the innermost open phase `name`.
    fn enter_span(&self, name: &'static str, span: &Span) -> PhaseGuard {
        let Some(inner) = &self.inner else {
            return PhaseGuard {
                live: None,
                name,
                _span: None,
            };
        };
        inner
            .open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((name, span.clone()));
        *inner.sent.lock().unwrap_or_else(PoisonError::into_inner) = ("", 0);
        PhaseGuard {
            live: Some(self.clone()),
            name,
            _span: Some(span.clone().entered()),
        }
    }

    /// Makes the phase `name` once, without entering it: [`PhaseSpan::enter`] then runs it for
    /// one interval, as often as needed. For a phase of a loop whose intervals are short (one
    /// per wave, per item batch): the run records one span and one call, and the times of the
    /// intervals add up. The span is a child of the innermost phase open now, so make it where
    /// [`Live::phase`] would have been opened for the first time.
    ///
    /// # Panics
    ///
    /// In debug builds, if `name` is in neither phase list of the handle and not one of
    /// [`SESSION_PHASES`].
    #[must_use]
    pub fn phase_span(&self, name: &'static str) -> PhaseSpan {
        PhaseSpan {
            live: self.clone(),
            name,
            span: self.make_span(name, name, 0),
        }
    }

    /// Opens a unit of work `key` (a module, a cone, a region) in the innermost open phase.
    /// It ends when the guard drops. The guard is `Send`: a worker may hold it. Phases are
    /// opened and closed at serial points, so the innermost phase is the one the unit
    /// belongs to.
    pub fn unit(&self, key: &str) -> UnitGuard {
        let Some(inner) = &self.inner else {
            return UnitGuard {
                _span: Span::none(),
            };
        };
        if !tracing::enabled!(target: "sc::run", tracing::Level::INFO) {
            return UnitGuard {
                _span: Span::none(),
            };
        }
        UnitGuard {
            _span: tracing::info_span!(target: "sc::run", parent: &inner.parent(), "unit", key),
        }
    }

    /// Whether an event of `target` at info level is recorded by any subscriber.
    fn recording(&self, target: &'static str) -> bool {
        self.inner.is_some()
            && match target {
                "sc::row" => tracing::enabled!(target: "sc::row", tracing::Level::INFO),
                _ => tracing::enabled!(target: "sc::detail", tracing::Level::INFO),
            }
    }

    /// Emits the event of a dropped row, stop or detail: `bad = true` and the kind.
    fn bad_event(inner: &Inner, target: &'static str, kind: &'static Kind) {
        let parent = inner.parent();
        if target == "sc::row" {
            tracing::event!(
                target: "sc::row",
                parent: &parent,
                tracing::Level::INFO,
                kind = kind.name,
                bad = true
            );
        } else {
            tracing::event!(
                target: "sc::detail",
                parent: &parent,
                tracing::Level::INFO,
                kind = kind.name,
                bad = true
            );
        }
    }

    /// Emits one row of the loop of `kind` at iteration `iter`, with `limit` iterations at
    /// most (if known) and one value per field of the kind.
    ///
    /// # Panics
    ///
    /// In debug builds, if `values` does not fit the kind (`check_row`). In release builds
    /// the row is dropped and an event with `bad = true` is emitted.
    pub fn row(&self, kind: &'static Kind, iter: u32, limit: Option<u32>, values: &[f64]) {
        self.row_target(kind, iter, limit, None, values);
    }

    /// Like [`Live::row`], with the value of the target of this run (`target`: the value of
    /// `kind.target`, such as the stop overflow a knob set) when it differs from the default of
    /// the kind. A value that is not finite counts as none.
    ///
    /// # Panics
    ///
    /// As [`Live::row`].
    pub fn row_target(
        &self,
        kind: &'static Kind,
        iter: u32,
        limit: Option<u32>,
        target: Option<f64>,
        values: &[f64],
    ) {
        let ok = check_row(kind, values);
        let recording = self.recording("sc::row");
        if let (Some(inner), false, true) = (&self.inner, ok, recording) {
            Self::bad_event(inner, "sc::row", kind);
        }
        debug_assert!(ok, "row of kind `{}` does not fit its fields", kind.name);
        let Some(inner) = &self.inner else { return };
        if !recording || !ok {
            return;
        }
        let parent = inner.parent();
        let v = padded(values);
        values_event!(
            &parent,
            "sc::row",
            [
                kind = kind.name,
                iter = u64::from(iter),
                limit = u64::from(limit.unwrap_or(0)),
                goal = target.filter(|t| t.is_finite()).unwrap_or(f64::NAN),
                n = values.len() as u64
            ],
            v
        );
    }

    /// Emits how the loop of `kind` stopped; `code` is one of `kind.stops`.
    ///
    /// # Panics
    ///
    /// In debug builds, if `code` is not a stop of the kind. In release builds the stop is
    /// dropped and an event with `bad = true` is emitted.
    pub fn stop(&self, kind: &'static Kind, code: &'static str) {
        let ok = kind.stops.iter().any(|s| s.code == code);
        let recording = self.recording("sc::row");
        if let (Some(inner), false, true) = (&self.inner, ok, recording) {
            Self::bad_event(inner, "sc::row", kind);
        }
        debug_assert!(ok, "stop `{code}` is not a stop of kind `{}`", kind.name);
        let Some(inner) = &self.inner else { return };
        if !recording || !ok {
            return;
        }
        let parent = inner.parent();
        tracing::event!(
            target: "sc::row",
            parent: &parent,
            tracing::Level::INFO,
            kind = kind.name,
            stop = code
        );
    }

    /// Emits the detail of the loop of `kind` at iteration `iter`: bar or bin values, with
    /// `labels` when the kind has none of its own (`Detail::Bars { labels: None }`), and only
    /// then. The labels travel joined with `,`, so a label holds no comma.
    ///
    /// # Panics
    ///
    /// In debug builds, if `values` or `labels` are longer than `MAX_FIELDS`, a value is not
    /// finite, `labels` is given or missing against the kind, or a label holds a comma. In
    /// release builds a detail of the wrong size or labels is dropped and an event with
    /// `bad = true` is emitted (a comma splits its label in the stream).
    pub fn detail(&self, kind: &'static Kind, iter: u32, labels: Option<&[&str]>, values: &[f64]) {
        let sized = values.len() <= MAX_FIELDS
            && labels.is_none_or(|l| l.len() <= MAX_FIELDS)
            && values.iter().all(|v| v.is_finite());
        let labelled = labels.is_some() == matches!(kind.detail, Detail::Bars { labels: None, .. });
        let recording = self.recording("sc::detail");
        if let (Some(inner), false, true) = (&self.inner, sized && labelled, recording) {
            Self::bad_event(inner, "sc::detail", kind);
        }
        debug_assert!(
            sized,
            "detail of kind `{}` has more than {MAX_FIELDS} entries or a non-finite value",
            kind.name
        );
        debug_assert!(
            labelled,
            "detail of kind `{}`: labels are given exactly when the kind has none",
            kind.name
        );
        debug_assert!(
            labels.is_none_or(|l| l.iter().all(|x| !x.contains(','))),
            "detail of kind `{}`: a label holds a comma",
            kind.name
        );
        let Some(inner) = &self.inner else { return };
        if !(recording && sized && labelled) {
            return;
        }
        let parent = inner.parent();
        let labels = labels.map_or_else(String::new, |l| l.join(","));
        let v = padded(values);
        values_event!(
            &parent,
            "sc::detail",
            [
                kind = kind.name,
                iter = u64::from(iter),
                labels = labels.as_str(),
                n = values.len() as u64
            ],
            v
        );
    }

    /// Emits a recorded metric. Crate-internal: `EventBuf` is the only caller. `seq` is the
    /// sequence number of the metric within its task.
    pub(crate) fn metric(
        &self,
        seq: u32,
        task: Option<u64>,
        iter: Option<u32>,
        name: &str,
        value: f64,
    ) {
        let Some(inner) = &self.inner else { return };
        if !tracing::enabled!(target: "sc::metric", tracing::Level::INFO) {
            return;
        }
        let none = -1_i64;
        tracing::event!(
            target: "sc::metric",
            parent: &inner.parent(),
            tracing::Level::INFO,
            seq = u64::from(seq),
            task = task.and_then(|t| i64::try_from(t).ok()).unwrap_or(none),
            iter = iter.map_or(none, i64::from),
            name,
            value
        );
    }
}

/// A phase made once by [`Live::phase_span`] and entered for many short intervals.
pub struct PhaseSpan {
    live: Live,
    name: &'static str,
    span: Option<Span>,
}

impl PhaseSpan {
    /// Runs the phase until the guard drops. The time of the intervals adds up on the phase.
    pub fn enter(&self) -> PhaseGuard {
        match &self.span {
            Some(span) => self.live.enter_span(self.name, span),
            None => PhaseGuard {
                live: None,
                name: self.name,
                _span: None,
            },
        }
    }
}

/// Ends its phase on drop. It has no public state. While it lives, the `phase` span is
/// entered on its thread. It is not `Send`: phases open and close at serial points.
#[must_use = "the phase ends when the guard drops"]
pub struct PhaseGuard {
    live: Option<Live>,
    name: &'static str,
    _span: Option<tracing::span::EnteredSpan>,
}

impl Drop for PhaseGuard {
    fn drop(&mut self) {
        let Some(live) = &self.live else { return };
        let Some(inner) = &live.inner else { return };
        let mut open = inner.open.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(i) = open.iter().rposition(|(n, _)| *n == self.name) {
            open.truncate(i);
        }
    }
}

/// Ends its unit on drop. It is `Send`, so a worker thread may hold it; it is the only
/// guard a worker may hold. The span is not entered: its parent is explicit.
#[must_use = "the unit ends when the guard drops"]
pub struct UnitGuard {
    _span: Span,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{EventBuf, TaskKey};
    use crate::progress::{Cadence, Change, Field, Good, Stop, StopClass};
    use tracing::field::{Field as TField, Visit};
    use tracing::span::{Attributes, Id};
    use tracing::{Event, Subscriber};
    use tracing_subscriber::layer::{Context, SubscriberExt};
    use tracing_subscriber::registry::LookupSpan;

    #[derive(Debug, Clone, PartialEq)]
    enum Val {
        U(u64),
        I(i64),
        F(f64),
        B(bool),
        S(String),
    }

    #[derive(Default)]
    struct Fields(Vec<(String, Val)>);

    impl Visit for Fields {
        fn record_u64(&mut self, f: &TField, v: u64) {
            self.0.push((f.name().into(), Val::U(v)));
        }
        fn record_i64(&mut self, f: &TField, v: i64) {
            self.0.push((f.name().into(), Val::I(v)));
        }
        fn record_f64(&mut self, f: &TField, v: f64) {
            self.0.push((f.name().into(), Val::F(v)));
        }
        fn record_bool(&mut self, f: &TField, v: bool) {
            self.0.push((f.name().into(), Val::B(v)));
        }
        fn record_str(&mut self, f: &TField, v: &str) {
            self.0.push((f.name().into(), Val::S(v.into())));
        }
        fn record_debug(&mut self, f: &TField, v: &dyn std::fmt::Debug) {
            self.0.push((f.name().into(), Val::S(format!("{v:?}"))));
        }
    }

    #[derive(Debug, Clone)]
    struct Rec {
        /// The span id for a span, None for an event.
        id: Option<u64>,
        name: String,
        target: String,
        parent: Option<u64>,
        fields: Vec<(String, Val)>,
    }

    impl Rec {
        fn get(&self, k: &str) -> Option<&Val> {
            self.fields.iter().find(|(n, _)| n == k).map(|(_, v)| v)
        }
    }

    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<Rec>>>);

    impl<S: Subscriber + for<'a> LookupSpan<'a>> tracing_subscriber::Layer<S> for Recorder {
        fn on_new_span(&self, attrs: &Attributes<'_>, id: &Id, _: Context<'_, S>) {
            let mut f = Fields::default();
            attrs.record(&mut f);
            self.0.lock().unwrap().push(Rec {
                id: Some(id.into_u64()),
                name: attrs.metadata().name().into(),
                target: attrs.metadata().target().into(),
                parent: attrs.parent().map(Id::into_u64),
                fields: f.0,
            });
        }
        fn on_event(&self, e: &Event<'_>, _: Context<'_, S>) {
            let mut f = Fields::default();
            e.record(&mut f);
            self.0.lock().unwrap().push(Rec {
                id: None,
                name: e.metadata().name().into(),
                target: e.metadata().target().into(),
                parent: e.parent().map(Id::into_u64),
                fields: f.0,
            });
        }
    }

    /// Runs `f` under a recording subscriber and returns what it saw.
    fn record(f: impl FnOnce()) -> Vec<Rec> {
        let r = Recorder::default();
        let sub = tracing_subscriber::registry().with(r.clone());
        tracing::subscriber::with_default(sub, f);
        r.0.lock().unwrap().clone()
    }

    fn spans<'a>(r: &'a [Rec], name: &str) -> Vec<&'a Rec> {
        r.iter()
            .filter(|x| x.id.is_some() && x.name == name)
            .collect()
    }

    fn events<'a>(r: &'a [Rec], target: &str) -> Vec<&'a Rec> {
        r.iter()
            .filter(|x| x.id.is_none() && x.target == target)
            .collect()
    }

    const PHASES: &[&str] = &["a", "b"];

    fn handle() -> Live {
        Live::for_step(7, "s1".into(), "place.global", PHASES, &[], &[])
    }

    const F: Field = Field {
        name: "wns",
        label: "WNS",
        unit: "ps",
        shown_unit: "ps",
        scale: 1.0,
        good: Good::Up,
        bad_if_below: None,
        bad_if_above: None,
        decimals: 1,
        change: Change::Absolute,
        group: None,
        final_table: true,
        sci: false,
    };
    const STOP: Stop = Stop {
        code: "T0001",
        text: "done",
        class: StopClass::Reached,
    };
    const KIND: Kind = Kind {
        name: "test_loop",
        fields: &[F, F],
        headline: &["wns"],
        cadence: Cadence {
            every: 1,
            headline_change: None,
        },
        stops: &[STOP],
        detail: Detail::None,
        target: None,
    };
    const BARS_KIND: Kind = Kind {
        name: "bars_loop",
        detail: Detail::Bars {
            title: "bars",
            subtitle: "",
            legend: "",
            labels: None,
        },
        ..KIND
    };

    #[test]
    fn step_span_has_run_path_and_command() {
        let r = record(|| {
            let _l = handle();
        });
        let s = spans(&r, "step");
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].target, "sc::run");
        assert_eq!(s[0].get("run"), Some(&Val::U(7)));
        assert_eq!(s[0].get("path"), Some(&Val::S("s1".into())));
        assert_eq!(s[0].get("command"), Some(&Val::S("place.global".into())));
    }

    #[test]
    fn step_span_gives_the_step_and_none_gives_none() {
        let mut id = None;
        let r = record(|| {
            let l = handle();
            id = l.step_span().id().map(|i| i.into_u64());
        });
        assert!(id.is_some());
        assert_eq!(id, spans(&r, "step")[0].id);
        assert!(Live::none().step_span().is_none());
    }

    #[test]
    fn phase_is_a_child_of_the_step_span() {
        let r = record(|| {
            let l = handle();
            let _a = l.phase_total("a", 5);
        });
        let step = spans(&r, "step")[0];
        let p = spans(&r, "phase");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].target, "sc::run");
        assert_eq!(p[0].parent, step.id);
        assert_eq!(p[0].get("name"), Some(&Val::S("a".into())));
        assert_eq!(p[0].get("total"), Some(&Val::U(5)));
        assert_eq!(p[0].get("unit"), Some(&Val::S(String::new())));
    }

    #[test]
    fn the_phases_of_two_occurrences_of_a_pass_have_two_names() {
        let r = record(|| {
            let l = handle();
            drop(l.phase_nth("a", 0));
            drop(l.phase_nth("a", 1));
            drop(l.phase_nth("a", 2));
            drop(l.phase_nth("a", 1));
        });
        let names: Vec<Val> = spans(&r, "phase")
            .iter()
            .map(|p| p.get("name").unwrap().clone())
            .collect();
        let s = |x: &str| Val::S(x.into());
        assert_eq!(names, vec![s("a"), s("a.1"), s("a.2"), s("a.1")]);
    }

    #[test]
    fn nested_phase_is_a_child_of_the_outer_phase() {
        let r = record(|| {
            let l = handle();
            let _a = l.phase("a");
            let _b = l.phase("b");
        });
        let step = spans(&r, "step")[0].id;
        let p = spans(&r, "phase");
        assert!(step.is_some() && p[0].id.is_some());
        assert_eq!(p[0].get("name"), Some(&Val::S("a".into())));
        assert_eq!(p[0].parent, step);
        assert_eq!(p[1].get("name"), Some(&Val::S("b".into())));
        assert_eq!(p[1].parent, p[0].id);
    }

    #[test]
    fn phase_guards_nest_and_end_on_drop() {
        let r = record(|| {
            let l = handle();
            {
                let _a = l.phase("a");
                {
                    let _b = l.phase("b");
                    let _u = l.unit("inner");
                }
                let _u = l.unit("outer");
            }
            let _u = l.unit("none");
        });
        let a = spans(&r, "phase")[0].id;
        let b = spans(&r, "phase")[1].id;
        let step = spans(&r, "step")[0].id;
        assert_eq!(spans(&r, "phase")[1].parent, a);
        let key = |k: &str| {
            spans(&r, "unit")
                .into_iter()
                .find(|u| u.get("key") == Some(&Val::S(k.into())))
                .unwrap()
                .parent
        };
        assert_eq!(key("inner"), b);
        assert_eq!(key("outer"), a);
        assert_eq!(key("none"), step);
    }

    #[test]
    fn unit_on_another_thread_has_the_phase_as_parent() {
        let r = record(|| {
            let l = handle();
            let _a = l.phase("a");
            let d = tracing::dispatcher::get_default(Clone::clone);
            let l2 = l.clone();
            // The test stands for a worker; the kernel pool is above this crate.
            #[allow(clippy::disallowed_methods)]
            let h = std::thread::spawn(move || {
                // `with_default` is per thread; a real run has a global subscriber.
                tracing::dispatcher::with_default(&d, || {
                    let _u = l2.unit("m0");
                });
            });
            h.join().unwrap();
        });
        let phase = spans(&r, "phase")[0].id;
        let u = spans(&r, "unit");
        assert_eq!(u.len(), 1);
        assert_eq!(u[0].target, "sc::run");
        assert_eq!(u[0].get("key"), Some(&Val::S("m0".into())));
        assert!(phase.is_some());
        assert_eq!(u[0].parent, phase);
    }

    #[test]
    fn progress_is_sent_in_the_unit_of_the_phase_and_thinned() {
        let r = record(|| {
            let l = Live::for_step(1, "s1".into(), "c", PHASES, &[], &[("a", "modules")]);
            let _a = l.phase("a");
            for done in 0..=1000 {
                l.progress(done, 1000);
            }
        });
        let phase = spans(&r, "phase")[0];
        assert_eq!(phase.get("unit"), Some(&Val::S("modules".into())));
        let got: Vec<(u64, u64)> = events(&r, "sc::count")
            .iter()
            .map(|e| {
                assert_eq!(e.parent, phase.id);
                let (Some(Val::U(d)), Some(Val::U(t))) = (e.get("done"), e.get("total")) else {
                    panic!("fields {:?}", e.fields);
                };
                (*d, *t)
            })
            .collect();
        assert_eq!(got.first(), Some(&(0, 1000)));
        assert_eq!(got.last(), Some(&(1000, 1000)));
        assert!(got.len() <= 102, "{}", got.len());
        assert!(got.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn progress_with_a_zero_total_sends_nothing() {
        let r = record(|| {
            let l = Live::for_step(1, "s1".into(), "c", PHASES, &[], &[("a", "modules")]);
            let _a = l.phase("a");
            l.progress(0, 0);
        });
        assert!(events(&r, "sc::count").is_empty());
    }

    #[test]
    fn row_carries_kind_iter_and_values() {
        let r = record(|| {
            let l = handle();
            let _a = l.phase("a");
            l.row(&KIND, 3, Some(10), &[1.5, -2.0]);
            l.row(&KIND, 4, None, &[0.0, 0.25]);
        });
        let phase = spans(&r, "phase")[0].id;
        let rows = events(&r, "sc::row");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].parent, phase);
        assert_eq!(rows[0].get("kind"), Some(&Val::S("test_loop".into())));
        assert_eq!(rows[0].get("iter"), Some(&Val::U(3)));
        assert_eq!(rows[0].get("limit"), Some(&Val::U(10)));
        assert_eq!(rows[0].get("v0"), Some(&Val::F(1.5)));
        assert_eq!(rows[0].get("v1"), Some(&Val::F(-2.0)));
        assert_eq!(rows[0].get("v2"), Some(&Val::F(0.0)));
        assert_eq!(rows[0].get("n"), Some(&Val::U(2)));
        assert_eq!(rows[1].get("limit"), Some(&Val::U(0)));
        assert_eq!(rows[1].get("v1"), Some(&Val::F(0.25)));
    }

    /// Runs `f`, which must panic (a debug assertion).
    #[cfg(debug_assertions)]
    fn panics(f: impl FnOnce()) {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f));
        assert!(r.is_err(), "the call did not panic");
    }

    #[test]
    #[cfg(debug_assertions)]
    fn bad_row_records_a_bad_event_before_it_panics() {
        let r = record(|| {
            let l = handle();
            panics(|| l.row(&KIND, 1, None, &[1.0]));
            panics(|| l.row(&KIND, 2, None, &[f64::NAN, 1.0]));
        });
        let rows = events(&r, "sc::row");
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(row.get("bad"), Some(&Val::B(true)));
            assert_eq!(row.get("kind"), Some(&Val::S("test_loop".into())));
            assert_eq!(row.get("v0"), None);
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    fn bad_stop_records_a_bad_event_before_it_panics() {
        let r = record(|| panics(|| handle().stop(&KIND, "ZZZZ")));
        let rows = events(&r, "sc::row");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("bad"), Some(&Val::B(true)));
        assert_eq!(rows[0].get("kind"), Some(&Val::S("test_loop".into())));
        assert_eq!(rows[0].get("stop"), None);
    }

    #[test]
    #[cfg(debug_assertions)]
    fn bad_detail_records_a_bad_event_before_it_panics() {
        let r = record(|| {
            let l = handle();
            panics(|| l.detail(&KIND, 1, Some(&["x"]), &[1.0]));
            panics(|| l.detail(&BARS_KIND, 1, None, &[1.0]));
            panics(|| l.detail(&KIND, 1, None, &[0.0; MAX_FIELDS + 1]));
            panics(|| l.detail(&BARS_KIND, 1, Some(&["x"; MAX_FIELDS + 1]), &[1.0]));
            panics(|| l.detail(&KIND, 1, None, &[f64::NAN]));
        });
        let d = events(&r, "sc::detail");
        assert_eq!(d.len(), 5);
        for e in d {
            assert_eq!(e.get("bad"), Some(&Val::B(true)));
            assert!(e.get("kind").is_some());
            assert_eq!(e.get("v0"), None);
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "does not fit its fields")]
    fn bad_row_panics_in_debug() {
        let l = handle();
        l.row(&KIND, 1, None, &[1.0]);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "is not a stop of kind")]
    fn unknown_stop_panics_in_debug() {
        handle().stop(&KIND, "ZZZZ");
    }

    #[test]
    fn stop_carries_kind_and_code() {
        let r = record(|| handle().stop(&KIND, "T0001"));
        let rows = events(&r, "sc::row");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get("kind"), Some(&Val::S("test_loop".into())));
        assert_eq!(rows[0].get("stop"), Some(&Val::S("T0001".into())));
    }

    #[test]
    fn detail_joins_labels() {
        let r = record(|| {
            let l = handle();
            l.detail(&BARS_KIND, 2, Some(&["x", "y"]), &[1.0, 2.0]);
            l.detail(&KIND, 3, None, &[4.0]);
        });
        let d = events(&r, "sc::detail");
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].get("labels"), Some(&Val::S("x,y".into())));
        assert_eq!(d[0].get("iter"), Some(&Val::U(2)));
        assert_eq!(d[0].get("v1"), Some(&Val::F(2.0)));
        assert_eq!(d[1].get("labels"), Some(&Val::S(String::new())));
        assert_eq!(d[0].get("n"), Some(&Val::U(2)));
        assert_eq!(d[1].get("n"), Some(&Val::U(1)));
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "a label holds a comma")]
    fn detail_label_with_a_comma_panics_in_debug() {
        handle().detail(&BARS_KIND, 1, Some(&["x,y"]), &[1.0]);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "labels are given exactly when")]
    fn detail_labels_against_the_kind_panic_in_debug() {
        handle().detail(&KIND, 1, Some(&["x"]), &[1.0]);
    }

    #[test]
    fn metric_is_one_sc_metric_event() {
        let mut rec = None;
        let r = record(|| {
            let mut b = EventBuf::default();
            b.set_live(handle());
            b.metric(Some(3), "m", -1.5);
            rec = Some(b.take_sorted().1);
        });
        let m = events(&r, "sc::metric");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].get("seq"), Some(&Val::U(0)));
        assert_eq!(m[0].get("task"), Some(&Val::I(-1)));
        assert_eq!(m[0].get("iter"), Some(&Val::I(3)));
        assert_eq!(m[0].get("name"), Some(&Val::S("m".into())));
        assert_eq!(m[0].get("value"), Some(&Val::F(-1.5)));
        let rec = rec.unwrap();
        assert_eq!(rec.len(), 1);
        assert_eq!(rec[0].value.to_bits(), (-1.5f64).to_bits());
    }

    #[test]
    fn task_buffer_metrics_go_live_at_append() {
        let r = record(|| {
            let mut step = EventBuf::default();
            step.set_live(handle());
            let mut task = EventBuf::default();
            task.metric_in(Some(TaskKey(7)), None, "t", 2.0);
            step.append(task);
        });
        let m = events(&r, "sc::metric");
        assert_eq!(m.len(), 1);
        assert_eq!(m[0].get("task"), Some(&Val::I(7)));
        assert_eq!(m[0].get("iter"), Some(&Val::I(-1)));
        assert_eq!(m[0].get("value"), Some(&Val::F(2.0)));
    }

    #[test]
    fn a_weak_handle_does_not_keep_the_step_open() {
        let r = record(|| {
            let l = handle();
            let weak = l.downgrade();
            assert!(weak.upgrade().is_active());
            {
                let _g = weak.upgrade().phase("a");
            }
            drop(l);
            let dead = weak.upgrade();
            assert!(!dead.is_active(), "the last strong handle is gone");
            let _g = dead.phase("a");
            assert!(!LiveWeak::default().upgrade().is_active());
        });
        assert_eq!(spans(&r, "phase").len(), 1, "a dead step opens no phase");
    }

    #[test]
    fn none_handle_emits_nothing() {
        let r = record(|| {
            let l = Live::none();
            let _g = l.phase("anything");
            let _t = l.phase_total("anything", 3);
            l.detail(&BARS_KIND, 1, Some(&["x"]), &[1.0]);
            let _u = l.unit("k");
            l.progress(1, 2);
            l.row(&KIND, 1, None, &[1.0, 2.0]);
            l.stop(&KIND, "T0001");
            let mut b = EventBuf::default();
            b.set_live(l.clone());
            b.metric(None, "m", 1.0);
            assert_eq!(format!("{l:?}"), "Live { active: false }");
        });
        assert!(r.is_empty(), "{r:?}");
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "not listed")]
    fn unlisted_phase_panics_in_debug() {
        let l = handle();
        let _g = l.phase("zzz");
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "progress outside a phase with a unit")]
    fn progress_in_a_phase_without_a_unit_panics_in_debug() {
        let l = Live::for_step(1, "s1".into(), "c", PHASES, &[], &[("b", "modules")]);
        let _a = l.phase("a");
        l.progress(1, 2);
    }

    #[test]
    fn an_optional_phase_is_accepted() {
        let l = Live::for_step(1, "s1".into(), "c", PHASES, &["opt"], &[]);
        let _a = l.phase("a");
        let _o = l.phase("opt");
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "not listed")]
    fn a_phase_in_neither_list_panics_with_an_optional_list() {
        let l = Live::for_step(1, "s1".into(), "c", PHASES, &["opt"], &[]);
        let _g = l.phase("zzz");
    }
}
