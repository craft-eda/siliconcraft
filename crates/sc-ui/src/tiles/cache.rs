//! A cache capped by bytes, evicting the least recently used entry.

use std::collections::HashMap;
use std::hash::Hash;

/// A byte-capped LRU map.
pub struct ByteLru<K, V> {
    cap: usize,
    used: usize,
    tick: u64,
    map: HashMap<K, (V, usize, u64)>,
}

impl<K: Hash + Eq + Copy, V> ByteLru<K, V> {
    /// An empty cache of at most `cap` bytes.
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            cap,
            used: 0,
            tick: 0,
            map: HashMap::new(),
        }
    }

    /// Adds or replaces `key`. Evicts least recently used entries (never the new one) until the
    /// total is within the cap or only the new entry is left. Returns the evicted keys.
    pub fn insert(&mut self, key: K, value: V, bytes: usize) -> Vec<K> {
        self.tick += 1;
        if let Some((_, old, _)) = self.map.insert(key, (value, bytes, self.tick)) {
            self.used -= old;
        }
        self.used += bytes;
        let mut evicted = Vec::new();
        while self.used > self.cap && self.map.len() > 1 {
            let victim = self
                .map
                .iter()
                .filter(|(k, _)| **k != key)
                .min_by_key(|(_, v)| v.2)
                .map(|(k, _)| *k);
            let Some(victim) = victim else { break };
            if let Some((_, b, _)) = self.map.remove(&victim) {
                self.used -= b;
            }
            evicted.push(victim);
        }
        evicted
    }

    /// The value, marked as most recently used.
    pub fn get(&mut self, key: &K) -> Option<&V> {
        self.tick += 1;
        let tick = self.tick;
        self.map.get_mut(key).map(|e| {
            e.2 = tick;
            &e.0
        })
    }

    /// The value without touching the order.
    #[must_use]
    pub fn peek(&self, key: &K) -> Option<&V> {
        self.map.get(key).map(|e| &e.0)
    }

    /// The keys held, in no order.
    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.map.keys()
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
