//! The shared toolkit of the IR text forms.
//!
//! The Word IR and the Bit IR have a line-based, canonical text form. This crate holds what
//! they share: spans and reader errors ([`mod@span`]), the lexer and the layout check ([`mod@lex`]),
//! the token cursor with the syntax of headers, regions and attributes ([`mod@cursor`]), the
//! printing helpers ([`mod@print`]), the region plan of a parse ([`mod@regions`]) and, with the
//! `testing` feature, a round-trip and mutation harness (`harness`).

pub mod cursor;
#[cfg(feature = "testing")]
pub mod harness;
pub mod lex;
pub mod print;
pub mod regions;
pub mod span;

pub use cursor::{Cursor, Loc, Name, R, RegionDecl};
pub use lex::{Dialect, Tok, Token, check_layout, lex};
pub use regions::Regions;
pub use span::{MAX_TEXT_BYTES, Span, TextError, error_at, text_too_long};

#[cfg(test)]
mod tests;
