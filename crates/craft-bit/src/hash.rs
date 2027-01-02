//! The one structural hash of the logic network: the key of a gate and the table of the gates.
//!
//! A gate is identified by its kind (AND or XOR), its two operands as literals in literal order
//! and the region tag it hashes in; an XOR key has uncomplemented operands (the parity goes on
//! the result). Two gates with different tags never merge, so a datapath region keeps its own
//! gates. The key is over raw `u32` literals (`node << 1 | complement`): the same encoding for
//! the global literals of the Bit IR and for the local ones of a session.
//!
//! The table is a vector of `hashbrown::HashTable` shards over `(key, node)` with the fixed hash
//! of the key, so a lookup costs the same on every run and no iteration order exists: the table
//! is only looked up and changed. The shard is picked by bits of the hash that neither the slot
//! (low bits) nor the control byte (top 7 bits) of `hashbrown` use. One shard for a small table;
//! the number of shards depends only on the number of items, so [`HashTable::build`] fills the
//! shards in parallel, each in the order of the items, and the result does not depend on the
//! number of threads.
//!
//! The craft-logic network (`StrashKey`, the table of the test network `IncAig`) and the
//! session of a Bit IR body ([`crate::BitBody`]) use this key and table. The hash of the
//! lowerer of `sc-synth` and the adder sink (`BitSink`) hash through it too; the hash of
//! `sc-check` is still its own. Choice recorded (root rule on crates): `hashbrown::HashTable` (already a dependency of `craft-db`, passes
//! cargo-deny, the caller gives the hash and the equality, no hasher state), not an own
//! open-addressing table; measured on the `IncAig` rows of `network_time` it took 0.54 to 0.85
//! of the own table's time to build.

use craft_core::id::DpRegionId;

use std::sync::Mutex;

use crate::flat::Par;

/// The identity of a gate over raw literals.
#[derive(Copy, Clone, Eq, PartialEq, Hash, Debug)]
pub struct Key {
    a: u32,
    b: u32,
    /// `tag << 1 | xor`.
    tx: u32,
}

/// The tag of a gate made in region `dp`: 0 for none, else the region number plus one. The one
/// mapping of the session and of the builders.
#[must_use]
#[inline]
pub fn tag_of(dp: Option<DpRegionId>) -> u32 {
    dp.map_or(0, |r| r.raw() + 1)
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
        // the tag and the kind move the word; one odd multiplier spreads it to the top bits and
        // the fold brings them down, because the table picks the slot by the low bits and its
        // control byte by the top bits
        let w = w ^ u64::from(self.tx).wrapping_mul(0xD6E8_FEB8_6659_FD93);
        let h = w.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^ (h >> 32)
    }
}

/// Items per task of [`HashTable::build`].
const BUILD_CHUNK: usize = 16_384;
/// The most shards are `1 << MAX_SHARD_BITS`.
const MAX_SHARD_BITS: u32 = 10;
/// Keys for each shard of a table (at most `MAX_SHARD_BITS` bits of shards). The striped view
/// takes one lock for each shard, so the shard count bounds how often tasks that probe at random
/// meet on a held lock. Measured on `layered:1048576` (strash, 5.7 million locks taken): with
/// 65 536 keys a shard (16 locks) 10% of the locks waited at 8 threads; with 4096 (256 locks)
/// 0.3% at 8 threads and 0.6% at 16. A function of `items` only.
const SHARD_KEYS: usize = 4096;
/// The number of shard bits of a table that holds `items` keys: a function of `items` only.
fn shard_bits(items: usize) -> u32 {
    (items / SHARD_KEYS)
        .next_power_of_two()
        .trailing_zeros()
        .min(MAX_SHARD_BITS)
}

/// The bit of the hash where the shard number starts: above the slot bits and below the 7 bits of
/// the control byte.
const SHARD_AT: u32 = 40;

type Shard = hashbrown::HashTable<(Key, u32)>;

/// The table of the gates: key to the node made for it, in shards.
#[derive(Clone, Debug)]
pub struct HashTable {
    shards: Vec<Shard>,
    mask: usize,
}

impl Default for HashTable {
    fn default() -> Self {
        HashTable::new()
    }
}

impl HashTable {
    /// An empty table of one shard.
    #[must_use]
    pub fn new() -> HashTable {
        HashTable::with_shards(0)
    }

    fn with_shards(bits: u32) -> HashTable {
        HashTable {
            shards: (0..1usize << bits)
                .map(|_| hashbrown::HashTable::new())
                .collect(),
            mask: (1usize << bits) - 1,
        }
    }

    #[inline]
    fn shard_of(&self, h: u64) -> usize {
        (h >> SHARD_AT) as usize & self.mask
    }

    /// The node made for `key`.
    #[must_use]
    #[inline]
    pub fn get(&self, key: &Key) -> Option<u32> {
        let h = key.hash();
        self.shards[self.shard_of(h)]
            .find(h, |e| e.0 == *key)
            .map(|e| e.1)
    }

    /// Records the node made for `key`; returns the node it had before, if any.
    #[inline]
    pub fn insert(&mut self, key: Key, id: u32) -> Option<u32> {
        let h = key.hash();
        let s = self.shard_of(h);
        match self.shards[s].entry(h, |e| e.0 == key, |e| e.0.hash()) {
            hashbrown::hash_table::Entry::Occupied(mut o) => {
                Some(std::mem::replace(&mut o.get_mut().1, id))
            }
            hashbrown::hash_table::Entry::Vacant(v) => {
                v.insert((key, id));
                None
            }
        }
    }

    /// Forgets `key`; returns its node.
    #[inline]
    pub fn remove(&mut self, key: &Key) -> Option<u32> {
        let h = key.hash();
        let s = self.shard_of(h);
        self.shards[s]
            .find_entry(h, |e| e.0 == *key)
            .ok()
            .map(|o| o.remove().0.1)
    }

    /// The bytes of the table: the entries in use against the entries the allocations hold
    /// (16 bytes each; the control bytes are not counted).
    #[must_use]
    pub fn bytes(&self) -> crate::mem::Bytes {
        let size = std::mem::size_of::<(Key, u32)>() as u64;
        let cap: usize = self.shards.iter().map(hashbrown::HashTable::capacity).sum();
        crate::mem::Bytes {
            used: self.len() as u64 * size,
            cap: cap as u64 * size,
        }
    }

    /// The number of keys in the table.
    #[must_use]
    pub fn len(&self) -> usize {
        self.shards.iter().map(hashbrown::HashTable::len).sum()
    }

    /// Whether the table holds no key.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Makes room for `extra` more keys, spread over the shards.
    pub fn reserve(&mut self, extra: usize) {
        let each = extra / self.shards.len() + 1;
        for s in &mut self.shards {
            s.reserve(each, |e| e.0.hash());
        }
    }

    /// An empty table with room for `items` keys: the shard count follows `items` only and every
    /// shard reserves its share in its own task, so the table is the same at any thread count and
    /// its memory is one allocation per shard, made once.
    #[must_use]
    pub fn reserved<P: Par>(par: &P, items: usize) -> HashTable {
        let mut t = HashTable::with_shards(shard_bits(items));
        t.reserve_par(par, items);
        t
    }

    /// [`HashTable::reserve`] with every shard reserved in its own task. Serial: the list of
    /// parts (one entry for each shard).
    pub fn reserve_par<P: Par>(&mut self, par: &P, extra: usize) {
        let each = extra / self.shards.len() + 1;
        let bounds: Vec<usize> = (0..=self.shards.len()).collect();
        par.parts_mut(&mut self.shards, &bounds, |_, part| {
            for s in part {
                s.reserve(each, |e| e.0.hash());
            }
        });
    }

    /// A view for tasks that insert, look up and remove at once: every shard behind its own
    /// lock. Keys of different shards never wait for each other; the table is borrowed for the
    /// life of the view.
    #[must_use]
    pub fn striped(&mut self) -> Striped<'_> {
        Striped {
            mask: self.mask,
            shards: self.shards.iter_mut().map(Mutex::new).collect(),
        }
    }

    /// The entries as (key, node) in a fixed order, for the tests that check the table against
    /// the gates.
    #[cfg(test)]
    pub(crate) fn entries(&self) -> Vec<(Key, u32)> {
        let mut v: Vec<(Key, u32)> = self.shards.iter().flat_map(|s| s.iter().copied()).collect();
        v.sort_unstable_by_key(|e| (e.0.a, e.0.b, e.0.tx));
        v
    }

    /// Empties the table, keeping its room.
    pub fn clear(&mut self) {
        for s in &mut self.shards {
            s.clear();
        }
    }

    /// Builds the table of `items` items in order: `item(i)` is the key and the node of item `i`,
    /// or `None` for an item that is no gate. An item whose key is in the table already (an
    /// earlier item has it) is not put in; the pair (this node, the node that holds the key) is
    /// returned, in item order. So the lowest item wins and the result is the same at any thread
    /// count: the shards are filled in parallel, each one in the order of the items, and their
    /// number follows `items` only. The memory held at once is the table and the entries of every
    /// chunk until the shards are built (16 bytes an item, and 24 bytes for each chunk and shard
    /// for the empty lists). Peak above the start for 20 million keys (`hash_build_peak` of
    /// `tests/it/hash_mem.rs`): 981 MB with 65 536 keys a shard (at most 2^8 shards) and 1012 MB
    /// with 4096 (at most 2^10), the table 559 MB and 615 MB (more shards round the capacity of
    /// each one up), so the scratch is 422 MB and 397 MB.
    pub fn build<P: Par>(
        par: &P,
        items: usize,
        item: impl Fn(usize) -> Option<(Key, u32)> + Sync,
    ) -> (HashTable, Vec<(u32, u32)>) {
        let mut table = HashTable::with_shards(shard_bits(items));
        let n_shards = table.shards.len();
        let chunks = items.div_ceil(BUILD_CHUNK);
        // per chunk, the entries of each shard in item order
        let probe = &table;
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
            let mut sh = Shard::with_capacity(count);
            let mut dups = Vec::new();
            for p in &parts {
                for &(k, id) in &p[s] {
                    let h = k.hash();
                    if let Some(e) = sh.find(h, |e| e.0 == k) {
                        dups.push((id, e.1));
                    } else {
                        sh.insert_unique(h, (k, id), |e| e.0.hash());
                    }
                }
            }
            (sh, dups)
        });
        let mut dups = Vec::new();
        for (s, (sh, d)) in built.into_iter().enumerate() {
            table.shards[s] = sh;
            dups.extend(d);
        }
        dups.sort_unstable();
        (table, dups)
    }
}

/// The table seen by tasks that change it at once ([`HashTable::striped`]): one lock for each
/// shard. The result of a set of calls does not depend on their order: an insert keeps the
/// lowest node of a key and a removal names the node it expects.
pub struct Striped<'a> {
    mask: usize,
    shards: Vec<Mutex<&'a mut Shard>>,
}

#[allow(
    clippy::must_use_candidate,
    reason = "a caller that only wants the effect ignores the answer"
)]
impl<'a> Striped<'a> {
    #[inline]
    fn shard_of(&self, h: u64) -> usize {
        (h >> SHARD_AT) as usize & self.mask
    }

    #[inline]
    fn lock(&self, h: u64) -> std::sync::MutexGuard<'_, &'a mut Shard> {
        // a task that panicked while it held the lock leaves the shard as it was
        self.shards[self.shard_of(h)]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Records `id` for `key` when the key is absent or held by a higher node, and returns the
    /// node that holds the key afterwards (the lowest node ever offered for it). A node with the
    /// pending bit (bit 31) is higher than every node without it, so a pass can offer its nodes
    /// pending and keep what an earlier wave made.
    #[inline]
    pub fn find_or_insert_min(&self, key: Key, id: u32) -> u32 {
        let h = key.hash();
        let mut g = self.lock(h);
        match g.entry(h, |e| e.0 == key, |e| e.0.hash()) {
            hashbrown::hash_table::Entry::Occupied(mut o) => {
                let held = &mut o.get_mut().1;
                if id < *held {
                    *held = id;
                }
                *held
            }
            hashbrown::hash_table::Entry::Vacant(v) => {
                v.insert((key, id));
                id
            }
        }
    }

    /// [`Striped::find_or_insert_min`] that also says which node lost the key: `None` when the
    /// key was absent or `id` was not the lowest; the node that held it when `id` took it.
    #[inline]
    pub fn offer_min(&self, key: Key, id: u32) -> (u32, Option<u32>) {
        let h = key.hash();
        let mut g = self.lock(h);
        match g.entry(h, |e| e.0 == key, |e| e.0.hash()) {
            hashbrown::hash_table::Entry::Occupied(mut o) => {
                let held = &mut o.get_mut().1;
                if id < *held {
                    let old = std::mem::replace(held, id);
                    (id, Some(old))
                } else {
                    (*held, None)
                }
            }
            hashbrown::hash_table::Entry::Vacant(v) => {
                v.insert((key, id));
                (id, None)
            }
        }
    }

    /// The node that holds `key`.
    #[must_use]
    #[inline]
    pub fn get(&self, key: &Key) -> Option<u32> {
        let h = key.hash();
        self.lock(h).find(h, |e| e.0 == *key).map(|e| e.1)
    }

    /// Forgets `key` when it is held by `id`; returns whether it was. A gate that lost its key to
    /// a lower one leaves the entry of the holder alone.
    #[inline]
    pub fn remove_if(&self, key: &Key, id: u32) -> bool {
        let h = key.hash();
        let mut g = self.lock(h);
        match g.find_entry(h, |e| e.0 == *key) {
            Ok(o) if o.get().1 == id => {
                o.remove();
                true
            }
            _ => false,
        }
    }

    /// Forgets `key`; returns its node.
    #[inline]
    pub fn remove(&self, key: &Key) -> Option<u32> {
        let h = key.hash();
        let mut g = self.lock(h);
        g.find_entry(h, |e| e.0 == *key)
            .ok()
            .map(|o| o.remove().0.1)
    }
}

#[cfg(test)]
#[allow(clippy::cast_possible_truncation, reason = "test indices are small")]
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
    fn the_shard_count_follows_the_item_count_only_and_reserve_is_per_shard() {
        use crate::flat_par_tests::Threads;
        for items in [0usize, 100, 70_000, 300_000, 20_000_000] {
            let a = HashTable::reserved(&Serial, items);
            let b = HashTable::reserved(&Threads(8), items);
            assert_eq!(a.shards.len(), b.shards.len());
            assert_eq!(a.shards.len(), 1usize << shard_bits(items));
            assert!(
                a.shards
                    .iter()
                    .all(|s| s.capacity() >= items / a.shards.len())
            );
        }
        assert_eq!(
            HashTable::reserved(&Serial, 20_000_000).shards.len(),
            1 << MAX_SHARD_BITS
        );
    }

    #[test]
    fn striped_inserts_keep_the_lowest_node_in_any_order_and_remove_if_names_the_holder() {
        use crate::flat_par_tests::Threads;
        let keys: Vec<Key> = (0..2000u32)
            .map(|i| Key::and(2 * (i % 97) + 2, 2 * (i % 97) + 4, 0))
            .collect();
        for threads in [1usize, 8] {
            let mut t = HashTable::reserved(&Serial, keys.len());
            let s = t.striped();
            // 2000 offers for 97 keys, the node of an offer is its index, offered by many tasks
            Threads(threads).map(keys.len(), |i| {
                let id = (keys.len() - 1 - i) as u32;
                s.find_or_insert_min(keys[id as usize], id);
            });
            for (k, key) in keys.iter().enumerate().take(97) {
                assert_eq!(s.get(key), Some(k as u32), "{threads} threads");
            }
            assert!(
                !s.remove_if(&keys[0], 5000),
                "a node that does not hold the key"
            );
            assert!(s.remove_if(&keys[0], 0));
            assert_eq!(s.get(&keys[0]), None);
            assert_eq!(s.remove(&keys[1]), Some(1));
            assert_eq!(s.remove(&keys[1]), None);
            // a pending node never beats a final one
            assert_eq!(s.find_or_insert_min(keys[2], 7 | 1 << 31), 2);
            assert_eq!(s.find_or_insert_min(keys[0], 9 | 1 << 31), 9 | 1 << 31);
            assert_eq!(s.find_or_insert_min(keys[0], 3), 3);
            drop(s);
            assert_eq!(t.len(), 96);
        }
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
