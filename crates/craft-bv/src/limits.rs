//! The counts that must fit 32 bits, and the error for a formula that is too large.
//!
//! A row of the terms, the start of limbs, a node of the graph and the start of the bits of a
//! term are 32-bit numbers. A count that does not fit would make another term or node, and the
//! answer could be wrong, so the work stops with [`TooLarge`]. The stores check their counts
//! where they grow and keep the first count that went over in a flag; the loops over terms read
//! the flag once for each term, and no and-gate returns a `Result`.

use std::fmt;

/// A count with a limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Count {
    /// Rows of the term store.
    Terms,
    /// Words of the values of constants.
    Limbs,
    /// Nodes of the and-inverter graph.
    Nodes,
    /// Bits of all terms in the graph.
    Bits,
}

impl Count {
    /// The name in a message.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Terms => "terms",
            Self::Limbs => "limbs of constants",
            Self::Nodes => "nodes of the graph",
            Self::Bits => "bits of terms",
        }
    }
}

/// The limits of the four counts.
///
/// The default of each count is what its 32-bit number allows. The counts of terms and limbs
/// stop at half of that, so that the work between two reads of the flag has room.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    /// Rows of the term store.
    pub terms: u32,
    /// Limbs of constants.
    pub limbs: u32,
    /// Nodes of the graph; an edge holds a node and a complement bit.
    pub nodes: u32,
    /// Bits of all terms in the graph.
    pub bits: u32,
}

impl Default for Caps {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl Caps {
    /// The default limits.
    pub const DEFAULT: Self = Self {
        terms: u32::MAX / 2,
        limbs: u32::MAX / 2,
        nodes: u32::MAX >> 1,
        bits: u32::MAX - 1,
    };

    /// The limit of `count`.
    #[must_use]
    pub const fn of(&self, count: Count) -> u32 {
        match count {
            Count::Terms => self.terms,
            Count::Limbs => self.limbs,
            Count::Nodes => self.nodes,
            Count::Bits => self.bits,
        }
    }
}

/// A count went over its limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TooLarge {
    /// The count.
    pub count: Count,
    /// Its limit.
    pub limit: u32,
}

impl fmt::Display for TooLarge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the formula needs more than {} {}",
            self.limit,
            self.count.name()
        )
    }
}

impl std::error::Error for TooLarge {}
