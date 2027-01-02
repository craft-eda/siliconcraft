//! IC3 (property directed reachability) for the safety properties of a `fc_ts::Ts`.
//!
//! A port of the bit-level IC3 of rIC3 (Yuheng Su, BSD-3-Clause, commit 2c23284, see
//! `LICENSE-RIC3`) on `sc_sat::SatSolver`. Its SAT solver is not ported. Each file names its
//! source. The answer is a `fc_ts::Outcome`: a trace that `fc_ts::replay` accepted, or an
//! inductive invariant that three queries on fresh solvers accepted, or `Unknown` at a limit
//! of [`Limits`] (counts of work, never time).

#![allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::missing_panics_doc,
    clippy::missing_errors_doc,
    clippy::must_use_candidate,
    clippy::module_name_repetitions,
    reason = "the names are those of rIC3 and of the domain; counts are far below 2^32"
)]

mod activity;
mod block;
mod certify;
mod config;
mod ctx;
mod dense;
mod domain;
mod frame;
mod heap;
mod ic3;
mod lift;
mod litvec;
mod localabs;
mod mic;
mod predprop;
mod proofoblig;
mod propagate;
mod solver;
mod unroll;
mod utils;

pub use certify::{InvariantError, check_invariant, check_trace, witness};
pub use config::{Config, Fault, Limits};
pub use heap::HeapParts;
pub use ic3::{Ic3, Ic3Error, Report, check};
pub use proofoblig::PoStats;
pub use utils::Statistic;
