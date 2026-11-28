//! Waiting in tests for what the served view publishes. The threads of the session and the fetch
//! threads call the repaint callback of the window whenever an answer or a tile arrives; a test
//! gives them [`repaint`] and waits on that event in [`until`]. The only limit is a hang guard of
//! minutes, reported as a hang: how long an answer takes under load is never a result.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// The count of arrivals since the process started, with the wake-up of its waiters.
static ARRIVALS: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());

/// The longest a test waits for one answer before it reports a hang.
const HANG_GUARD: Duration = Duration::from_secs(300);

fn count() -> std::sync::MutexGuard<'static, u64> {
    ARRIVALS.0.lock().unwrap_or_else(|e| e.into_inner())
}

/// A repaint callback that wakes the waiters of [`until`].
pub(crate) fn repaint() -> Arc<dyn Fn() + Send + Sync> {
    Arc::new(|| {
        *count() += 1;
        ARRIVALS.1.notify_all();
    })
}

/// Calls `step` until it gives a value: once after every arrival (and at least every 20 ms, for
/// the work that is driven by the caller's own clock). Panics with a hang report after the guard.
pub(crate) fn until<T>(what: &str, mut step: impl FnMut() -> Option<T>) -> T {
    let start = Instant::now();
    loop {
        let seen = *count();
        if let Some(v) = step() {
            return v;
        }
        assert!(
            start.elapsed() < HANG_GUARD,
            "hang: no {what} within {} s (the served view stopped answering)",
            HANG_GUARD.as_secs()
        );
        let n = count();
        if *n == seen {
            let _ = ARRIVALS.1.wait_timeout(n, Duration::from_millis(20));
        }
    }
}
