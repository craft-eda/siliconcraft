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

/// The literals of `lits` without repeats, each at the place of its first occurrence. It sorts
/// a copy, so the work is `n log n` and not `n` squared for the assumptions of a big cube.
pub(crate) fn dedup_in_order(lits: &[Lit]) -> Vec<Lit> {
    let mut by_lit: Vec<(Lit, usize)> = lits.iter().copied().zip(0..).collect();
    by_lit.sort_unstable();
    let mut keep = vec![true; lits.len()];
    for w in by_lit.windows(2) {
        if w[0].0 == w[1].0 {
            keep[w[1].1] = false;
        }
    }
    lits.iter()
        .zip(keep)
        .filter_map(|(&l, k)| k.then_some(l))
        .collect()
}

/// The negation of each literal.
pub(crate) fn negated(lits: &[Lit]) -> Vec<Lit> {
    lits.iter().map(|&l| !l).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sc_sat::Var;

    #[test]
    fn dedup_keeps_the_first_of_each_literal_in_place() {
        let l = |v: u32, n: bool| Lit::new(Var(v), n);
        let lits = vec![
            l(5, true),
            l(2, false),
            l(5, true),
            l(5, false),
            l(2, false),
            l(9, true),
        ];
        assert_eq!(
            dedup_in_order(&lits),
            vec![l(5, true), l(2, false), l(5, false), l(9, true)]
        );
        assert_eq!(dedup_in_order(&[]), vec![]);
        // Many literals with many repeats, against the quadratic definition.
        let mut state = 7u64;
        let many: Vec<Lit> = (0..3000)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                l((state >> 40) as u32 % 700, state >> 20 & 1 == 1)
            })
            .collect();
        let mut naive: Vec<Lit> = Vec::new();
        for &x in &many {
            if !naive.contains(&x) {
                naive.push(x);
            }
        }
        assert_eq!(dedup_in_order(&many), naive);
    }
}
