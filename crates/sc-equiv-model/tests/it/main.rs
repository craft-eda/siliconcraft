//! The integration tests of `sc-equiv-model`: one binary, one module per former test file.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

mod blast_mul;
mod cells;
mod cells_bind;
mod cells_function;
mod clocks;
mod constants;
mod content;
mod left_out;
mod logic_blast;
mod miter;
mod model;
mod mutations;
mod ports_only;
mod rules;
mod rules_arith;
mod rules_fuse;
mod rules_logic;
mod rules_rails;
mod rules_seq;
mod tristate;
mod verify_loops;
mod wires;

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
