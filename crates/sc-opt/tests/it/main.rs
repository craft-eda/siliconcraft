//! Integration tests of `sc-opt`.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod buffers;
mod common;
mod edit;
mod expose;
mod hier_patch;
mod oracle;
mod punch;
mod rebuffer;
mod remove;
mod segment;
mod setup;
mod tree;
mod verify;
