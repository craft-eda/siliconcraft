//! A test hook of the scoped map: when set, the first splice of each wave loses the
//! connections of its first new gate before the region check reads the netlist, so a test can
//! make `check_region` fail inside the command. Off in every run but such a test; one relaxed
//! load per wave.

use std::sync::atomic::{AtomicBool, Ordering};

static CORRUPT: AtomicBool = AtomicBool::new(false);

/// Sets or clears the hook (process-wide).
pub fn corrupt_next_splice(on: bool) {
    CORRUPT.store(on, Ordering::Relaxed);
}

pub(super) fn armed() -> bool {
    CORRUPT.load(Ordering::Relaxed)
}
