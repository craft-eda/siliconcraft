//! Test faults of legalisation. Off unless a test arms one for the calling thread; the guard it
//! gets ends the fault when it is dropped. A run reads the faults once at its start, on the
//! thread that calls it, so threads that arm nothing never see another's.

use std::cell::Cell;

thread_local! {
    static ONE_DIRECTION: Cell<bool> = const { Cell::new(false) };
}

/// Ends the fault when dropped.
pub struct Armed;

impl Drop for Armed {
    fn drop(&mut self) {
        ONE_DIRECTION.with(|c| c.set(false));
    }
}

/// Only the pass in increasing order of x runs and its result is taken, whatever the pass in
/// decreasing order would give (`lg.one_direction`).
#[must_use]
pub fn arm_one_direction() -> Armed {
    ONE_DIRECTION.with(|c| c.set(true));
    Armed
}

/// Whether the fault `lg.one_direction` is armed on this thread.
pub(crate) fn one_direction() -> bool {
    ONE_DIRECTION.with(Cell::get)
}
