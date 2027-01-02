//! The text form of the Word IR.
//!
//! The format page `formats/word-text.md` of the documentation is normative: it gives the
//! grammar, the meaning of every op, the names of registers and the version rule. A change to
//! the form changes the page and the version in the same commit.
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

mod parse;
mod print;
mod structural;

use craft_irtext::Dialect;

use crate::codes::WRD0201;
use crate::op::{OpKind, Pred};

pub use parse::{Detached, RegionSink, parse, parse_with};
pub use print::print;
pub use structural::structurally_equal;

/// The longest text [`parse()`] reads, in bytes: `u32::MAX - 1`, the most that the `u32` offsets
/// of a span hold without the clamp (`craft_irtext::MAX_TEXT_BYTES`). A longer text gives `WRD0205`.
pub const MAX_TEXT_BYTES: usize = craft_irtext::MAX_TEXT_BYTES;

/// The most 32-bit words that all constants of one text may hold together. A constant has
/// the words of its width, so the width, not the text, sets the memory use. A text over it
/// gives `WRD0205`.
pub const MAX_CONST_WORDS: usize = 1 << 22;

pub(crate) use craft_irtext::{Span, TextError};

/// The lexer and the layout check of the Word IR text form.
pub(crate) fn dialect() -> Dialect {
    Dialect {
        syntax: WRD0201,
        tilde: false,
        arrow: false,
        angle: true,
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
pub(crate) mod roundtrip_tests;
#[cfg(test)]
mod tests;
