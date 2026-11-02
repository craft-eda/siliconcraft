//! The budgets (conflicts, time, memory, jobs) of one run.

use std::num::NonZeroUsize;
use std::time::Duration;

use sc_api::diag::Diagnostic;

/// The budget of one run. It has no `Default`: the values come from knobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// Wall time of the run.
    pub time: Duration,
    /// Memory of the run, in bytes.
    pub memory_bytes: u64,
    /// Conflicts of the search, or `None` for no limit.
    pub conflicts: Option<u64>,
    /// Worker threads.
    pub jobs: NonZeroUsize,
}

/// A meter the search charges its work to. Both calls return a diagnostic once the budget is
/// spent.
pub trait Meter: Sync {
    /// Charge `units` of work.
    ///
    /// # Errors
    ///
    /// `EQV0004` when the budget is spent.
    fn charge(&self, units: u64) -> Result<(), Diagnostic>;

    /// Check the budget without charging.
    ///
    /// # Errors
    ///
    /// `EQV0004` when the budget is spent.
    fn check(&self) -> Result<(), Diagnostic>;
}
