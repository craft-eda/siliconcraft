//! The budgets (work, conflicts, time, memory, jobs) of one run.

use std::num::NonZeroUsize;
use std::time::Duration;

use sc_api::diag::Diagnostic;

/// The budget of one run. It has no `Default`: the values come from knobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Budget {
    /// The wall time of the run: the hang guard of the whole run and the limit of the processes it
    /// starts. A search does not stop on it by design (see `induct_work`, `bmc_work`); a run
    /// that reaches it ends with what it has proved by then.
    pub time: Duration,
    /// The work units of one induction (the kernel work unit: one per solver call plus its
    /// conflicts). The whole induction of the proof and the induction on the cover model have
    /// one each.
    pub induct_work: u64,
    /// The work units of one bounded search (counterexamples, cover traces, the confirmation
    /// of a rIC3 claim). The gold start checks of all claims of a run share one more budget
    /// of this size.
    pub bmc_work: u64,
    /// Memory of the run, in bytes.
    pub memory_bytes: u64,
    /// Conflicts of one solver call, or `None` for the defaults of the run: 1,000 for a step
    /// call of an induction and 100,000 for a call of a bounded search.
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
