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
    clippy::doc_markdown,
    reason = "test helpers: a failed expectation is the failure; the counts are tiny"
)]

mod aiger;
mod big;
mod check_cone;
mod common;
mod dense;
mod factory;
mod faults;
mod gipsat;
mod hand;
mod inn;
mod invariant;
mod localabs;
mod option_faults;
mod options;
mod predprop;
mod random;
mod rule;
mod scale;
mod session;
mod sweep;
mod trace_check;
