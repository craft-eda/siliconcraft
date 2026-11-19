//! The marks of a clip while its members are routed one by one.
//!
//! Before the search of member `i` the marks hold the marks of the shapes around the clip (`base`)
//! with the metal of every member but `i` merged in, member by member in index order. Marking
//! all those members again for each search costs the metal of the clip per search. Here each
//! member keeps the slots its metal marks (one entry of one array of [`Marks`]),
//! and each slot the members that mark it. A step to the next search recomputes only the slots
//! that changed: those of the member that was left out, those of the member that is left out now
//! and those of the members whose metal changed, and the slots the last search wrote itself (the
//! tree it grew). A slot is computed as the full marking does: `base`, then the members that mark
//! it in index order, so the result is the same. [`add`] is not associative
//! over every owner, which is why a slot is folded again and never updated in place.
//!
//! Every write of the metal of member `j` uses the owner of `j` (the marking functions pass it on
//! unchanged), and a second write of the same owner to a slot changes nothing, so a member is a
//! set of slots.
//!
//! A slot to recompute twice in one step gives the same value, so the list of slots to recompute
//! needs no sort: a slot that has members carries the step that last queued it, and the others
//! (the slots only the search wrote) are set back to `base` as often as they come.
//!
//! Memory: the slots of the members of one clip, 8 bytes per slot and member in the lists and
//! about 40 bytes per slot in the index, with the members' metal as the bound and never the size
//! of the window; the slots to recompute are held until the next step, and the buffers of a step
//! are kept for the next. The index is a hash map with a fixed multiplicative hash (the keys are
//! dense integers, no hash flooding is possible) and is only looked up, never walked, so no order
//! of it reaches a result. One clip is one serial queue.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

use super::graph::{Marks, Sink, add};
use super::window::Router;

/// A multiplicative hash of one `u64` key.
#[derive(Default)]
pub(super) struct SlotHasher(u64);

impl Hasher for SlotHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0.rotate_left(5) ^ u64::from(b)).wrapping_mul(0x517c_c1b7_2722_0a95);
        }
    }

    #[inline]
    fn write_u64(&mut self, v: u64) {
        let h = (self.0.rotate_left(5) ^ v).wrapping_mul(0x517c_c1b7_2722_0a95);
        self.0 = h ^ (h >> 29);
    }
}

/// The members that mark one slot, in index order, and the step that last queued the slot.
#[derive(Debug, Default)]
struct Members {
    queued: u32,
    list: Vec<u32>,
}

/// The marks of the members of one clip.
#[derive(Debug, Default)]
pub(super) struct ClipMarks {
    /// Per member the slots its metal marks, sorted.
    slots: Vec<Vec<u64>>,
    /// Per slot the members that mark it.
    index: HashMap<u64, Members, BuildHasherDefault<SlotHasher>>,
    /// Per member: its metal changed since its slots were taken.
    stale: Vec<bool>,
    /// The slots whose value is no longer the fold of `base` and the members.
    dirty: Vec<u64>,
    /// The slots a member marked, while they are taken.
    now: Vec<u64>,
    /// The number of the step; slots queued in it carry it.
    step: u32,
    /// The member the marks leave out now.
    left_out: Option<usize>,
    /// The marks start as `base`.
    started: bool,
}

impl ClipMarks {
    /// The marks of `members` members, none taken yet.
    pub fn new(members: usize) -> Self {
        Self {
            slots: vec![Vec::new(); members],
            index: HashMap::default(),
            stale: vec![true; members],
            dirty: Vec::new(),
            now: Vec::new(),
            step: 0,
            left_out: None,
            started: false,
        }
    }

    /// The metal of member `j` changed: its slots are taken again at the next step.
    pub fn changed(&mut self, j: usize) {
        self.stale[j] = true;
    }

    /// Queues `s` for a fold, once per step when it has members.
    #[inline]
    fn queue(&mut self, s: u64) {
        match self.index.get_mut(&s) {
            Some(m) => {
                if m.queued != self.step {
                    m.queued = self.step;
                    self.dirty.push(s);
                }
            }
            None => self.dirty.push(s),
        }
    }

    /// Sets the marks of the graph of `router` to `base` with every member but `i`, owner of
    /// member `j` `ids[j]`. `mark(router, j)` marks the metal of member `j` and nothing else. The
    /// writes of the search that follows are logged, to be taken back at the next step.
    pub fn leave_out(
        &mut self,
        router: &mut Router<'_>,
        base: &Marks,
        ids: &[u32],
        i: usize,
        mark: &mut dyn FnMut(&mut Router<'_>, usize),
    ) {
        if !self.started {
            router.graph.marks.clone_from(base);
            self.started = true;
        }
        self.step = self.step.wrapping_add(1);
        router.graph.marks.sink = Sink::Write;
        let mut wrote = std::mem::take(&mut router.graph.marks.log);
        for w in wrote.drain(..) {
            self.queue(w.0);
        }
        router.graph.marks.log = wrote;
        for (j, &owner) in ids.iter().enumerate() {
            if !self.stale[j] {
                continue;
            }
            self.stale[j] = false;
            router.graph.marks.sink = Sink::Record;
            mark(router, j);
            router.graph.marks.sink = Sink::Write;
            debug_assert!(
                router.graph.marks.log.iter().all(|w| w.1 == owner),
                "a member marks with its own owner only"
            );
            self.now.clear();
            self.now.extend(router.graph.marks.log.drain(..).map(|w| w.0));
            self.now.sort_unstable();
            self.now.dedup();
            self.retake(j);
        }
        if let Some(j) = self.left_out {
            for k in 0..self.slots[j].len() {
                self.queue(self.slots[j][k]);
            }
        }
        for k in 0..self.slots[i].len() {
            self.queue(self.slots[i][k]);
        }
        let marks = &mut router.graph.marks;
        for &s in &self.dirty {
            let mut v = base.get(s);
            if let Some(m) = self.index.get(&s) {
                for &m in &m.list {
                    if m as usize != i {
                        add(&mut v, ids[m as usize]);
                    }
                }
            }
            marks.set(s, v);
        }
        self.dirty.clear();
        self.left_out = Some(i);
        marks.sink = Sink::Touch;
    }

    /// Replaces the slots of member `member` with `self.now` (sorted): the slots that differ are
    /// dirty.
    fn retake(&mut self, member: usize) {
        let mut old = std::mem::take(&mut self.slots[member]);
        let id = member as u32;
        for s in old.iter().filter(|s| self.now.binary_search(s).is_err()) {
            if let Some(m) = self.index.get_mut(s) {
                if let Ok(at) = m.list.binary_search(&id) {
                    m.list.remove(at);
                }
                if m.list.is_empty() {
                    self.index.remove(s);
                }
            }
            self.dirty.push(*s);
        }
        for s in self.now.iter().filter(|s| old.binary_search(s).is_err()) {
            let m = self.index.entry(*s).or_default();
            if let Err(at) = m.list.binary_search(&id) {
                m.list.insert(at, id);
            }
            m.queued = self.step;
            self.dirty.push(*s);
        }
        std::mem::swap(&mut self.slots[member], &mut self.now);
        old.clear();
        self.now = old;
    }
}
