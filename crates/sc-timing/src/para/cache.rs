//! The wire model of one net ([`NetWire`]) and the wire models a timer holds: one shared
//! model per net of its graph, in net order, and the fallbacks of the nets.

use std::sync::Arc;

use crate::types::Rf;
use crate::wire::Fallback;
use crate::wire::pi::Pi;

/// Where the wire of a net came from, for the summary of the parasitics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RcState {
    /// The estimate: the net has no stored network.
    #[default]
    Estimated,
    /// The stored RC network of the net.
    Stored,
    /// The estimate, because the stored network is not usable (`TIM0423`).
    Unusable,
}

/// The wire model of one net. Memory: 72 bytes and 16 bytes per sink (the Elmore delays of both
/// edges in one allocation).
#[derive(Clone, Debug)]
pub struct NetWire {
    /// Where the wire came from.
    pub rc: RcState,
    /// The pi model of the whole net by the edge at the sinks.
    pub pi: [Pi; 2],
    /// The Elmore delays in ps: the sinks in sink order for a rising edge at the sinks, then
    /// for a falling one.
    elmore: Box<[f64]>,
}

/// Equal when the values are equal: where the wire came from is not a value.
impl PartialEq for NetWire {
    fn eq(&self, other: &Self) -> bool {
        self.pi == other.pi && self.elmore == other.elmore
    }
}

impl NetWire {
    /// The model with pi models `pi` and the Elmore delay of each sink by edge, in sink order.
    /// Both edges have the same sinks.
    #[must_use]
    pub fn new(pi: [Pi; 2], elmore: [Vec<f64>; 2]) -> NetWire {
        debug_assert_eq!(elmore[0].len(), elmore[1].len());
        let [r, f] = elmore;
        let mut all = r;
        all.extend_from_slice(&f);
        NetWire {
            rc: RcState::Estimated,
            pi,
            elmore: all.into_boxed_slice(),
        }
    }

    /// The Elmore delay in ps of each sink for edge `rf` at the sinks, in sink order.
    #[must_use]
    pub fn elmore(&self, rf: Rf) -> &[f64] {
        let n = self.elmore.len() / 2;
        match rf {
            Rf::Rise => &self.elmore[..n],
            Rf::Fall => &self.elmore[n..],
        }
    }

    /// The number of sinks.
    #[must_use]
    pub fn sinks(&self) -> usize {
        self.elmore.len() / 2
    }

    /// Tests: the Elmore delays of both edges, to change.
    #[cfg(test)]
    pub(crate) fn elmore_mut(&mut self) -> &mut [f64] {
        &mut self.elmore
    }

    /// Whether `other` is this model bit for bit (`-0.0` is not `0.0`, a NaN equals its bits).
    #[must_use]
    pub fn same_bits(&self, other: &NetWire) -> bool {
        let pi = |p: &Pi| [p.c1, p.r, p.c2].map(f64::to_bits);
        self.pi.iter().map(pi).eq(other.pi.iter().map(pi))
            && self.elmore.len() == other.elmore.len()
            && self
                .elmore
                .iter()
                .zip(other.elmore.iter())
                .all(|(a, b)| a.to_bits() == b.to_bits())
    }
}

/// The wire models a timer holds between syncs, so its readers need no estimator. A net
/// without a driver or without sinks has none. Memory: 8 bytes per net (the shared model is
/// the estimator's), and the fallbacks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WireModel {
    /// By net.
    pub nets: Vec<Option<Arc<NetWire>>>,
    /// The pi models that were not usable: the net and the reason, in net order.
    pub fallbacks: Vec<(u32, Fallback)>,
    /// The model holds the stored networks of `timing.wire = none` only: a net without a model
    /// is timed with its pin and port load, as without any model. Without it (`timing.wire =
    /// steiner`) a net without a model has no wire and no load.
    pub stored_only: bool,
}

impl WireModel {
    /// Puts the models `built` of `nets` (ascending, no repeats) in place, with their
    /// fallbacks; every other net keeps its model and its fallbacks.
    pub fn set(&mut self, nets: &[u32], built: Vec<Option<(Arc<NetWire>, Vec<Fallback>)>>) {
        let mut fallbacks: Vec<(u32, Fallback)> = self
            .fallbacks
            .iter()
            .filter(|(n, _)| nets.binary_search(n).is_err())
            .copied()
            .collect();
        for (&n, b) in nets.iter().zip(built) {
            let slot = n as usize;
            if slot >= self.nets.len() {
                self.nets.resize(slot + 1, None);
            }
            self.nets[slot] = match b {
                Some((nw, fb)) => {
                    fallbacks.extend(fb.into_iter().map(|f| (n, f)));
                    Some(nw)
                }
                None => None,
            };
        }
        // A stable sort keeps the order of the fallbacks of one net.
        fallbacks.sort_by_key(|f| f.0);
        self.fallbacks = fallbacks;
    }

    /// Records the fallback `StoredRc` for nets (ascending) whose stored network is not usable
    /// and that have no model: the stored network is all the model has to give them.
    pub fn add_unusable(&mut self, nets: &[u32]) {
        self.fallbacks
            .extend(nets.iter().map(|&n| (n, Fallback::StoredRc)));
        self.fallbacks.sort_by_key(|f| f.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_elmore_delays_of_both_edges_read_back_by_edge() {
        let w = NetWire::new(
            [Pi::lumped(1.0), Pi::lumped(2.0)],
            [vec![1.0, 2.0, 3.0], vec![4.0, 5.0, 6.0]],
        );
        assert_eq!(w.sinks(), 3);
        assert_eq!(w.elmore(Rf::Rise), &[1.0, 2.0, 3.0]);
        assert_eq!(w.elmore(Rf::Fall), &[4.0, 5.0, 6.0]);
    }

    #[test]
    fn set_replaces_the_given_nets_and_their_fallbacks_only() {
        let w = |c: f64| Arc::new(NetWire::new([Pi::lumped(c); 2], [vec![c], vec![c]]));
        let mut m = WireModel::default();
        m.set(
            &[0, 1, 2],
            vec![
                Some((w(0.0), vec![Fallback::Pi])),
                Some((w(1.0), vec![Fallback::Pi, Fallback::Pi])),
                None,
            ],
        );
        assert_eq!(
            m.fallbacks,
            vec![(0, Fallback::Pi), (1, Fallback::Pi), (1, Fallback::Pi)]
        );
        m.set(
            &[1, 3],
            vec![
                Some((w(5.0), Vec::new())),
                Some((w(3.0), vec![Fallback::Pi])),
            ],
        );
        assert_eq!(m.nets.len(), 4);
        assert_eq!(m.nets[0].as_deref(), Some(&*w(0.0)));
        assert_eq!(m.nets[1].as_deref(), Some(&*w(5.0)));
        assert_eq!(m.nets[2], None);
        assert_eq!(m.fallbacks, vec![(0, Fallback::Pi), (3, Fallback::Pi)]);
    }
}
