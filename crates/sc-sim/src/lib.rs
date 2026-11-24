//! A shared bit-parallel simulation kernel. See `AGENTS.md`.
#![allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "lanes and rows read best as w, k, t, x"
)]
#![allow(
    clippy::inline_always,
    reason = "the loops are compiled into each multiversion clone; a call would run them for the baseline CPU"
)]

mod count;
mod eval;
mod graph;
mod prog;
mod run;
mod seq;
mod simd;
mod stim;

pub use count::{Counts, RowCount};
pub use eval::Values;
pub use graph::{BuildError, Builder, Edge, Graph, Id, MAX_TABLE_INPUTS, Spec};
pub use run::{Flow, Schedule, Tick, run, words_for};
pub use seq::{Init, Input, Reg, Role, Seq, SeqBuilder};
pub use stim::{Counter, GOLDEN, LaneBits, Source, Stimulus, keyed_row, keyed_word, mix};
