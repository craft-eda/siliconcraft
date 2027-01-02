//! Spans of the text and the error of a text reader.

use craft_api::diag::{Code, Diagnostic, Location};

/// The longest text a reader of this family reads, in bytes: `u32::MAX - 1`. A span holds
/// offsets as `u32` and clamps a larger one to `u32::MAX`, so with this cap every offset of a
/// text, the end of the text included, is below `u32::MAX` and never collides with the clamp.
pub const MAX_TEXT_BYTES: usize = u32::MAX as usize - 1;

/// Whether a text of `len` bytes is longer than [`MAX_TEXT_BYTES`].
#[must_use]
pub fn text_too_long(len: usize) -> bool {
    len > MAX_TEXT_BYTES
}

/// A byte range of the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// The first byte.
    pub start: u32,
    /// One past the last byte.
    pub end: u32,
}

impl Span {
    /// The span `start..end`; an offset above `u32::MAX` is clamped.
    #[must_use]
    pub fn from_range(start: usize, end: usize) -> Span {
        Span {
            start: u32::try_from(start).unwrap_or(u32::MAX),
            end: u32::try_from(end).unwrap_or(u32::MAX),
        }
    }

    /// The range as `usize` offsets.
    #[must_use]
    pub fn range(self) -> std::ops::Range<usize> {
        self.start as usize..self.end as usize
    }

    /// The location of the span in the file `file`.
    #[must_use]
    pub fn loc(self, file: &str) -> Location {
        Location::Span {
            file: file.to_owned(),
            start: self.start.into(),
            end: self.end.into(),
        }
    }
}

/// An error of a text reader, before it gets its file name.
#[derive(Clone, Debug)]
pub struct TextError {
    /// The code.
    pub code: Code,
    /// Where in the text.
    pub span: Span,
    /// What is wrong.
    pub msg: String,
}

impl TextError {
    /// The diagnostic, located in `file`.
    #[must_use]
    pub fn diag(self, file: &str) -> Diagnostic {
        Diagnostic::new(self.code, self.msg).at(self.span.loc(file))
    }
}

/// A diagnostic with `code` at `span` of `file`.
#[must_use]
pub fn error_at(code: Code, span: Span, file: &str, msg: String) -> Diagnostic {
    Diagnostic::new(code, msg).at(span.loc(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_offset_of_a_text_at_the_cap_is_exact() {
        let end = Span::from_range(MAX_TEXT_BYTES, MAX_TEXT_BYTES);
        assert_eq!(end.range(), MAX_TEXT_BYTES..MAX_TEXT_BYTES);
        assert!(
            end.end < u32::MAX,
            "the end of a text at the cap is clamped"
        );
        assert!(!text_too_long(MAX_TEXT_BYTES));
        assert!(text_too_long(MAX_TEXT_BYTES + 1));
        // One byte above the cap is where the clamp starts to hide the offset.
        let beyond = Span::from_range(MAX_TEXT_BYTES + 1, MAX_TEXT_BYTES + 1);
        assert_eq!(beyond.end, u32::MAX);
    }
}
