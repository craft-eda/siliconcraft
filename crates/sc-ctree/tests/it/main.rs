//! Integration tests of the clock tree record.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    reason = "test code"
)]
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod adopt;
mod common;
mod data_gate;
mod hook;
mod record;
mod remove;
mod report;
mod sample;
