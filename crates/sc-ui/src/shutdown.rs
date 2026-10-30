//! Owned worker completion after the native event loop, including error and unwind.
use crate::session::managed::Managed;
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

pub(crate) struct Worker {
    pub stop: Arc<AtomicBool>,
    pub thread: std::thread::JoinHandle<()>,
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
            });
        }
        Ok(managed)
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
