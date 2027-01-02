//! The texts of [`Error`]. They are not in `proved.rs`, because formatting has no model in Lean.

use std::fmt;

use crate::proved::Error;

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Literal => "Literal",
            Self::Order => "Order",
            Self::Unknown => "Unknown",
            Self::NotUnit => "NotUnit",
            Self::NotImplied => "NotImplied",
            Self::Limit => "Limit",
        })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Literal => "a literal is 0 or of an unknown variable",
            Self::Order => "the identifier is not the next one",
            Self::Unknown => "an identifier names no clause",
            Self::NotUnit => "a hint has two literals that are not false",
            Self::NotImplied => "the hints do not give a conflict",
            Self::Limit => "the proof is too large",
        })
    }
}

impl std::error::Error for Error {}
