//! Test faults of the edit and of the engine. All are off in a normal build. With the feature
//! `testing` a test arms one for the calling thread; the guard it gets ends the fault when it is
//! dropped, also on a panic. A thread that arms nothing never sees the fault of another, so the
//! result of a command does not depend on what else runs in the process. A command that runs on
//! a pool thread (`sc_kernel::run_at`) is armed inside the closure.

#[cfg(feature = "testing")]
use std::cell::Cell;

/// A fault of the edit or of the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// `apply` leaves out the last pin move of each plan (`repair_design.skip_last_move`).
    SkipLastMove,
    /// A pass is judged by the worst slack alone (`engine.wns_only`).
    WnsOnly,
    /// A restore does not go back to the checkpoint (`engine.skip_restore`).
    SkipRestore,
    /// The moves of the sequence are tried in the reverse order (`engine.reverse_moves`).
    ReverseMoves,
    /// A last-gasp pass is judged by the worst slack alone (`engine.gasp_wns_only`).
    GaspWnsOnly,
}

#[cfg(feature = "testing")]
impl Fault {
    const fn bit(self) -> u8 {
        1 << self as u8
    }
}

#[cfg(feature = "testing")]
thread_local! {
    static FAULTS: Cell<u8> = const { Cell::new(0) };
}

/// Whether the fault `f` is armed on this thread.
#[must_use]
pub fn armed(f: Fault) -> bool {
    #[cfg(feature = "testing")]
    {
        FAULTS.with(Cell::get) & f.bit() != 0
    }
    #[cfg(not(feature = "testing"))]
    {
        let _ = f;
        false
    }
}

/// Whether [`crate::edit::apply`] leaves out the last pin move of each plan, so a load stays on
/// the net of the old driver while its buffer is in the netlist.
#[must_use]
pub fn skip_last_move() -> bool {
    armed(Fault::SkipLastMove)
}

/// The faults of a thread as they were before a test armed one; dropping it puts them back.
#[cfg(feature = "testing")]
#[must_use = "the fault ends when the guard is dropped"]
pub struct Armed {
    before: u8,
}

#[cfg(feature = "testing")]
impl Drop for Armed {
    fn drop(&mut self) {
        FAULTS.with(|s| s.set(self.before));
    }
}

/// Arms `f` on this thread until the guard drops.
#[cfg(feature = "testing")]
pub fn arm(f: Fault) -> Armed {
    Armed {
        before: FAULTS.with(|s| s.replace(s.get() | f.bit())),
    }
}

/// `apply` leaves out the last pin move of each plan (the self-check of the edit must fail).
#[cfg(feature = "testing")]
pub fn arm_skip_last_move() -> Armed {
    arm(Fault::SkipLastMove)
}
