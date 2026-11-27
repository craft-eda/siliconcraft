//! Integration tests of `sc-size`. The library tests need `SC_SKY130_HD` (`nix develop`).
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod common;
mod envelope;
mod network;
mod report;
