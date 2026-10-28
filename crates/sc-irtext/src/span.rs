//! Spans of the text and the error of a text reader.

use sc_api::diag::{Code, Diagnostic, Location};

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
            start: self.start,
            end: self.end,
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
