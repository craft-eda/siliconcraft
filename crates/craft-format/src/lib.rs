//! What every file format reader shares: byte spans, the read result, the input length check,
//! the construct table helpers and the codes of file access.

pub mod codes;
pub mod coverage;
pub mod folds;
pub mod lefdef;
pub mod span;

use craft_api::diag::Diagnostic;

pub use codes::{CODES, IO0001, IO0002, IO0003};
pub use span::{Span, Spanned};

/// Warnings and notes on success; at least one error on failure.
pub type ReadResult<T> = Result<(T, Vec<Diagnostic>), Vec<Diagnostic>>;

/// The deepest Liberty group nesting the scanner accepts.
pub const MAX_DEPTH: usize = 64;

/// Checks that `len` fits the 32-bit offsets and counts that most readers keep in their models.
/// A reader of files that grow past 4 GiB (DEF) keeps none and does not call it.
///
/// # Errors
///
/// Returns `IO0001` when `len > u32::MAX`.
pub fn check_byte_len(len: usize, file: &str) -> Result<(), Diagnostic> {
    if u32::try_from(len).is_ok() {
        return Ok(());
    }
    Err(
        Diagnostic::new(IO0001, format!("input is longer than {} bytes", u32::MAX)).at(Span {
            start: 0,
            end: u64::from(u32::MAX),
        }
        .loc(file)),
    )
}

/// Checks that every byte offset of `src` fits `u32` ([`check_byte_len`]).
///
/// # Errors
///
/// Returns `IO0001` when `src.len() > u32::MAX`.
pub fn check_len(src: &[u8], file: &str) -> Result<(), Diagnostic> {
    check_byte_len(src.len(), file)
}

#[cfg(test)]
mod len_tests {
    use super::*;

    #[test]
    fn check_byte_len_rejects_above_u32_max() {
        assert!(check_byte_len(u32::MAX as usize, "ok.txt").is_ok());
        let d = check_byte_len((u32::MAX as usize) + 1, "big.txt").unwrap_err();
        assert_eq!(d.code(), IO0001);
        assert!(d.message.contains("longer than"), "{}", d.message);
    }
}
