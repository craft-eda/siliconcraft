//! Waiting in tests for what the served view publishes. The threads of the session and the fetch
//! threads call the repaint callback of the window whenever an answer or a tile arrives; a test
//! gives them [`repaint`] and waits on that event in [`until`]. The only limit is a hang guard of
//! minutes, reported as a hang: how long an answer takes under load is never a result.

use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// The count of arrivals since the process started, with the wake-up of its waiters.
static ARRIVALS: (Mutex<u64>, Condvar) = (Mutex::new(0), Condvar::new());

/// One wait for an arrival.
const TICK: Duration = Duration::from_millis(20);

/// The hang guard: the number of waits of [`TICK`] in a row with no arrival (at least 300 s; a
/// loaded box only makes each wait longer). Counted, not read from a clock.
const HANG_TICKS: u32 = 15_000;

fn count() -> std::sync::MutexGuard<'static, u64> {
    ARRIVALS
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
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
    let mut idle = 0u32;
    loop {
        let seen = *count();
        if let Some(v) = step() {
            return v;
        }
        assert!(
            idle < HANG_TICKS,
            "hang: no {what} after {HANG_TICKS} waits of {} ms with no arrival (the served view \
             stopped answering)",
            TICK.as_millis()
        );
        let n = count();
        if *n == seen {
            let (n, _) = ARRIVALS
                .1
                .wait_timeout(n, TICK)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            idle = if *n == seen { idle + 1 } else { 0 };
        } else {
            idle = 0;
        }
    }
}
