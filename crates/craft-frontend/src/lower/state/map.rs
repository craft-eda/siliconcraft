//! The maps of the state: persistent, with a record of what changed since a fork.
//!
//! Both maps are `rpds` red-black trees, so a copy is one pointer (a branch of an `if` runs on a
//! copy of the state). Each map also keeps what changed since the copy was made (`dirty`), so
//! that the merge of two branches visits only the variables, and the bits of them, that a branch
//! wrote: everything else is the same in both branches, because both started from the same
//! base. The cost of an `if` is then the size of its branches, not the size of the state.
//!
//! Persistent trees: Okasaki, "Purely functional data structures", Cambridge University Press
//! 1998, chapter 3 (red-black trees) and chapter 2 (sharing in persistent structures).

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Bound;

use rpds::RedBlackTreeMap;

use super::Seg;
use crate::lower::KnownVal;

/// The bits of each variable that changed: the hull of the changed segments.
type Dirty = BTreeMap<u32, (u32, u32)>;

fn hull(d: &mut Dirty, var: u32, lo: u32, hi: u32) {
    let e = d.entry(var).or_insert((lo, hi));
    e.0 = e.0.min(lo);
    e.1 = e.1.max(hi);
}

/// The segments of each variable, ascending and disjoint, in one tree keyed by the variable and
/// the lowest bit of the segment.
#[derive(Clone, Debug, Default)]
pub(crate) struct VarMap {
    tree: RedBlackTreeMap<(u32, u32), Seg>,
    dirty: Dirty,
}

impl VarMap {
    /// An empty map.
    pub(crate) fn new() -> VarMap {
        VarMap::default()
    }

    /// The same segments with nothing marked as changed: the start of a branch.
    pub(crate) fn fork(&self) -> VarMap {
        VarMap {
            tree: self.tree.clone(),
            dirty: Dirty::new(),
        }
    }

    /// The map after a merge: its own changes and the ones that `outer` collected before the
    /// fork, which are the changes since the fork of the enclosing branch.
    pub(crate) fn rebase(mut self, outer: VarMap) -> VarMap {
        let mut d = outer.dirty;
        for (var, (lo, hi)) in self.dirty {
            hull(&mut d, var, lo, hi);
        }
        self.dirty = d;
        self
    }

    /// The segments of `var` that have bits in `[lo, hi)`, ascending.
    pub(crate) fn overlap(&self, var: u32, lo: u32, hi: u32) -> Vec<Seg> {
        let mut out = Vec::new();
        if lo >= hi {
            return out;
        }
        // The segment that starts at or before `lo` may reach into the range.
        if let Some((k, s)) = self.tree.range(..=(var, lo)).next_back()
            && k.0 == var
            && s.hi > lo
        {
            out.push(*s);
        }
        let after = (Bound::Excluded((var, lo)), Bound::Excluded((var, hi)));
        out.extend(self.tree.range(after).map(|(_, s)| *s));
        out
    }

    /// All segments of `var`, ascending.
    pub(crate) fn segs(&self, var: u32) -> Vec<Seg> {
        self.overlap(var, 0, u32::MAX)
    }

    /// Every segment, by variable and bit.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (u32, &Seg)> {
        self.tree.iter().map(|(k, s)| (k.0, s))
    }

    /// Replaces the segments `old` of `var` by `new`; both ascending. A segment that is in both
    /// stays and is not marked as changed.
    pub(crate) fn splice(&mut self, var: u32, old: &[Seg], new: Vec<Seg>) {
        let mut fresh: BTreeMap<u32, Seg> = new.into_iter().map(|s| (s.lo, s)).collect();
        for o in old {
            if fresh.get(&o.lo) == Some(o) {
                fresh.remove(&o.lo);
            } else {
                self.tree.remove_mut(&(var, o.lo));
                hull(&mut self.dirty, var, o.lo, o.hi);
            }
        }
        for (lo, s) in fresh {
            hull(&mut self.dirty, var, s.lo, s.hi);
            self.tree.insert_mut((var, lo), s);
        }
    }

    /// Removes a variable.
    pub(crate) fn remove_var(&mut self, var: u32) {
        let old = self.segs(var);
        self.splice(var, &old, Vec::new());
    }

    /// Merges maps that were forked from one base: `merge` gets a variable and, for each map,
    /// its segments over the bits that differ, and returns the segments of the result there.
    /// The result starts as the first map.
    ///
    /// # Errors
    /// The errors of `merge`.
    pub(crate) fn combine<E>(
        maps: &[&VarMap],
        mut merge: impl FnMut(u32, &[Vec<Seg>]) -> Result<Vec<Seg>, E>,
    ) -> Result<VarMap, E> {
        let mut dirty = Dirty::new();
        for m in maps {
            for (var, (lo, hi)) in &m.dirty {
                hull(&mut dirty, *var, *lo, *hi);
            }
        }
        let mut out = VarMap {
            tree: maps[0].tree.clone(),
            dirty: Dirty::new(),
        };
        for (&var, &(lo, hi)) in &dirty {
            let lists: Vec<Vec<Seg>> = maps.iter().map(|m| m.overlap(var, lo, hi)).collect();
            // The hull holds the whole extent of every segment that a map removed or added, so
            // a segment that sticks out of it is the same in every map.
            debug_assert!(
                lists
                    .iter()
                    .flatten()
                    .all(|s| (s.lo >= lo && s.hi <= hi) || lists.iter().all(|l| l.contains(s))),
                "a changed segment of variable {var} is outside its hull"
            );
            let merged = merge(var, &lists)?;
            out.splice(var, &lists[0], merged);
        }
        // The result differs from the base where a map did, and where the merge rewrote segments
        // that stick out of those bits.
        for (var, (lo, hi)) in std::mem::take(&mut out.dirty) {
            hull(&mut dirty, var, lo, hi);
        }
        out.dirty = dirty;
        Ok(out)
    }
}

/// The variables that are known constants on the live paths.
#[derive(Clone, Debug, Default)]
pub(crate) struct Ctl {
    tree: RedBlackTreeMap<u32, KnownVal>,
    dirty: BTreeSet<u32>,
}

impl Ctl {
    /// No variable is known.
    pub(crate) fn new() -> Ctl {
        Ctl::default()
    }

    /// Whether no variable is known.
    pub(crate) fn is_empty(&self) -> bool {
        self.tree.is_empty()
    }

    /// The value of a variable, if it is known.
    pub(crate) fn get(&self, var: u32) -> Option<&KnownVal> {
        self.tree.get(&var)
    }

    /// Sets the value of a variable.
    pub(crate) fn insert(&mut self, var: u32, v: KnownVal) {
        if self.tree.get(&var) != Some(&v) {
            self.tree.insert_mut(var, v);
            self.dirty.insert(var);
        }
    }

    /// Forgets a variable.
    pub(crate) fn remove(&mut self, var: u32) {
        if self.tree.remove_mut(&var) {
            self.dirty.insert(var);
        }
    }

    /// The same values with nothing marked as changed: the start of a branch, or a record of
    /// what was known at a `break`.
    pub(crate) fn fork(&self) -> Ctl {
        Ctl {
            tree: self.tree.clone(),
            dirty: BTreeSet::new(),
        }
    }

    /// The map after a merge: its own changes and the ones that `outer` collected before the
    /// fork.
    pub(crate) fn rebase(mut self, outer: Ctl) -> Ctl {
        let mut d = outer.dirty;
        d.extend(self.dirty);
        self.dirty = d;
        self
    }

    /// What is known on both of two sets of paths.
    pub(crate) fn meet(&self, other: &Ctl) -> Ctl {
        if self.tree.ptr_eq(&other.tree) {
            return self.clone();
        }
        let mut out = self.clone();
        for (k, v) in &self.tree {
            if other.tree.get(k) != Some(v) {
                out.tree.remove_mut(k);
                out.dirty.insert(*k);
            }
        }
        out
    }

    /// What is known on all of the paths of maps forked from one base: only the variables that
    /// a map changed can differ.
    pub(crate) fn meet_forks(maps: &[&Ctl]) -> Ctl {
        let mut out = maps[0].clone();
        for m in &maps[1..] {
            out.dirty.extend(m.dirty.iter().copied());
        }
        let keys: Vec<u32> = out.dirty.iter().copied().collect();
        for k in keys {
            let v = maps[0].tree.get(&k);
            if v.is_none() || maps[1..].iter().any(|m| m.tree.get(&k) != v) {
                out.tree.remove_mut(&k);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use craft_word::ValueId;

    use super::*;
    use crate::lower::state::Cond;

    fn seg(lo: u32, hi: u32, v: u32) -> Seg {
        Seg {
            lo,
            hi,
            value: ValueId::new(v),
            asg: Cond::Always,
        }
    }

    fn map(var: u32, segs: &[Seg]) -> VarMap {
        let mut m = VarMap::new();
        m.splice(var, &[], segs.to_vec());
        m.fork()
    }

    #[test]
    fn a_fork_shares_the_segments_and_marks_only_its_changes() {
        let base = map(1, &[seg(0, 8, 0)]);
        let mut a = base.fork();
        a.splice(1, &[seg(0, 8, 0)], vec![seg(0, 3, 1), seg(3, 8, 2)]);
        assert_eq!(base.segs(1), [seg(0, 8, 0)]);
        assert!(base.dirty.is_empty());
        assert_eq!(a.segs(1), [seg(0, 3, 1), seg(3, 8, 2)]);
        assert_eq!(a.dirty, Dirty::from([(1, (0, 8))]));
    }

    #[test]
    fn a_segment_that_stays_is_not_a_change() {
        let mut m = map(1, &[seg(0, 4, 0), seg(4, 8, 1)]);
        m.splice(
            1,
            &[seg(0, 4, 0), seg(4, 8, 1)],
            vec![seg(0, 4, 0), seg(4, 8, 2)],
        );
        assert_eq!(m.dirty, Dirty::from([(1, (4, 8))]));
        assert_eq!(m.segs(1), [seg(0, 4, 0), seg(4, 8, 2)]);
    }

    #[test]
    fn overlap_edges() {
        let m = map(1, &[seg(0, 4, 0), seg(6, 8, 1), seg(8, 10, 2)]);
        let mut other = m.fork();
        other.splice(2, &[], vec![seg(0, 16, 9)]);
        // A segment that ends at `lo`, or starts at `hi`, has no bit in the range.
        assert_eq!(other.overlap(1, 4, 6), []);
        assert_eq!(other.overlap(1, 3, 7), [seg(0, 4, 0), seg(6, 8, 1)]);
        // The segment that starts before `lo` is found, one that starts at `lo` once.
        assert_eq!(other.overlap(1, 1, 2), [seg(0, 4, 0)]);
        assert_eq!(other.overlap(1, 6, 7), [seg(6, 8, 1)]);
        assert_eq!(other.overlap(1, 7, 9), [seg(6, 8, 1), seg(8, 10, 2)]);
        // An empty range, another variable and a variable without segments.
        assert_eq!(other.overlap(1, 5, 5), []);
        assert_eq!(other.overlap(0, 0, 100), []);
        assert_eq!(other.overlap(3, 0, 100), []);
        assert_eq!(other.segs(2), [seg(0, 16, 9)]);
    }

    #[test]
    fn a_variable_removed_in_one_fork_is_merged_not_dropped() {
        let base = map(1, &[seg(0, 8, 0)]);
        let mut removed = base.fork();
        removed.remove_var(1);
        assert_eq!(removed.segs(1), []);
        let untouched = base.fork();
        for maps in [[&removed, &untouched], [&untouched, &removed]] {
            let mut seen = Vec::new();
            let merged = VarMap::combine(&maps, |var, lists| -> Result<Vec<Seg>, ()> {
                seen.push((var, lists.to_vec()));
                // The merge takes the segments of the fork that kept the variable.
                Ok(lists
                    .iter()
                    .find(|l| !l.is_empty())
                    .cloned()
                    .unwrap_or_default())
            })
            .unwrap();
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0].0, 1);
            assert!(seen[0].1.contains(&vec![seg(0, 8, 0)]));
            assert!(seen[0].1.contains(&Vec::new()));
            assert_eq!(merged.segs(1), [seg(0, 8, 0)]);
            assert_eq!(merged.dirty, Dirty::from([(1, (0, 8))]));
        }
    }

    #[test]
    fn combine_visits_only_the_changed_variables() {
        let mut base = VarMap::new();
        base.splice(1, &[], vec![seg(0, 8, 0)]);
        base.splice(2, &[], vec![seg(0, 8, 1)]);
        let mut a = base.fork();
        a.splice(2, &[seg(0, 8, 1)], vec![seg(0, 2, 5), seg(2, 8, 6)]);
        let b = base.fork();
        let mut visited = Vec::new();
        let merged = VarMap::combine(&[&b, &a], |var, lists| -> Result<Vec<Seg>, ()> {
            visited.push(var);
            Ok(lists[1].clone())
        })
        .unwrap();
        assert_eq!(visited, [2]);
        assert_eq!(merged.segs(1), [seg(0, 8, 0)]);
        assert_eq!(merged.segs(2), [seg(0, 2, 5), seg(2, 8, 6)]);
        assert_eq!(merged.iter().count(), 3);
        // A merge that drops every segment removes the variable.
        let none =
            VarMap::combine(&[&b, &a], |_, _| -> Result<Vec<Seg>, ()> { Ok(Vec::new()) }).unwrap();
        assert_eq!(none.segs(2), []);
        assert_eq!(none.segs(1), [seg(0, 8, 0)]);
    }

    #[test]
    fn rebase_adds_the_changes_of_the_enclosing_branch() {
        let mut outer = map(1, &[seg(0, 8, 0)]);
        outer.splice(1, &[seg(0, 8, 0)], vec![seg(0, 8, 1)]);
        let mut inner = outer.fork();
        inner.splice(2, &[], vec![seg(4, 6, 2)]);
        let both = inner.rebase(outer);
        assert_eq!(both.dirty, Dirty::from([(1, (0, 8)), (2, (4, 6))]));
    }

    fn known(bits: u128) -> KnownVal {
        KnownVal { width: 4, bits }
    }

    #[test]
    fn the_meet_of_forks_keeps_what_every_fork_knows() {
        let mut base = Ctl::new();
        base.insert(1, known(1));
        base.insert(2, known(2));
        let base = base.fork();
        let mut a = base.fork();
        a.remove(1);
        a.insert(3, known(3));
        let mut b = base.fork();
        b.insert(2, known(9));
        b.insert(3, known(3));
        let m = Ctl::meet_forks(&[&a, &b]);
        assert_eq!(m.get(1), None);
        assert_eq!(m.get(2), None);
        assert_eq!(m.get(3), Some(&known(3)));
        let same = Ctl::meet_forks(&[&base.fork(), &base.fork()]);
        assert_eq!(same.get(1), Some(&known(1)));
        assert_eq!(same.get(2), Some(&known(2)));
        // A map met with itself, or with a snapshot, loses only what differs.
        assert_eq!(base.meet(&a).get(1), None);
        assert_eq!(base.meet(&a).get(2), Some(&known(2)));
    }
}
