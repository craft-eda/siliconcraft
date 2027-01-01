//! One test binary for the crate.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::assert_is_empty,
    clippy::many_single_char_names,
    clippy::unreadable_literal,
    reason = "test helpers: a failed expectation is the failure; the counts are tiny"
)]

mod agreement;
mod brute;
mod hand;
mod invariance;
mod share;
