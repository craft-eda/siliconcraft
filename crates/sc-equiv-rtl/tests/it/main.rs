//! The integration tests of `sc-equiv-rtl`: one binary, one module per former test file.

mod map_array;
mod map_cells;
mod map_comb;
mod map_expr;
mod map_facts;
mod map_ff;
mod map_forms;
mod map_hier;
mod map_iface;
mod map_init;
mod map_loop;
mod map_stream;
mod map_subprog;
mod map_tristate;
mod map_two_state;
mod map_types;
mod map_wires;
mod read;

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
