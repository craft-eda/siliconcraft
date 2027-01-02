//! Searches in ranges along a wire, for a wire with thousands of shapes beside it.
//!
//! - [`Covering`]: whether one of some ranges has all of another one. `O(log n)` for a question and for a range more.
//! - [`Nearest`]: the smallest of the ranges at places that never go back. `O(n log n)` for all of them.
//! - [`Under`]: all of the ranges over stretches that follow each other. `O(n log n)`, and what is found.

use std::cmp::Reverse;
use std::collections::{BTreeSet, BinaryHeap};

/// Counts the steps of a search, so that a test can tell `n log n` from `n^2` without a clock.
#[cfg(test)]
pub(crate) mod steps {
    use std::cell::Cell;

    thread_local!(static COUNT: Cell<u64> = const { Cell::new(0) });

    pub(crate) fn add() {
        COUNT.set(COUNT.get() + 1);
    }

    /// The steps that `f` takes.
    pub(crate) fn of(f: impl FnOnce()) -> u64 {
        let before = COUNT.get();
        f();
        COUNT.get() - before
    }
}

fn step() {
    #[cfg(test)]
    steps::add();
}

/// Ranges that come one by one, all of them known to begin at one of some places.
pub(crate) struct Covering {
    /// Where ranges begin, in order.
    starts: Vec<i64>,
    /// How far the ranges reach that begin at a place or before it, as a tree of partial maxima.
    furthest: Vec<i64>,
}

impl Covering {
    pub(crate) fn new(starts: impl Iterator<Item = i64>) -> Self {
        let mut starts: Vec<i64> = starts.collect();
        starts.sort_unstable();
        starts.dedup();
        let furthest = vec![i64::MIN; starts.len() + 1];
        Self { starts, furthest }
    }

    /// How many of the places are not after `at`.
    fn up_to(&self, at: i64) -> usize {
        self.starts.partition_point(|s| *s <= at)
    }

    /// Adds a range. It begins at one of the places.
    pub(crate) fn add(&mut self, (from, to): (i64, i64)) {
        let mut i = self.up_to(from);
        while i > 0
            && let Some(far) = self.furthest.get_mut(i)
        {
            step();
            *far = (*far).max(to);
            i += i.isolate_lowest_one();
        }
    }

    /// Whether one of the ranges has all of this one.
    pub(crate) fn has(&self, (from, to): (i64, i64)) -> bool {
        let mut i = self.up_to(from);
        while i > 0 {
            step();
            if self.furthest[i] >= to {
                return true;
            }
            i &= i - 1;
        }
        false
    }
}

/// The smallest of some ranges, each with both its ends, at places that never go back.
pub(crate) struct Nearest<K> {
    /// By where they begin.
    all: Vec<((i64, i64), K)>,
    next: usize,
    here: BinaryHeap<Reverse<(K, i64)>>,
}

impl<K: Ord + Copy> Nearest<K> {
    pub(crate) fn new(mut all: Vec<((i64, i64), K)>) -> Self {
        all.sort_unstable();
        Self {
            all,
            next: 0,
            here: BinaryHeap::new(),
        }
    }

    pub(crate) fn at(&mut self, place: i64) -> Option<K> {
        while let Some(((from, to), key)) = self.all.get(self.next).copied()
            && from <= place
        {
            step();
            self.here.push(Reverse((key, to)));
            self.next += 1;
        }
        while let Some(Reverse((key, to))) = self.here.peek().copied() {
            step();
            if to >= place {
                return Some(key);
            }
            self.here.pop();
        }
        None
    }
}

/// The ranges over stretches that follow each other.
pub(crate) struct Under<'a> {
    all: &'a [(i64, i64)],
    starts: Vec<usize>,
    ends: Vec<usize>,
    next: [usize; 2],
    here: BTreeSet<usize>,
}

impl<'a> Under<'a> {
    pub(crate) fn new(all: &'a [(i64, i64)]) -> Self {
        let mut starts: Vec<usize> = (0..all.len()).collect();
        let mut ends = starts.clone();
        starts.sort_by_key(|i| all[*i].0);
        ends.sort_by_key(|i| all[*i].1);
        Self {
            all,
            starts,
            ends,
            next: [0; 2],
            here: BTreeSet::new(),
        }
    }

    /// The places in the list of the ranges that have all of this stretch, in order. No range begins or ends inside it.
    pub(crate) fn over(&mut self, (from, to): (i64, i64)) -> impl Iterator<Item = usize> + '_ {
        while let Some(&i) = self.starts.get(self.next[0])
            && self.all[i].0 <= from
        {
            step();
            self.here.insert(i);
            self.next[0] += 1;
        }
        while let Some(&i) = self.ends.get(self.next[1])
            && self.all[i].1 < to
        {
            step();
            self.here.remove(&i);
            self.next[1] += 1;
        }
        self.here.iter().copied().inspect(|_| step())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers that look random, the same in each run.
    fn random(seed: u64) -> impl FnMut(i64) -> i64 {
        let mut state = seed;
        move |below| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            i64::try_from(state >> 33).unwrap() % below
        }
    }

    fn ranges(n: i64, seed: u64) -> Vec<(i64, i64)> {
        let mut next = random(seed);
        let one = |_| {
            let from = next(3 * n);
            (from, from + next(n / 2 + 1))
        };
        (0..n).map(one).collect()
    }

    /// Breaks when a search finds another range than going over all of them does.
    #[test]
    fn a_search_finds_what_going_over_all_does() {
        for seed in 0..200 {
            let all = ranges(1 + i64::try_from(seed % 23).unwrap(), seed);
            let n = all.len();
            let mut next = random(seed + 1_000);
            let mut some = Covering::new(all.iter().map(|r| r.0));
            for k in 0..n {
                let from = next(70);
                let asked = (from, from + next(9));
                let has = |r: &(i64, i64)| r.0 <= asked.0 && r.1 >= asked.1;
                assert_eq!(some.has(asked), all[..k].iter().any(has), "{seed} {k}");
                some.add(all[k]);
            }
            // Equal keys, so that what ends first has to go and the other one stays.
            let keyed: Vec<_> = (0..).zip(&all).map(|(k, r)| (*r, k % 5)).collect();
            let mut nearest = Nearest::new(keyed.clone());
            for place in -1..80 {
                let there = keyed.iter().filter(|(r, _)| r.0 <= place && place <= r.1);
                assert_eq!(
                    nearest.at(place),
                    there.map(|x| x.1).min(),
                    "{seed} {place}"
                );
            }
            let mut at: Vec<i64> = all.iter().flat_map(|r| [r.0, r.1]).collect();
            at.sort_unstable();
            at.dedup();
            let mut under = Under::new(&all);
            for w in at.windows(2) {
                let found: Vec<usize> = under.over((w[0], w[1])).collect();
                let there = |i: &usize| all[*i].0 <= w[0] && w[1] <= all[*i].1;
                let want: Vec<usize> = (0..n).filter(there).collect();
                assert_eq!(found, want, "{seed} {w:?}");
            }
        }
    }
}
