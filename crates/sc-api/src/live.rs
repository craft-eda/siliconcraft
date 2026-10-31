//! The live channel: steps, phases and metrics as they happen, for a terminal view.
//!
//! Nothing here is a result. A [`Live`] handle forwards events to a listener and returns
//! nothing a pass can read, so a pass cannot depend on whether anyone listens. Phases open
//! and close at serial points only, like `Job::charge`.

use std::sync::{Arc, Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::event::Metric;

/// Something that happened while a step runs.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LiveEvent {
    /// A step starts.
    StepBegin {
        /// The step path.
        step: String,
        /// The command the step runs.
        command: String,
    },
    /// A phase of a step begins or ends.
    Phase {
        /// The step path.
        step: String,
        /// The phase names from the outermost to this phase.
        path: Vec<String>,
        /// True at the start, false at the end.
        begin: bool,
    },
    /// How far a phase of a step has come, in the unit its meta names.
    Progress {
        /// The step path.
        step: String,
        /// The unit, for example `modules`.
        unit: String,
        /// The work done, in `unit`.
        done: u64,
        /// The work in all, in `unit`; more than zero.
        total: u64,
    },
    /// A copy of a metric, sent when it is recorded.
    Metric(Metric),
}

/// Receives the live events of a run. Called from the thread that records the event.
pub trait LiveListener: Send + Sync {
    /// Handles one event.
    fn live(&self, e: &LiveEvent);
}

struct Inner {
    listener: Option<Arc<dyn LiveListener>>,
    step: String,
    phases: &'static [&'static str],
    optional: &'static [&'static str],
    units: &'static [(&'static str, &'static str)],
    /// The unit and the done count of the last progress event sent.
    sent: Mutex<(&'static str, u64)>,
    open: Mutex<Vec<&'static str>>,
}

impl Inner {
    fn send(&self, e: &LiveEvent) {
        if let Some(l) = &self.listener {
            l.live(e);
        }
    }
}

/// The live handle of one step. Cheap to clone; clones share the open phases.
///
/// Phases open and close at serial points only, like `Job::charge`; a [`PhaseGuard`] is not
/// `Send`.
#[derive(Clone, Default)]
pub struct Live {
    inner: Option<Arc<Inner>>,
}

impl std::fmt::Debug for Live {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Live")
            .field("listened", &self.is_listened())
            .finish()
    }
}

impl Live {
    /// A handle for `step` that forwards to `l`. `phases` are the phase names the command
    /// lists in its meta.
    #[must_use]
    pub fn new(l: Arc<dyn LiveListener>, step: String, phases: &'static [&'static str]) -> Live {
        Live::build(Some(l), step, phases)
    }

    /// A handle for `step` with no listener that still knows the phase list, so a debug
    /// build catches a phase the command does not list, listened or not.
    #[must_use]
    pub fn unlistened(step: String, phases: &'static [&'static str]) -> Live {
        Live::build(None, step, phases)
    }

    fn build(
        listener: Option<Arc<dyn LiveListener>>,
        step: String,
        phases: &'static [&'static str],
    ) -> Live {
        Live {
            inner: Some(Arc::new(Inner {
                listener,
                step,
                phases,
                optional: &[],
                units: &[],
                sent: Mutex::new(("", 0)),
                open: Mutex::new(Vec::new()),
            })),
        }
    }

    /// The same handle, before it is cloned, that also accepts the phases of `optional`
    /// (see `CommandMeta::optional_phases`).
    #[must_use]
    pub fn with_optional(mut self, optional: &'static [&'static str]) -> Live {
        if let Some(i) = self.inner.as_mut().and_then(Arc::get_mut) {
            i.optional = optional;
        }
        self
    }

    /// The same handle, before it is cloned, that knows the progress units of the phases
    /// (see `CommandMeta::progress`).
    #[must_use]
    pub fn with_units(mut self, units: &'static [(&'static str, &'static str)]) -> Live {
        if let Some(i) = self.inner.as_mut().and_then(Arc::get_mut) {
            i.units = units;
        }
        self
    }

    /// Reports that `done` of `total` are finished in the innermost open phase, in the unit
    /// its meta names. Call it at serial points only. Nothing is sent for a `total` of zero,
    /// and small steps are not sent: only the first call of a phase, every one percent and
    /// the end.
    ///
    /// # Panics
    ///
    /// In debug builds, if the handle has a phase list and the innermost open phase has no
    /// unit in the meta (or no phase is open).
    pub fn progress(&self, done: u64, total: u64) {
        let Some(inner) = &self.inner else { return };
        let phase = inner
            .open
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .last()
            .copied();
        let unit = phase.and_then(|p| inner.units.iter().find(|(n, _)| *n == p).map(|u| u.1));
        debug_assert!(
            unit.is_some() || (inner.phases.is_empty() && inner.optional.is_empty()),
            "progress outside a phase with a unit in the meta of the command of step `{}`",
            inner.step
        );
        let Some(unit) = unit else { return };
        if inner.listener.is_none() || total == 0 {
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
        inner.send(&LiveEvent::Progress {
            step: inner.step.clone(),
            unit: unit.to_owned(),
            done,
            total,
        });
    }

    /// A handle with no listener and no phase list; every call does nothing.
    #[must_use]
    pub fn none() -> Live {
        Live { inner: None }
    }

    /// True if a listener is attached.
    #[must_use]
    pub(crate) fn is_listened(&self) -> bool {
        self.inner.as_ref().is_some_and(|i| i.listener.is_some())
    }

    /// Opens the phase `name`, nested in the open ones. It ends when the guard drops.
    ///
    /// # Panics
    ///
    /// In debug builds, if the handle has a phase list (see [`Live::new`] and
    /// [`Live::unlistened`]) and `name` is not in it.
    pub fn phase(&self, name: &'static str) -> PhaseGuard {
        let span = tracing::info_span!("phase", name).entered();
        let Some(inner) = &self.inner else {
            return PhaseGuard {
                live: None,
                name,
                _span: span,
            };
        };
        debug_assert!(
            inner.phases.contains(&name) || inner.optional.contains(&name),
            "phase `{name}` is not listed in the meta of the command of step `{}`",
            inner.step
        );
        let path = {
            let mut open = inner.open.lock().unwrap_or_else(PoisonError::into_inner);
            open.push(name);
            if inner.listener.is_some() {
                open.iter().map(|s| (*s).to_owned()).collect()
            } else {
                Vec::new()
            }
        };
        *inner.sent.lock().unwrap_or_else(PoisonError::into_inner) = ("", 0);
        if inner.listener.is_some() {
            inner.send(&LiveEvent::Phase {
                step: inner.step.clone(),
                path,
                begin: true,
            });
        }
        PhaseGuard {
            live: Some(self.clone()),
            name,
            _span: span,
        }
    }

    /// Announces that the step starts running `command`.
    pub fn step_begin(&self, command: &str) {
        if let Some(inner) = &self.inner
            && inner.listener.is_some()
        {
            inner.send(&LiveEvent::StepBegin {
                step: inner.step.clone(),
                command: command.to_owned(),
            });
        }
    }

    /// Sends a copy of a recorded metric. Crate-internal: `EventBuf` is the only caller.
    pub(crate) fn send_metric(&self, seq: u32, iter: Option<u32>, name: &str, value: f64) {
        if let Some(inner) = &self.inner
            && inner.listener.is_some()
        {
            inner.send(&LiveEvent::Metric(Metric {
                step: inner.step.clone(),
                seq,
                iter,
                name: name.to_owned(),
                value,
            }));
        }
    }

    /// Sends a copy of a metric from a task buffer, numbered `seq` in this step. One clone
    /// of the name, none without a listener. Crate-internal.
    pub(crate) fn send_metric_copy(&self, seq: u32, m: &Metric) {
        if let Some(inner) = &self.inner
            && inner.listener.is_some()
        {
            inner.send(&LiveEvent::Metric(Metric {
                step: inner.step.clone(),
                seq,
                iter: m.iter,
                name: m.name.clone(),
                value: m.value,
            }));
        }
    }
}

/// Ends its phase on drop. It has no public state. While it lives, the `tracing` span
/// `phase` (field `name`) is entered, so a trace shows the phase inside its step. It is not
/// `Send`: phases open and close at serial points.
#[must_use = "the phase ends when the guard drops"]
pub struct PhaseGuard {
    live: Option<Live>,
    name: &'static str,
    _span: tracing::span::EnteredSpan,
}

impl Drop for PhaseGuard {
    fn drop(&mut self) {
        let Some(live) = &self.live else { return };
        let Some(inner) = &live.inner else { return };
        let path = {
            let mut open = inner.open.lock().unwrap_or_else(PoisonError::into_inner);
            let path: Vec<String> = if inner.listener.is_some() {
                open.iter().map(|s| (*s).to_owned()).collect()
            } else {
                Vec::new()
            };
            if let Some(i) = open.iter().rposition(|n| *n == self.name) {
                open.truncate(i);
            }
            path
        };
        if inner.listener.is_some() {
            inner.send(&LiveEvent::Phase {
                step: inner.step.clone(),
                path,
                begin: false,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{EventBuf, TaskKey};

    #[derive(Default)]
    struct Sink(Mutex<Vec<LiveEvent>>);

    impl LiveListener for Sink {
        fn live(&self, e: &LiveEvent) {
            self.0.lock().unwrap().push(e.clone());
        }
    }

    const PHASES: &[&str] = &["a", "b"];

    fn handle() -> (Arc<Sink>, Live) {
        let s = Arc::new(Sink::default());
        let l = Live::new(s.clone(), "s1".into(), PHASES);
        (s, l)
    }

    fn phase(path: &[&str], begin: bool) -> LiveEvent {
        LiveEvent::Phase {
            step: "s1".into(),
            path: path.iter().map(|s| (*s).to_owned()).collect(),
            begin,
        }
    }

    #[test]
    fn phase_guards_nest_and_end_on_drop() {
        let (s, l) = handle();
        {
            let _a = l.phase("a");
            {
                let _b = l.phase("b");
            }
        }
        assert_eq!(
            *s.0.lock().unwrap(),
            [
                phase(&["a"], true),
                phase(&["a", "b"], true),
                phase(&["a", "b"], false),
                phase(&["a"], false),
            ]
        );
    }

    #[test]
    fn metric_is_sent_live_and_still_recorded() {
        let (s, l) = handle();
        let mut b = EventBuf::default();
        b.set_live(l);
        b.metric(Some(3), "m", -1.5);
        let got = s.0.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        let LiveEvent::Metric(m) = &got[0] else {
            panic!("not a metric: {got:?}");
        };
        assert_eq!(
            (m.step.as_str(), m.iter, m.name.as_str()),
            ("s1", Some(3), "m")
        );
        assert_eq!(m.value.to_bits(), (-1.5f64).to_bits());
        let (_, rec) = b.take_sorted();
        assert_eq!(rec.len(), 1);
        assert_eq!(rec[0].iter, Some(3));
        assert_eq!(rec[0].value.to_bits(), (-1.5f64).to_bits());
    }

    #[test]
    fn task_buffer_metrics_go_live_at_append() {
        let (s, l) = handle();
        let mut step = EventBuf::default();
        step.set_live(l);
        let mut task = EventBuf::default();
        task.metric_in(Some(TaskKey(7)), None, "t", 2.0);
        assert!(
            s.0.lock().unwrap().is_empty(),
            "task buffer has no listener"
        );
        step.append(task);
        let got = s.0.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        let LiveEvent::Metric(m) = &got[0] else {
            panic!("not a metric: {got:?}");
        };
        assert_eq!((m.step.as_str(), m.name.as_str()), ("s1", "t"));
        assert_eq!(m.value.to_bits(), 2.0f64.to_bits());
    }

    #[test]
    fn live_event_round_trips_through_json() {
        let evs = [
            LiveEvent::StepBegin {
                step: "s1".into(),
                command: "place.global".into(),
            },
            phase(&["a", "b"], true),
            LiveEvent::Metric(Metric {
                step: "s1".into(),
                seq: 2,
                iter: Some(4),
                name: "hpwl".into(),
                value: 1.5,
            }),
        ];
        for e in evs {
            let s = serde_json::to_string(&e).unwrap();
            assert_eq!(serde_json::from_str::<LiveEvent>(&s).unwrap(), e, "{s}");
        }
        assert_eq!(
            serde_json::to_string(&phase(&["a"], false)).unwrap(),
            r#"{"kind":"phase","step":"s1","path":["a"],"begin":false}"#
        );
    }

    #[test]
    fn none_handle_does_nothing() {
        let l = Live::none();
        assert!(!l.is_listened());
        let _g = l.phase("anything");
        l.step_begin("x");
        assert_eq!(format!("{l:?}"), "Live { listened: false }");
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "not listed")]
    fn unlisted_phase_panics_in_debug() {
        let (_s, l) = handle();
        let _g = l.phase("zzz");
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "not listed")]
    fn unlisted_phase_panics_without_a_listener_too() {
        let l = Live::unlistened("s1".into(), PHASES);
        assert!(!l.is_listened());
        let _ok = l.phase("a");
        let _g = l.phase("zzz");
    }

    #[test]
    fn progress_is_sent_in_the_unit_of_the_phase_and_thinned() {
        let s = Arc::new(Sink::default());
        let l = Live::new(s.clone(), "s1".into(), PHASES).with_units(&[("a", "modules")]);
        let _a = l.phase("a");
        for done in 0..=1000 {
            l.progress(done, 1000);
        }
        let got: Vec<(u64, u64)> =
            s.0.lock()
                .unwrap()
                .iter()
                .filter_map(|e| match e {
                    LiveEvent::Progress {
                        unit, done, total, ..
                    } => {
                        assert_eq!(unit, "modules");
                        Some((*done, *total))
                    }
                    _ => None,
                })
                .collect();
        assert_eq!(got.first(), Some(&(0, 1000)));
        assert_eq!(got.last(), Some(&(1000, 1000)));
        assert!(got.len() <= 102, "{}", got.len());
        assert!(got.windows(2).all(|w| w[0].0 < w[1].0));
    }

    #[test]
    fn progress_with_a_zero_total_sends_nothing() {
        let s = Arc::new(Sink::default());
        let l = Live::new(s.clone(), "s1".into(), PHASES).with_units(&[("a", "modules")]);
        let _a = l.phase("a");
        l.progress(0, 0);
        assert!(
            !s.0.lock()
                .unwrap()
                .iter()
                .any(|e| matches!(e, LiveEvent::Progress { .. }))
        );
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "progress outside a phase with a unit")]
    fn progress_in_a_phase_without_a_unit_panics_in_debug() {
        let l = Live::unlistened("s1".into(), PHASES).with_units(&[("b", "modules")]);
        let _a = l.phase("a");
        l.progress(1, 2);
    }

    #[test]
    fn an_optional_phase_is_accepted() {
        let l = Live::unlistened("s1".into(), PHASES).with_optional(&["opt"]);
        let _a = l.phase("a");
        let _o = l.phase("opt");
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "not listed")]
    fn a_phase_in_neither_list_panics_with_an_optional_list() {
        let l = Live::unlistened("s1".into(), PHASES).with_optional(&["opt"]);
        let _g = l.phase("zzz");
    }

    #[test]
    fn unlistened_handle_sends_nothing_and_nests() {
        let l = Live::unlistened("s1".into(), PHASES);
        let mut b = EventBuf::default();
        b.set_live(l.clone());
        let _a = l.phase("a");
        b.metric(None, "m", 1.0);
        assert_eq!(b.take_sorted().1.len(), 1);
    }
}
