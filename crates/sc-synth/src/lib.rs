//! The synthesis passes and the runner they share.
//!
//! - [`runner::run_pass`]: verify the input, run a [`runner::Pass`], verify the result,
//!   self-check it against the input through a [`runner::Refinement`], record metrics and
//!   charge the job.
//! - [`word`]: the Word IR subject and its refinement check on fixed-seed random patterns.
//! - [`knobs`]: the knob sets of the synthesis commands.
//! - [`matchlib`]: the usable library cells by NPN class, and `dont_use`.
//! - [`codes`]: the `SYN` diagnostic codes.
//!
//! The self-check is a check of our own work. Sign-off stays with the external checker.

pub mod codes;
pub mod knobs;
pub mod matchlib;
pub mod runner;
pub mod word;

pub use codes::CODES;
pub use knobs::{DatapathKnobs, HierKnobs, LogicOptKnobs, MapKnobs, SynthKnobs};
pub use matchlib::{
    AreaEstimate, DontUse, Match, MatchLib, best_tie, tie_cell, tie_output, usable,
};
pub use runner::{Mismatch, Pass, PassReport, Refinement, Subject, run_pass};
pub use word::{WordRefinement, WordSubject};
