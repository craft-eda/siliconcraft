//! One test binary for the crate. The engine runs on `BatSolver` only.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::too_many_lines,
    clippy::unreadable_literal,
    clippy::assert_is_empty,
    reason = "test helpers: a failed expectation is the failure; the counts are tiny"
)]

mod aiger;
mod common;
mod factory;
mod faults;
mod hand;
mod invariant;
mod options;
mod random;
mod scale;
mod session;
