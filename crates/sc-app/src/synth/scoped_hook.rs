//! A test hook of the scoped map: when set, the first splice of each wave loses the
//! connections of its first new gate before the region check reads the netlist, so a test can
//! make `check_region` fail inside the command. Off in every run but such a test; one relaxed
//! load per wave.

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering};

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

/// The region (by its place in the plan) whose cover the area gate sees as too large; -1 none.
static INFLATE: AtomicI64 = AtomicI64::new(-1);

/// Makes the cover of region `index` of every plan look a million um2 larger to the gate of
/// the area recovery, or clears the hook with `None` (process-wide).
pub fn inflate_cover_of_region(index: Option<usize>) {
    let v = index.map_or(-1, |i| i64::try_from(i).unwrap_or(i64::MAX));
    INFLATE.store(v, Ordering::Relaxed);
}

/// The area added to the cover of region `index` by the hook.
pub(crate) fn inflated(index: usize) -> f64 {
    if INFLATE.load(Ordering::Relaxed) == i64::try_from(index).unwrap_or(-2) {
        1.0e6
    } else {
        0.0
    }
}

/// A round starts.
pub(crate) fn begin_round() {
    ROUND.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn armed() -> bool {
    CORRUPT.load(Ordering::Relaxed)
        && ROUND.load(Ordering::Relaxed) >= FROM_ROUND.load(Ordering::Relaxed)
}

/// Regions of more than this many gates have a cover that reads a constant (a cover that ties
/// a pin of a cell does, as the cover of a large region of `ibex.minimal` at a tight target
/// does); -1 none.
static CONST_ABOVE: AtomicI64 = AtomicI64::new(-1);

/// Makes the cover of every region of more than `gates` gates read a constant, or clears the
/// hook with `None` (process-wide).
pub fn constant_cover_above(gates: Option<usize>) {
    let v = gates.map_or(-1, |g| i64::try_from(g).unwrap_or(i64::MAX));
    CONST_ABOVE.store(v, Ordering::Relaxed);
}

/// Whether the hook makes the cover of a region of `gates` gates read a constant.
pub(crate) fn constant_cover(gates: usize) -> bool {
    let v = CONST_ABOVE.load(Ordering::Relaxed);
    v >= 0 && i64::try_from(gates).unwrap_or(i64::MAX) > v
}
