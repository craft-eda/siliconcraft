//! The integration tests of `sc-place`: one binary, one module per former test file.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod access;
mod check;
mod common;
mod degenerate;
mod density;
mod determinism;
mod dp;
mod global;
mod hpwl;
mod lg;
mod mixed;
mod model;
mod overlay;
mod pin_density;
mod placement_source;
mod routability;
mod rudy;
mod wa;
