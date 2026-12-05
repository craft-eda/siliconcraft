//! A map from node ids to small values that is sized by the nodes a walk touches, not by the
//! network: the scratch of the node passes (MFFC labels, cone tables, divisor marks) is one per
//! thread, so its size must not grow with the design.
//!
//! Open addressing over a power-of-two table with a multiplicative hash and linear probing. The
//! table grows when it is half full and keeps its size over [`IdMap::clear`], which costs the
//! entries that were set (`used`), so a scratch is as large as the largest walk it saw. Lookups
//! only: nothing iterates the table, so no output depends on its order.

/// The marker of a free slot; node ids are below it.
const FREE: u32 = u32::MAX;

/// A map from node id to `V`, cleared in time proportional to its entries.
#[derive(Clone, Debug)]
pub struct IdMap<V: Copy + Default> {
    keys: Vec<u32>,
    vals: Vec<V>,
    /// The slots in use, in insertion order.
    used: Vec<u32>,
}

impl<V: Copy + Default> Default for IdMap<V> {
    fn default() -> IdMap<V> {
        IdMap {
            keys: Vec::new(),
            vals: Vec::new(),
            used: Vec::new(),
        }
    }
}

impl<V: Copy + Default> IdMap<V> {
    /// An empty map.
    #[must_use]
    pub fn new() -> IdMap<V> {
        IdMap::default()
    }

    fn start(&self, id: u32) -> usize {
        (id.wrapping_mul(0x9E37_79B1) >> 7) as usize & (self.keys.len() - 1)
    }

    fn find(&self, id: u32) -> Option<usize> {
        if self.keys.is_empty() {
            return None;
        }
        let mut i = self.start(id);
        loop {
            let k = self.keys[i];
            if k == id {
                return Some(i);
            }
            if k == FREE {
                return None;
            }
            i = (i + 1) & (self.keys.len() - 1);
        }
    }

    /// The value of `id`, if set.
    #[must_use]
    pub fn get(&self, id: u32) -> Option<V> {
        self.find(id).map(|i| self.vals[i])
    }

    /// Whether `id` is set.
    #[must_use]
    pub fn contains(&self, id: u32) -> bool {
        self.find(id).is_some()
    }

    fn grow(&mut self) {
        let cap = (self.keys.len() * 2).max(64);
        let old_keys = std::mem::replace(&mut self.keys, vec![FREE; cap]);
        let old_vals = std::mem::replace(&mut self.vals, vec![V::default(); cap]);
        let old_used = std::mem::take(&mut self.used);
        for s in old_used {
            let (k, v) = (old_keys[s as usize], old_vals[s as usize]);
            let at = self.insert_slot(k);
            self.vals[at] = v;
        }
    }

    /// The slot of `id`, which must not be in the table; marks it used.
    fn insert_slot(&mut self, id: u32) -> usize {
        let mut i = self.start(id);
        while self.keys[i] != FREE {
            i = (i + 1) & (self.keys.len() - 1);
        }
        self.keys[i] = id;
        self.used.push(u32::try_from(i).unwrap_or(u32::MAX));
        i
    }

    /// The value of `id`, set to the default first when it is not set.
    pub fn entry(&mut self, id: u32) -> &mut V {
        debug_assert_ne!(id, FREE);
        if let Some(i) = self.find(id) {
            return &mut self.vals[i];
        }
        if (self.used.len() + 1) * 2 > self.keys.len() {
            self.grow();
        }
        let i = self.insert_slot(id);
        self.vals[i] = V::default();
        &mut self.vals[i]
    }

    /// Sets `id` to `v`.
    pub fn insert(&mut self, id: u32, v: V) {
        *self.entry(id) = v;
    }

    /// Removes every entry; the table keeps its size.
    pub fn clear(&mut self) {
        for s in self.used.drain(..) {
            self.keys[s as usize] = FREE;
        }
    }

    /// The number of entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.used.len()
    }

    /// Whether no entry is set.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.used.is_empty()
    }

    /// The bytes of the table (it is the size of the largest walk).
    #[must_use]
    pub fn footprint(&self) -> usize {
        self.keys.len() * (4 + std::mem::size_of::<V>()) + self.used.len() * 4
    }
}

#[cfg(test)]
mod tests {
    use super::IdMap;

    #[test]
    fn it_keeps_what_was_set_across_growth_and_forgets_it_on_clear() {
        let mut m: IdMap<i32> = IdMap::new();
        for id in 0..1000u32 {
            *m.entry(id * 7919) += i32::try_from(id).unwrap_or(0) + 1;
        }
        for id in 0..1000u32 {
            assert_eq!(m.get(id * 7919), Some(i32::try_from(id).unwrap_or(0) + 1));
        }
        assert_eq!(m.get(1), None);
        assert_eq!(m.len(), 1000);
        m.clear();
        assert!(m.is_empty());
        assert_eq!(m.get(7919), None);
        *m.entry(7919) += 5;
        assert_eq!(m.get(7919), Some(5));
    }
}
