//! Integration tests of the simulation kernel. One binary, as the crate rules say.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::needless_range_loop,
    clippy::cast_possible_truncation,
    reason = "tests: a failed unwrap is a failed test, and lanes and words read best as i, j, k, w"
)]

mod common;
mod count;
mod eval;
mod measure;
mod prev;
mod random;
mod seq;
mod table;
