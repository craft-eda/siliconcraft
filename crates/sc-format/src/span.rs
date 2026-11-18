//! Byte spans in a source file.

use sc_api::diag::Location;

/// A byte range `start..end` in a source file (`end` exclusive).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// Start offset in bytes.
    pub start: u32,
    /// End offset in bytes.
    pub end: u32,
}

impl Span {
    /// A span from `usize` offsets. Offsets above `u32::MAX` saturate; readers reject such
    /// inputs first with [`crate::check_len`].
    #[must_use]
    pub fn from_range(start: usize, end: usize) -> Self {
        Self {
            start: u32::try_from(start).unwrap_or(u32::MAX),
            end: u32::try_from(end).unwrap_or(u32::MAX),
        }
    }

    /// The diagnostic location of this span in `file`.
    #[must_use]
    pub fn loc(self, file: &str) -> Location {
        Location::Span {
            file: file.to_owned(),
            start: self.start,
            end: self.end,
        }
    }
}

/// Checks one diagnostic location of a reader for a source of `len` bytes read as `file`.
/// A reader points at source text only, so a database object is a failure too.
///
/// Only built with the `testing` feature: format crates take it as a dev-dependency.
///
/// # Panics
///
/// Panics when the location is not a span of `file` inside `len` bytes.
#[cfg(feature = "testing")]
pub fn assert_location_in_bounds(loc: &Location, file: &str, len: usize) {
    match loc {
        Location::Span {
            file: f,
            start,
            end,
        } => {
            assert_eq!(f, file, "wrong file in {loc:?}");
            assert!(start <= end, "start after end in {loc:?}");
            assert!(*end as usize <= len, "span past the end ({len}) in {loc:?}");
        }
        Location::Object { .. } => panic!("a reader must not point at a database object: {loc:?}"),
    }
}

/// A value with the span it was read from.
#[derive(Clone, Debug, PartialEq)]
pub struct Spanned<T> {
    /// The value.
    pub value: T,
    /// Where it was read.
    pub span: Span,
}
