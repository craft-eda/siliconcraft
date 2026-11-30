//! The one structural hash of the logic network: the key of a gate and the table of the gates.
//!
//! A gate is identified by its kind (AND or XOR), its two operands as literals in literal order
//! and the region tag it hashes in; an XOR key has uncomplemented operands (the parity goes on
//! the result). Two gates with different tags never merge, so a datapath region keeps its own
//! gates. The key is over raw `u32` literals (`node << 1 | complement`): the same encoding for
//! the global literals of the Bit IR and for the local ones of a network.
//!
//! The table is a `hashbrown::HashTable` over `(key, node)` with the fixed hash of the key, so a
//! lookup costs the same on every run and no iteration order exists: the table is only looked up
//! and changed.
//!
//! Why here: this is the one structural hash, owned by the crate of the Bit IR so the logic
//! network (`StrashKey`, the table of the `Xag` and of the `IncAig`, in `sc-logic`) uses it now and
//! the Bit IR and the lowerer of `sc-synth` can use it later; the hash of the lowerer, of the
//! adder sink and of `sc-check` is still its own. Choice recorded (root rule on crates): the
//! table is `hashbrown::HashTable` (already a dependency of `sc-db`, passes cargo-deny, the
//! caller gives the hash and the equality, no hasher state), not an own open-addressing table.
//! Measured (release, `network_time` steady, `IncAig` rows, median of 3 interleaved runs against
//! the own table, load average about 12 on 16 cores): `build_miss` and `build_hit` 0.54 to 0.85 of
//! the own table's time, `renumber` 0.76 to 0.79, `replace_1pct` 0.98 to 1.03 (inside the spread),
//! on `multiplier`, `voter` and a generated AIG of 100000 gates.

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
        // the tag and the kind move the word; one odd multiplier spreads it to the top bits and
        // the fold brings them down, because the table picks the slot by the low bits and its
        // control byte by the top bits
        let w = w ^ u64::from(self.tx).wrapping_mul(0xD6E8_FEB8_6659_FD93);
        let h = w.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^ (h >> 32)
    }
}

/// The table of the gates: key to the node made for it.
///
/// The table is `hashbrown::HashTable` over `(key, node)` entries with the fixed hash of
/// [`Key`], so a lookup costs the same on every run. It is only looked up and changed: no code
/// iterates it, so its slot order reaches no output.
#[derive(Clone, Debug, Default)]
pub struct HashTable {
    t: hashbrown::HashTable<(Key, u32)>,
}

impl HashTable {
    /// An empty table.
    #[must_use]
    pub fn new() -> HashTable {
        HashTable::default()
    }

    /// The node made for `key`.
    #[must_use]
    #[inline]
    pub fn get(&self, key: &Key) -> Option<u32> {
        self.t.find(key.hash(), |e| e.0 == *key).map(|e| e.1)
    }

    /// Records the node made for `key`; returns the node it had before, if any.
    #[inline]
    pub fn insert(&mut self, key: Key, id: u32) -> Option<u32> {
        match self.t.entry(key.hash(), |e| e.0 == key, |e| e.0.hash()) {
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
        self.t
            .find_entry(key.hash(), |e| e.0 == *key)
            .ok()
            .map(|o| o.remove().0.1)
    }

    /// The bytes of the table: the entries in use against the entries the allocation holds
    /// (16 bytes each; the control bytes are not counted).
    #[must_use]
    pub fn bytes(&self) -> crate::mem::Bytes {
        let size = std::mem::size_of::<(Key, u32)>() as u64;
        crate::mem::Bytes {
            used: self.len() as u64 * size,
            cap: self.t.capacity() as u64 * size,
        }
    }

    /// The number of keys in the table.
    #[must_use]
    pub fn len(&self) -> usize {
        self.t.len()
    }

    /// Whether the table holds no key.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.t.is_empty()
    }

    /// Empties the table, keeping its room.
    pub fn clear(&mut self) {
        self.t.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
