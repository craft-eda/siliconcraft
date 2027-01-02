//! The arrays of values of one scenario.
//!
//! All arrays are flat and indexed by integers, so a level pass writes disjoint ranges. A
//! vertex owns a run of tag slots (`tag_lo` to `tag_hi`); an arrival or required time belongs
//! to a slot, an early or late analysis and a rising or falling edge. A slew belongs to a
//! vertex alone. A full update lays the runs out in the order the levels run; an incremental
//! update gives a vertex that had no slots (one a topology edit added) a run in the append
//! area after them.

use crate::graph::Graph;
use crate::types::{El, Rf, TagId};

/// The value arrays of one scenario. Times are `f64` in ps. A value that was not computed is
/// NaN; no reader may take it for a number.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Values {
    /// Arrival times, indexed by [`Values::time_ix`].
    pub arrival: Vec<f64>,
    /// Required times, indexed like `arrival`.
    pub required: Vec<f64>,
    /// Slews, indexed by [`Values::slew_ix`].
    pub slew: Vec<f64>,
    /// The first tag slot of each vertex: vertex `v` owns the slots `tag_lo[v]..tag_hi[v]`.
    pub tag_lo: Vec<u32>,
    /// The end of the tag slots of each vertex.
    pub tag_hi: Vec<u32>,
    /// The tag of each slot.
    pub tag_slots: Vec<TagId>,
}

impl Values {
    /// Arrays for `graph` with no tag slots and every slew not computed. The forward pass lays
    /// the slots out; until then a vertex owns the empty run `0..0`, so no time is held.
    #[must_use]
    pub fn new(graph: &Graph) -> Self {
        let v = graph.vertices();
        Values {
            arrival: Vec::new(),
            required: Vec::new(),
            // Filled in parallel: the pages are touched by many threads.
            slew: craft_kernel::map_range(v * 4, |_| f64::NAN),
            tag_lo: vec![0; v],
            tag_hi: vec![0; v],
            tag_slots: Vec::new(),
        }
    }

    /// The tag slots of vertex `v`.
    #[must_use]
    pub fn slots(&self, v: usize) -> std::ops::Range<usize> {
        self.tag_lo[v] as usize..self.tag_hi[v] as usize
    }

    /// The index of an arrival or required time: `(slot * 2 + el) * 2 + rf`.
    #[must_use]
    pub fn time_ix(slot: usize, el: El, rf: Rf) -> usize {
        (slot * 2 + el.idx()) * 2 + rf.idx()
    }

    /// The index of a slew: `(vertex * 2 + el) * 2 + rf`.
    #[must_use]
    pub fn slew_ix(vertex: usize, el: El, rf: Rf) -> usize {
        (vertex * 2 + el.idx()) * 2 + rf.idx()
    }

    /// The bytes the arrays hold.
    #[must_use]
    pub fn bytes(&self) -> usize {
        use std::mem::size_of;
        (self.arrival.len() + self.required.len() + self.slew.len()) * size_of::<f64>()
            + (self.tag_lo.len() + self.tag_hi.len()) * size_of::<u32>()
            + self.tag_slots.len() * size_of::<TagId>()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indices_are_dense_and_distinct() {
        let mut seen = std::collections::BTreeSet::new();
        for slot in 0..3 {
            for el in El::ALL {
                for rf in Rf::ALL {
                    assert!(seen.insert(Values::time_ix(slot, el, rf)));
                    assert!(Values::slew_ix(slot, el, rf) < 12);
                }
            }
        }
        assert_eq!(
            seen.into_iter().collect::<Vec<_>>(),
            (0..12).collect::<Vec<_>>()
        );
        // Late, rise of slot 1.
        assert_eq!(Values::time_ix(1, El::Late, Rf::Rise), 6);
        assert_eq!(Values::slew_ix(2, El::Early, Rf::Fall), 9);
    }
}
