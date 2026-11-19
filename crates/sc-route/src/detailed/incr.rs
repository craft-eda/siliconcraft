//! The marks of a clip while its members are routed one by one.
//!
//! Before the search of member `i` the marks hold the marks of the shapes around the clip (`base`)
//! with the metal of every member but `i` merged in, member by member in index order. Marking
//! all those members again for each search costs the metal of the clip per search. Here each
//! member keeps the slots its metal marks (one entry of one array of [`Marks`](super::graph::Marks)),
//! and each slot the members that mark it. A step to the next search recomputes only the slots
//! that changed: those of the member that was left out, those of the member that is left out now
//! and those of the members whose metal changed, and the slots the last search wrote itself (the
//! tree it grew). A slot is computed as the full marking does: `base`, then the members that mark
//! it in index order, so the result is the same. [`add`](super::graph::add) is not associative
//! over every owner, which is why a slot is folded again and never updated in place.
//!
//! Every write of the metal of member `j` uses the owner of `j` (the marking functions pass it on
//! unchanged), and a second write of the same owner to a slot changes nothing, so a member is a
//! set of slots.
//!
//! Memory: the slots of the members of one clip, 8 bytes per slot and member in the lists and
//! about 32 bytes per slot in the index, with the members' metal as the bound and never the size
//! of the window; the slots to recompute are held until the next step. The index is only looked
//! up, never walked, so no order of it reaches a result. One clip is one serial queue.

use std::collections::HashMap;

use super::graph::{Marks, Sink, add};
use super::window::Router;

/// The marks of the members of one clip.
#[derive(Debug, Default)]
pub(super) struct ClipMarks {
    /// Per member the slots its metal marks, sorted.
    slots: Vec<Vec<u64>>,
    /// Per slot the members that mark it, in index order.
    index: HashMap<u64, Vec<u32>>,
    /// Per member: its metal changed since its slots were taken.
    stale: Vec<bool>,
    /// The slots whose value is no longer the fold of `base` and the members.
    dirty: Vec<u64>,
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
            index: HashMap::new(),
            stale: vec![true; members],
            dirty: Vec::new(),
            left_out: None,
            started: false,
        }
    }

    /// The metal of member `j` changed: its slots are taken again at the next step.
    pub fn changed(&mut self, j: usize) {
        self.stale[j] = true;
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
        router.graph.marks.sink = Sink::Write;
        let wrote = std::mem::take(&mut router.graph.marks.log);
        self.dirty.extend(wrote.into_iter().map(|w| w.0));
        for (j, &owner) in ids.iter().enumerate() {
            if !self.stale[j] {
                continue;
            }
            self.stale[j] = false;
            router.graph.marks.sink = Sink::Record;
            mark(router, j);
            router.graph.marks.sink = Sink::Write;
            let log = std::mem::take(&mut router.graph.marks.log);
            debug_assert!(
                log.iter().all(|w| w.1 == owner),
                "a member marks with its own owner only"
            );
            let mut now: Vec<u64> = log.into_iter().map(|w| w.0).collect();
            now.sort_unstable();
            now.dedup();
            self.retake(j, now);
        }
        if let Some(j) = self.left_out {
            self.dirty.extend_from_slice(&self.slots[j]);
        }
        self.dirty.extend_from_slice(&self.slots[i]);
        self.dirty.sort_unstable();
        self.dirty.dedup();
        let marks = &mut router.graph.marks;
        for &s in &self.dirty {
            let mut v = base.get(s);
            if let Some(list) = self.index.get(&s) {
                for &m in list {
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

    /// Replaces the slots of member `j` with `now` (sorted): the slots that differ are dirty.
    fn retake(&mut self, member: usize, now: Vec<u64>) {
        let old = std::mem::take(&mut self.slots[member]);
        let id = member as u32;
        for s in old.iter().filter(|s| now.binary_search(s).is_err()) {
            if let Some(list) = self.index.get_mut(s) {
                if let Ok(at) = list.binary_search(&id) {
                    list.remove(at);
                }
                if list.is_empty() {
                    self.index.remove(s);
                }
            }
            self.dirty.push(*s);
        }
        for s in now.iter().filter(|s| old.binary_search(s).is_err()) {
            let list = self.index.entry(*s).or_default();
            if let Err(at) = list.binary_search(&id) {
                list.insert(at, id);
            }
            self.dirty.push(*s);
        }
        self.slots[member] = now;
    }
}
