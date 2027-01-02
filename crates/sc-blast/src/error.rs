//! The texts of [`BlastError`]. They are not in `proved.rs`, because formatting has no model in Lean.

use std::fmt;

use crate::proved::BlastError;

impl fmt::Debug for BlastError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Literal => "Literal",
            Self::Width => "Width",
            Self::Limit => "Limit",
            Self::Refused => "Refused",
        })
    }
}

impl fmt::Display for BlastError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Literal => "a literal is 0 or of an unknown variable",
            Self::Width => "the operands have different widths",
            Self::Limit => "too many variables",
            Self::Refused => "a clause was refused",
        })
    }
}

impl std::error::Error for BlastError {}
