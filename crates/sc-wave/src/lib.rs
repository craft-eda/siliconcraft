//! VCD and FST reader for activity and sampling (layer 1).
//!
//! The file is read in passes over a list of signals; the whole trace is never held in memory.
//! See [`Wave`], [`ActivityOptions`] and [`SampleOptions`], and `AGENTS.md`.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod acc;
pub mod activity;
pub mod codes;
mod constructs;
mod fst;
mod fst_read;
pub mod fuzz;
pub mod names;
pub mod sample;
mod stream;
mod vcd;
pub mod wave;

pub use activity::{Activity, ActivityOptions, BitActivity, VarSpan};
pub use codes::CODES;
pub use constructs::{CONSTRUCTS, INVENTORY, VERSIONS};
pub use names::BusBit;
pub use sample::{Edge, SampleBlock, SampleOptions, SampleReport};
pub use wave::{BitEntry, Format, Timescale, Var, VarKind, Wave};
