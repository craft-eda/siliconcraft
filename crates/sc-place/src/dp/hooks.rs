//! Test faults of detailed placement. Off unless a test arms one for the calling thread; the
//! guard it gets ends the fault when it is dropped. A run reads the faults once at its start, so threads that arm nothing never see another's.

use std::cell::Cell;

thread_local! {
    static IGNORE_BOUND: Cell<bool> = const { Cell::new(false) };
}

/// Ends the fault when dropped.
pub struct Armed;

impl Drop for Armed {
    fn drop(&mut self) {
        IGNORE_BOUND.with(|c| c.set(false));
    }
}

/// The displacement bound (`place.dp.max_displacement_x` and `_y`) is not applied
/// (`dp.ignore_bound`).
#[must_use]
pub fn arm_ignore_bound() -> Armed {
    IGNORE_BOUND.with(|c| c.set(true));
    Armed
}

/// Whether the fault `dp.ignore_bound` is armed on this thread.
pub(crate) fn ignore_bound() -> bool {
    IGNORE_BOUND.with(Cell::get)
}
