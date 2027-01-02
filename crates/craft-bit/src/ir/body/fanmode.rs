//! How a session keeps who reads a node: [`FanMode`], with the two modes [`Readers`] and
//! [`Counts`].
//!
//! - `Readers` keeps the ordered reader list of every node ([`crate::fan::FanList`], 40 bytes a
//!   node, a heap vector for the long lists and, for a list of 512 entries or more, the bits of
//!   the entries that are gone). `BitNet` of `craft-logic` wraps it: the algorithms
//!   of the mutable AIG walk the readers of a node.
//! - `Counts` keeps one counter for each node, the references on it: its gate readers (one for
//!   each operand), its slot readers and its role references (4 bytes a node, counted in parallel
//!   at open). It has no reader list, so a call that needs one (`readers`, `reader_push`,
//!   `permute`) does not exist on it: misuse is a type error, not a run-time check. A bulk pass
//!   that only needs to know when a node loses its last reader (the sweep of
//!   [`crate::BitBody::apply`]) uses this mode.
//!
//! The counters are in blocks of [`BLOCK`] ([`RefCounts`]), so they are made, reset and grown
//! without a copy of the whole array, and the open makes every block in its own task.

use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

/// The counters of the references on every local node, in blocks.
#[derive(Debug, Default)]
pub struct RefCounts {
    chunks: Vec<Vec<AtomicU32>>,
    len: usize,
}

impl Clone for RefCounts {
    fn clone(&self) -> Self {
        RefCounts {
            chunks: self
                .chunks
                .iter()
                .map(|c| {
                    c.iter()
                        .map(|a| AtomicU32::new(a.load(Ordering::Relaxed)))
                        .collect()
                })
                .collect(),
            len: self.len,
        }
    }
}

impl RefCounts {
    /// `n` counters at 0, every block made by its own task.
    pub(super) fn zeroed<P: Par>(par: &P, n: usize) -> RefCounts {
        let chunks = par.map(n.div_ceil(BLOCK), |b| {
            (0..BLOCK.min(n - b * BLOCK))
                .map(|_| AtomicU32::new(0))
                .collect()
        });
        RefCounts { chunks, len: n }
    }

    /// The counter of local node `l`.
    #[inline]
    pub(super) fn at(&self, l: u32) -> &AtomicU32 {
        &self.chunks[l as usize / BLOCK][l as usize % BLOCK]
    }

    /// The references on local node `l`.
    #[inline]
    pub(super) fn get(&self, l: u32) -> u32 {
        self.at(l).load(Ordering::Relaxed)
    }

    /// `extra` more counters at 0 (the gates made).
    pub(super) fn grow(&mut self, extra: usize) {
        for _ in 0..extra {
            if self.chunks.last().is_none_or(|c| c.len() == BLOCK) {
                self.chunks.push(Vec::new());
            }
            if let Some(c) = self.chunks.last_mut() {
                c.push(AtomicU32::new(0));
            }
        }
        self.len += extra;
    }

    /// Every counter back to 0, one task for each block.
    pub(super) fn reset<P: Par>(&self, par: &P) {
        par.map(self.chunks.len(), |b| {
            for a in &self.chunks[b] {
                a.store(0, Ordering::Relaxed);
            }
        });
    }

    /// The number of counters.
    pub(super) fn len(&self) -> usize {
        self.len
    }

    fn bytes(&self) -> Bytes {
        Bytes {
            used: self.len as u64 * 4,
            cap: self.chunks.iter().map(|c| c.capacity() as u64 * 4).sum(),
        }
    }
}

/// The counters of an `apply`: the session's own in `Counts` mode, a temporary one in `Readers`.
pub enum CountsRef<'a> {
    /// Made for this call.
    Own(RefCounts),
    /// The session's.
    Shared(&'a RefCounts),
}

impl std::ops::Deref for CountsRef<'_> {
    type Target = RefCounts;
    fn deref(&self) -> &RefCounts {
        match self {
            CountsRef::Own(c) => c,
            CountsRef::Shared(c) => c,
        }
    }
}

/// A change of a reader list: `add` the entry `packed` to the list of `target`, or remove the
/// first entry equal to it.
#[derive(Copy, Clone, Debug)]
pub struct Event {
    pub(super) target: u32,
    pub(super) packed: u32,
    pub(super) add: bool,
}

/// The mode of a session: what it keeps about the readers of a node. Sealed: `Readers` and
/// `Counts` are the modes.
pub trait FanMode:
    sealed::Sealed + Sized + Clone + std::fmt::Debug + Send + Sync + 'static
{
    /// What the session holds, one entry for each local id.
    type Fan: Clone + std::fmt::Debug + Send + Sync;
    /// Whether the open builds the table of the gates (and reports the duplicates). A mode that
    /// does not leaves the table empty with room for every gate, for the pass that fills it.
    const BUILDS_TABLE: bool;
    /// Whether the reader lists are kept up to date by the edits of `apply` (events are made).
    const LISTS: bool;
    /// Built at open from the operands, the slot drivers and the role references.
    #[doc(hidden)]
    fn build<P: Par>(
        par: &P,
        ops: &[[u32; 2]],
        drv: &[u32],
        pins: &BTreeMap<u32, u32>,
    ) -> Self::Fan;
    /// `extra` more empty entries (gates made).
    #[doc(hidden)]
    fn grow(fan: &mut Self::Fan, extra: usize);
    /// Room for `extra` more entries.
    #[doc(hidden)]
    fn reserve(fan: &mut Self::Fan, extra: usize);
    /// The bytes of the lists and of what they hold on the heap.
    #[doc(hidden)]
    fn bytes(fan: &Self::Fan) -> (Bytes, Bytes);
    /// The references on every node after the edits of an `apply`, as the counters of the sweep.
    #[doc(hidden)]
    fn counts<'a, P: Par>(fan: &'a Self::Fan, par: &P, n: usize) -> CountsRef<'a>;
    /// Brings the lists to the state of the edited `ops` and `drv` from the changes in `events`
    /// (in order), or builds them again when the changes are many.
    #[doc(hidden)]
    fn update<P: Par>(
        fan: &mut Self::Fan,
        par: &P,
        events: &[Event],
        ops: &[[u32; 2]],
        drv: &[u32],
    );
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::Readers {}
    impl Sealed for super::Counts {}
}

/// The session keeps the ordered reader list of every node.
#[derive(Copy, Clone, Debug, Default)]
pub struct Readers;

/// The session keeps the number of references on every node and no list.
#[derive(Copy, Clone, Debug, Default)]
pub struct Counts;

/// Counts the references of the live gates and of the slots, and the role references, into
/// `rc` (which is at 0): one task for each block of gates or slots, atomic adds.
pub(super) fn count_into<P: Par>(
    par: &P,
    rc: &RefCounts,
    ops: &[[u32; 2]],
    drv: &[u32],
    pins: Option<&BTreeMap<u32, u32>>,
) {
    let n = ops.len();
    let gate_blocks = n.div_ceil(BLOCK);
    let slot_blocks = drv.len().div_ceil(BLOCK);
    par.map(gate_blocks + slot_blocks, |b| {
        if b < gate_blocks {
            for l in (b * BLOCK).max(1)..((b + 1) * BLOCK).min(n) {
                let [a, c] = ops[l];
                if a < NOGATE {
                    rc.at(a >> 1).fetch_add(1, Ordering::Relaxed);
                    rc.at(c >> 1).fetch_add(1, Ordering::Relaxed);
                }
            }
        } else {
            let s0 = (b - gate_blocks) * BLOCK;
            for &d in &drv[s0..(s0 + BLOCK).min(drv.len())] {
                rc.at(d >> 1).fetch_add(1, Ordering::Relaxed);
            }
        }
    });
    // the role references: a few for each arithmetic region
    for (&l, &c) in pins.into_iter().flatten() {
        rc.at(l).fetch_add(c, Ordering::Relaxed);
    }
}

impl FanMode for Readers {
    type Fan = Vec<FanList>;
    const BUILDS_TABLE: bool = true;
    const LISTS: bool = true;

    fn build<P: Par>(
        par: &P,
        ops: &[[u32; 2]],
        drv: &[u32],
        _pins: &BTreeMap<u32, u32>,
    ) -> Vec<FanList> {
        build_readers(par, ops, drv)
    }

    fn grow(fan: &mut Vec<FanList>, extra: usize) {
        fan.resize_with(fan.len() + extra, FanList::default);
    }

    fn reserve(fan: &mut Vec<FanList>, extra: usize) {
        fan.reserve_exact(extra);
    }

    fn bytes(fan: &Vec<FanList>) -> (Bytes, Bytes) {
        let mut heap = Bytes::default();
        for f in fan {
            heap += f.heap_bytes();
        }
        (Bytes::of_vec(fan), heap)
    }

    fn counts<'a, P: Par>(_fan: &'a Vec<FanList>, par: &P, n: usize) -> CountsRef<'a> {
        CountsRef::Own(RefCounts::zeroed(par, n))
    }

    fn update<P: Par>(
        fan: &mut Vec<FanList>,
        par: &P,
        events: &[Event],
        ops: &[[u32; 2]],
        drv: &[u32],
    ) {
        let n = fan.len();
        if events.len() > n / 8 {
            *fan = build_readers(par, ops, drv);
            return;
        }
        // per range of targets, the events of that range in event order: every block of events
        // cuts its entries by range and every range takes the blocks in order
        let range = BLOCK.max(n.div_ceil(64));
        let ranges = n.div_ceil(range).max(1);
        let cut: Vec<Vec<Vec<Event>>> = par.map(events.len().div_ceil(BLOCK), |b| {
            let mut by: Vec<Vec<Event>> = vec![Vec::new(); ranges];
            for &e in &events[b * BLOCK..((b + 1) * BLOCK).min(events.len())] {
                by[e.target as usize / range].push(e);
            }
            by
        });
        let bounds: Vec<usize> = (0..=ranges).map(|t| (t * range).min(n)).collect();
        par.parts_mut(fan, &bounds, |t, part| {
            let t0 = t * range;
            let mut added: Vec<u32> = Vec::new();
            for c in &cut {
                for e in &c[t] {
                    let list = &mut part[e.target as usize - t0];
                    if e.add {
                        list.push(e.packed);
                        added.push(e.target);
                    } else {
                        list.remove_first(e.packed);
                    }
                }
            }
            // the canonical order of a rebuild: a removal keeps it, an addition is sorted in
            added.sort_unstable();
            added.dedup();
            for t in added {
                part[t as usize - t0].sort_canonical();
            }
        });
    }
}

impl FanMode for Counts {
    type Fan = RefCounts;
    const BUILDS_TABLE: bool = false;
    const LISTS: bool = false;

    fn build<P: Par>(
        par: &P,
        ops: &[[u32; 2]],
        drv: &[u32],
        pins: &BTreeMap<u32, u32>,
    ) -> RefCounts {
        let rc = RefCounts::zeroed(par, ops.len());
        count_into(par, &rc, ops, drv, Some(pins));
        rc
    }

    fn grow(fan: &mut RefCounts, extra: usize) {
        fan.grow(extra);
    }

    fn reserve(_fan: &mut RefCounts, _extra: usize) {}

    fn bytes(fan: &RefCounts) -> (Bytes, Bytes) {
        (fan.bytes(), Bytes::default())
    }

    fn counts<'a, P: Par>(fan: &'a RefCounts, par: &P, n: usize) -> CountsRef<'a> {
        debug_assert_eq!(fan.len(), n, "one counter for each local id");
        fan.reset(par);
        CountsRef::Shared(fan)
    }

    fn update<P: Par>(
        _fan: &mut RefCounts,
        _par: &P,
        _events: &[Event],
        _ops: &[[u32; 2]],
        _drv: &[u32],
    ) {
    }
}
