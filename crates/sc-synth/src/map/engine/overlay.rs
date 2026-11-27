//! The overlay ledger: one speculative evaluation of a node of the exact area pass against the
//! frozen global state, and the records it leaves (its `Eval`).
//!
//! An evaluation reads the global counts and implementations but never writes them: its own
//! changes live in the overlay. What it leaves is what a later check needs to decide whether
//! the evaluation is what the serial pass would have done at this node's turn (see `rounds`):
//!
//! - for each count it touched: the value at the start and the lowest slack of its
//!   comparisons (`v - k` for a comparison `v <= k`, the value after the step for `dec`, the
//!   value before for `inc`);
//! - for each implementation and each arrival it touched: the value at the start (every write is
//!   preceded by a read of the entry, and a first touch is recorded as a read in any case);
//! - the net change of each count, the final value of each implementation and arrival that
//!   changed, and the ties found.
//!
//! All six lists are sorted by entry inside the task that made them. The hash tables are never
//! iterated: the entries are kept in the order of their first touch and sorted at the end, so
//! nothing depends on the layout of a table.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "a module has fewer than MAX_NODES nodes, so an entry number fits u32, and a reference count is far below 2^31"
)]

use std::cell::RefCell;

use super::ledger::{Global, Imp, Ledger};

/// A count read: the entry, its value at the start of the evaluation and the lowest slack of
/// the comparisons made on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct CRead {
    pub(super) key: u32,
    pub(super) start: u32,
    pub(super) slack: i32,
}

/// What one evaluation read and wrote, each list sorted by entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Eval {
    pub(super) creads: Vec<CRead>,
    pub(super) ireads: Vec<(u32, Imp)>,
    pub(super) areads: Vec<(u32, u32)>,
    pub(super) cwrites: Vec<(u32, i32)>,
    pub(super) iwrites: Vec<(u32, Imp)>,
    pub(super) awrites: Vec<(u32, u32)>,
    pub(super) ties: u64,
}

impl Eval {
    /// The number of entries read.
    pub(super) fn reads(&self) -> usize {
        self.creads.len() + self.ireads.len() + self.areads.len()
    }

    /// Whether the evaluation changes anything in the ledger (ties aside).
    pub(super) fn changed(&self) -> bool {
        !self.cwrites.is_empty() || !self.iwrites.is_empty() || !self.awrites.is_empty()
    }
}

/// A table from an entry to its record: open addressing over `u32` keys, with the records in
/// the order of their first touch. A cleared table costs one increment (the slots carry a
/// stamp), not a pass over its slots.
struct Map<T> {
    stamp: u32,
    slots: Vec<(u32, u32, u32)>,
    ents: Vec<(u32, T)>,
}

const SLOTS: usize = 256;
/// A table that grew beyond this many slots (or records) is cut back when it is cleared, so one
/// huge evaluation does not make every later one clear and probe a big table, and a thread keeps
/// at most `KEEP_SLOTS` slots of 12 bytes and `KEEP_SLOTS` records of at most 20 bytes for each
/// of the three tables (about 1.6 MiB in all).
const KEEP_SLOTS: usize = 1 << 14;

impl<T> Map<T> {
    fn new() -> Self {
        Map {
            stamp: 1,
            slots: vec![(0, 0, 0); SLOTS],
            ents: Vec::new(),
        }
    }

    fn clear(&mut self) {
        self.ents.clear();
        if self.ents.capacity() > KEEP_SLOTS {
            self.ents = Vec::new();
        }
        if self.slots.len() > KEEP_SLOTS {
            self.slots = vec![(0, 0, 0); SLOTS];
            self.stamp = 1;
        } else if self.stamp == u32::MAX {
            self.slots.iter_mut().for_each(|s| *s = (0, 0, 0));
            self.stamp = 1;
        } else {
            self.stamp += 1;
        }
    }

    fn hash(&self, key: u32) -> usize {
        (u64::from(key).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 32) as usize & (self.slots.len() - 1)
    }

    /// The position of the record of `key` in `ents`, made by `init` when the key is new.
    fn index(&mut self, key: u32, init: impl FnOnce() -> T) -> usize {
        if (self.ents.len() + 1) * 2 > self.slots.len() {
            self.grow();
        }
        let mask = self.slots.len() - 1;
        let mut at = self.hash(key);
        loop {
            let (stamp, k, i) = self.slots[at];
            if stamp != self.stamp {
                self.slots[at] = (self.stamp, key, self.ents.len() as u32);
                self.ents.push((key, init()));
                return self.ents.len() - 1;
            }
            if k == key {
                return i as usize;
            }
            at = (at + 1) & mask;
        }
    }

    /// Doubles the slots and puts every record back, in the order of `ents`.
    fn grow(&mut self) {
        let len = self.slots.len() * 2;
        self.slots = vec![(0, 0, 0); len];
        self.stamp = 1;
        let mask = len - 1;
        for i in 0..self.ents.len() {
            let key = self.ents[i].0;
            let mut at = self.hash(key);
            while self.slots[at].0 == self.stamp {
                at = (at + 1) & mask;
            }
            self.slots[at] = (self.stamp, key, i as u32);
        }
    }
}

struct CEnt {
    start: u32,
    delta: i32,
    slack: i32,
}

struct IEnt {
    start: Imp,
    cur: Imp,
}

struct AEnt {
    start: u32,
    cur: u32,
}

/// The tables of one evaluation, kept by the thread between evaluations.
struct Scratch {
    counts: Map<CEnt>,
    imps: Map<IEnt>,
    arrs: Map<AEnt>,
}

thread_local! {
    static POOL: RefCell<Option<Scratch>> = const { RefCell::new(None) };
}

/// The number of the count of node `n`, phase `p`.
fn ckey(n: usize, p: usize) -> u32 {
    (n * 2 + p) as u32
}

/// The ledger of one evaluation over the frozen state `base`. See the module doc.
pub(super) struct Overlay<'a> {
    base: &'a Global,
    scratch: Scratch,
    ties: u64,
}

impl<'a> Overlay<'a> {
    pub(super) fn new(base: &'a Global) -> Self {
        let scratch = POOL
            .with(|p| p.borrow_mut().take())
            .unwrap_or_else(|| Scratch {
                counts: Map::new(),
                imps: Map::new(),
                arrs: Map::new(),
            });
        Overlay {
            base,
            scratch,
            ties: 0,
        }
    }

    /// The records of the evaluation, sorted by entry. The tables go back to the thread.
    pub(super) fn finish(mut self) -> Eval {
        let mut e = Eval {
            ties: self.ties,
            ..Eval::default()
        };
        for (key, c) in &self.scratch.counts.ents {
            e.creads.push(CRead {
                key: *key,
                start: c.start,
                slack: c.slack,
            });
            if c.delta != 0 {
                e.cwrites.push((*key, c.delta));
            }
        }
        for (key, i) in &self.scratch.imps.ents {
            e.ireads.push((*key, i.start));
            if i.cur != i.start {
                e.iwrites.push((*key, i.cur));
            }
        }
        for (key, a) in &self.scratch.arrs.ents {
            e.areads.push((*key, a.start));
            if a.cur != a.start {
                e.awrites.push((*key, a.cur));
            }
        }
        e.areads.sort_unstable_by_key(|r| r.0);
        e.awrites.sort_unstable_by_key(|r| r.0);
        e.creads.sort_unstable_by_key(|r| r.key);
        e.ireads.sort_unstable_by_key(|r| r.0);
        e.cwrites.sort_unstable_by_key(|r| r.0);
        e.iwrites.sort_unstable_by_key(|r| r.0);
        self.scratch.counts.clear();
        self.scratch.imps.clear();
        self.scratch.arrs.clear();
        POOL.with(|p| *p.borrow_mut() = Some(self.scratch));
        e
    }

    /// The record of the count `key`, made from the frozen value on the first touch.
    fn count(&mut self, key: u32) -> &mut CEnt {
        let base = self.base;
        let i = self.scratch.counts.index(key, || CEnt {
            start: base.count_key(key),
            delta: 0,
            slack: i32::MAX,
        });
        &mut self.scratch.counts.ents[i].1
    }

    fn imp_ent(&mut self, key: u32) -> &mut IEnt {
        let base = self.base;
        let i = self.scratch.imps.index(key, || {
            let v = base.imp_key(key);
            IEnt { start: v, cur: v }
        });
        &mut self.scratch.imps.ents[i].1
    }

    fn arr_ent(&mut self, key: u32) -> &mut AEnt {
        let base = self.base;
        let i = self.scratch.arrs.index(key, || {
            let v = base.arr_key(key);
            AEnt { start: v, cur: v }
        });
        &mut self.scratch.arrs.ents[i].1
    }

    fn gkey(&self, g: usize) -> u32 {
        (self.base.refs.len() * 2 + g) as u32
    }

    fn step(&mut self, key: u32, up: bool) -> bool {
        let c = self.count(key);
        let before = i64::from(c.start) + i64::from(c.delta);
        let after = if up { before + 1 } else { before - 1 };
        debug_assert!(after >= 0, "a count below zero");
        let seen = if up { before } else { after };
        c.slack = c.slack.min(seen as i32);
        c.delta += if up { 1 } else { -1 };
        seen == 0
    }
}

impl Ledger for Overlay<'_> {
    fn inc(&mut self, n: usize, p: usize) -> bool {
        let k = ckey(n, p);
        self.step(k, true)
    }

    fn dec(&mut self, n: usize, p: usize) -> bool {
        let k = ckey(n, p);
        self.step(k, false)
    }

    #[allow(
        clippy::many_single_char_names,
        reason = "the entry (n, p) and the bound k of the trait"
    )]
    fn le(&mut self, n: usize, p: usize, k: u32) -> bool {
        let key = ckey(n, p);
        let c = self.count(key);
        let v = i64::from(c.start) + i64::from(c.delta);
        c.slack = c.slack.min((v - i64::from(k)) as i32);
        v <= i64::from(k)
    }

    fn group_inc(&mut self, g: usize) -> bool {
        let k = self.gkey(g);
        self.step(k, true)
    }

    fn group_dec(&mut self, g: usize) -> bool {
        let k = self.gkey(g);
        self.step(k, false)
    }

    fn imp(&mut self, n: usize, p: usize) -> Imp {
        let k = ckey(n, p);
        self.imp_ent(k).cur
    }

    fn put_imp(&mut self, n: usize, p: usize, v: Imp) {
        let k = ckey(n, p);
        self.imp_ent(k).cur = v;
    }

    fn arr(&mut self, n: usize, p: usize) -> u32 {
        let k = ckey(n, p);
        self.arr_ent(k).cur
    }

    fn put_arr(&mut self, n: usize, p: usize, v: u32) {
        let k = ckey(n, p);
        self.arr_ent(k).cur = v;
    }

    fn tie(&mut self) {
        self.ties += 1;
    }
}

impl Global {
    /// The count of the entry `key` (the numbering of the overlay: `2 * n + p` for a node and
    /// phase, then the groups).
    pub(super) fn count_key(&self, key: u32) -> u32 {
        let k = key as usize;
        let nodes = self.refs.len() * 2;
        if k < nodes {
            self.refs[k >> 1][k & 1]
        } else {
            self.grefs[k - nodes]
        }
    }

    /// The implementation of the entry `key` (`2 * n + p`).
    pub(super) fn imp_key(&self, key: u32) -> Imp {
        self.imp[(key >> 1) as usize][(key & 1) as usize]
    }

    /// The arrival of the entry `key` (`2 * n + p`).
    pub(super) fn arr_key(&self, key: u32) -> u32 {
        self.arr[(key >> 1) as usize][(key & 1) as usize]
    }

    /// Applies the writes of `e`: integer adds on the counts, stores on the implementations, and
    /// its ties.
    pub(super) fn apply(&mut self, e: &Eval) {
        let nodes = self.refs.len() * 2;
        for &(key, d) in &e.cwrites {
            let k = key as usize;
            let c = if k < nodes {
                &mut self.refs[k >> 1][k & 1]
            } else {
                &mut self.grefs[k - nodes]
            };
            *c = c.wrapping_add_signed(d);
        }
        for &(key, v) in &e.iwrites {
            self.imp[(key >> 1) as usize][(key & 1) as usize] = v;
        }
        for &(key, v) in &e.awrites {
            self.arr[(key >> 1) as usize][(key & 1) as usize] = v;
        }
        self.ties += e.ties;
    }
}
