//! The one structural hash of the logic network: the key of a gate and the table of the gates.
//!
//! A gate is identified by its kind (AND or XOR), its two operands as literals in literal order
//! and the region tag it hashes in; an XOR key has uncomplemented operands (the parity goes on
//! the result). Two gates with different tags never merge, so a datapath region keeps its own
//! gates. The key is over raw `u32` literals (`node << 1 | complement`): the same encoding for
//! the global literals of the Bit IR and for the local ones of a network.
//!
//! The table is open addressing with linear probing over power-of-two slot arrays, with a fixed
//! hash, so a lookup costs the same on every run and no iteration order exists: the table is
//! only looked up and changed. It is split in shards by key bits (one shard for a small table),
//! so [`HashTable::build`] fills the shards in parallel, each in the order of the items, and the
//! result does not depend on the number of threads. The number of shards depends only on the
//! number of items.
//!
//! The sc-logic network (`StrashKey`, the table of the `Xag` and of the `IncAig`) uses this key
//! and table. The hash of the lowerer of `sc-synth`, of the adder sink and of `sc-check` is
//! its own.

#![allow(
    clippy::cast_possible_truncation,
    reason = "the shard and the slot are the low bits of a 64-bit hash, masked to the table size"
)]

use crate::flat::Par;

/// The identity of a gate over raw literals.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct Key {
    a: u32,
    b: u32,
    /// `tag << 1 | xor`.
    tx: u32,
}

/// The largest region tag a key holds (31 bits: the low bit of the packed word is the kind).
pub const MAX_TAG: u32 = (1 << 31) - 1;

impl Key {
    /// The key of `a & b` in `tag`: the operands in literal order.
    ///
    /// # Panics
    /// When `tag` is above [`MAX_TAG`].
    #[must_use]
    #[inline]
    pub fn and(a: u32, b: u32, tag: u32) -> Key {
        assert!(tag <= MAX_TAG, "a region tag needs 31 bits");
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        Key { a, b, tx: tag << 1 }
    }

    /// The key of `a ^ b` in `tag`, and whether the result is the complement of the gate (an odd
    /// number of complemented operands). The operands are stored uncomplemented, in literal
    /// order.
    ///
    /// # Panics
    /// When `tag` is above [`MAX_TAG`].
    #[must_use]
    #[inline]
    pub fn xor(a: u32, b: u32, tag: u32) -> (Key, bool) {
        assert!(tag <= MAX_TAG, "a region tag needs 31 bits");
        let flip = (a ^ b) & 1 == 1;
        let (a, b) = (a & !1, b & !1);
        let (a, b) = if a <= b { (a, b) } else { (b, a) };
        (
            Key {
                a,
                b,
                tx: tag << 1 | 1,
            },
            flip,
        )
    }

    /// A key from operands that are in literal order already (and uncomplemented for an XOR),
    /// as [`Key::operands`] gives them.
    ///
    /// # Panics
    /// When `tag` is above [`MAX_TAG`].
    #[must_use]
    #[inline]
    pub fn from_parts(xor: bool, a: u32, b: u32, tag: u32) -> Key {
        assert!(tag <= MAX_TAG, "a region tag needs 31 bits");
        Key {
            a,
            b,
            tx: tag << 1 | u32::from(xor),
        }
    }

    /// Whether the gate is an XOR.
    #[must_use]
    #[inline]
    pub fn is_xor(self) -> bool {
        self.tx & 1 == 1
    }

    /// The operands in literal order.
    #[must_use]
    #[inline]
    pub fn operands(self) -> [u32; 2] {
        [self.a, self.b]
    }

    /// The region tag.
    #[must_use]
    #[inline]
    pub fn tag(self) -> u32 {
        self.tx >> 1
    }

    #[inline]
    fn hash(self) -> u64 {
        let w = u64::from(self.a) << 32 | u64::from(self.b);
        // the tag and the kind move the word; one odd multiplier spreads it, and the top bits
        // (the shard, then the slot) are the best mixed
        let w = w ^ u64::from(self.tx).wrapping_mul(0xD6E8_FEB8_6659_FD93);
        w.wrapping_mul(0x9E37_79B9_7F4A_7C15)
    }
}

#[derive(Copy, Clone, Debug)]
struct Slot {
    a: u32,
    b: u32,
    tx: u32,
    id: u32,
}

/// `a` of a free slot. A literal is below `u32::MAX - 1`, so neither marker is a key.
const EMPTY: u32 = u32::MAX;
/// `a` of a slot that held a key that was removed.
const TOMB: u32 = u32::MAX - 1;

const FREE: Slot = Slot {
    a: EMPTY,
    b: 0,
    tx: 0,
    id: 0,
};

#[derive(Clone, Debug)]
struct Shard {
    slots: Vec<Slot>,
    /// Live entries and tombstones.
    used: usize,
    live: usize,
}

impl Shard {
    fn with_slots(n: usize) -> Shard {
        Shard {
            slots: vec![FREE; n.next_power_of_two().max(16)],
            used: 0,
            live: 0,
        }
    }

    #[inline]
    fn start(&self, h: u64) -> usize {
        (h >> 32) as usize & (self.slots.len() - 1)
    }

    #[inline]
    fn find(&self, key: Key, h: u64) -> Option<usize> {
        let mask = self.slots.len() - 1;
        let mut i = self.start(h);
        loop {
            let s = self.slots[i];
            if s.a == key.a && s.b == key.b && s.tx == key.tx {
                return Some(i);
            }
            if s.a == EMPTY {
                return None;
            }
            i = (i + 1) & mask;
        }
    }

    /// Puts an entry that is not in the table, in the first free or removed slot of its probe.
    #[inline]
    fn place(&mut self, key: Key, h: u64, id: u32) {
        let mask = self.slots.len() - 1;
        let mut i = self.start(h);
        while self.slots[i].a < TOMB {
            i = (i + 1) & mask;
        }
        if self.slots[i].a == EMPTY {
            self.used += 1;
        }
        self.slots[i] = Slot {
            a: key.a,
            b: key.b,
            tx: key.tx,
            id,
        };
        self.live += 1;
    }

    fn insert(&mut self, key: Key, h: u64, id: u32) -> Option<u32> {
        if let Some(i) = self.find(key, h) {
            return Some(std::mem::replace(&mut self.slots[i].id, id));
        }
        if (self.used + 1) * 2 > self.slots.len() {
            let cap = if (self.live + 1) * 4 > self.slots.len() {
                self.slots.len() * 2
            } else {
                self.slots.len()
            };
            let old = std::mem::replace(&mut self.slots, vec![FREE; cap]);
            self.used = 0;
            self.live = 0;
            for s in old {
                if s.a < TOMB {
                    let k = Key {
                        a: s.a,
                        b: s.b,
                        tx: s.tx,
                    };
                    self.place(k, k.hash(), s.id);
                }
            }
        }
        self.place(key, h, id);
        None
    }

    fn remove(&mut self, key: Key, h: u64) -> Option<u32> {
        let i = self.find(key, h)?;
        let id = self.slots[i].id;
        self.slots[i] = Slot {
            a: TOMB,
            b: 0,
            tx: 0,
            id: 0,
        };
        self.live -= 1;
        Some(id)
    }
}

/// The table of the gates: key to the node made for it.
#[derive(Clone, Debug)]
pub struct HashTable {
    shards: Vec<Shard>,
    /// `shards.len() - 1`; the shard is the top bits of the hash.
    mask: usize,
    shift: u32,
}

/// The items one chunk of [`HashTable::build`] hands out, and the most shards a table has.
const BUILD_CHUNK: usize = 16_384;
const MAX_SHARD_BITS: u32 = 5;

impl Default for HashTable {
    fn default() -> Self {
        HashTable::new()
    }
}

impl HashTable {
    /// An empty table of one shard.
    #[must_use]
    pub fn new() -> HashTable {
        HashTable::with_shards(0, 16)
    }

    fn with_shards(bits: u32, slots_each: usize) -> HashTable {
        HashTable {
            shards: (0..1usize << bits)
                .map(|_| Shard::with_slots(slots_each))
                .collect(),
            mask: (1usize << bits) - 1,
            shift: 64 - bits.max(1),
        }
    }

    #[inline]
    fn shard_of(&self, h: u64) -> usize {
        (h >> self.shift) as usize & self.mask
    }

    /// The node made for `key`.
    #[must_use]
    #[inline]
    pub fn get(&self, key: &Key) -> Option<u32> {
        let h = key.hash();
        let sh = &self.shards[self.shard_of(h)];
        sh.find(*key, h).map(|i| sh.slots[i].id)
    }

    /// Records the node made for `key`; returns the node it had before, if any.
    #[inline]
    pub fn insert(&mut self, key: Key, id: u32) -> Option<u32> {
        let h = key.hash();
        let s = self.shard_of(h);
        self.shards[s].insert(key, h, id)
    }

    /// Forgets `key`; returns its node.
    #[inline]
    pub fn remove(&mut self, key: &Key) -> Option<u32> {
        let h = key.hash();
        let s = self.shard_of(h);
        self.shards[s].remove(*key, h)
    }

    /// The bytes of the table: the entries in use (16 bytes each) against the slots allocated.
    #[must_use]
    pub fn bytes(&self) -> crate::mem::Bytes {
        let cap: usize = self.shards.iter().map(|s| s.slots.capacity()).sum();
        let size = std::mem::size_of::<Slot>() as u64;
        crate::mem::Bytes {
            used: self.len() as u64 * size,
            cap: cap as u64 * size,
        }
    }

    /// The number of keys in the table.
    #[must_use]
    pub fn len(&self) -> usize {
        self.shards.iter().map(|s| s.live).sum()
    }

    /// Whether the table holds no key.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Empties the table, keeping its room.
    pub fn clear(&mut self) {
        for s in &mut self.shards {
            s.slots.fill(FREE);
            s.used = 0;
            s.live = 0;
        }
    }

    /// Builds the table of `items` items in order: `item(i)` is the key and the node of item `i`,
    /// or `None` for an item that is no gate. An item whose key is in the table already (an
    /// earlier item has it) is not put in; the pair (this node, the node that holds the key) is
    /// returned, in item order. So the lowest item wins and the result is the same at any thread
    /// count: the shards are filled in parallel, each one in the order of the items, and their
    /// number follows `items` only. The memory held at once is the entries of one chunk per
    /// running thread and the table.
    pub fn build<P: Par>(
        par: &P,
        items: usize,
        item: impl Fn(usize) -> Option<(Key, u32)> + Sync,
    ) -> (HashTable, Vec<(u32, u32)>) {
        let bits = (items / 65_536)
            .next_power_of_two()
            .trailing_zeros()
            .min(MAX_SHARD_BITS);
        let probe = HashTable::with_shards(bits, 16);
        let n_shards = probe.shards.len();
        let chunks = items.div_ceil(BUILD_CHUNK);
        // per chunk, the entries of each shard in item order
        let parts: Vec<Vec<Vec<(Key, u32)>>> = par.map(chunks, |c| {
            let mut by_shard: Vec<Vec<(Key, u32)>> = vec![Vec::new(); n_shards];
            for i in c * BUILD_CHUNK..((c + 1) * BUILD_CHUNK).min(items) {
                if let Some((k, id)) = item(i) {
                    by_shard[probe.shard_of(k.hash())].push((k, id));
                }
            }
            by_shard
        });
        let built: Vec<(Shard, Vec<(u32, u32)>)> = par.map(n_shards, |s| {
            let count: usize = parts.iter().map(|p| p[s].len()).sum();
            let mut sh = Shard::with_slots(count * 2);
            let mut dups = Vec::new();
            for p in &parts {
                for &(k, id) in &p[s] {
                    let h = k.hash();
                    match sh.find(k, h) {
                        Some(i) => dups.push((id, sh.slots[i].id)),
                        None => {
                            sh.place(k, h, id);
                        }
                    }
                }
            }
            (sh, dups)
        });
        let mut table = HashTable::with_shards(bits, 16);
        let mut dups = Vec::new();
        for (s, (sh, d)) in built.into_iter().enumerate() {
            table.shards[s] = sh;
            dups.extend(d);
        }
        dups.sort_unstable();
        (table, dups)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flat::Serial;

    #[test]
    fn a_key_is_the_kind_the_operands_in_order_and_the_tag() {
        let k = Key::and(8, 4, 3);
        assert_eq!(k.operands(), [4, 8]);
        assert_eq!((k.is_xor(), k.tag()), (false, 3));
        assert_eq!(k, Key::and(4, 8, 3));
        assert_ne!(k, Key::and(4, 8, 0));
        // an XOR has uncomplemented operands and the parity on the result
        let (x, flip) = Key::xor(9, 4, 0);
        assert_eq!((x.operands(), x.is_xor(), flip), ([4, 8], true, true));
        let (y, flip) = Key::xor(8, 5, 0);
        assert_eq!((y, flip), (x, true));
        assert_eq!(Key::xor(9, 5, 0), (x, false));
        assert_ne!(x, Key::and(4, 8, 0));
        assert_eq!(Key::from_parts(true, 4, 8, 0), x);
    }

    #[test]
    #[should_panic(expected = "31 bits")]
    fn a_tag_past_31_bits_is_refused() {
        let _ = Key::and(2, 4, 1 << 31);
    }

    #[test]
    fn insert_get_remove_and_growth() {
        let mut t = HashTable::new();
        for i in 0..5000u32 {
            assert_eq!(t.insert(Key::and(2 * i + 2, 2 * i + 4, i % 3), i), None);
        }
        assert_eq!(t.len(), 5000);
        for i in 0..5000u32 {
            assert_eq!(t.get(&Key::and(2 * i + 2, 2 * i + 4, i % 3)), Some(i));
        }
        assert_eq!(t.get(&Key::and(2, 4, 2)), None);
        // a second insert gives the earlier node and overwrites
        assert_eq!(t.insert(Key::and(2, 4, 0), 99), Some(0));
        assert_eq!(t.get(&Key::and(2, 4, 0)), Some(99));
        for i in (0..5000u32).step_by(2) {
            assert!(t.remove(&Key::and(2 * i + 2, 2 * i + 4, i % 3)).is_some());
        }
        assert_eq!(t.len(), 2500);
        assert_eq!(t.remove(&Key::and(2, 4, 0)), None);
        // a removed slot is reused and the probe still finds what is behind it
        for i in (0..5000u32).step_by(2) {
            t.insert(Key::and(2 * i + 2, 2 * i + 4, i % 3), i + 7);
        }
        for i in 0..5000u32 {
            let want = if i % 2 == 0 { i + 7 } else { i };
            assert_eq!(t.get(&Key::and(2 * i + 2, 2 * i + 4, i % 3)), Some(want));
        }
        t.clear();
        assert!(t.is_empty() && t.get(&Key::and(2, 4, 0)).is_none());
    }

    #[test]
    fn build_keeps_the_lowest_item_and_reports_the_others_in_order() {
        // item i has key (i % 7, i % 7 + 1): every key repeats; sharded (more than 65536 items)
        let n = 300_000usize;
        let item = |i: usize| {
            if i % 11 == 5 {
                return None;
            }
            let k = (i % 7919) as u32;
            Some((Key::and(2 * k + 2, 2 * k + 4, 0), i as u32))
        };
        let (t, dups) = HashTable::build(&Serial, n, item);
        let mut want = HashTable::new();
        let mut want_dups = Vec::new();
        for i in 0..n {
            if let Some((k, id)) = item(i) {
                match want.get(&k) {
                    Some(first) => want_dups.push((id, first)),
                    None => {
                        want.insert(k, id);
                    }
                }
            }
        }
        assert_eq!(dups, want_dups);
        assert_eq!(t.len(), want.len());
        assert!(t.shards.len() > 1);
        for i in 0..n {
            if let Some((k, _)) = item(i) {
                assert_eq!(t.get(&k), want.get(&k));
            }
        }
    }
}
