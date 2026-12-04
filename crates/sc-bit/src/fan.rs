//! The ordered reader list of a node of a network: one `u32` per reader, the order of insertion
//! kept.
//!
//! Most nodes have three or fewer readers, which stay inline (no allocation per node); a longer
//! list lives in `heap` as a whole, so the list is always one slice. What an entry means (a gate
//! or an output slot) is the business of the network that owns the list; [`pack_gate`] and
//! [`pack_slot`] are the packing of `sc-logic`'s `Reader`.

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

/// The readers of a node, in list order.
#[derive(Clone, Debug, Default)]
pub struct FanList {
    len: u32,
    inline: [u32; 3],
    heap: Vec<u32>,
}

impl FanList {
    /// The bytes of the heap vector of a long list; the struct itself is counted by the owner.
    #[must_use]
    pub fn heap_bytes(&self) -> crate::mem::Bytes {
        crate::mem::Bytes::of_vec(&self.heap)
    }

    /// Adds an entry at the end.
    #[inline]
    pub fn push(&mut self, x: u32) {
        let n = self.len as usize;
        if self.heap.is_empty() && n < 3 {
            self.inline[n] = x;
        } else {
            if self.heap.is_empty() {
                self.heap.extend_from_slice(&self.inline);
            }
            self.heap.push(x);
        }
        self.len += 1;
    }

    /// Puts the entries in the canonical order of a list built from the gates and slots: the
    /// gates by number, then the slots by number (equal entries stay next to each other). The
    /// order of [`crate::BitBody::open`], of a rebuild and of the lists `apply` changes.
    pub fn sort_canonical(&mut self) {
        let n = self.len as usize;
        let s: &mut [u32] = if self.heap.is_empty() {
            &mut self.inline[..n]
        } else {
            &mut self.heap
        };
        s.sort_unstable_by_key(|&x| (x & 1, x >> 1));
    }

    /// Keeps the entries for which `keep` is true, the order of the rest kept. One pass over the
    /// list: the way to drop many entries of one list (the bulk edits of the open).
    pub fn retain(&mut self, mut keep: impl FnMut(u32) -> bool) {
        let n = self.len as usize;
        if self.heap.is_empty() {
            let mut w = 0;
            for r in 0..n {
                let x = self.inline[r];
                if keep(x) {
                    self.inline[w] = x;
                    w += 1;
                }
            }
            self.len = u32::try_from(w).unwrap_or(u32::MAX);
        } else {
            self.heap.retain(|&x| keep(x));
            self.len = u32::try_from(self.heap.len()).unwrap_or(u32::MAX);
        }
    }

    /// Removes the first entry equal to `x`, the order of the rest kept.
    #[inline]
    pub fn remove_first(&mut self, x: u32) {
        let Some(p) = self.iter().position(|&e| e == x) else {
            return;
        };
        if self.heap.is_empty() {
            self.inline.copy_within(p + 1..self.len as usize, p);
        } else {
            self.heap.remove(p);
        }
        self.len -= 1;
    }
}

impl std::ops::Deref for FanList {
    type Target = [u32];
    #[inline]
    fn deref(&self) -> &[u32] {
        if self.heap.is_empty() {
            &self.inline[..self.len as usize]
        } else {
            &self.heap
        }
    }
}
