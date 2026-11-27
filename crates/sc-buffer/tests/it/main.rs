//! Integration tests of `sc-buffer`.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod buffered;
mod choose;
mod cluster;
mod common;
mod sizes;
mod stage;
mod tree;
mod vg;
mod vg_model;
