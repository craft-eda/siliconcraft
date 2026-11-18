//! What every file format reader shares: byte spans, the read result, the input length check,
//! the construct table helpers and the codes of file access.

pub mod codes;
pub mod coverage;
pub mod span;

use sc_api::diag::Diagnostic;

pub use codes::{CODES, IO0001, IO0002, IO0003};
pub use span::{Span, Spanned};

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
