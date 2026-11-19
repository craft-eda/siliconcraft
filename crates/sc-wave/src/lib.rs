//! VCD and FST reader for activity and sampling (layer 1).
//!
//! The file is read in passes over a list of signals; the whole trace is never held in memory.
//! See [`Wave`], [`ActivityOptions`] and [`SampleOptions`], and `AGENTS.md`.

pub mod activity;
pub mod codes;
pub mod names;
pub mod sample;
mod stream;
pub mod wave;

pub use activity::{Activity, ActivityOptions, BitActivity, VarSpan};
pub use codes::CODES;
pub use sample::{Edge, SampleBlock, SampleOptions, SampleReport};
pub use wave::{BitEntry, Format, Timescale, Var, VarKind, Wave};
