//! Hash-backed map and set that only iterate in key order.
//!
//! The iteration order of `std::collections::HashMap` and `HashSet` is random per process, so
//! no output may depend on it. `SortedMap` and `SortedSet` keep the hash lookup and give out
//! entries only sorted by key: every iterator sorts the entries first (`O(n log n)` per walk),
//! so the order is the same in every run, at any thread count. Code that walks a large map in a
//! hot loop uses a `BTreeMap`, which keeps its order for free, or an index map, which keeps
//! insertion order.
//!
//! This is the one place that names the std hash collections for the rest of the code base
//! (`xtask/ratchet.toml`).

use std::borrow::Borrow;
use std::collections::{HashMap, HashSet};
use std::hash::Hash;

/// A map with hash lookup and key-ordered iteration.
#[derive(Clone, Debug)]
pub struct SortedMap<K, V> {
    inner: HashMap<K, V>,
}

impl<K, V> Default for SortedMap<K, V> {
    fn default() -> Self {
        SortedMap {
            inner: HashMap::new(),
        }
    }
}

impl<K: Hash + Eq + Ord, V> SortedMap<K, V> {
    /// An empty map.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Whether the map has no entry.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Inserts `value` under `key` and returns the old value.
    pub fn insert(&mut self, key: K, value: V) -> Option<V> {
        self.inner.insert(key, value)
    }

    /// The value under `key`.
    pub fn get<Q>(&self, key: &Q) -> Option<&V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.inner.get(key)
    }

    /// The value under `key`, to change.
    pub fn get_mut<Q>(&mut self, key: &Q) -> Option<&mut V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.inner.get_mut(key)
    }

    /// Whether `key` has a value.
    pub fn contains_key<Q>(&self, key: &Q) -> bool
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.inner.contains_key(key)
    }

    /// Removes `key` and returns its value.
    pub fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.inner.remove(key)
    }

    /// The value under `key`, made by `make` first when there is none.
    pub fn get_or_insert_with(&mut self, key: K, make: impl FnOnce() -> V) -> &mut V {
        self.inner.entry(key).or_insert_with(make)
    }

    /// The entries in key order.
    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        let mut v: Vec<(&K, &V)> = self.inner.iter().collect();
        v.sort_unstable_by(|a, b| a.0.cmp(b.0));
        v.into_iter()
    }

    /// The keys in order.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.iter().map(|(k, _)| k)
    }

    /// The values in the order of their keys.
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.iter().map(|(_, v)| v)
    }
}

impl<K: Hash + Eq + Ord, V> IntoIterator for SortedMap<K, V> {
    type Item = (K, V);
    type IntoIter = std::vec::IntoIter<(K, V)>;

    /// The entries in key order.
    fn into_iter(self) -> Self::IntoIter {
        let mut v: Vec<(K, V)> = self.inner.into_iter().collect();
        v.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        v.into_iter()
    }
}

impl<K: Hash + Eq + Ord, V> FromIterator<(K, V)> for SortedMap<K, V> {
    fn from_iter<I: IntoIterator<Item = (K, V)>>(iter: I) -> Self {
        SortedMap {
            inner: iter.into_iter().collect(),
        }
    }
}

impl<K: Hash + Eq + Ord, V> Extend<(K, V)> for SortedMap<K, V> {
    fn extend<I: IntoIterator<Item = (K, V)>>(&mut self, iter: I) {
        self.inner.extend(iter);
    }
}

impl<K: Hash + Eq + Ord, V: PartialEq> PartialEq for SortedMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

impl<K: Hash + Eq + Ord, V: Eq> Eq for SortedMap<K, V> {}

/// A set with hash lookup and ordered iteration.
#[derive(Clone, Debug)]
pub struct SortedSet<T> {
    inner: HashSet<T>,
}

impl<T> Default for SortedSet<T> {
    fn default() -> Self {
        SortedSet {
            inner: HashSet::new(),
        }
    }
}

impl<T: Hash + Eq + Ord> SortedSet<T> {
    /// An empty set.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of members.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Whether the set has no member.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    /// Adds `value`; true when it was not a member.
    pub fn insert(&mut self, value: T) -> bool {
        self.inner.insert(value)
    }

    /// Whether `value` is a member.
    pub fn contains<Q>(&self, value: &Q) -> bool
    where
        T: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.inner.contains(value)
    }

    /// Removes `value`; true when it was a member.
    pub fn remove<Q>(&mut self, value: &Q) -> bool
    where
        T: Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.inner.remove(value)
    }

    /// The members in order.
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        let mut v: Vec<&T> = self.inner.iter().collect();
        v.sort_unstable();
        v.into_iter()
    }
}

impl<T: Hash + Eq + Ord> IntoIterator for SortedSet<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;

    /// The members in order.
    fn into_iter(self) -> Self::IntoIter {
        let mut v: Vec<T> = self.inner.into_iter().collect();
        v.sort_unstable();
        v.into_iter()
    }
}

impl<T: Hash + Eq + Ord> FromIterator<T> for SortedSet<T> {
    fn from_iter<I: IntoIterator<Item = T>>(iter: I) -> Self {
        SortedSet {
            inner: iter.into_iter().collect(),
        }
    }
}

impl<T: Hash + Eq + Ord> Extend<T> for SortedSet<T> {
    fn extend<I: IntoIterator<Item = T>>(&mut self, iter: I) {
        self.inner.extend(iter);
    }
}

impl<T: Hash + Eq + Ord> PartialEq for SortedSet<T> {
    fn eq(&self, other: &Self) -> bool {
        self.inner == other.inner
    }
}

impl<T: Hash + Eq + Ord> Eq for SortedSet<T> {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_map_iterates_in_key_order_whatever_the_insertion_order() {
        for seed in 0..8u32 {
            let mut m = SortedMap::new();
            for i in 0..200u32 {
                let k = i.wrapping_mul(2_654_435_761).wrapping_add(seed) % 1000;
                m.insert(k, i);
            }
            let keys: Vec<u32> = m.keys().copied().collect();
            let mut sorted = keys.clone();
            sorted.sort_unstable();
            sorted.dedup();
            assert_eq!(keys, sorted);
            let into: Vec<u32> = m.into_iter().map(|(k, _)| k).collect();
            assert_eq!(into, sorted);
        }
    }

    #[test]
    fn a_map_looks_up_and_replaces() {
        let mut m: SortedMap<String, u32> = SortedMap::new();
        assert!(m.is_empty());
        assert_eq!(m.insert("b".into(), 1), None);
        assert_eq!(m.insert("b".into(), 2), Some(1));
        *m.get_or_insert_with("a".into(), || 7) += 1;
        assert_eq!(m.get("a"), Some(&8));
        assert!(m.contains_key("b"));
        assert_eq!(m.remove("b"), Some(2));
        assert_eq!(m.len(), 1);
        assert_eq!(m.values().copied().collect::<Vec<_>>(), vec![8]);
        let n: SortedMap<String, u32> = [("a".to_owned(), 8)].into_iter().collect();
        assert_eq!(m, n);
    }

    #[test]
    fn a_set_iterates_in_order() {
        let s: SortedSet<u32> = [9, 3, 7, 3, 1].into_iter().collect();
        assert_eq!(s.len(), 4);
        assert_eq!(s.iter().copied().collect::<Vec<_>>(), vec![1, 3, 7, 9]);
        assert!(s.contains(&7));
        assert_eq!(s.into_iter().collect::<Vec<_>>(), vec![1, 3, 7, 9]);
    }
}
