//! Tags: what an arrival carries with it.
//!
//! An arrival belongs to the launch clock, the clock edge that launched it, the origin of its
//! path and an exception state. Arrivals that agree in all four merge into one slot of a vertex
//! (late takes the maximum, early the minimum; spec section 3). The exception state is an ID of
//! the [`ExcStates`](super::exc::ExcStates) of the table: the exceptions the path is in and how
//! far it is through their `-through` lists (`prop::exc`).
//!
//! Tags get their IDs at the barrier of a level: the tags that are new in the level are
//! collected from all of its vertices, sorted by `(clock, edge, origin, exception)` and numbered in that
//! order. Equal tags from different vertices are one tag, so the IDs depend on the design and
//! never on the thread count or on which vertex finished first.

use std::collections::BTreeMap;

use crate::types::{ClockId, Rf, TagId};

/// The state of the timing exceptions a path is in: an ID of the
/// [`ExcStates`](super::exc::ExcStates) of the tag table.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ExcState(pub u32);

impl ExcState {
    /// No exception applies.
    pub const NONE: ExcState = ExcState(0);
}

/// Where the path of an arrival started.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Origin {
    /// A register, or a pin where a clock stops being a clock and starts as data.
    Internal,
    /// An input port with an input delay.
    Port,
}

/// The launch clock, its launching edge at the clock source, where the path started and the
/// exception state. Paths that start at an input port and paths that start inside the design
/// never merge, so the class of a path (and its startpoint kind) is known from its tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Tag {
    /// The launch clock.
    pub clock: ClockId,
    /// The edge of the clock at its source that launched the data.
    pub edge: Rf,
    /// Where the path started.
    pub from: Origin,
    /// The exception state.
    pub exc: ExcState,
    /// The arrival comes from the other side of a block boundary: it started at an input port
    /// of a timer rooted at a block ([`crate::boundary`]). Such a path is no path of the block
    /// at its output ports, which the top times through its through arcs.
    pub seeded: bool,
}

/// The tags of one scenario, interned, with the exception states they name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TagTable {
    tags: Vec<Tag>,
    index: BTreeMap<Tag, TagId>,
    states: super::exc::ExcStates,
}

impl TagTable {
    /// An empty table.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of tags.
    #[must_use]
    pub fn len(&self) -> usize {
        self.tags.len()
    }

    /// True when there is no tag.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.tags.is_empty()
    }

    /// The tag with this ID, if it exists.
    #[must_use]
    pub fn get(&self, id: TagId) -> Option<Tag> {
        self.tags.get(id.0 as usize).copied()
    }

    /// The exception states.
    #[must_use]
    pub fn states(&self) -> &super::exc::ExcStates {
        &self.states
    }

    pub(crate) fn states_mut(&mut self) -> &mut super::exc::ExcStates {
        &mut self.states
    }

    /// The ID of `tag`, if it was interned.
    #[must_use]
    pub fn id_of(&self, tag: &Tag) -> Option<TagId> {
        self.index.get(tag).copied()
    }

    /// Interns the tags that a level made. `new` holds them in any order and may hold
    /// duplicates; the tags the table does not have yet get the next IDs in the order of
    /// `(clock, edge, origin, exception)`. Their states must be interned already
    /// (`prop::exc::intern_states`).
    pub fn intern_level(&mut self, mut new: Vec<Tag>) {
        new.sort_unstable();
        new.dedup();
        for t in new {
            if !self.index.contains_key(&t) {
                let id = TagId(u32::try_from(self.tags.len()).unwrap_or(u32::MAX));
                self.tags.push(t);
                self.index.insert(t, id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(c: u32, edge: Rf) -> Tag {
        Tag {
            clock: ClockId(c),
            edge,
            from: Origin::Internal,
            exc: ExcState::NONE,
            seeded: false,
        }
    }

    #[test]
    fn a_level_numbers_its_new_tags_in_tag_order_whatever_the_input_order() {
        let a = vec![
            tag(1, Rf::Fall),
            tag(0, Rf::Fall),
            tag(0, Rf::Rise),
            tag(1, Rf::Fall),
        ];
        let mut b = a.clone();
        b.reverse();
        let (mut ta, mut tb) = (TagTable::new(), TagTable::new());
        ta.intern_level(a);
        tb.intern_level(b);
        assert_eq!(ta, tb);
        assert_eq!(ta.len(), 3);
        assert_eq!(ta.id_of(&tag(0, Rf::Rise)), Some(TagId(0)));
        assert_eq!(ta.id_of(&tag(0, Rf::Fall)), Some(TagId(1)));
        assert_eq!(ta.id_of(&tag(1, Rf::Fall)), Some(TagId(2)));
        assert_eq!(ta.get(TagId(2)), Some(tag(1, Rf::Fall)));
        assert_eq!(ta.get(TagId(3)), None);
    }

    #[test]
    fn a_later_level_keeps_the_ids_it_has_and_numbers_only_new_tags() {
        let mut t = TagTable::new();
        t.intern_level(vec![tag(1, Rf::Rise)]);
        t.intern_level(vec![tag(0, Rf::Rise), tag(1, Rf::Rise)]);
        assert_eq!(t.id_of(&tag(1, Rf::Rise)), Some(TagId(0)));
        assert_eq!(t.id_of(&tag(0, Rf::Rise)), Some(TagId(1)));
        assert_eq!(t.id_of(&tag(0, Rf::Fall)), None);
    }

    #[test]
    fn the_exception_state_is_part_of_the_tag() {
        let mut t = TagTable::new();
        let mut x = tag(0, Rf::Rise);
        x.exc = ExcState(3);
        t.intern_level(vec![x, tag(0, Rf::Rise)]);
        assert_eq!(t.id_of(&tag(0, Rf::Rise)), Some(TagId(0)));
        assert_eq!(t.id_of(&x), Some(TagId(1)));
    }
}
