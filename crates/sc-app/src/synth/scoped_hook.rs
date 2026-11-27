//! Test hooks of the scoped map: when set, the first splice of each wave loses the connections
//! of its first new gate before the region check reads the netlist, so a test can make
//! `check_region` fail inside the command; other hooks inflate the area of a cover or make a
//! cover read a constant.
//!
//! The hooks belong to the thread that sets them: a command copies them once, on its own thread,
//! when it builds its `ScopedHooks`, and the workers of a wave read that copy. Another thread
//! of the process (a test that runs beside it) never sees them, so the result of a command does
//! not depend on what else runs in the process. A command that runs on a pool thread
//! (`sc_kernel::run_at`) needs its hooks set on that thread, inside the closure, with a [`Reset`]. Nothing is set in a run but such a test; the
//! cost is one thread-local read per command.

use std::cell::Cell;
use std::sync::atomic::{AtomicU32, Ordering};

use sc_synth::rewrite::Hooks;

/// What a thread has set.
#[derive(Clone, Copy)]
struct Settings {
    corrupt: bool,
    /// The first round (counted from 1) in which the corruption acts; 0 is every round.
    from_round: u32,
    /// The rounds started since the corruption was set.
    round: u32,
    /// The region whose cover the area gate sees as too large; -1 none.
    inflate: i64,
    /// Regions of more than this many gates have a cover that reads a constant; -1 none.
    const_above: i64,
}

const OFF: Settings = Settings {
    corrupt: false,
    from_round: 0,
    round: 0,
    inflate: -1,
    const_above: -1,
};

thread_local! {
    static SETTINGS: Cell<Settings> = const { Cell::new(OFF) };
}

fn update(f: impl FnOnce(&mut Settings)) {
    SETTINGS.with(|s| {
        let mut v = s.get();
        f(&mut v);
        s.set(v);
    });
}

/// Sets or clears the corruption for the calling thread; it acts in every round.
pub fn corrupt_next_splice(on: bool) {
    update(|s| {
        s.from_round = 0;
        s.round = 0;
        s.corrupt = on;
    });
}

/// Sets the corruption for the calling thread to act from round `round` of a loop of rounds
/// (counted from 1).
pub fn corrupt_from_round(round: u32) {
    update(|s| {
        s.from_round = round;
        s.round = 0;
        s.corrupt = true;
    });
}

/// Makes the cover of region `index` of every plan look a million um2 larger to the gate of
/// the area recovery, or clears the hook with `None` (calling thread).
pub fn inflate_cover_of_region(index: Option<usize>) {
    let v = index.map_or(-1, |i| i64::try_from(i).unwrap_or(i64::MAX));
    update(|s| s.inflate = v);
}

/// Makes the cover of every region of more than `gates` gates read a constant (a cover that
/// ties a pin of a cell does, as the cover of a large region of `ibex.minimal` at a tight target
/// does), or clears the hook with `None` (calling thread).
pub fn constant_cover_above(gates: Option<usize>) {
    let v = gates.map_or(-1, |g| i64::try_from(g).unwrap_or(i64::MAX));
    update(|s| s.const_above = v);
}

/// Clears every hook of the calling thread when dropped. A test that sets hooks on a thread of a
/// pool (inside `sc_kernel::run_at`) holds one, so the next task of that thread starts clean.
pub struct Reset;

impl Drop for Reset {
    fn drop(&mut self) {
        SETTINGS.with(|s| s.set(OFF));
    }
}

/// The hooks of the thread that built it, copied once, for the workers of a command.
pub(crate) struct ScopedHooks {
    set: Settings,
    round: AtomicU32,
}

impl ScopedHooks {
    /// The hooks that the calling thread has set.
    pub(crate) fn current() -> Self {
        let set = SETTINGS.with(Cell::get);
        Self {
            set,
            round: AtomicU32::new(set.round),
        }
    }
}

impl Hooks for ScopedHooks {
    fn begin_round(&self) {
        self.round.fetch_add(1, Ordering::Relaxed);
        update(|s| s.round = s.round.saturating_add(1));
    }

    fn armed(&self) -> bool {
        self.set.corrupt && self.round.load(Ordering::Relaxed) >= self.set.from_round
    }

    fn inflated(&self, index: usize) -> f64 {
        if self.set.inflate == i64::try_from(index).unwrap_or(-2) {
            1.0e6
        } else {
            0.0
        }
    }

    fn constant_cover(&self, gates: usize) -> bool {
        let v = self.set.const_above;
        v >= 0 && i64::try_from(gates).unwrap_or(i64::MAX) > v
    }
}
