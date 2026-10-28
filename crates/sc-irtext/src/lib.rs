//! The shared toolkit of the IR text forms.
//!
//! The Word IR and the Bit IR have a line-based, canonical text form. This crate holds what
//! they share: spans and reader errors ([`span`]), the lexer and the layout check ([`lex`]),
//! the token cursor with the syntax of headers, regions and attributes ([`cursor`]), the
//! printing helpers ([`print`]), the region plan of a parse ([`regions`]) and, with the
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
pub use span::{Span, TextError, error_at};

#[cfg(test)]
mod tests;
