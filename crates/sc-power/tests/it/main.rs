//! The integration tests of `sc-power`: one binary, one module per former test file.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod activity;
mod common;
mod counted;
mod counted_power;
mod measure;
mod power;
mod saif;
