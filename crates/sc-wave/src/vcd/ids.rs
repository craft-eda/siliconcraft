//! Identifier codes: a table from the bytes of a code to the index of a signal.
//!
//! The table is built from the `$var` commands as they are read, so it grows with the header
//! and never with a number the file states. A lookup does not allocate.

/// The most signals of a file: the index of a signal is a `u32` and `u32::MAX` is free.
pub(crate) const MAX_SIGNALS: usize = u32::MAX as usize - 1;
/// The most bytes of all identifier codes of a file: the offsets are `u32`.
const MAX_ARENA: usize = u32::MAX as usize;

/// Identifier code bytes to signal index.
#[derive(Debug, Default)]
pub(crate) struct IdTable {
    /// The bytes of the codes, one after the other in the order of the signals.
    arena: Vec<u8>,
    /// The end of the code of signal `i` in `arena` (its start is the end of signal `i - 1`).
    ends: Vec<u32>,
    /// Open addressing: signal index plus one, 0 for a free slot. The length is a power of two.
    slots: Vec<u32>,
}

/// Why an insert failed.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Full {
    /// More than [`MAX_SIGNALS`] signals.
    Signals,
    /// More than 4 GiB of identifier codes.
    Bytes,
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "a hash: the low bits are enough"
)]
fn hash(id: &[u8]) -> usize {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in id {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    (h ^ (h >> 29)) as usize
}

impl IdTable {
    /// The code of signal `i`.
    pub(crate) fn code(&self, i: u32) -> &[u8] {
        let i = i as usize;
        let start = if i == 0 { 0 } else { self.ends[i - 1] as usize };
        &self.arena[start..self.ends[i] as usize]
    }

    /// The signal with code `id`.
    #[inline]
    pub(crate) fn get(&self, id: &[u8]) -> Option<u32> {
        if self.slots.is_empty() {
            return None;
        }
        let mask = self.slots.len() - 1;
        let mut at = hash(id) & mask;
        loop {
            let s = self.slots[at];
            if s == 0 {
                return None;
            }
            if self.code(s - 1) == id {
                return Some(s - 1);
            }
            at = (at + 1) & mask;
        }
    }

    /// The signal with code `id`, added if there is none: the signal and whether it is new.
    pub(crate) fn insert(&mut self, id: &[u8]) -> Result<(u32, bool), Full> {
        if let Some(s) = self.get(id) {
            return Ok((s, false));
        }
        if self.ends.len() >= MAX_SIGNALS {
            return Err(Full::Signals);
        }
        if self.arena.len() + id.len() > MAX_ARENA {
            return Err(Full::Bytes);
        }
        if (self.ends.len() + 1) * 2 > self.slots.len() {
            self.grow();
        }
        let sig = u32::try_from(self.ends.len()).map_err(|_| Full::Signals)?;
        self.arena.extend_from_slice(id);
        self.ends
            .push(u32::try_from(self.arena.len()).map_err(|_| Full::Bytes)?);
        self.place(sig);
        Ok((sig, true))
    }

    fn place(&mut self, sig: u32) {
        let mask = self.slots.len() - 1;
        let mut at = hash(self.code(sig)) & mask;
        while self.slots[at] != 0 {
            at = (at + 1) & mask;
        }
        self.slots[at] = sig + 1;
    }

    fn grow(&mut self) {
        let size = (self.slots.len() * 2).max(1024);
        self.slots = vec![0; size];
        for sig in 0..self.ends.len() {
            #[allow(clippy::cast_possible_truncation, reason = "below MAX_SIGNALS")]
            self.place(sig as u32);
        }
    }
}
