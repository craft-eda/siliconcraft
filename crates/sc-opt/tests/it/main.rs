//! Integration tests of `sc-opt`.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod buffers;
#[path = "../../../sc-synth/tests/shared/case_checks.rs"]
mod case_checks;
mod clone_filter;
mod common;
#[path = "../support/datapath_host.rs"]
#[allow(
    dead_code,
    reason = "the pass cases use the printed result; the code tests use the errors"
)]
mod datapath_host;
mod datapath_host_codes;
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
