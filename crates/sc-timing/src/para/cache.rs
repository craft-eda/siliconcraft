//! The wire models of all nets: one entry per net of the timer's graph, in net order, and the
//! fallbacks of the entries.

use sc_api::diag::Diagnostic;
use sc_kernel::try_map;

use super::{NetSpec, ParaEnv, wire_of_spec};
use crate::wire::Fallback;
use crate::wire::pi::Pi;

/// The wire model of one net.
#[derive(Clone, Debug, PartialEq)]
pub struct NetWire {
    /// The pi model of the whole net by the edge at the sinks.
    pub pi: [Pi; 2],
    /// The Elmore delay in ps of each sink by the edge at the sinks, in sink order.
    pub elmore: [Vec<f64>; 2],
}

/// The wire models of all nets. A net without a driver or without sinks has none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WireModel {
    /// By net.
    pub nets: Vec<Option<NetWire>>,
    /// The pi models that were not usable: the net and the reason, in net order.
    pub fallbacks: Vec<(u32, Fallback)>,
}

fn one(
    env: &ParaEnv<'_>,
    spec_of: &(impl Fn(u32) -> Option<NetSpec> + Sync),
    n: u32,
) -> Result<Option<(NetWire, Vec<Fallback>)>, Diagnostic> {
    match spec_of(n) {
        Some(spec) => wire_of_spec(env, &spec).map(Some),
        None => Ok(None),
    }
}

impl WireModel {
    /// Builds the model of the nets `0..count`; `spec_of` gives the spec of a net, `None` for a
    /// net that has no wire model. One net per item of a fallible parallel map, in net order.
    ///
    /// # Errors
    /// The error of the lowest net that fails (`TIM0401` for a pin without a location).
    pub fn build(
        env: &ParaEnv<'_>,
        count: u32,
        spec_of: impl Fn(u32) -> Option<NetSpec> + Sync,
    ) -> Result<WireModel, Diagnostic> {
        let nets: Vec<u32> = (0..count).collect();
        let built = try_map(&nets, |_, &n| one(env, &spec_of, n))?;
        let mut fallbacks = Vec::new();
        let mut out = Vec::with_capacity(built.len());
        for (n, b) in built.into_iter().enumerate() {
            match b {
                Some((nw, fb)) => {
                    for f in fb {
                        fallbacks.push((u32::try_from(n).unwrap_or(u32::MAX), f));
                    }
                    out.push(Some(nw));
                }
                None => out.push(None),
            }
        }
        Ok(WireModel {
            nets: out,
            fallbacks,
        })
    }

    /// Builds the model of `nets` (ascending, no repeats) again in place, with their fallbacks;
    /// every other net keeps its model. The result is what [`WireModel::build`] gives for them.
    ///
    /// # Errors
    /// The error of the lowest of `nets` that fails (`TIM0401`).
    pub fn rebuild(
        &mut self,
        env: &ParaEnv<'_>,
        nets: &[u32],
        spec_of: impl Fn(u32) -> Option<NetSpec> + Sync,
    ) -> Result<(), Diagnostic> {
        let built = try_map(nets, |_, &n| one(env, &spec_of, n))?;
        let mut fallbacks: Vec<(u32, Fallback)> = self
            .fallbacks
            .iter()
            .filter(|(n, _)| nets.binary_search(n).is_err())
            .copied()
            .collect();
        for (&n, b) in nets.iter().zip(built) {
            self.nets[n as usize] = match b {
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
        Ok(())
    }
}
