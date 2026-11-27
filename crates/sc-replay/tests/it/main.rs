//! The integration tests of `sc-replay`: one binary, one module per area.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod classes;
mod clock;
mod common;
mod counts;
mod mapping;
mod measure;
mod parallel;
mod replay;
mod trace;
