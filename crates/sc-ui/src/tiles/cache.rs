//! A cache capped by bytes, evicting the least recently used entry.
//!
//! Cost: `insert`, `get` and an eviction are amortised O(1). The age order is a queue of
//! `(tick, key)` pairs; a touch pushes a new pair and the old one goes stale, and a stale pair
//! (its tick is not the entry's tick) is dropped when it reaches the front. The queue is rebuilt
//! once it holds more than twice the entries, which costs O(n log n) once per n touches. An
//! eviction that meets kept entries at the front of the queue steps over them and puts them back,
//! so it costs O(kept entries at the front) on top; the cache is over its cap then only while
//! the kept entries alone are.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;

/// A byte-capped LRU map.
pub struct ByteLru<K, V> {
    cap: usize,
    used: usize,
    tick: u64,
    map: HashMap<K, (V, usize, u64)>,
    /// Pairs of tick and key, oldest first; a pair is current when the entry has that tick.
    queue: VecDeque<(u64, K)>,
    /// The class of a key (for the bytes per class) and the bytes held per class.
    class_of: fn(&K) -> u64,
    by_class: HashMap<u64, usize>,
}

impl<K: Hash + Eq + Copy, V> ByteLru<K, V> {
    /// An empty cache of at most `cap` bytes.
    #[must_use]
    #[cfg(test)]
    pub fn new(cap: usize) -> Self {
        Self::with_class(cap, |_| 0)
    }

    /// An empty cache that also counts the bytes held per class of key (`class_of`), in constant
    /// work per insert and eviction.
    #[must_use]
    pub fn with_class(cap: usize, class_of: fn(&K) -> u64) -> Self {
        Self {
            cap,
            used: 0,
            tick: 0,
            map: HashMap::new(),
            queue: VecDeque::new(),
            class_of,
            by_class: HashMap::new(),
        }
    }

    /// The bytes held by the keys of `class`.
    #[must_use]
    pub fn class_bytes(&self, class: u64) -> usize {
        self.by_class.get(&class).copied().unwrap_or(0)
    }

    fn account(&mut self, key: &K, add: usize, sub: usize) {
        let e = self.by_class.entry((self.class_of)(key)).or_insert(0);
        *e = (*e + add).saturating_sub(sub);
    }

    /// Adds or replaces `key`. Evicts least recently used entries (never the new one, never one
    /// in `keep`) until the total is within the cap or only kept entries are left. So the cache
    /// holds more than its cap while `keep` alone is larger than it. Returns the evicted keys.
    pub fn insert(&mut self, key: K, value: V, bytes: usize, keep: &HashSet<K>) -> Vec<K> {
        self.tick += 1;
        let old = self
            .map
            .insert(key, (value, bytes, self.tick))
            .map_or(0, |(_, old, _)| old);
        self.used -= old;
        self.used += bytes;
        self.account(&key, bytes, old);
        if self.queue.len() > 2 * self.map.len() + 16 {
            self.compact();
        }
        self.queue.push_back((self.tick, key));
        self.evict(keep, Some(key))
    }

    /// Evicts least recently used entries that are not in `keep` until the total is within the
    /// cap or only kept entries are left. Returns the evicted keys.
    pub fn trim(&mut self, keep: &HashSet<K>) -> Vec<K> {
        self.evict(keep, None)
    }

    fn evict(&mut self, keep: &HashSet<K>, also: Option<K>) -> Vec<K> {
        let mut evicted = Vec::new();
        let mut skipped = Vec::new();
        while self.used > self.cap {
            let Some((tick, k)) = self.queue.pop_front() else {
                break;
            };
            if self.map.get(&k).is_none_or(|e| e.2 != tick) {
                continue;
            }
            if keep.contains(&k) || Some(k) == also {
                skipped.push((tick, k));
                continue;
            }
            if let Some((_, b, _)) = self.map.remove(&k) {
                self.used -= b;
                self.account(&k, 0, b);
            }
            evicted.push(k);
        }
        for p in skipped.into_iter().rev() {
            self.queue.push_front(p);
        }
        evicted
    }

    /// The value, marked as most recently used.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        self.tick += 1;
        let tick = self.tick;
        if self.queue.len() > 2 * self.map.len() + 16 {
            self.compact();
        }
        let e = self.map.get_mut(key)?;
        e.2 = tick;
        self.queue.push_back((tick, *key));
        Some(&e.0)
    }

    /// Drops the stale pairs of the queue.
    fn compact(&mut self) {
        let mut live: Vec<(u64, K)> = self.map.iter().map(|(k, v)| (v.2, *k)).collect();
        live.sort_unstable_by_key(|p| p.0);
        self.queue = live.into();
    }

    /// The value without touching the order.
    #[must_use]
    pub fn peek(&self, key: &K) -> Option<&V> {
        self.map.get(key).map(|e| &e.0)
    }

    /// Changes the value of `key` in place with `f`, which returns its new size in bytes, without
    /// touching the order and without evicting (the next `insert` or `trim` does). False when the
    /// key is not held.
    pub fn update(&mut self, key: &K, f: impl FnOnce(&mut V) -> usize) -> bool {
        let Some(e) = self.map.get_mut(key) else {
            return false;
        };
        let old = e.1;
        let new = f(&mut e.0);
        e.1 = new;
        self.used = self.used - old + new;
        self.account(key, new, old);
        true
    }

    /// The bytes of an entry.
    #[must_use]
    pub fn bytes_of(&self, key: &K) -> Option<usize> {
        self.map.get(key).map(|e| e.1)
    }

    /// Drops `key`; true when it was held. Its pair in the age queue goes stale.
    pub fn remove(&mut self, key: &K) -> bool {
        match self.map.remove(key) {
            Some((_, b, _)) => {
                self.used -= b;
                self.account(key, 0, b);
                true
            }
            None => false,
        }
    }

    /// The keys held, in no order.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.map.keys()
    }

    /// The cap in bytes.
    #[must_use]
    pub fn cap(&self) -> usize {
        self.cap
    }

    /// Bytes held.
    #[must_use]
    pub fn used(&self) -> usize {
        self.used
    }

    /// Entries held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.map.len()
    }

    /// True when empty.
    #[must_use]
    #[allow(dead_code, reason = "the pair of `len`")]
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}
