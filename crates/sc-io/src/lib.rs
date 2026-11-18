//! Readers and writers for external formats: shared helpers and the Liberty, LEF, Verilog, SDC, Bookshelf, DEF and route guide formats and a SPEF writer.

pub mod bookshelf;
pub mod codes;
pub mod coverage;
pub mod def;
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
pub mod span;
pub mod spef;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod testdata;
pub mod verilog;

// Crate-private aliases keep the `crate::` paths of the readers valid.
pub(crate) use sc_text::{glob, num};

pub use codes::{CODES, IO0001, IO0002};
pub use span::{Span, Spanned};

use sc_api::diag::Diagnostic;

/// Warnings and notes on success; at least one error on failure.
pub type ReadResult<T> = Result<(T, Vec<Diagnostic>), Vec<Diagnostic>>;

/// The deepest Liberty group nesting the scanner accepts.
pub const MAX_DEPTH: usize = 64;

/// Checks that every byte offset of `src` fits a [`Span`].
///
/// # Errors
///
/// Returns `IO0001` when `src.len() > u32::MAX`.
pub fn check_len(src: &[u8], file: &str) -> Result<(), Diagnostic> {
    if u32::try_from(src.len()).is_ok() {
        return Ok(());
    }
    Err(
        Diagnostic::new(IO0001, format!("input is longer than {} bytes", u32::MAX)).at(Span {
            start: 0,
            end: u32::MAX,
        }
        .loc(file)),
    )
}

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
