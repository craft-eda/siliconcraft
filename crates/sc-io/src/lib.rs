//! Readers for external formats: shared helpers, the Liberty reader, the LEF reader and the Bookshelf reader.

//! Readers and writers for external formats: shared helpers and the Liberty, LEF, Verilog and Bookshelf formats.
pub mod bookshelf;
pub mod codes;
pub mod coverage;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod lef;
pub mod liberty;
pub mod num;
pub mod sdc;
pub mod span;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod testdata;
pub mod verilog;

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
        Diagnostic::error(IO0001, format!("input is longer than {} bytes", u32::MAX)).at(Span {
            start: 0,
            end: u32::MAX,
        }
        .loc(file)),
    )
}
