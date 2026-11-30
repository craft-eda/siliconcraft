//! Test faults of the design-rule edit. All are off in a normal build. With the feature
//! `testing` a test arms one for the calling thread; the guard it gets ends the fault when it is
//! dropped, also on a panic. A thread that arms nothing never sees the fault of another, so the
//! result of a command does not depend on what else runs in the process. A command that runs on
//! a pool thread (`sc_kernel::run_at`) is armed inside the closure.

#[cfg(feature = "testing")]
use std::cell::Cell;

#[cfg(feature = "testing")]
thread_local! {
    static SKIP_LAST_MOVE: Cell<bool> = const { Cell::new(false) };
}

/// Whether [`crate::edit::apply`] leaves out the last pin move of each plan, so a load stays on
/// the net of the old driver while its buffer is in the netlist.
#[must_use]
pub fn skip_last_move() -> bool {
    #[cfg(feature = "testing")]
    {
        SKIP_LAST_MOVE.with(Cell::get)
    }
    #[cfg(not(feature = "testing"))]
    false
}

/// The fault of a thread as it was before a test armed one; dropping it puts it back.
#[cfg(feature = "testing")]
#[must_use = "the fault ends when the guard is dropped"]
pub struct Armed {
    before: bool,
}

#[cfg(feature = "testing")]
impl Drop for Armed {
    fn drop(&mut self) {
        SKIP_LAST_MOVE.with(|s| s.set(self.before));
    }
}

/// `apply` leaves out the last pin move of each plan (the self-check of the edit must fail).
#[cfg(feature = "testing")]
pub fn arm_skip_last_move() -> Armed {
    Armed {
        before: SKIP_LAST_MOVE.with(|s| s.replace(true)),
    }
}
