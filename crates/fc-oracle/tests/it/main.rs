//! One test binary for the crate.

#![allow(
    clippy::too_many_lines,
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::assert_is_empty,
    clippy::many_single_char_names,
    clippy::unreadable_literal,
    reason = "test helpers: a failed expectation is the failure; the counts are tiny"
)]

mod agreement;
mod aiger;
mod brute;
mod classes;
mod hand;
mod ic3;
mod invariance;
mod share;
