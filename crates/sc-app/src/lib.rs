//! The application layer.
//!
//! It owns the concrete command registry and the app knobs, flows (parsing, knob resolution,
//! step hashes and contracts, `config.lock` and `config.local`), the session and flow runner,
//! the checkpoint step store and the run directory, the diagnostic sinks (terminal, JSONL,
//! Parquet, SARIF), the severity policy, the build id and the code tables.
//! [`run::execute`] runs a flow from the check to the run directory.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod buildid;
pub(crate) mod builtin;
pub mod codes;
pub mod config;
pub mod contract;
pub(crate) mod cts;
pub(crate) mod dft;
pub use cts::tiles as ctree_tiles;
pub use floorplan::pdn::PdnKnobs;
pub(crate) mod equiv;
pub(crate) mod finish;
pub(crate) mod floorplan;
pub mod flow;
pub mod grid;
pub mod help;
pub mod hier;
pub(crate) mod hierarchy;
pub mod inspect;
pub(crate) mod io;
#[doc(hidden)]
pub use io::write_gds_stream;
pub mod knobs;
pub mod normalize;
pub(crate) mod opt;
pub(crate) mod param_path;
mod passes;
pub mod phases;
mod pipeline;
pub(crate) mod place;
pub mod policy;
pub mod prepare;
pub mod registry;
pub mod resolve;
pub(crate) mod route;
pub use route::ScopeParam;
pub use route::served as served_drc;
pub mod run;
pub mod rundir;
pub mod script;
pub mod sections;
pub mod served;
pub mod served_timing;
pub mod session;
pub mod sink;
pub mod store;
pub mod stream;
pub(crate) mod synth;
#[doc(hidden)]
pub use timing::buffered::of_knobs as buffered_model;
pub(crate) mod power;
pub(crate) mod timing;
pub mod trace;

pub use buildid::BuildId;
pub use registry::Registry;

#[doc(hidden)]
pub use opt::{
    ChangedPlaced, place_changed_cells, predict, reference, regions, repair_design_timer_per_round,
    run_failing_after_level, run_timer_per_round, size_input,
};
pub use place::trial::{TrialPlacement, trial_budget, trial_placement};
#[doc(hidden)]
pub use synth::adder_truth::BenchTruth;
pub use synth::provider::{NetlistTiming, ProviderOpts, ProviderScope, StepFigures};
pub use timing::step_model;

/// The folder of this crate, read at run time: `env!` keeps the path of the worktree whose build
/// was cloned for a new worktree (`cargo xtask ci` checks that tests do not use it).
#[cfg(test)]
pub(crate) fn manifest_dir() -> &'static str {
    static DIR: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        std::env::var("CARGO_MANIFEST_DIR").unwrap_or_else(|_| {
            panic!("CARGO_MANIFEST_DIR is not set: run the tests with cargo test or nextest")
        })
    })
}
