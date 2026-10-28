//! The arrays of values of one scenario.
//!
//! All arrays are flat and indexed by integers, so a level pass writes disjoint ranges. A
//! vertex owns a run of tag slots (`tag_off`); an arrival or required time belongs to a slot,
//! an early or late analysis and a rising or falling edge. A slew belongs to a vertex alone.
//! Allocated here and written from propagation on; no later task adds an array.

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
    /// The first tag slot of each vertex, then the number of slots: vertex `v` owns the slots
    /// `tag_off[v]..tag_off[v + 1]`.
    pub tag_off: Vec<u32>,
    /// The tag of each slot.
    pub tag_slots: Vec<TagId>,
    /// Whether the values of a vertex must be computed again.
    pub dirty: Vec<u8>,
    /// The epoch in which each vertex was last computed.
    pub epoch: Vec<u32>,
    /// Whether the cached wire model of a net must be computed again.
    pub net_dirty: Vec<u8>,
    /// The epoch in which each net was last computed.
    pub net_epoch: Vec<u32>,
}

impl Values {
    /// Arrays for `graph` with one tag slot per vertex, every value not computed and everything
    /// dirty.
    #[must_use]
    pub fn new(graph: &Graph) -> Self {
        let v = graph.vertices();
        let n = graph.nets.driver.len();
        // A graph has at most `u32::MAX` vertices, so the offsets fit.
        let tag_off: Vec<u32> = (0..=v)
            .map(|i| u32::try_from(i).unwrap_or(u32::MAX))
            .collect();
        Values {
            arrival: vec![f64::NAN; v * 4],
            required: vec![f64::NAN; v * 4],
            slew: vec![f64::NAN; v * 4],
            tag_off,
            tag_slots: vec![TagId(0); v],
            dirty: vec![1; v],
            epoch: vec![0; v],
            net_dirty: vec![1; n],
            net_epoch: vec![0; n],
        }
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
            + (self.tag_off.len() + self.epoch.len() + self.net_epoch.len()) * size_of::<u32>()
            + self.tag_slots.len() * size_of::<TagId>()
            + self.dirty.len()
            + self.net_dirty.len()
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
