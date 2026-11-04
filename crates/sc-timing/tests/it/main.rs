//! The integration tests of `sc-timing`: one binary, one module per former test file.

mod ceff_measure;
mod ceff_sky130;
mod common;
mod determinism;
mod estimate;
mod golden;
mod incremental;
mod layer_rc;
mod output_arcs;
mod report_golden;
mod sky130;
mod source_trait;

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
