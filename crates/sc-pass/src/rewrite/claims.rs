//! Claims: what a window reads and writes, and the index of one round.
//!
//! A replacement that is a functional equivalence `t == r` changes no live function and
//! frees nothing before the sweep at the end of the round, so two windows may read the same
//! nodes. The write set is what the sweep removes: the root and its MFFC. The rules, in claim
//! order against every window accepted before in the round:
//!
//! - the writes of the new window meet an earlier read or an earlier write: conflict;
//! - the reads of the new window meet an earlier write: conflict.
//!
//! Reads that meet reads are fine.

use std::collections::BTreeSet;

/// The reads and writes of one window, as node numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Footprint {
    /// The nodes the replacement reads (its leaves).
    pub reads: Vec<u32>,
    /// The nodes the sweep removes if the replacement is spliced (the root and its MFFC).
    pub writes: Vec<u32>,
}

impl Footprint {
    /// Sorts and dedups both lists.
    pub fn normalise(&mut self) {
        self.reads.sort_unstable();
        self.reads.dedup();
        self.writes.sort_unstable();
        self.writes.dedup();
    }
}

/// The claims of the windows accepted so far in a round (a wave for a target that splices in place).
#[derive(Debug, Default)]
pub struct ClaimIndex {
    reads: BTreeSet<u32>,
    writes: BTreeSet<u32>,
}

impl ClaimIndex {
    /// An empty index.
    #[must_use]
    pub fn new() -> ClaimIndex {
        ClaimIndex::default()
    }

    /// Whether `f` conflicts with an accepted window.
    #[must_use]
    pub fn conflicts(&self, f: &Footprint) -> bool {
        f.writes
            .iter()
            .any(|n| self.reads.contains(n) || self.writes.contains(n))
            || f.reads.iter().any(|n| self.writes.contains(n))
    }

    /// Accepts `f`.
    pub fn accept(&mut self, f: &Footprint) {
        self.reads.extend(f.reads.iter().copied());
        self.writes.extend(f.writes.iter().copied());
    }

    /// The nodes read by an accepted window.
    #[must_use]
    pub fn read_count(&self) -> usize {
        self.reads.len()
    }

    /// The nodes written by an accepted window.
    #[must_use]
    pub fn write_count(&self) -> usize {
        self.writes.len()
    }
}
