//! A sorted vector of literals with a signature, the cube and lemma type of the engine.
//!
//! Source: `deps/logicrs/src/litordvec.rs` of rIC3 (BSD-3-Clause, see `LICENSE-RIC3`), without
//! the hash and the lemma simplifier.

use sc_sat::Lit;
use std::cmp::Ordering;
use std::ops::Deref;

/// The index of a literal: `2 * var + sign`.
pub(crate) fn lit_index(l: Lit) -> usize {
    l.var().0 as usize * 2 + usize::from(l.is_neg())
}

/// A sorted set of literals. `subsume` is a subset test with a 128 bit signature as a filter.
#[derive(Clone, Debug, Default)]
pub(crate) struct LitOrdVec {
    cube: Vec<Lit>,
    sign: u128,
}

impl Deref for LitOrdVec {
    type Target = [Lit];

    fn deref(&self) -> &[Lit] {
        &self.cube
    }
}

impl PartialEq for LitOrdVec {
    fn eq(&self, other: &Self) -> bool {
        self.sign == other.sign && self.cube == other.cube
    }
}

impl Eq for LitOrdVec {}

impl PartialOrd for LitOrdVec {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for LitOrdVec {
    fn cmp(&self, other: &Self) -> Ordering {
        self.cube.cmp(&other.cube)
    }
}

impl LitOrdVec {
    /// Sorts and removes repeats.
    pub(crate) fn new(mut lits: Vec<Lit>) -> Self {
        lits.sort_unstable();
        lits.dedup();
        let mut sign = 0u128;
        for &l in &lits {
            sign |= 1u128 << (lit_index(l) % 128);
        }
        Self { cube: lits, sign }
    }

    pub(crate) fn as_lits(&self) -> &[Lit] {
        &self.cube
    }

    pub(crate) fn to_vec(&self) -> Vec<Lit> {
        self.cube.clone()
    }

    /// True when every literal of `self` is in `other`.
    pub(crate) fn subsume(&self, other: &LitOrdVec) -> bool {
        if self.cube.len() > other.cube.len() || self.sign & other.sign != self.sign {
            return false;
        }
        let mut j = 0;
        for &l in &self.cube {
            while j < other.cube.len() && other.cube[j] < l {
                j += 1;
            }
            if j == other.cube.len() || other.cube[j] != l {
                return false;
            }
            j += 1;
        }
        true
    }

    /// `subsume` with the literals of `other` marked in `marks` (indexed by `lit_index`).
    pub(crate) fn subsume_set(&self, other: &LitOrdVec, marks: &[bool]) -> bool {
        if self.cube.len() > other.cube.len() || self.sign & other.sign != self.sign {
            return false;
        }
        self.cube
            .iter()
            .all(|&l| marks.get(lit_index(l)).copied().unwrap_or(false))
    }
}

/// The negation of each literal.
pub(crate) fn negated(lits: &[Lit]) -> Vec<Lit> {
    lits.iter().map(|&l| !l).collect()
}
