//! Readers and writers for external formats: shared helpers and the Liberty, LEF, Verilog, SDC, Bookshelf, DEF and route guide formats.

pub mod bookshelf;
pub mod codes;
pub mod def;
pub(crate) mod folds;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod gds;
pub mod guides;
pub mod ispd08;
pub mod lef;
pub mod lefdef;
pub mod liberty;
pub mod sdc;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod testdata;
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
