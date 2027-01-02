//! Self-checks of Bit IR by simulation and SAT sweeping, on the proof engine `craft-prove`.
//!
//! - [`cut`] holds the combinational cut of a module, and the pairing of two cuts by key.
//! - [`index`] holds the dense local index of a module that the tables of a check use.
//! - [`sim`] holds bit-parallel simulation of a cut.
//! - `convert` copies the cones of a check into the graph of the engine.
//! - [`sweep`] holds the check of two circuits: the engine's answer by cut point, with every
//!   difference replayed.
//! - [`mod@patterns`] is the random patterns of the engine.
//! - [`knobs`] holds `CheckKnobs`.
//! - [`codes`] holds the `CHK` diagnostic codes.
//!
//! These checks look at our own work inside the synthesis passes. They are never the
//! verdict; sign-off is the external checker.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod codes;
mod convert;
pub mod cut;
pub mod index;
pub mod knobs;
pub mod sim;
pub mod sweep;

pub use codes::{
    CHK0001, CHK0002, CHK0003, CHK0101, CHK0102, CHK0103, CHK0104, CHK0105, CHK0106, CODES,
};
pub use craft_prove::{Patterns, keyed, patterns};
pub use cut::{Cut, CutPoint, Pair, Pairs, SeqPin, TriPin, comb_cut, id_key, pair};
pub use index::LocalIndex;
pub use knobs::CheckKnobs;
pub use sim::{ConeSim, Values, simulate};
pub use sweep::{
    CheckOpts, CheckReport, Hint, HintCounts, MEMBER_TRIES, OutStatus, PairIndex, SharedOpts, Stop,
    check_comb, check_comb_hinted, check_comb_outputs, check_comb_shared, check_comb_stop,
    check_simulated,
};

#[cfg(test)]
mod measure;
