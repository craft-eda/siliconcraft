//! Readers, loaders and writers for external formats that map into the database: the LEF, Verilog, SDC, Bookshelf and DEF formats and the GDS stream.
#![allow(
    unreachable_pub,
    reason = "ratchet in xtask/ratchet.toml: make the item pub(crate) or re-export it"
)]

pub mod bookshelf;
pub mod codes;
pub mod def;
pub(crate) mod folds;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod gds;
pub mod lef;
pub mod lefdef;
pub mod sdc;
pub mod verilog;

// Crate-private aliases keep the `crate::` paths of the readers valid.
#[cfg(test)]
pub(crate) use sc_format::span;
pub(crate) use sc_format::{MAX_DEPTH, ReadResult, Span, Spanned, check_len, coverage};
pub(crate) use sc_text::{glob, num};

pub use codes::CODES;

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
