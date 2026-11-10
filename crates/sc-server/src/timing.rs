//! The timer of one view: built once in a background thread when a timing route first asks for
//! it, with its state in the analysis-state model of the viewer (not run, running, ready, failed,
//! unavailable).
//!
//! The build runs on its own thread, never on a rayon worker and never on a thread a request
//! waits on: a request that finds no timer answers with the state at once. A content id switch,
//! a dropped view and `POST .../timing/cancel` cancel the build through its job; a cancelled
//! build is `failed` with the short reason `cancelled` until a `rerun`. A thread that finishes
//! after its slot was cancelled or replaced drops its result (the generation differs). The
//! timer is shared by the requests of its view, each walking its paths behind the timer's own
//! mutex, so one view holds one timer and the memory is that of one build.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex};

use sc_app::served_timing::{self, BuildError, TimerModel};
use sc_db::Snapshot;
use sc_kernel::Job;
use serde_json::{Value, json};

use crate::hub::{Clock, lock};

enum Slot {
    NotRun,
    Running {
        generation: u64,
        started: Clock,
        step: String,
        job: Job,
    },
    Ready {
        model: Arc<TimerModel>,
        made: Clock,
        build_secs: f64,
    },
    Failed {
        code: Option<String>,
        short: String,
        line: String,
    },
    Unavailable {
        code: Option<String>,
        short: String,
        line: String,
    },
}

struct Inner {
    slot: Mutex<Slot>,
    /// Counts the builds started, so a thread that was cancelled cannot write its result.
    generation: Mutex<u64>,
}

/// The timer of one view and its state.
pub(crate) struct ViewTiming {
    inner: Arc<Inner>,
    /// The design version the state reports: the epoch of the view.
    version: u64,
}

/// What a timing route finds: the timer, or the state to answer with.
pub(crate) enum Found {
    Ready(Arc<TimerModel>),
    /// The state, and whether the build is on its way (`202`) or cannot finish (`409`).
    State(Value, bool),
}

impl ViewTiming {
    pub(crate) fn new(version: u64) -> Self {
        Self {
            inner: Arc::new(Inner {
                slot: Mutex::new(Slot::NotRun),
                generation: Mutex::new(0),
            }),
            version,
        }
    }

    /// The state as the viewer shows it.
    pub(crate) fn state(&self) -> Value {
        match &*lock(&self.inner.slot) {
            Slot::NotRun => json!({"state": "not_run"}),
            Slot::Running {
                started, step, job, ..
            } => {
                let p = job.progress();
                #[allow(
                    clippy::cast_precision_loss,
                    reason = "a fraction of work units for display"
                )]
                let fraction = (p.total > 0).then(|| (p.done as f64 / p.total as f64).min(1.0));
                json!({
                    "state": "running",
                    "step": step,
                    "elapsed_secs": started.elapsed().as_secs_f64(),
                    "fraction": fraction,
                    "cancellable": true,
                })
            }
            Slot::Ready {
                made, build_secs, ..
            } => json!({
                "state": "ready",
                "version": self.version,
                "age_secs": made.elapsed().as_secs_f64(),
                "build_secs": build_secs,
            }),
            Slot::Failed { code, short, line } => {
                json!({"state": "failed", "code": code, "short": short, "line": line})
            }
            Slot::Unavailable { code, short, line } => {
                json!({"state": "unavailable", "code": code, "short": short, "line": line})
            }
        }
    }

    /// The timer, starting the build if none has run.
    pub(crate) fn ensure(&self, snapshot: &Arc<Snapshot>) -> Found {
        self.start(snapshot, false);
        self.found()
    }

    fn found(&self) -> Found {
        let model = match &*lock(&self.inner.slot) {
            Slot::Ready { model, .. } => Some(Arc::clone(model)),
            _ => None,
        };
        if let Some(m) = model {
            return Found::Ready(m);
        }
        let state = self.state();
        let in_flight = matches!(state["state"].as_str(), Some("running" | "not_run"));
        Found::State(state, in_flight)
    }

    /// Starts a build when the slot is empty, or with `retry` also after a failure.
    pub(crate) fn start(&self, snapshot: &Arc<Snapshot>, retry: bool) {
        let (generation, job) = {
            let mut slot = lock(&self.inner.slot);
            let startable = match &*slot {
                Slot::NotRun => true,
                Slot::Failed { .. } => retry,
                _ => false,
            };
            if !startable {
                return;
            }
            let mut g = lock(&self.inner.generation);
            *g += 1;
            let job = Job::default();
            *slot = Slot::Running {
                generation: *g,
                started: Clock::now(),
                step: "Starting".to_owned(),
                job: job.clone(),
            };
            (*g, job)
        };
        let inner = Arc::clone(&self.inner);
        let snap = Arc::clone(snapshot);
        let spawned = std::thread::Builder::new()
            .name("timing-build".into())
            .spawn(move || {
                let started = Clock::now();
                let step = |name: &str| {
                    if let Slot::Running {
                        generation: g,
                        step,
                        ..
                    } = &mut *lock(&inner.slot)
                        && *g == generation
                    {
                        name.clone_into(step);
                    }
                };
                let built = catch_unwind(AssertUnwindSafe(|| {
                    served_timing::build(&snap, &job, &step)
                }));
                let next = match built {
                    Ok(Ok(model)) => Slot::Ready {
                        model: Arc::new(model),
                        made: Clock::now(),
                        build_secs: started.elapsed().as_secs_f64(),
                    },
                    Ok(Err(BuildError::Unavailable(d))) => Slot::Unavailable {
                        code: Some(d.code().as_str().to_owned()),
                        short: d.code().as_str().to_owned(),
                        line: d.message.clone(),
                    },
                    Ok(Err(BuildError::Failed(d))) => Slot::Failed {
                        code: Some(d.code().as_str().to_owned()),
                        short: d.code().as_str().to_owned(),
                        line: d.message.clone(),
                    },
                    Ok(Err(BuildError::Cancelled)) => cancelled(),
                    Err(_) => Slot::Failed {
                        code: None,
                        short: "internal".to_owned(),
                        line: "the timer build panicked".to_owned(),
                    },
                };
                let mut slot = lock(&inner.slot);
                if matches!(&*slot, Slot::Running { generation: g, .. } if *g == generation) {
                    *slot = next;
                }
            });
        if spawned.is_err() {
            *lock(&self.inner.slot) = Slot::Failed {
                code: None,
                short: "internal".to_owned(),
                line: "the timer build thread could not start".to_owned(),
            };
        }
    }

    /// Cancels a build that is on its way; any other state stays as it is. Returns whether a
    /// build was cancelled.
    pub(crate) fn cancel(&self) -> bool {
        let mut slot = lock(&self.inner.slot);
        if let Slot::Running { job, .. } = &*slot {
            job.cancel();
            *slot = cancelled();
            true
        } else {
            false
        }
    }
}

fn cancelled() -> Slot {
    Slot::Failed {
        code: None,
        short: "cancelled".to_owned(),
        line: "the timer build was cancelled".to_owned(),
    }
}

impl Drop for ViewTiming {
    fn drop(&mut self) {
        self.cancel();
    }
}
