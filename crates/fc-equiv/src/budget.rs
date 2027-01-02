//! The budgets (work, conflicts, time, jobs) of one run.

use std::num::NonZeroUsize;
use std::time::Duration;

use craft_api::diag::Diagnostic;

/// The budget of one run. It has no `Default`: the values come from knobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// The wall time of the run: the hang guard of the whole run and the limit of the processes it
    /// starts. A search does not stop on it by design (see `bmc_work`). A run
    /// that reaches it before its proofs are certified proves nothing.
    pub time: Duration,
    /// The work units of one bounded search (the cover traces). The gold start checks of all
    /// claims of a run share one more budget of this size.
    pub bmc_work: u64,
    /// Conflicts of one solver call, or `None` for the defaults of the run: 1,000 for the first call
    /// of a claim and 100,000 for a call of a bounded search.
    pub conflicts: Option<u64>,
    /// Worker threads.
    pub jobs: NonZeroUsize,
}

/// What can stop a run from outside.
pub trait Meter: Sync {
    /// Whether the run may go on.
    ///
    /// # Errors
    ///
    /// The diagnostic of a cancelled job, or `EQV0004` from a test.
    fn check(&self) -> Result<(), Diagnostic>;
}
