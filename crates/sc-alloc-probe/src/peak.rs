//! Isolated same-thread requested-layout measurements, using a fixed ledger.
use std::cell::{Cell, RefCell};

const SLOTS: usize = 8192;
#[derive(Clone, Copy)]
struct Entry {
    pointer: usize,
    bytes: usize,
}
const EMPTY: Entry = Entry {
    pointer: 0,
    bytes: 0,
};
struct State {
    active: bool,
    valid: bool,
    live: usize,
    peak: usize,
    entries: [Entry; SLOTS],
}
thread_local! {
    static STATE: RefCell<State> = const { RefCell::new(State {
        active: false, valid: true, live: 0, peak: 0, entries: [EMPTY; SLOTS],
    }) };
    static REENTERED: Cell<bool> = const { Cell::new(false) };
}

/// Requested layouts observed in one isolated thread-local window.
#[derive(Clone, Copy, Debug)]
pub struct PeakMeasurement {
    /// False for nested/reentrant measurement, ledger exhaustion, arithmetic
    /// overflow, failed allocation, untracked frees or allocations left alive.
    pub valid: bool,
    /// Maximum requested live bytes, counting old plus new during realloc.
    pub peak_bytes: usize,
    /// Tracked bytes not freed by the end of the window.
    pub live_bytes: usize,
}

/// Current requested live bytes on this thread, only inside a valid active
/// measurement. Returns `None` outside a window, after invalidation, or while
/// the fixed ledger is borrowed by an allocator callback. Allocates nothing.
#[must_use]
pub fn current_live_bytes() -> Option<usize> {
    STATE
        .try_with(|state| {
            state.try_borrow().ok().and_then(|state| {
                (state.active && state.valid && !REENTERED.with(Cell::get)).then_some(state.live)
            })
        })
        .ok()
        .flatten()
}

/// Measure allocations made and freed entirely inside `operation` on this thread.
///
/// Use with [`crate::Counting`] installed as the global allocator. The closure
/// must not transfer allocations across threads or start allocating workers:
/// other threads are outside the scope. All measured backing must be freed in
/// the closure. Freeing pre-window backing or leaving tracked backing alive is
/// invalid, even if total byte deltas would cancel. The ledger holds 8,192 live
/// allocations. Its callbacks allocate nothing and never panic. Reallocation
/// conservatively counts old and new layouts together, regardless of whether
/// the system allocator resizes in place. This measures neither RSS nor padding.
/// A panic disables tracking during unwinding; a subsequent window is fresh.
pub fn measure_peak<T>(operation: impl FnOnce() -> T) -> (T, PeakMeasurement) {
    if crate::process::reject_legacy_window() {
        return (
            operation(),
            PeakMeasurement {
                valid: false,
                peak_bytes: 0,
                live_bytes: 0,
            },
        );
    }
    let started = STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.active {
            state.valid = false;
            return false;
        }
        state.entries.fill(EMPTY);
        state.live = 0;
        state.peak = 0;
        state.valid = true;
        state.active = true;
        true
    });
    if !started {
        return (
            operation(),
            PeakMeasurement {
                valid: false,
                peak_bytes: 0,
                live_bytes: 0,
            },
        );
    }
    REENTERED.with(|flag| flag.set(false));
    let guard = Guard;
    let result = operation();
    let measurement = STATE.with(|state| {
        let state = state.borrow();
        PeakMeasurement {
            valid: state.valid && state.live == 0 && !REENTERED.with(Cell::get),
            peak_bytes: state.peak,
            live_bytes: state.live,
        }
    });
    drop(guard);
    (result, measurement)
}
pub(super) fn reject_process_window() -> bool {
    STATE.with(|state| {
        let mut state = state.borrow_mut();
        if state.active {
            state.valid = false;
            true
        } else {
            false
        }
    })
}
struct Guard;
impl Drop for Guard {
    fn drop(&mut self) {
        let _ = STATE.try_with(|state| {
            if let Ok(mut state) = state.try_borrow_mut() {
                state.active = false;
            }
        });
    }
}
fn update(f: impl FnOnce(&mut State)) {
    let _ = STATE.try_with(|state| {
        if let Ok(mut state) = state.try_borrow_mut() {
            if state.active {
                f(&mut state);
            }
        } else {
            let _ = REENTERED.try_with(|flag| flag.set(true));
        }
    });
}
impl State {
    fn add_bytes(&mut self, bytes: usize) {
        if let Some(live) = self.live.checked_add(bytes) {
            self.live = live;
            self.peak = self.peak.max(live);
        } else {
            self.valid = false;
        }
    }
    fn subtract_bytes(&mut self, bytes: usize) {
        if let Some(live) = self.live.checked_sub(bytes) {
            self.live = live;
        } else {
            self.valid = false;
        }
    }
}
pub(super) fn allocated(pointer: *mut u8, bytes: usize) {
    update(|state| {
        if pointer.is_null() {
            state.valid = false;
            return;
        }
        let Some(slot) = state.entries.iter().position(|e| e.pointer == 0) else {
            state.valid = false;
            return;
        };
        state.entries[slot] = Entry {
            pointer: pointer as usize,
            bytes,
        };
        state.add_bytes(bytes);
    });
}
pub(super) fn deallocated(pointer: *mut u8, bytes: usize) {
    update(|state| {
        let Some(slot) = state
            .entries
            .iter()
            .position(|e| e.pointer == pointer as usize)
        else {
            state.valid = false;
            return;
        };
        if state.entries[slot].bytes != bytes {
            state.valid = false;
        }
        state.subtract_bytes(state.entries[slot].bytes);
        state.entries[slot] = EMPTY;
    });
}
pub(super) fn reallocated(old: *mut u8, old_bytes: usize, new: *mut u8, new_bytes: usize) {
    update(|state| {
        let Some(slot) = state.entries.iter().position(|e| e.pointer == old as usize) else {
            state.valid = false;
            return;
        };
        if new.is_null() || state.entries[slot].bytes != old_bytes {
            state.valid = false;
            return;
        }
        state.add_bytes(new_bytes);
        state.subtract_bytes(old_bytes);
        state.entries[slot] = Entry {
            pointer: new as usize,
            bytes: new_bytes,
        };
    });
}
