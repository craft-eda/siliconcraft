//! Self-checks of Bit IR by simulation and SAT sweeping.
//!
//! - [`mod@patterns`] holds random input patterns, 64 per word (`SplitMix64`).
//! - [`cut`] holds the combinational cut of a module, and the pairing of two cuts by key.
//! - [`index`] holds the dense local index of a module that the tables of a check use.
//! - [`sim`] holds bit-parallel simulation of a cut.
//! - [`cnf`] holds the Tseitin encoding of cones, built lazily.
//! - [`hash`] holds the structural hashing of the gates of both circuits in one table.
//! - [`local`] holds the matching of a node to a node of the other circuit by its function
//!   over merged points.
//! - [`sweep`] holds simulation classes, then SAT on candidate pairs, then the output pairs.
//! - [`knobs`] holds `CheckKnobs`.
//! - [`codes`] holds the `CHK` diagnostic codes.
//!
//! These checks look at our own work inside the synthesis passes. They are never the
//! verdict; sign-off is the external checker.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod cnf;
pub mod codes;
pub mod cut;
pub mod hash;
pub mod index;
pub mod knobs;
pub mod local;
pub mod patterns;
pub mod sim;
pub mod sweep;

pub use cnf::{Encoder, Side, SideLit};
pub use codes::{
    CHK0001, CHK0002, CHK0003, CHK0101, CHK0102, CHK0103, CHK0104, CHK0105, CHK0106, CODES,
};
pub use cut::{Cut, CutPoint, Pair, Pairs, SeqPin, TriPin, comb_cut, id_key, pair};
pub use index::LocalIndex;
pub use knobs::CheckKnobs;
pub use patterns::{Patterns, keyed, patterns};
pub use sim::{ConeSim, Values, simulate};
pub use sweep::{
    CheckOpts, CheckReport, Hint, HintCounts, MEMBER_TRIES, OutStatus, PairIndex, Stop, check_comb,
    check_comb_hinted, check_comb_outputs, check_comb_stop, check_simulated,
};

#[cfg(test)]
mod measure;
