//! The integration tests of `sc-equiv`: one binary, one module per former test file.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod cells;
mod clock_gate_run;
mod clocks_run;
mod common;
mod cones;
mod cones_clock_nets;
mod cones_clocks;
mod cones_micro;
mod cones_oracle;
mod cones_random;
mod dont_care_cert;
mod hier_e2e;
mod hold_run;
mod left_out;
mod made_clocks;
mod miter;
mod mutation_run;
mod net_run;
mod net_wires;
mod rtl_cells;
mod run;
mod scan_signoff;
mod spoil;
mod tristate_cells;

/// The folder of this crate, read at run time: `env!` keeps the path of the worktree whose build
/// was cloned for a new worktree (`cargo xtask ci` checks that tests do not use it).
fn manifest_dir() -> &'static str {
    static DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| {
            panic!("CARGO_MANIFEST_DIR is not set: run the tests with cargo test or nextest")
        })
    })
}
