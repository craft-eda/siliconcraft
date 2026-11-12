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
//! mutex (a request that finds it taken is refused as busy).
//!
//! Memory bound: one timer per view and two views at most, so two timers, plus a build that was
//! cancelled and has not seen it yet. A new build first joins the thread of the build before it,
//! so builds never run at the same time. A view that stops being current is retired: its running
//! build is cancelled and a view that never started one never does; its finished timer stays
//! until the view is dropped.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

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
        /// The build that made the model (the generation of the slot), named by the layers that
        /// are made from the timer.
        build: u64,
        made: Clock,
        build_secs: f64,
        wire_model: String,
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
    /// The thread of the last build; the next build waits for it.
    last: Mutex<Option<JoinHandle<()>>>,
    /// The view is not the current one any more.
    retired: AtomicBool,
    /// The knobs the timer of the view is built with.
    knobs: Arc<sc_api::knob::KnobValues>,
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
    pub(crate) fn new(version: u64, knobs: Arc<sc_api::knob::KnobValues>) -> Self {
        Self {
            inner: Arc::new(Inner {
                slot: Mutex::new(Slot::NotRun),
                generation: Mutex::new(0),
                last: Mutex::new(None),
                retired: AtomicBool::new(false),
                knobs,
            }),
            version,
        }
    }

    /// The state as the viewer shows it.
    pub(crate) fn state(&self) -> Value {
        match &*lock(&self.inner.slot) {
            Slot::Ready { model, .. } if model.poisoned() => json!({
                "state": "failed",
                "code": sc_app::codes::SERVED_TIMER_LOST.as_str(),
                "short": "lost",
                "line": "a request panicked while it used the timer, so the timer was dropped; run it again",
            }),
            Slot::NotRun if self.inner.retired.load(Ordering::SeqCst) => json!({
                "state": "failed",
                "code": null,
                "short": "superseded",
                "line": "the content id is not the current one, so no timer is built for it",
            }),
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
                made,
                build_secs,
                wire_model,
                model,
                build,
            } => json!({
                "state": "ready",
                "build": build,
                "wire_model": wire_model,
                "knobs": model.knobs(),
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

    /// The timer if it is ready; starts nothing.
    pub(crate) fn peek(&self) -> Option<Arc<TimerModel>> {
        match &*lock(&self.inner.slot) {
            Slot::Ready { model, .. } if !model.poisoned() => Some(Arc::clone(model)),
            _ => None,
        }
    }

    /// The timer and the number of its build, if it is ready; starts nothing.
    pub(crate) fn peek_build(&self) -> Option<(u64, Arc<TimerModel>)> {
        match &*lock(&self.inner.slot) {
            Slot::Ready { model, build, .. } if !model.poisoned() => {
                Some((*build, Arc::clone(model)))
            }
            _ => None,
        }
    }

    fn found(&self) -> Found {
        let model = match &*lock(&self.inner.slot) {
            Slot::Ready { model, .. } if !model.poisoned() => Some(Arc::clone(model)),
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
            if self.inner.retired.load(Ordering::SeqCst) {
                return;
            }
            let startable = match &*slot {
                Slot::NotRun => true,
                Slot::Failed { .. } => retry,
                Slot::Ready { model, .. } => retry && model.poisoned(),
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
        let before = lock(&self.inner.last).take();
        let spawned = std::thread::Builder::new()
            .name("timing-build".into())
            .spawn(move || {
                // One build at a time: a cancelled one ends at its next poll.
                if let Some(b) = before {
                    let _ = b.join();
                }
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
                    #[cfg(feature = "testing")]
                    gate::maybe_panic();
                    served_timing::build(&snap, &inner.knobs, &job, &step)
                }));
                #[cfg(feature = "testing")]
                gate::wait_point();
                let next = match built {
                    Ok(Ok(model)) => {
                        let wire_model = model.wire_model().to_owned();
                        let model = Arc::new(model);
                        #[cfg(feature = "testing")]
                        gate::remember(&model);
                        Slot::Ready {
                            model,
                            build: generation,
                            made: Clock::now(),
                            build_secs: started.elapsed().as_secs_f64(),
                            wire_model,
                        }
                    }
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
        match spawned {
            Ok(h) => *lock(&self.inner.last) = Some(h),
            Err(_) => {
                *lock(&self.inner.slot) = Slot::Failed {
                    code: None,
                    short: "internal".to_owned(),
                    line: "the timer build thread could not start".to_owned(),
                };
            }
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

impl ViewTiming {
    /// The view stopped being the current one: cancels a running build and starts none later.
    pub(crate) fn retire(&self) {
        self.inner.retired.store(true, Ordering::SeqCst);
        self.cancel();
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

/// Hooks for the tests of the build: a gate the build thread waits at after it has built and
/// before it writes its result, a panic on the next build, and a hold of the timer mutex.
#[cfg(feature = "testing")]
#[allow(clippy::expect_used, reason = "test hooks")]
pub mod gate {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, mpsc};
    use std::time::Duration;

    use sc_app::served_timing::TimerModel;

    static ARMED: AtomicBool = AtomicBool::new(false);
    static REACHED: AtomicUsize = AtomicUsize::new(0);
    static RELEASED: AtomicUsize = AtomicUsize::new(0);
    static PANIC: AtomicBool = AtomicBool::new(false);
    static MODEL: Mutex<Option<Arc<TimerModel>>> = Mutex::new(None);

    /// Makes every build thread wait at the gate until a release lets it pass.
    pub fn arm() {
        REACHED.store(0, Ordering::SeqCst);
        RELEASED.store(0, Ordering::SeqCst);
        ARMED.store(true, Ordering::SeqCst);
    }

    /// Opens the gate for good.
    pub fn disarm() {
        ARMED.store(false, Ordering::SeqCst);
    }

    /// The build threads that have reached the gate.
    pub fn reached() -> usize {
        REACHED.load(Ordering::SeqCst)
    }

    /// Lets `n` more waiting threads pass, in the order they arrived.
    pub fn release(n: usize) {
        RELEASED.fetch_add(n, Ordering::SeqCst);
    }

    /// The next build panics.
    pub fn panic_next() {
        PANIC.store(true, Ordering::SeqCst);
    }

    pub(super) fn maybe_panic() {
        assert!(!PANIC.swap(false, Ordering::SeqCst), "injected build panic");
    }

    pub(super) fn wait_point() {
        if ARMED.load(Ordering::SeqCst) {
            let ticket = REACHED.fetch_add(1, Ordering::SeqCst) + 1;
            while ARMED.load(Ordering::SeqCst) && RELEASED.load(Ordering::SeqCst) < ticket {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    pub(super) fn remember(m: &Arc<TimerModel>) {
        *crate::hub::lock(&MODEL) = Some(Arc::clone(m));
    }

    /// A request panics while it holds the timer of the last finished build.
    ///
    /// # Panics
    /// When no build has finished.
    pub fn panic_while_leased() {
        let model = crate::hub::lock(&MODEL).clone().expect("a finished timer");
        let _ = std::thread::Builder::new()
            .name("timing-panic".into())
            .spawn(move || model.while_locked(|| panic!("injected panic in a lease")))
            .expect("the thread starts")
            .join();
    }

    /// The timer mutex of the last finished build, held until dropped.
    pub struct Hold {
        release: Option<mpsc::Sender<()>>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    /// Holds the timer mutex of the last finished build.
    ///
    /// # Panics
    /// When no build has finished.
    #[must_use]
    pub fn hold_timer() -> Hold {
        let model = crate::hub::lock(&MODEL).clone().expect("a finished timer");
        let (tx, rx) = mpsc::channel::<()>();
        let (locked_tx, locked) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("timing-hold".into())
            .spawn(move || {
                model.while_locked(|| {
                    let _ = locked_tx.send(());
                    let _ = rx.recv();
                });
            })
            .expect("the hold thread starts");
        locked.recv().expect("the hold started");
        Hold {
            release: Some(tx),
            thread: Some(thread),
        }
    }

    impl Drop for Hold {
        fn drop(&mut self) {
            drop(self.release.take());
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }
}
