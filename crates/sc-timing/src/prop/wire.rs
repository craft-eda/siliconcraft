//! The wire model of `timing.wire = steiner`: a Steiner tree, an RC tree, the pi model and the
//! Elmore delay of every sink, per net and per edge at the sinks.
//!
//! The trees do not depend on slews, so they are built once before the forward pass, one net per
//! item of a fallible parallel map (`try_map`), and read by the level passes. The driver model
//! (effective capacitance) depends on the driving arc and its input slew, so it is solved in
//! the forward pass for each arc evaluation, from the pi model kept here. The RC tree takes
//! the maximum load of an output port, so a port load is the same for early and late.

#![allow(
    clippy::many_single_char_names,
    reason = "n is a net, w the inputs, g the graph, i a vertex record"
)]

use sc_api::diag::Diagnostic;
use sc_kernel::try_map;

use super::VInfo;
use crate::cons::Resolved;
use crate::cons::clocks::ClockNet;
use crate::delay::PackedLib;
use crate::graph::{Graph, NONE};
use crate::para::{self, NetSpec, ParaEnv, net_parasitics};
use crate::source::{Names, SrcPin, TimingSource};
use crate::types::{El, Rf, VertexId};
use crate::wire::NetPin;
use crate::wire::unit_rc::UnitRc;
use sc_steiner::{Lut, SteinerKnobs};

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
        ParaEnv {
            unit: self.unit,
            clock_unit: self.clock_unit,
            dbu_per_um: self.dbu_per_um,
            knobs: self.knobs,
            lut: self.lut,
        }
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
    /// The source, for pin locations.
    pub src: &'a dyn TimingSource,
    /// Names for messages.
    pub names: &'a dyn Names,
    /// The unit RC of signal nets (`wire.signal_layer_range` or the explicit RC).
    pub unit: &'a UnitRc,
    /// The unit RC of the nets of the clock network (`wire.clock_layer_range` or the explicit RC).
    /// An error is raised only when a net of the clock network needs it.
    pub clock_unit: &'a Result<UnitRc, Diagnostic>,
    /// Database units per micron.
    pub dbu_per_um: f64,
    /// The tree builder parameters.
    pub knobs: SteinerKnobs,
    /// The FLUTE tables.
    pub lut: &'a Lut,
    /// The cap of high-fanout nets: a capped net has no wire model.
    pub hfn: Option<&'a crate::hfn::Hfn>,
}

/// Whether any pin of the design has a location.
#[must_use]
pub fn any_placed(graph: &Graph, src: &dyn TimingSource) -> bool {
    graph.vertex_src.iter().any(|&p| src.location(p).is_some())
}

/// Builds the wire model of every net.
///
/// # Errors
/// `TIM0401` for the lowest net that has a pin without a location.
pub fn build(w: &WireIn<'_>) -> Result<WireModel, Diagnostic> {
    let count = u32::try_from(w.graph.nets.driver.len()).unwrap_or(u32::MAX);
    WireModel::build(&w.env(), count, |n| spec_of(w, n))
}

/// What the wire model of a timer keeps to build the model of a net again.
#[derive(Clone, Debug, PartialEq)]
pub struct WireCtx {
    /// The unit RC of signal nets.
    pub unit: UnitRc,
    /// The unit RC of the nets of the clock network, or why it cannot be made.
    pub clock_unit: Result<UnitRc, Diagnostic>,
    /// Database units per micron.
    pub dbu_per_um: f64,
    /// The tree builder parameters.
    pub knobs: SteinerKnobs,
}

/// Builds the wire model of `nets` (ascending, no repeats) again in place, with their
/// fallbacks; every other net keeps its model. The result is what [`build`] gives for them.
///
/// # Errors
/// `TIM0401` for the lowest of `nets` that has a pin without a location.
pub fn rebuild_nets(w: &WireIn<'_>, model: &mut WireModel, nets: &[u32]) -> Result<(), Diagnostic> {
    model.rebuild(&w.env(), nets, |n| spec_of(w, n))
}

/// What the estimator is told about net `n`: the driver and the sinks in sink order with their
/// locations, the sink capacitances and the unit RC class. `None` for a net that has no wire
/// model: no driver, no sink, a net of the clock network or an ideal data net, or a capped
/// high-fanout net.
fn spec_of(w: &WireIn<'_>, n: u32) -> Option<NetSpec> {
    let g = w.graph;
    let driver = g.nets.driver[n as usize];
    let sinks = g.nets.sinks.row(n as usize);
    if driver == NONE
        || sinks.is_empty()
        || w.clk.is_ideal(VertexId(driver))
        || w.clk.in_ideal_net(VertexId(driver))
        || w.hfn.is_some_and(|h| h.caps(g, w.clk, n as usize))
    {
        return None;
    }
    let pin_of = |v: u32| -> SrcPin { g.vertex_src[v as usize] };
    let pins: Vec<NetPin> = std::iter::once(driver)
        .chain(sinks.iter().copied())
        .map(|v| NetPin {
            at: w.src.location(pin_of(v)),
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
/// that [`build`] times, without pin capacitances.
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
) -> Result<(NetWire, Vec<crate::wire::Fallback>), Diagnostic> {
    para::hypothetical_net(&w.env(), name, drv, sinks)
}
