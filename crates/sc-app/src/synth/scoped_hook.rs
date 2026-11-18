//! A test hook of the scoped map: when set, the first splice of each wave loses the
//! connections of its first new gate before the region check reads the netlist, so a test can
//! make `check_region` fail inside the command. Off in every run but such a test; one relaxed
//! load per wave.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

static CORRUPT: AtomicBool = AtomicBool::new(false);
/// The first round (counted from 1) in which the hook acts; 0 is every round.
static FROM_ROUND: AtomicU32 = AtomicU32::new(0);
/// The rounds started since the hook was set.
static ROUND: AtomicU32 = AtomicU32::new(0);

/// Sets or clears the hook (process-wide); it acts in every round.
pub fn corrupt_next_splice(on: bool) {
    FROM_ROUND.store(0, Ordering::Relaxed);
    ROUND.store(0, Ordering::Relaxed);
    CORRUPT.store(on, Ordering::Relaxed);
}

/// Sets the hook to act from round `round` of a loop of rounds (counted from 1).
pub fn corrupt_from_round(round: u32) {
    FROM_ROUND.store(round, Ordering::Relaxed);
    ROUND.store(0, Ordering::Relaxed);
    CORRUPT.store(true, Ordering::Relaxed);
}

/// A round starts.
pub(crate) fn begin_round() {
    ROUND.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn armed() -> bool {
    CORRUPT.load(Ordering::Relaxed)
        && ROUND.load(Ordering::Relaxed) >= FROM_ROUND.load(Ordering::Relaxed)
}
