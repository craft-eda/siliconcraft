//! A shared bit-parallel simulation kernel. See `AGENTS.md`.
#![allow(
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    reason = "lanes and rows read best as w, k, t, x"
)]

mod count;
mod eval;
mod graph;
mod prog;
mod simd;

pub use count::{Counts, RowCount};
pub use eval::Values;
pub use graph::{Builder, BuildError, Edge, Graph, Id, MAX_TABLE_INPUTS};
pub use simd::{Dispatch, set as set_dispatch};
