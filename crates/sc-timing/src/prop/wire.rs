//! The wire model of `timing.wire = steiner`: a Steiner tree, an RC tree, the pi model and the
//! Elmore delay of every sink, per net and per edge at the sinks.
//!
//! The timer describes each net to the parasitics estimator (`para::Estimator`) in a
//! [`NetSpec`] and holds the shared model the estimator gives back. The trees do not depend on
//! slews, so they are built before the forward pass, one net per item of a fallible parallel
//! map (`try_map`), and read by the level passes. The driver model (effective capacitance)
//! depends on the driving arc and its input slew, so it is solved in the forward pass for each
//! arc evaluation, from the pi model kept here. The RC tree takes the maximum load of an output
//! port, so a port load is the same for early and late.

#![allow(
    clippy::many_single_char_names,
    reason = "n is a net, w the inputs, g the graph, i a vertex record"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::id::NetId;
use sc_kernel::try_map;
use sc_steiner::Lut;

use super::VInfo;
use crate::cons::Resolved;
use crate::cons::clocks::ClockNet;
use crate::delay::PackedLib;
use crate::graph::{Graph, NONE};
use crate::para::estimator::Models;
use crate::para::{self, Estimator, NetSpec, ParaEnv, Placed, WireCtx, net_parasitics};
use crate::source::{Names, SrcPin, TimingSource};
use crate::types::{El, Rf, VertexId};
use crate::wire::{Fallback, NetPin};

pub use crate::para::{HypoPin, NetParasitics, NetWire, Parasitics, WireModel};

impl WireIn<'_> {
    /// The unit RC of the net that driver vertex `driver` drives: the clock estimate for a
    /// net whose driver is in the clock network, the signal estimate for every other net.
    /// (A net of the clock network that carries no data is ideal and has no wire model; the
    /// members that launch data, such as the register outputs behind a generated clock, have
    /// one.)
    fn uses_clock_unit(&self, driver: u32) -> bool {
        self.clk.is_member(VertexId(driver))
    }

    /// What the parasitics estimator reads besides the spec of a net.
    #[must_use]
    pub fn env(&self) -> ParaEnv<'_> {
        self.ctx.env(self.lut)
    }
}

/// What building the wire model reads.
pub struct WireIn<'a> {
    /// The graph.
    pub graph: &'a Graph,
    /// The packed library.
    pub lib: &'a PackedLib,
    /// The clock network: its nets are ideal and have no wire model.
    pub clk: &'a ClockNet,
    /// What each vertex is.
    pub info: &'a [VInfo],
    /// The resolved constraints.
    pub res: &'a Resolved,
    /// The source, for the pins of a location.
    pub src: &'a dyn TimingSource,
    /// The positions of the pins.
    pub at: Placed<'a>,
    /// Names for messages.
    pub names: &'a dyn Names,
    /// The unit RCs and the tree parameters.
    pub ctx: &'a WireCtx,
    /// The FLUTE tables.
    pub lut: &'a Lut,
    /// The cap of high-fanout nets: a capped net has no wire model.
    pub hfn: Option<&'a crate::hfn::Hfn>,
}

/// Whether any pin of the design has a location at `at`.
#[must_use]
pub fn any_placed(graph: &Graph, src: &dyn TimingSource, at: &Placed<'_>) -> bool {
    graph
        .vertex_src
        .iter()
        .any(|&p| src.location(p, at).is_some())
}

/// The models of `nets` from `para` (shared where the estimator has an entry of the same spec,
/// built and stored otherwise), in their order.
///
/// # Errors
/// `TIM0401` for the lowest of `nets` that has a pin without a location.
pub fn request(w: &WireIn<'_>, para: &mut Estimator, nets: &[u32]) -> Result<Models, Diagnostic> {
    para.request(w.ctx, w.lut, nets, |n| spec_for(w, n))
}

/// The key and the spec of net `n` for the estimator, `None` for a net with no wire model.
#[must_use]
pub fn spec_for(w: &WireIn<'_>, n: u32) -> Option<(NetId, NetSpec)> {
    spec_of(w, n).map(|s| (key_of(w.graph, n), s))
}

/// The key of net `n` in the estimator: the source key of its name, which for the netlist
/// source is the root database net of the flat net.
#[must_use]
pub fn key_of(graph: &Graph, n: u32) -> NetId {
    NetId::new(graph.nets.name_id[n as usize])
}

/// Whether net `n` has a wire model: a driver and a sink, not a net of the clock network or an
/// ideal data net, and not a capped high-fanout net.
#[must_use]
pub fn wired(graph: &Graph, clk: &ClockNet, hfn: Option<&crate::hfn::Hfn>, n: u32) -> bool {
    let driver = graph.nets.driver[n as usize];
    !(driver == NONE
        || graph.nets.sinks.row(n as usize).is_empty()
        || clk.is_ideal(VertexId(driver))
        || clk.in_ideal_net(VertexId(driver))
        || hfn.is_some_and(|h| h.caps(graph, clk, n as usize)))
}

/// What the estimator is told about net `n`: the driver and the sinks in sink order with their
/// locations, the sink capacitances and the unit RC class. `None` for a net that has no wire
/// model ([`wired`]).
fn spec_of(w: &WireIn<'_>, n: u32) -> Option<NetSpec> {
    let g = w.graph;
    if !wired(g, w.clk, w.hfn, n) {
        return None;
    }
    let driver = g.nets.driver[n as usize];
    let sinks = g.nets.sinks.row(n as usize);
    let pin_of = |v: u32| -> SrcPin { g.vertex_src[v as usize] };
    let pins: Vec<NetPin> = std::iter::once(driver)
        .chain(sinks.iter().copied())
        .map(|v| NetPin {
            at: w.src.location(pin_of(v), &w.at),
            id: pin_of(v).0,
            name: w.names.pin(pin_of(v)),
        })
        .collect();
    Some(NetSpec {
        name: w.names.net(g.nets.name_id[n as usize]),
        pins,
        sink_caps: Rf::ALL.map(|rf| sinks.iter().map(|&s| sink_caps(w, s)[rf.idx()]).collect()),
        clock_unit: w.uses_clock_unit(driver),
    })
}

/// The wiring of every net that has a wire model, in net order: the trees and the unit RC
/// that the timer times, without pin capacitances.
///
/// # Errors
/// `TIM0401` for the lowest net that has a pin without a location.
pub fn parasitics(w: &WireIn<'_>) -> Result<Vec<NetParasitics>, Diagnostic> {
    let nets: Vec<u32> =
        (0..u32::try_from(w.graph.nets.driver.len()).unwrap_or(u32::MAX)).collect();
    let env = w.env();
    let built = try_map(&nets, |_, &n| {
        let Some(spec) = spec_of(w, n) else {
            return Ok(None);
        };
        let g = w.graph;
        let pins: Vec<VertexId> = std::iter::once(g.nets.driver[n as usize])
            .chain(g.nets.sinks.row(n as usize).iter().copied())
            .map(VertexId)
            .collect();
        net_parasitics(&env, n, &spec, pins).map(Some)
    })?;
    Ok(built.into_iter().flatten().collect())
}

/// The capacitance sink vertex `s` puts on its net by edge at the sinks, in fF: the input
/// capacitance of a cell pin, or the largest load the constraints give an output port.
#[must_use]
pub fn sink_caps(w: &WireIn<'_>, s: u32) -> [f64; 2] {
    let i = &w.info[s as usize];
    Rf::ALL.map(|rf| match i.cell {
        Some(c) => w.lib.pin_cap_ff(c, i.pin, rf),
        None => w
            .res
            .out_load
            .binary_search_by_key(&VertexId(s), |l| l.0)
            .map_or(0.0, |k| w.res.out_load[k].1[El::Late.idx()]),
    })
}

/// The wire model of a net that is not in the graph: the driver `drv` and the sinks `sinks`,
/// in the order the model gives their Elmore delays.
///
/// # Errors
/// `TIM0401` when a pin has no location.
pub fn hypothetical_net(
    w: &WireIn<'_>,
    name: &str,
    drv: &HypoPin,
    sinks: &[HypoPin],
) -> Result<(NetWire, Vec<Fallback>), Diagnostic> {
    para::hypothetical_net(&w.env(), name, drv, sinks)
}

/// The wire models of the nets of a timer, kept for a renumbering: the model and the fallbacks
/// of each net with one, by key ([`key_of`]).
pub(crate) type Kept = BTreeMap<NetId, (Arc<NetWire>, Vec<Fallback>)>;

/// The models a timer holds, by key, with their fallbacks.
pub(crate) fn keep(graph: &Graph, model: &WireModel) -> Kept {
    let mut out = Kept::new();
    for (n, w) in model.nets.iter().enumerate() {
        if let Some(w) = w {
            let n = u32::try_from(n).unwrap_or(u32::MAX);
            out.insert(key_of(graph, n), (Arc::clone(w), Vec::new()));
        }
    }
    for &(n, f) in &model.fallbacks {
        if let Some(e) = out.get_mut(&key_of(graph, n)) {
            e.1.push(f);
        }
    }
    out
}

/// The models of the nets of `graph` from `kept`, in net order: a renumbered graph has the
/// nets, pins, sink order, capacitances and positions of the one it replaces, so each net has
/// the model it had.
///
/// # Errors
/// An invariant error for a net with a wire model that `kept` lacks.
pub(crate) fn from_kept(
    graph: &Graph,
    clk: &ClockNet,
    hfn: Option<&crate::hfn::Hfn>,
    kept: &Kept,
) -> Result<WireModel, Diagnostic> {
    let count = u32::try_from(graph.nets.driver.len()).unwrap_or(u32::MAX);
    let nets: Vec<u32> = (0..count).collect();
    let mut built = Vec::with_capacity(nets.len());
    for &n in &nets {
        if wired(graph, clk, hfn, n) {
            let k = kept.get(&key_of(graph, n)).ok_or_else(|| {
                crate::timer::invariant(format!(
                    "net `{}` of a renumbered graph has no wire model to keep",
                    graph.nets.name_id[n as usize]
                ))
            })?;
            built.push(Some(k.clone()));
        } else {
            built.push(None);
        }
    }
    let mut m = WireModel::default();
    m.set(&nets, built);
    Ok(m)
}
