//! The integration tests of `craft-liberty`: one binary, one module per former test file.

mod asap7_ccs;
mod ccs;
mod ecsm;
mod include;
mod keywords;
mod liberty_power;
mod lowpower;
mod ocv;
mod sdf;
mod sram_macros;
mod test_cell;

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
