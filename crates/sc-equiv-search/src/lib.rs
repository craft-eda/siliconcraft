//! The untrusted search: engines, candidate lemmas, the witness and bounded model checking.

pub mod bmc;
pub mod induct;
pub mod names;
pub mod prune;
pub mod regpair;
pub mod sat;
pub mod sim;
pub mod witness;
pub mod xrate;

pub use sc_equiv_aig as aig;

use std::time::Duration;

/// The limits of one search.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SearchBudget {
    /// The most conflicts a SAT call may use, or `None` for no limit.
    pub conflicts: Option<u64>,
    /// The wall-clock limit of the search.
    pub time: Duration,
    /// The most simulation rounds or engine rounds.
    pub rounds: u32,
}

/// Why a search stopped without an answer.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SearchStop {
    /// The conflict limit was used.
    Conflicts,
    /// The time limit passed.
    Time,
    /// The round limit was reached.
    Rounds,
    /// The caller cancelled the job.
    Cancelled,
}
