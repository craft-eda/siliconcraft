//! The jobs of one view: the timer and the rule check of each scope (`sc_app::served::JobKey`),
//! each built once in a background thread when a request first asks for it, with its state in
//! the analysis-state model of the viewer (not run, running, ready, failed, unavailable). One
//! state machine serves every kind of job; what a kind builds and what its ready state adds are
//! in `sc_app::served`.
//!
//! The build runs on its own thread, never on a rayon worker and never on a thread a request
//! waits on: a request that finds no model answers with the state at once. A content id switch,
//! a dropped view and `POST /v1/{cid}/job/{key}/cancel` cancel the build through its job; a
//! cancelled build is `failed` with the short reason `cancelled` until a `rerun`. A thread that
//! finishes after its slot was cancelled or replaced drops its result (the generation differs).
//! `rerun` starts a new build after a failure, a cancel or a lost model; of a ready job it is a
//! no-op that answers `ready` (the content of a view never changes, so neither can the result).
//!
//! Memory bound: one model per job of a view (the timer and three rule checks) and two views at
//! most, plus a build that was cancelled and has not seen it yet. A new build of a job first joins
//! the thread of the build before it, so the builds of one job never run at the same time. A view
//! that stops being current is retired: its running builds are cancelled and no new one starts;
//! its finished models stay until the view is dropped.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use craft_cmd_base::served::{BuildError, ServedModel};
use craft_db::Snapshot;
use craft_kernel::Job;
use sc_app::served::JobKey;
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
        model: Arc<dyn ServedModel>,
        /// The build that made the model (the generation of the slot), named by the layers that
        /// are made from it.
        build: u64,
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
    key: JobKey,
    slot: Mutex<Slot>,
    /// Counts the builds started, so a thread that was cancelled cannot write its result.
    generation: Mutex<u64>,
    /// The thread of the last build; the next build waits for it.
    last: Mutex<Option<JoinHandle<()>>>,
    /// The view is not the current one any more.
    retired: AtomicBool,
    /// The knobs of the view (the timer is built with them).
    knobs: Arc<craft_api::knob::KnobValues>,
}

/// One job of one view and its state.
pub(crate) struct ServedJob {
    inner: Arc<Inner>,
    /// The design version the state reports: the epoch of the view.
    version: u64,
}

/// What a request finds: the model, or the state to answer with.
pub(crate) enum Found {
    Ready(Arc<dyn ServedModel>),
    /// The state, and whether the build is on its way (`202`) or cannot finish (`409`).
    State(Value, bool),
}

impl ServedJob {
    pub(crate) fn new(key: JobKey, version: u64, knobs: Arc<craft_api::knob::KnobValues>) -> Self {
        Self {
            inner: Arc::new(Inner {
                key,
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
        let what = self.inner.key.what();
        match &*lock(&self.inner.slot) {
            Slot::Ready { model, .. } if model.lost().is_some() => {
                let lost = model.lost().unwrap_or_else(|| unreachable!("checked"));
                json!({
                    "state": "failed",
                    "code": lost.code.as_str(),
                    "short": "lost",
                    "line": lost.line,
                })
            }
            Slot::NotRun if self.inner.retired.load(Ordering::SeqCst) => json!({
                "state": "failed",
                "code": null,
                "short": "superseded",
                "line": format!("the content id is not the current one, so no {what} is built for it"),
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
                model,
                build,
            } => {
                let mut v = json!({
                    "state": "ready",
                    "build": build,
                    "version": self.version,
                    "age_secs": made.elapsed().as_secs_f64(),
                    "build_secs": build_secs,
                });
                if let Some(m) = v.as_object_mut() {
                    m.extend(model.ready_fields());
                }
                v
            }
            Slot::Failed { code, short, line } => {
                json!({"state": "failed", "code": code, "short": short, "line": line})
            }
            Slot::Unavailable { code, short, line } => {
                json!({"state": "unavailable", "code": code, "short": short, "line": line})
            }
        }
    }

    /// The model, starting the build if none has run.
    pub(crate) fn ensure(&self, snapshot: &Arc<Snapshot>) -> Found {
        self.start(snapshot, false);
        let model = self.peek();
        if let Some(m) = model {
            return Found::Ready(m);
        }
        let state = self.state();
        let in_flight = matches!(state["state"].as_str(), Some("running" | "not_run"));
        Found::State(state, in_flight)
    }

    /// The model if it is ready; starts nothing.
    pub(crate) fn peek(&self) -> Option<Arc<dyn ServedModel>> {
        self.peek_build().map(|(_, m)| m)
    }

    /// The model and the number of its build, if it is ready; starts nothing.
    pub(crate) fn peek_build(&self) -> Option<(u64, Arc<dyn ServedModel>)> {
        match &*lock(&self.inner.slot) {
            Slot::Ready { model, build, .. } if model.lost().is_none() => {
                Some((*build, Arc::clone(model)))
            }
            _ => None,
        }
    }

    /// Starts a build when the slot is empty, or with `rerun` also after a failure or a cancel
    /// and over a lost model. A ready model stays: the content of a view never changes.
    pub(crate) fn start(&self, snapshot: &Arc<Snapshot>, rerun: bool) {
        let (generation, job) = {
            let mut slot = lock(&self.inner.slot);
            if self.inner.retired.load(Ordering::SeqCst) {
                return;
            }
            let startable = match &*slot {
                Slot::NotRun => true,
                Slot::Failed { .. } => rerun,
                // A view is immutable, so a ready model is the answer for good; only a lost one
                // is built again.
                Slot::Ready { model, .. } => rerun && model.lost().is_some(),
                Slot::Running { .. } | Slot::Unavailable { .. } => false,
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
        let what = self.inner.key.what();
        let spawned = std::thread::Builder::new()
            .name("served-job".into())
            .spawn(move || {
                // One build of a job at a time: a cancelled one ends at its next poll.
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
                    gate::maybe_panic(inner.key);
                    inner.key.build(&snap, &inner.knobs, &job, &step)
                }));
                #[cfg(feature = "testing")]
                gate::wait_point(inner.key);
                let next = match built {
                    Ok(Ok(model)) => {
                        #[cfg(feature = "testing")]
                        gate::remember(&model);
                        Slot::Ready {
                            model,
                            build: generation,
                            made: Clock::now(),
                            build_secs: started.elapsed().as_secs_f64(),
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
                    Ok(Err(BuildError::Cancelled)) => cancelled(what),
                    Err(_) => Slot::Failed {
                        code: None,
                        short: "internal".to_owned(),
                        line: format!("the {what} build panicked"),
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
                    line: format!("the {what} build thread could not start"),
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
            *slot = cancelled(self.inner.key.what());
            true
        } else {
            false
        }
    }

    /// The view stopped being the current one: cancels a running build and starts none later.
    pub(crate) fn retire(&self) {
        self.inner.retired.store(true, Ordering::SeqCst);
        self.cancel();
    }
}

fn cancelled(what: &str) -> Slot {
    Slot::Failed {
        code: None,
        short: "cancelled".to_owned(),
        line: format!("the {what} build was cancelled"),
    }
}

impl Drop for ServedJob {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// The jobs of one view, one per key.
pub(crate) struct Jobs(Vec<(JobKey, ServedJob)>);

impl Jobs {
    pub(crate) fn new(version: u64, knobs: &Arc<craft_api::knob::KnobValues>) -> Self {
        Jobs(
            JobKey::ALL
                .into_iter()
                .map(|k| (k, ServedJob::new(k, version, Arc::clone(knobs))))
                .collect(),
        )
    }

    /// The job of `key`.
    pub(crate) fn get(&self, key: JobKey) -> &ServedJob {
        match self.0.iter().find(|(k, _)| *k == key) {
            Some((_, j)) => j,
            None => unreachable!("a view has a job of every key"),
        }
    }

    /// The models that are ready, by key text.
    pub(crate) fn ready(&self) -> Vec<(String, Arc<dyn ServedModel>)> {
        self.0
            .iter()
            .filter_map(|(k, j)| j.peek().map(|m| (k.text(), m)))
            .collect()
    }

    /// Retires every job of the view.
    pub(crate) fn retire(&self) {
        for (_, j) in &self.0 {
            j.retire();
        }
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
    #[doc(hidden)]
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
    #[doc(hidden)]
    pub fn panic_next() {
        PANIC.store(true, Ordering::SeqCst);
    }

    pub(super) fn maybe_panic(key: sc_app::served::JobKey) {
        if key == sc_app::served::JobKey::Timing {
            assert!(!PANIC.swap(false, Ordering::SeqCst), "injected build panic");
        }
    }

    /// The gate holds the builds of the timer only.
    pub(super) fn wait_point(key: sc_app::served::JobKey) {
        if key == sc_app::served::JobKey::Timing && ARMED.load(Ordering::SeqCst) {
            let ticket = REACHED.fetch_add(1, Ordering::SeqCst) + 1;
            while ARMED.load(Ordering::SeqCst) && RELEASED.load(Ordering::SeqCst) < ticket {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    pub(super) fn remember(m: &Arc<dyn craft_cmd_base::served::ServedModel>) {
        if let Ok(t) = Arc::clone(m).into_any().downcast::<TimerModel>() {
            *crate::hub::lock(&MODEL) = Some(t);
        }
    }

    /// A request panics while it holds the timer of the last finished build.
    ///
    /// # Panics
    /// When no build has finished.
    #[doc(hidden)]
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
    #[doc(hidden)]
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
