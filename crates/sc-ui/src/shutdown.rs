//! Owned worker completion after the native event loop, including error and unwind.
use crate::console::worker::ConsoleWorker;
use crate::session::managed::Managed;
use sc_view::error::{ErrorKind, ViewError};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

pub(crate) struct Worker {
    pub stop: Arc<AtomicBool>,
    pub thread: std::thread::JoinHandle<()>,
    role: Role,
    _console_credit: Option<Arc<sc_view::client::CallerCredit>>,
}
#[derive(PartialEq, Eq)]
enum Role {
    Process,
    Console,
}

/// Nonblocking registration for every local session created by one native loop.
/// Use the tracker supplied by `with_local_shutdown` when embedding local sessions.
#[derive(Clone, Default)]
pub struct SessionWorkers(Arc<Mutex<State>>);
#[derive(Default)]
struct State {
    closed: bool,
    workers: Vec<Worker>,
}
impl SessionWorkers {
    pub(crate) fn start(
        &self,
        start: impl FnOnce() -> Result<Managed, String>,
    ) -> Result<Managed, String> {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.closed {
            return Err("Local session lifetime has ended".into());
        }
        // The close check and registration enclose thread startup atomically.
        let mut managed = start()?;
        if let Some(thread) = managed.worker.take() {
            // Finished threads have already dropped their children and directories.
            state.workers.retain(|worker| !worker.thread.is_finished());
            state.workers.push(Worker {
                stop: managed.stop.clone(),
                thread,
                role: Role::Process,
                _console_credit: None,
            });
        }
        Ok(managed)
    }
    pub(crate) fn console_start_ready(&self) -> bool {
        self.0.try_lock().is_ok_and(|state| {
            !state.closed
                && !state
                    .workers
                    .iter()
                    .any(|worker| worker.role == Role::Console && !worker.thread.is_finished())
        })
    }
    pub(crate) fn start_console(
        &self,
        start: impl FnOnce() -> Result<ConsoleWorker, ViewError>,
    ) -> Result<ConsoleWorker, ViewError> {
        let mut state = self.0.try_lock().map_err(|_| {
            ViewError::new(
                ErrorKind::Busy,
                "a console parser is still active or finishing",
            )
        })?;
        if state.closed {
            return Err(ViewError::new(
                ErrorKind::Unavailable,
                "Local session lifetime has ended",
            ));
        }
        state.workers.retain(|worker| !worker.thread.is_finished());
        if state
            .workers
            .iter()
            .any(|worker| worker.role == Role::Console)
        {
            return Err(ViewError::new(
                ErrorKind::Busy,
                "a console parser is still active or finishing",
            ));
        }
        state.workers.try_reserve(1).map_err(|_| {
            ViewError::new(
                ErrorKind::ResourceExhausted,
                "console tracker allocation failed",
            )
        })?;
        let mut worker = start()?;
        if let Some(thread) = worker.thread.take() {
            state.workers.push(Worker {
                stop: worker.stop.clone(),
                thread,
                role: Role::Console,
                _console_credit: worker.stop_credit.take(),
            });
        }
        Ok(worker)
    }
}

struct Drain(SessionWorkers);
impl Drop for Drain {
    fn drop(&mut self) {
        let workers = {
            let mut state = self
                .0
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state.closed = true;
            std::mem::take(&mut state.workers)
        };
        // Signal every current, opening and retired owner before joining any of them.
        for worker in &workers {
            worker.stop.store(true, Ordering::Release);
        }
        for worker in &workers {
            worker.thread.thread().unpark();
        }
        for worker in workers {
            if worker.thread.join().is_err() {
                eprintln!("Checkpoint owner panicked during local shutdown");
            }
        }
    }
}

/// Run one native event loop, then drain all registered server and proxy workers.
/// Keep the app inside this closure so its UI lifetime ends before draining.
/// The closure's result or panic is preserved; cleanup failures go to stderr.
pub fn with_local_shutdown<T>(run: impl FnOnce(SessionWorkers) -> T) -> T {
    let drain = Drain(SessionWorkers::default());
    run(drain.0.clone())
}

#[cfg(test)]
#[allow(
    clippy::disallowed_methods,
    reason = "test deadlines bound runtime cleanup, outside design results"
)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    struct ReleaseGate {
        release: Arc<AtomicBool>,
        wake: std::thread::Thread,
    }
    impl Drop for ReleaseGate {
        fn drop(&mut self) {
            self.release.store(true, Ordering::Release);
            self.wake.unpark();
        }
    }
    fn test_console(started: Arc<AtomicBool>, release: Arc<AtomicBool>) -> ConsoleWorker {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn(move || {
            started.store(true, Ordering::Release);
            while !release.load(Ordering::Acquire) {
                std::thread::park();
            }
        });
        let wake = thread.thread().clone();
        ConsoleWorker {
            stop,
            thread: Some(thread),
            wake,
            stop_credit: None,
        }
    }
    #[test]
    fn console_replacement_waits_for_actual_worker_completion() {
        with_local_shutdown(|workers| {
            let entered = Arc::new(AtomicBool::new(false));
            let release = Arc::new(AtomicBool::new(false));
            let worker = workers
                .start_console(|| Ok(test_console(entered.clone(), release.clone())))
                .unwrap();
            let _release_on_unwind = ReleaseGate {
                release: release.clone(),
                wake: worker.wake.clone(),
            };
            let deadline = Instant::now() + Duration::from_secs(2);
            while !entered.load(Ordering::Acquire) {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            worker.stop.store(true, Ordering::Release);
            let mut starts = 0;
            for _ in 0..10 {
                assert!(!workers.clone().console_start_ready());
                let result = workers.clone().start_console(|| {
                    starts += 1;
                    Err(ViewError::new(ErrorKind::Internal, "must not start"))
                });
                let error = result.err().unwrap();
                assert_eq!(error.kind.code(), -32007);
                assert_eq!(
                    error.message,
                    "a console parser is still active or finishing"
                );
            }
            assert_eq!(starts, 0);
            assert_eq!(
                workers
                    .0
                    .lock()
                    .unwrap()
                    .workers
                    .iter()
                    .filter(|worker| worker.role == Role::Console && !worker.thread.is_finished())
                    .count(),
                1
            );
            let process = workers.start(|| {
                Managed::start(
                    "missing.sckpt".into(),
                    Some("/missing/sc".into()),
                    sc_view::limits::Limits::default(),
                )
            });
            assert!(
                process.is_ok(),
                "a retiring parser blocked process admission"
            );
            drop(process);
            release.store(true, Ordering::Release);
            worker.wake.unpark();
            while !workers.console_start_ready() {
                assert!(Instant::now() < deadline);
                std::thread::yield_now();
            }
            let replacement = workers
                .start_console(|| {
                    starts += 1;
                    Ok(test_console(
                        Arc::new(AtomicBool::new(false)),
                        Arc::new(AtomicBool::new(true)),
                    ))
                })
                .unwrap();
            assert_eq!(starts, 1);
            replacement.wake.unpark();
        });
    }
    #[test]
    fn console_closed_and_contended_registration_never_spawns() {
        let closed = with_local_shutdown(|workers| workers);
        let result = closed.start_console(|| panic!("closed admission spawned"));
        let error = result.err().unwrap();
        assert_eq!(error.kind, ErrorKind::Unavailable);
        assert_eq!(error.message, "Local session lifetime has ended");
        assert!(!closed.console_start_ready());
        with_local_shutdown(|workers| {
            let lock = workers.0.lock().unwrap();
            assert!(!workers.console_start_ready());
            let error = workers
                .start_console(|| panic!("contended admission spawned"))
                .err()
                .unwrap();
            assert_eq!(error.kind.code(), -32007);
            drop(lock);
            let error = workers
                .start_console(|| {
                    Err(ViewError::new(
                        ErrorKind::Unavailable,
                        "test startup refusal",
                    ))
                })
                .err()
                .unwrap();
            assert_eq!(error.message, "test startup refusal");
            assert!(workers.console_start_ready());
        });
    }
    #[test]
    fn console_busy_cancel_and_shutdown_keep_one_worker() {
        for unwind in [false, true] {
            let finished = Arc::new(AtomicBool::new(false));
            let done = finished.clone();
            let result = std::panic::catch_unwind(|| {
                with_local_shutdown(|workers| {
                    let stop = Arc::new(AtomicBool::new(false));
                    let flag = stop.clone();
                    let thread = std::thread::spawn(move || {
                        while !flag.load(Ordering::Acquire) {
                            std::thread::park();
                        }
                        done.store(true, Ordering::Release);
                    });
                    let wake = thread.thread().clone();
                    workers
                        .start_console(|| {
                            Ok(ConsoleWorker {
                                stop,
                                thread: Some(thread),
                                wake,
                                stop_credit: None,
                            })
                        })
                        .unwrap();
                    assert!(!unwind, "outer test unwind");
                    Err::<(), _>("outer error")
                })
            });
            assert_eq!(result.is_err(), unwind);
            if !unwind {
                assert_eq!(result.unwrap(), Err("outer error"));
            }
            assert!(
                finished.load(Ordering::Acquire),
                "post-loop completion returned before real parser thread"
            );
        }
    }
    #[test]
    fn escaped_tracker_refuses_new_sessions_after_event_loop_shutdown() {
        let workers = with_local_shutdown(|workers| workers);
        let result = crate::Session::open_tracked(
            "missing.sckpt".into(),
            Some("/missing/sc-companion".into()),
            &workers,
        );
        let error = match result {
            Err(error) => Some(error),
            Ok(session) => {
                let finished = session.shutdown_observer();
                drop(session);
                let deadline = Instant::now() + Duration::from_secs(2);
                while !finished.load(Ordering::Acquire) {
                    assert!(Instant::now() < deadline);
                    std::thread::yield_now();
                }
                None
            }
        };
        assert_eq!(error.as_deref(), Some("Local session lifetime has ended"));
    }
    #[test]
    fn repeated_failed_opens_release_retired_worker_ownership() {
        with_local_shutdown(|workers| {
            for _ in 0..32 {
                let session = crate::Session::open_tracked(
                    "missing.sckpt".into(),
                    Some("/missing/sc-companion".into()),
                    &workers,
                )
                .unwrap();
                let finished = session.shutdown_observer();
                drop(session);
                let deadline = Instant::now() + Duration::from_secs(2);
                while !finished.load(Ordering::Acquire) {
                    assert!(Instant::now() < deadline, "failed owner did not finish");
                    std::thread::yield_now();
                }
                // is_finished follows the closure's final return, just after the observer.
                while workers
                    .0
                    .lock()
                    .unwrap()
                    .workers
                    .iter()
                    .any(|worker| !worker.thread.is_finished())
                {
                    assert!(
                        Instant::now() < deadline,
                        "finished owner thread did not exit"
                    );
                    std::thread::yield_now();
                }
                assert_eq!(
                    workers.0.lock().unwrap().workers.len(),
                    1,
                    "retired workers accumulated over repeated opens"
                );
            }
        });
    }
}
