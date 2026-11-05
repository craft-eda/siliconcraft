//! How many vertices hold each tag at each level.
//!
//! A full update numbers the tags of a level after those of the levels before it, so the
//! tag IDs of an incremental update must follow `(first level, tag)` (`Timer::tags_in_order`).
//! The first level of a tag is the lowest level of a vertex that holds it. A table of counts
//! keeps that up without a walk over the tag slots: a vertex that gets slots, a vertex that
//! goes and a vertex whose level changes move a count, and the check reads the lowest level
//! of each tag.
//!
//! Memory: one ordered map per tag, with one entry per level that holds the tag, so at most
//! the tag slots and at most tags times levels entries (8 bytes each and the map nodes). The
//! check costs the number of tags, not the number of slots. Maintenance costs the slots of the
//! vertices an edit touches.

use std::collections::BTreeMap;

use crate::graph::{Graph, NONE, Values};

/// The counts of holding vertices per tag and level.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct TagLevels {
    by_tag: Vec<BTreeMap<u32, u32>>,
}

impl TagLevels {
    /// The counts of `vals` on `graph`, from the slots of every live vertex. `tags` is the
    /// number of tags.
    pub(crate) fn from_slots(graph: &Graph, vals: &Values, tags: usize) -> Self {
        let mut t = TagLevels {
            by_tag: vec![BTreeMap::new(); tags],
        };
        for v in 0..graph.vertices().min(vals.tag_lo.len()) {
            let l = graph.vlevel[v];
            if l == NONE {
                continue;
            }
            for s in vals.slots(v) {
                t.add(vals.tag_slots[s].0 as usize, l);
            }
        }
        t
    }

    /// One more vertex at `level` holds `tag`.
    pub(crate) fn add(&mut self, tag: usize, level: u32) {
        if self.by_tag.len() <= tag {
            self.by_tag.resize_with(tag + 1, BTreeMap::new);
        }
        *self.by_tag[tag].entry(level).or_insert(0) += 1;
    }

    /// One vertex at `level` stops holding `tag`.
    pub(crate) fn sub(&mut self, tag: usize, level: u32) {
        let Some(m) = self.by_tag.get_mut(tag) else {
            return;
        };
        if let Some(c) = m.get_mut(&level) {
            *c -= 1;
            if *c == 0 {
                m.remove(&level);
            }
        }
    }

    /// The lowest level of a vertex that holds `tag`, `NONE` for none.
    pub(crate) fn first(&self, tag: usize) -> u32 {
        self.by_tag
            .get(tag)
            .and_then(|m| m.keys().next().copied())
            .unwrap_or(NONE)
    }

    /// The entries held: the bound on the memory.
    #[cfg(test)]
    pub(crate) fn entries(&self) -> usize {
        self.by_tag.iter().map(BTreeMap::len).sum()
    }

    /// The lowest level of each tag, for `tags` tags.
    pub(crate) fn firsts(&self, tags: usize) -> Vec<u32> {
        (0..tags).map(|id| self.first(id)).collect()
    }
}
