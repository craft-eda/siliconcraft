//! One test binary for the crate.
#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::unwrap_used,
    reason = "values of a few bits, and a test may stop at the first surprise"
)]

mod abstraction;
mod cnf;
mod deep;
mod fuzz;
mod generate;
mod lean;
mod lemmas;
mod limits;
mod normalize;
mod ops;
mod planted;
mod proof;
mod rules;
mod script;
mod sls;
mod store;
mod wide;
