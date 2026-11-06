//! The per-net results of the wire model.
//!
//! The only writer of a net's cache is the driver vertex of the net. The cache is dropped when
//! the net is dirty: its pins moved, or its sinks or their capacitances changed.

use super::ceff::CeffOut;
use super::elmore::RcTree;
use super::pi::Pi;
use sc_steiner::Tree;

/// What the wire model computed for one net. Edge indices are `[El]` and `[Rf]` as in
/// [`crate::types`]. The RC tree and the pi model depend on the edge because pin capacitances
/// differ between a rising and a falling sink; so do the sink delay and slew.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetCache {
    /// The Steiner tree.
    pub tree: Option<Tree>,
    /// The RC tree by the edge at the sinks, with the pin capacitances of that edge.
    pub rc: [Option<RcTree>; 2],
    /// The pi model of the RC tree by the edge at the sinks.
    pub pi: [Option<Pi>; 2],
    /// The driver model by `[el][rf]` of the output edge.
    pub ceff: [[Option<CeffOut>; 2]; 2],
    /// The wire delay in ps of each sink by `[el][rf]`, in sink order.
    pub sink_delay: Vec<[[f64; 2]; 2]>,
    /// The slew in ps of each sink by `[el][rf]`, in sink order.
    pub sink_slew: Vec<[[f64; 2]; 2]>,
}

impl NetCache {
    /// Drops everything, as a dirty net does.
    pub fn invalidate(&mut self) {
        *self = NetCache::default();
    }

    /// Whether nothing is cached.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == NetCache::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::ceff::Case;

    #[test]
    fn invalidate_drops_every_result() {
        let mut c = NetCache::default();
        assert!(c.is_empty());
        c.pi[1] = Some(Pi::lumped(3.0));
        c.ceff[1][0] = Some(CeffOut {
            c_eff: 1.0,
            drv_delay: 2.0,
            drv_slew: 3.0,
            case: Case::Capacitive,
            fallback: None,
            slew_fallback: None,
            steps: 0,
            residual: 0.0,
            clamped: false,
            gain_clamped: false,
        });
        c.sink_delay.push([[1.0; 2]; 2]);
        c.sink_slew.push([[1.0; 2]; 2]);
        assert!(!c.is_empty());
        c.invalidate();
        assert!(c.is_empty());
    }
}
