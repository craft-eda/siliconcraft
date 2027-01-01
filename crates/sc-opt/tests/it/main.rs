//! Integration tests of `sc-opt`.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod buffers;
#[path = "../../../sc-synth/tests/shared/case_checks.rs"]
mod case_checks;
mod clock_transition;
mod clone_filter;
mod common;
mod cross;
#[path = "../support/datapath_host.rs"]
#[allow(
    dead_code,
    reason = "the pass cases use the printed result; the code tests use the errors"
)]
mod datapath_host;
mod datapath_host_codes;
mod datapath_units;
mod edit;
mod expose;
mod gain_trees_threads;
mod hier_patch;
mod joint_family;
#[path = "../support/late_cofactor_host.rs"]
#[allow(dead_code, reason = "the thread test uses the printed result only")]
mod late_cofactor_host;
mod late_cofactor_threads;
#[path = "../support/netlist_host.rs"]
#[allow(
    dead_code,
    reason = "the pass cases use the printed result and the function check; the thread test the printed text"
)]
mod netlist_host;
mod oracle;
mod punch;
mod rebuffer;
mod rebuffer_driver;
mod rebuffer_faults_threads;
mod recover_buffers_threads;
mod recover_footprint;
mod recover_threads;
#[path = "../support/relax_host.rs"]
#[allow(
    dead_code,
    reason = "the pass cases use the printed result; the thread test the printed text"
)]
mod relax_host;
mod relax_threads;
mod remap_band_period;
mod remap_contest_threads;
mod remove;
mod repair_design_threads;
mod repair_setup_stall;
mod repair_setup_stop;
mod restructure_place;
mod restructure_repair_rounds;
mod restructure_threads;
#[path = "../../../sc-synth/tests/shared/sdc.rs"]
mod sdc;
mod segment;
mod setup;
mod size_threads;
mod tree;
mod verify;
mod verify_port;
