//! One test binary for the crate. `alloc.rs` is its own binary: it needs a global allocator.

#![allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::assert_is_empty,
    clippy::many_single_char_names,
    reason = "test helpers: a failed expectation is the failure; the counts are tiny"
)]

mod aig;
mod builder;
mod cone;
mod malformed;
mod replay;
mod systems;
