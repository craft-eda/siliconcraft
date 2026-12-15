//! The ordered reader list of a node of a network: one `u32` per reader, the order of insertion
//! kept.
//!
//! Most nodes have three or fewer readers, which stay inline (no allocation per node); a longer
//! list is one vector. The struct is 40 bytes whatever the list holds.
//!
//! A list of [`BIG`] entries or more (a reset, an enable or a constant that thousands of gates
//! read) removes an entry without moving the entries after it: the entry stays in the vector and
//! a bit says it is gone, so a removal costs a search and not a shift, and the vector is made
//! compact again when more than half of it is gone. The search is a binary search over the prefix
//! of the list that is in canonical order (the order of the open, a rebuild and
//! [`FanList::sort_canonical`]; pushes after it extend the prefix while they keep the order) and
//! a scan of the rest. The entries a reader sees, their order and their number do not depend on
//! this: [`FanList::iter`], [`FanList::get`] and [`FanList::len`] skip what is gone.
//!
//! What an entry means (a gate or an output slot) is the business of the network that owns the
//! list; [`pack_gate`] and [`pack_slot`] are the packing of `sc-logic`'s `Reader`.

/// The entry of the gate `g` (a local node number below 2^31): the number shifted left by one.
#[must_use]
#[inline]
pub const fn pack_gate(g: u32) -> u32 {
    g << 1
}

/// The entry of the output slot `s` (below 2^31): the number shifted left by one, low bit 1.
#[must_use]
#[inline]
pub const fn pack_slot(s: u32) -> u32 {
    s << 1 | 1
}

/// A list of this many entries or more keeps a removed entry in place with a bit set. Below it a
/// removal shifts the entries after it, which costs less than the bits (a vector of 512 entries
/// is 2 KB, one cache-resident copy); above it the shift grows with the list and the marks do not.
pub const BIG: usize = 512;

/// The state of a long list: the entries, which of them are gone, how many, and how many entries
/// at the start are in canonical order.
#[derive(Clone, Debug)]
struct Big {
    entries: Vec<u32>,
    bits: Vec<u64>,
    count: u32,
    sorted: u32,
}

impl Big {
    #[inline]
    fn is_gone(&self, i: usize) -> bool {
        self.bits
            .get(i / 64)
            .is_some_and(|w| w >> (i % 64) & 1 == 1)
    }
}

/// The entries of a list that does not fit inline.
#[derive(Clone, Debug, Default)]
enum Heap {
    /// The entries are in `inline`.
    #[default]
    None,
    Vec(Vec<u32>),
    Big(Box<Big>),
}

/// The key of the canonical order: the gates by number, then the slots by number.
#[inline]
fn key(x: u32) -> (u32, u32) {
    (x & 1, x >> 1)
}

/// The readers of a node, in list order.
#[derive(Clone, Debug, Default)]
pub struct FanList {
    /// The entries that are in the list.
    len: u32,
    inline: [u32; 3],
    heap: Heap,
}

const _: () = assert!(std::mem::size_of::<FanList>() == 40);

#[cfg(test)]
thread_local! {
    /// How many times a long list took its gone entries out, for the tests.
    static COMPACTED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

impl FanList {
    /// The bytes of the heap memory of a long list; the struct itself is counted by the owner.
    #[must_use]
    pub fn heap_bytes(&self) -> crate::mem::Bytes {
        match &self.heap {
            Heap::None => crate::mem::Bytes::default(),
            Heap::Vec(v) => crate::mem::Bytes::of_vec(v),
            Heap::Big(b) => {
                crate::mem::Bytes::of_vec(&b.entries)
                    + crate::mem::Bytes::of_vec(&b.bits)
                    + crate::mem::Bytes::exact(std::mem::size_of::<Big>() as u64)
            }
        }
    }

    /// The entries as stored and the bits of the ones that are gone (`None` when none is).
    #[must_use]
    #[inline]
    pub fn raw(&self) -> (&[u32], Option<&[u64]>) {
        match &self.heap {
            Heap::None => (&self.inline[..self.len as usize], None),
            Heap::Vec(v) => (v, None),
            Heap::Big(b) => (&b.entries, (b.count > 0).then_some(b.bits.as_slice())),
        }
    }

    /// The number of entries.
    #[must_use]
    #[inline]
    pub fn len(&self) -> usize {
        self.len as usize
    }

    /// Whether there is no entry.
    #[must_use]
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The entries in order.
    #[must_use]
    #[inline]
    pub fn iter(&self) -> FanIter<'_> {
        let (raw, gone) = self.raw();
        FanIter::over(raw, gone, self.len as usize)
    }

    /// Entry `i` in order.
    #[must_use]
    pub fn get(&self, i: usize) -> Option<u32> {
        self.iter().get(i)
    }

    /// The first entry.
    #[must_use]
    pub fn first(&self) -> Option<u32> {
        self.iter().next()
    }

    /// The entries as a vector.
    #[must_use]
    pub fn to_vec(&self) -> Vec<u32> {
        self.iter().collect()
    }

    /// Adds an entry at the end.
    #[inline]
    pub fn push(&mut self, x: u32) {
        let n = self.len as usize;
        match &mut self.heap {
            Heap::None if n < 3 => self.inline[n] = x,
            Heap::None => {
                let mut v = Vec::with_capacity(4);
                v.extend_from_slice(&self.inline);
                v.push(x);
                self.heap = Heap::Vec(v);
            }
            Heap::Vec(v) => {
                v.push(x);
                if v.len() >= BIG {
                    self.make_big();
                }
            }
            Heap::Big(b) => {
                let raw = b.entries.len();
                if b.sorted as usize == raw && b.entries.last().is_none_or(|&l| key(l) <= key(x)) {
                    b.sorted += 1;
                }
                if raw.is_multiple_of(64) {
                    b.bits.push(0);
                }
                b.entries.push(x);
            }
        }
        self.len += 1;
    }

    /// Starts to keep gone entries by a bit: the list is long.
    fn make_big(&mut self) {
        let Heap::Vec(v) = std::mem::take(&mut self.heap) else {
            return;
        };
        let sorted = v
            .windows(2)
            .position(|w| key(w[0]) > key(w[1]))
            .map_or(v.len(), |p| p + 1);
        self.heap = Heap::Big(Box::new(Big {
            bits: vec![0; v.len().div_ceil(64)],
            count: 0,
            sorted: u32::try_from(sorted).unwrap_or(u32::MAX),
            entries: v,
        }));
    }

    /// Takes the gone entries out of the vector, the order of the rest kept; a list that has
    /// shrunk below half of [`BIG`] goes back to a plain vector.
    fn compact(&mut self) {
        let Heap::Big(b) = &mut self.heap else {
            return;
        };
        if b.count > 0 {
            #[cfg(test)]
            COMPACTED.with(|c| c.set(c.get() + 1));
            let sorted = b.sorted as usize;
            let mut at = 0;
            let mut kept_sorted = 0;
            for i in 0..b.entries.len() {
                if !b.is_gone(i) {
                    b.entries[at] = b.entries[i];
                    at += 1;
                    if i < sorted {
                        kept_sorted += 1;
                    }
                }
            }
            b.entries.truncate(at);
            b.bits.clear();
            b.bits.resize(at.div_ceil(64), 0);
            b.count = 0;
            b.sorted = kept_sorted;
        }
        if b.entries.len() < BIG / 2 {
            let Heap::Big(b) = std::mem::take(&mut self.heap) else {
                return;
            };
            self.heap = Heap::Vec(b.entries);
        }
    }

    /// Puts the entries in the canonical order of a list built from the gates and slots: the
    /// gates by number, then the slots by number (equal entries stay next to each other). The
    /// order of [`crate::BitBody::open`], of a rebuild and of the lists `apply` changes.
    pub fn sort_canonical(&mut self) {
        self.compact();
        let n = self.len as usize;
        match &mut self.heap {
            Heap::None => self.inline[..n].sort_unstable_by_key(|&x| key(x)),
            Heap::Vec(v) => v.sort_unstable_by_key(|&x| key(x)),
            Heap::Big(b) => {
                b.entries.sort_unstable_by_key(|&x| key(x));
                b.sorted = u32::try_from(n).unwrap_or(u32::MAX);
            }
        }
    }

    /// Keeps the entries for which `keep` is true, the order of the rest kept. One pass over the
    /// list: the way to drop many entries of one list (the bulk edits of the open).
    pub fn retain(&mut self, mut keep: impl FnMut(u32) -> bool) {
        self.compact();
        match &mut self.heap {
            Heap::None => {
                let n = self.len as usize;
                let mut w = 0;
                for r in 0..n {
                    let x = self.inline[r];
                    if keep(x) {
                        self.inline[w] = x;
                        w += 1;
                    }
                }
                self.len = u32::try_from(w).unwrap_or(u32::MAX);
            }
            Heap::Vec(v) => {
                v.retain(|&x| keep(x));
                self.len = u32::try_from(v.len()).unwrap_or(u32::MAX);
            }
            Heap::Big(b) => {
                b.entries.retain(|&x| keep(x));
                self.len = u32::try_from(b.entries.len()).unwrap_or(u32::MAX);
                b.bits.clear();
                b.bits.resize(b.entries.len().div_ceil(64), 0);
                b.sorted = u32::try_from(
                    b.entries
                        .windows(2)
                        .position(|w| key(w[0]) > key(w[1]))
                        .map_or(b.entries.len(), |p| p + 1),
                )
                .unwrap_or(u32::MAX);
                self.compact();
            }
        }
    }

    /// Removes the first entry equal to `x`, the order of the rest kept.
    #[inline]
    pub fn remove_first(&mut self, x: u32) {
        match &mut self.heap {
            Heap::None => {
                let n = self.len as usize;
                let Some(p) = self.inline[..n].iter().position(|&e| e == x) else {
                    return;
                };
                self.inline.copy_within(p + 1..n, p);
                self.len -= 1;
            }
            Heap::Vec(v) => {
                let Some(p) = v.iter().position(|&e| e == x) else {
                    return;
                };
                v.remove(p);
                self.len -= 1;
            }
            Heap::Big(_) => self.remove_first_big(x),
        }
    }

    /// [`FanList::remove_first`] on a long list: the entry is marked, not moved over.
    fn remove_first_big(&mut self, x: u32) {
        let Heap::Big(b) = &mut self.heap else {
            return;
        };
        let raw = b.entries.len();
        let sorted = (b.sorted as usize).min(raw);
        // the first live entry equal to `x` in the sorted prefix, else in the rest
        let mut found = None;
        let mut i = b.entries[..sorted].partition_point(|&e| key(e) < key(x));
        while i < sorted && b.entries[i] == x {
            if !b.is_gone(i) {
                found = Some(i);
                break;
            }
            i += 1;
        }
        if found.is_none() {
            found = (sorted..raw).find(|&i| b.entries[i] == x && !b.is_gone(i));
        }
        let Some(p) = found else {
            return;
        };
        if p + 1 == raw {
            b.entries.pop();
            if p < sorted {
                b.sorted -= 1;
            }
        } else {
            b.bits[p / 64] |= 1 << (p % 64);
            b.count += 1;
        }
        self.len -= 1;
        // more than half gone, or a list that has shrunk: take them out
        let (count, raw) = (b.count as usize, b.entries.len());
        if count * 2 > raw || raw < BIG / 2 {
            self.compact();
        }
    }

    /// The invariants of a long list, for the tests: the prefix is in order, the counts agree.
    #[cfg(test)]
    fn check(&self) {
        match &self.heap {
            Heap::None => assert!(self.len <= 3),
            Heap::Vec(v) => assert_eq!(self.len as usize, v.len()),
            Heap::Big(b) => {
                assert!(b.sorted as usize <= b.entries.len(), "sorted past the end");
                assert!(
                    b.entries[..b.sorted as usize]
                        .windows(2)
                        .all(|w| key(w[0]) <= key(w[1])),
                    "the sorted prefix is not in order"
                );
                let gone: u32 = b.bits.iter().map(|w| w.count_ones()).sum();
                assert_eq!(gone, b.count, "the bits and the count differ");
                assert_eq!(self.len as usize + b.count as usize, b.entries.len());
                assert!(b.bits.len() >= b.entries.len().div_ceil(64));
                assert!(
                    (0..b.entries.len()).all(|i| !b.is_gone(i) || i < b.entries.len()),
                    "a bit past the end"
                );
                assert!(
                    b.bits
                        .iter()
                        .enumerate()
                        .all(|(w, &word)| word == 0 || w * 64 < b.entries.len()),
                    "a bit set in a word past the entries"
                );
            }
        }
    }
}

/// The entries of a list in order, the ones that are gone skipped.
#[derive(Clone, Debug)]
pub struct FanIter<'a> {
    raw: &'a [u32],
    gone: Option<&'a [u64]>,
    at: usize,
    left: usize,
}

impl<'a> FanIter<'a> {
    /// The entries of `raw` without the ones whose bit is set in `gone`; `live` is how many
    /// there are.
    #[must_use]
    #[inline]
    pub fn over(raw: &'a [u32], gone: Option<&'a [u64]>, live: usize) -> FanIter<'a> {
        FanIter {
            raw,
            gone,
            at: 0,
            left: live,
        }
    }

    /// Entry `i` of those not gone, counted from the start of the iterator.
    #[must_use]
    pub fn get(&self, i: usize) -> Option<u32> {
        match self.gone {
            None => self.raw.get(self.at + i).copied(),
            Some(_) => self.clone().nth(i),
        }
    }
}

impl Iterator for FanIter<'_> {
    type Item = u32;

    #[inline]
    fn next(&mut self) -> Option<u32> {
        loop {
            let x = *self.raw.get(self.at)?;
            let i = self.at;
            self.at += 1;
            if let Some(bits) = self.gone
                && bits.get(i / 64).is_some_and(|w| w >> (i % 64) & 1 == 1)
            {
                continue;
            }
            self.left -= 1;
            return Some(x);
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl ExactSizeIterator for FanIter<'_> {}

impl<'a> IntoIterator for &'a FanList {
    type Item = u32;
    type IntoIter = FanIter<'a>;

    #[inline]
    fn into_iter(self) -> FanIter<'a> {
        self.iter()
    }
}

impl PartialEq<[u32]> for FanList {
    fn eq(&self, other: &[u32]) -> bool {
        self.len() == other.len() && self.iter().zip(other).all(|(a, &b)| a == b)
    }
}

impl<const N: usize> PartialEq<[u32; N]> for FanList {
    fn eq(&self, other: &[u32; N]) -> bool {
        *self == other[..]
    }
}

impl PartialEq for FanList {
    fn eq(&self, other: &FanList) -> bool {
        self.len() == other.len() && self.iter().zip(other.iter()).all(|(a, b)| a == b)
    }
}

impl Eq for FanList {}

#[cfg(test)]
mod tests {
    //! A list against a plain vector under a fixed random sequence of pushes, removals, bulk
    //! drops and sorts: the entries, their order and their number are those of the vector, and
    //! after every step of a list of 256 to 1024 entries the invariants of the marks hold.

    use super::*;

    /// [`BIG`] as the entry numbers of the tests count.
    const BIG32: u32 = 512;
    const _: () = assert!(BIG32 as usize == BIG);

    /// `SplitMix64`, fixed seed.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        fn below(&mut self, n: usize) -> usize {
            usize::try_from(self.next() % n.max(1) as u64).unwrap_or(0)
        }
    }

    fn same(list: &FanList, model: &[u32]) {
        assert_eq!(list.len(), model.len());
        assert_eq!(list.to_vec(), model);
        assert_eq!(list.iter().len(), model.len());
        assert_eq!(list.first(), model.first().copied());
        for i in [
            0,
            1,
            model.len() / 2,
            model.len().saturating_sub(1),
            model.len(),
        ] {
            assert_eq!(list.get(i), model.get(i).copied(), "entry {i}");
        }
    }

    #[test]
    fn the_size_of_a_list_does_not_depend_on_the_marks() {
        assert_eq!(std::mem::size_of::<FanList>(), 40);
    }

    #[test]
    fn a_long_list_removes_by_a_bit_and_keeps_the_order_of_a_vector() {
        let mut rng = Rng(7);
        let mut list = FanList::default();
        let mut model: Vec<u32> = Vec::new();
        let (mut was_big, mut checked_in_range) = (false, 0u32);
        for step in 0..120_000 {
            // the list hovers between 256 and 1024 entries, so the marks and the compaction run
            let grow = match model.len() {
                0..=300 => 3,
                301..=900 => 1,
                _ => 0,
            };
            match rng.below(16) {
                // pushes: mostly in canonical order, some out of it, some twice
                0..=8 if grow > 0 || rng.below(2) == 0 => {
                    let x = if rng.below(4) == 0 {
                        u32::try_from(rng.below(6000)).unwrap_or(0)
                    } else {
                        model
                            .last()
                            .map_or(0, |&l| l + 2 * u32::try_from(rng.below(3)).unwrap_or(0))
                    };
                    list.push(x);
                    model.push(x);
                }
                // removals, the first entry, the last one or any
                9..=13 => {
                    if !model.is_empty() {
                        let at = match rng.below(3) {
                            0 => 0,
                            1 => model.len() - 1,
                            _ => rng.below(model.len()),
                        };
                        let x = model[at];
                        list.remove_first(x);
                        let first = model.iter().position(|&e| e == x).unwrap_or(0);
                        model.remove(first);
                    }
                    // an entry that is not there
                    list.remove_first(1_000_001);
                }
                14 if step % 11 == 0 => {
                    let m = u32::try_from(rng.below(5)).unwrap_or(0) + 2;
                    list.retain(|x| x % m != 0);
                    model.retain(|x| x % m != 0);
                }
                15 if step % 61 == 0 => {
                    list.sort_canonical();
                    model.sort_unstable_by_key(|&x| (x & 1, x >> 1));
                }
                _ => {}
            }
            was_big |= matches!(list.heap, Heap::Big(_));
            let in_range = (256..1024).contains(&model.len());
            checked_in_range += u32::from(in_range);
            if in_range || step % 97 == 0 {
                list.check();
                same(&list, &model);
            }
        }
        list.check();
        same(&list, &model);
        assert!(
            COMPACTED.with(std::cell::Cell::get) > 100,
            "the marks were seldom taken out"
        );
        assert!(was_big, "the sequence never made the list long");
        assert!(
            checked_in_range > 20_000,
            "the list was seldom of 256 to 1024 entries"
        );
    }

    #[test]
    fn removals_from_a_long_list_do_not_move_the_entries_after_them() {
        let mut list = FanList::default();
        for x in 0..4096u32 {
            list.push(x << 1);
        }
        // from the front: a list that shifts costs about 8 M moves here, a marked one none
        for x in 0..1500u32 {
            list.remove_first(x << 1);
        }
        let (raw, gone) = list.raw();
        assert!(
            gone.is_some(),
            "1500 of 4096 are gone and not yet taken out"
        );
        assert_eq!(raw.len(), 4096);
        assert_eq!(list.len(), 4096 - 1500);
        assert_eq!(list.first(), Some(1500 << 1));
        list.check();
    }

    #[test]
    fn a_list_that_shrinks_is_a_plain_vector_again() {
        let mut list = FanList::default();
        for x in 0..2 * BIG32 {
            list.push(x << 1);
        }
        assert!(matches!(list.heap, Heap::Big(_)));
        for x in 0..=(2 * BIG32 - BIG32 / 2) {
            list.remove_first(x << 1);
        }
        assert!(
            matches!(list.heap, Heap::Vec(_)),
            "below half of BIG the marks go"
        );
        list.check();
        assert_eq!(list.len(), BIG / 2 - 1);
    }

    #[test]
    fn taking_the_gone_entries_out_keeps_the_count_of_the_sorted_prefix() {
        let mut list = FanList::default();
        let mut model = Vec::new();
        // 800 entries in order, then three out of order after them
        for x in (0..800u32).map(|x| x << 1).chain([20, 10, 6]) {
            list.push(x);
            model.push(x);
        }
        // removals from the front mark; past half of the vector they are taken out
        for x in (0..450u32).map(|x| x << 1) {
            list.remove_first(x);
            model.remove(model.iter().position(|&e| e == x).unwrap_or(0));
            list.check();
        }
        assert!(
            COMPACTED.with(std::cell::Cell::get) > 0,
            "the marks were taken out"
        );
        same(&list, &model);
        // the entries out of order are found by the scan of what follows the sorted prefix
        for x in [10, 20, 6] {
            list.remove_first(x);
            model.remove(model.iter().position(|&e| e == x).unwrap_or(0));
            list.check();
            same(&list, &model);
        }
    }

    #[test]
    fn removing_the_last_entry_of_a_sorted_list_shortens_the_sorted_prefix() {
        let mut list = FanList::default();
        for x in 0..2 * BIG32 {
            list.push(x << 1);
        }
        for x in (BIG32..2 * BIG32).rev() {
            list.remove_first(x << 1);
            list.check();
        }
        assert_eq!(list.len(), BIG);
    }
}
