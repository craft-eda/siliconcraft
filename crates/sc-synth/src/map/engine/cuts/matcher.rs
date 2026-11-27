//! The cells that implement the function of a cut.

use std::collections::BTreeMap;

use super::store::Cut;
use crate::matchlib::{Match, MatchLib};

/// The cells that implement the function of a cut, for both output phases: a match with
/// `out_neg` unset implements the node, one with `out_neg` set implements its complement. The
/// list is in the order of [`MatchLib::matches`]. A cut with no leaves has none.
#[must_use]
pub fn cut_matches(c: &Cut, lib: &MatchLib) -> Vec<Match> {
    lib.matches(c.tt, c.len)
}

/// [`cut_matches`] with the result kept per truth table: the canonical form of six inputs is
/// expensive, and a design has few distinct functions.
#[derive(Debug, Default)]
pub struct CutMatcher {
    cache: BTreeMap<(u8, u64), Vec<Match>>,
    /// The same per function with every leaf wiring ([`MatchLib::matches_all`]), which the
    /// candidates of the cover read.
    all: BTreeMap<(u8, u64), Vec<Match>>,
}

impl CutMatcher {
    /// An empty cache.
    #[must_use]
    pub fn new() -> CutMatcher {
        CutMatcher::default()
    }

    /// The matches of a cut, as [`cut_matches`] gives them.
    pub fn matches(&mut self, c: &Cut, lib: &MatchLib) -> &[Match] {
        self.cache
            .entry((c.len, c.tt))
            .or_insert_with(|| cut_matches(c, lib))
    }

    /// Every match of the function `tt` of `k` leaves, one per distinct wiring
    /// ([`MatchLib::matches_all`]).
    pub fn all(&mut self, tt: u64, k: u8, lib: &MatchLib) -> &[Match] {
        self.all
            .entry((k, tt))
            .or_insert_with(|| lib.matches_all(tt, k))
    }

    /// The number of distinct functions seen.
    #[must_use]
    pub fn len(&self) -> usize {
        self.cache.len()
    }

    /// Whether no function was seen.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.cache.is_empty()
    }
}
