//! What finds an answer for `fc-equiv` and is not trusted: the pairs of registers by name, the record
//! of synthesis, the random simulation and the bounded search for traces.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod bmc;
pub mod candidate;
pub mod names;
pub mod record;
pub mod regpair;
pub mod sat;
pub mod simulate;

pub use craft_model_aig as aig;

use std::time::Duration;

/// The limits of one search.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SearchBudget {
    /// The most conflicts a SAT call may use, or `None` for no limit.
    pub conflicts: Option<u64>,
    /// The work the whole search may do, in kernel work units (`Job::charge`: every solver
    /// call costs one unit plus its conflicts). It decides where a search stops, so the same
    /// input gives the same result on every machine, at every load and thread count.
    pub work: u64,
    /// A wall-clock guard against hangs for the whole run (`equiv.time_s`), never part of a
    /// decision and no budget: it only cuts a run that the work budget did not bound in the
    /// time the caller can wait. A result that depends on it depends on the host.
    pub backstop: Duration,
}

/// Why a search stopped without an answer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchStop {
    /// The conflict limit was used.
    Conflicts,
    /// The work budget of the search was used (`SearchBudget::work`).
    Work,
    /// The wall-clock hang guard passed (`SearchBudget::backstop`). It is no budget.
    Time,
    /// The caller cancelled the job.
    Cancelled,
}

/// The test seam that makes every solver call of the current thread slower, to show that a
/// result does not depend on wall time.
#[cfg(test)]
pub(crate) mod slowdown {
    use std::cell::Cell;
    use std::time::Duration;

    thread_local! {
        static DELAY: Cell<Duration> = const { Cell::new(Duration::ZERO) };
    }

    /// Sets the delay before each solver call of this thread.
    pub(crate) fn set(d: Duration) {
        DELAY.with(|c| c.set(d));
    }

    /// Sleeps for the delay.
    #[allow(clippy::disallowed_methods, reason = "the seam is a sleep")]
    pub(crate) fn apply() {
        let d = DELAY.with(Cell::get);
        if !d.is_zero() {
            std::thread::sleep(d);
        }
    }
}
