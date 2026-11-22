//! Integration tests of the scan record and the rule check.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::doc_markdown,
    clippy::manual_assert,
    reason = "test code"
)]

mod common;
mod functional;
mod hook;
mod insert;
mod record;
mod reorder;
mod rules;
mod shift;
mod shift_sim;
mod stil;
