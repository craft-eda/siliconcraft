//! The text form of the Word IR.
//!
//! [`print()`] writes a [`WordIr`](crate::WordIr) in one canonical form and [`parse()`] reads it
//! back. The form is line based:
//!
//! ```text
//! sc.word 1
//! dp_region #0 "mac_0"
//! module "sub" {
//!   %0 = input "a" : i8
//!   %1 = input "b" : i8
//!   %2 = add %0, %1 : i8 #0
//!   output "y" %2
//! }
//! ```
//!
//! A library module is written `library "cell" {` and its outputs have a result and list the
//! inputs they depend on: `%2 = output "Y" %0, %1 : i8`.
//!
//! The printer lists live modules in ID order, live ops in ID order, numbers values `%k`
//! densely per module in print order, and numbers the regions that live ops use `#k` densely
//! in region ID order. The parser takes any `%[A-Za-z0-9_.]+` and `#[0-9]+` names and
//! resolves forward references in two passes. A parsed value goes through the verifier.

mod lex;
mod parse;
mod print;

use sc_api::diag::{Code, Diagnostic, Location};

use crate::op::{OpKind, Pred};

pub use parse::parse;
pub use print::print;

/// The longest text [`parse()`] reads, in bytes. A longer text gives `WRD0205`.
pub const MAX_TEXT_BYTES: usize = 1 << 26;

/// The most 32-bit words that all constants of one text may hold together. A constant has
/// the words of its width, so the width, not the text, sets the memory use. A text over it
/// gives `WRD0205`.
pub const MAX_CONST_WORDS: usize = 1 << 22;

/// A byte range of the text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub start: u32,
    pub end: u32,
}

impl Span {
    pub(crate) fn from_range(start: usize, end: usize) -> Span {
        Span {
            start: u32::try_from(start).unwrap_or(u32::MAX),
            end: u32::try_from(end).unwrap_or(u32::MAX),
        }
    }

    pub(crate) fn range(self) -> std::ops::Range<usize> {
        self.start as usize..self.end as usize
    }

    pub(crate) fn loc(self, file: &str) -> Location {
        Location::Span {
            file: file.to_owned(),
            start: self.start,
            end: self.end,
        }
    }
}

/// An error of the text reader, before it gets its file name.
pub(crate) struct TextError {
    pub code: Code,
    pub span: Span,
    pub msg: String,
}

impl TextError {
    pub(crate) fn diag(self, file: &str) -> Diagnostic {
        Diagnostic::error(self.code, self.msg).at(self.span.loc(file))
    }
}

/// The text name of an op kind: its dotted name without the `word.` prefix.
pub(crate) fn kind_text(kind: OpKind) -> &'static str {
    let n = kind.name();
    n.strip_prefix("word.").unwrap_or(n)
}

/// The kind with the text name `s`.
pub(crate) fn kind_from_text(s: &str) -> Option<OpKind> {
    OpKind::ALL.iter().copied().find(|k| kind_text(*k) == s)
}

pub(crate) fn pred_text(p: Pred) -> &'static str {
    match p {
        Pred::Eq => "eq",
        Pred::Ne => "ne",
        Pred::Ult => "ult",
        Pred::Ule => "ule",
        Pred::Ugt => "ugt",
        Pred::Uge => "uge",
        Pred::Slt => "slt",
        Pred::Sle => "sle",
        Pred::Sgt => "sgt",
        Pred::Sge => "sge",
    }
}

pub(crate) fn pred_from_text(s: &str) -> Option<Pred> {
    (0..)
        .map_while(Pred::from_code)
        .find(|p| pred_text(*p) == s)
}

#[cfg(test)]
mod tests;
