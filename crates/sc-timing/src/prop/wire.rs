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
use sc_core::geom::Point;
use sc_kernel::try_map;

use super::VInfo;
use crate::cons::Resolved;
use crate::cons::clocks::ClockNet;
use crate::delay::PackedLib;
use crate::graph::{Graph, NONE};
use crate::source::{Names, SrcPin, TimingSource};
use crate::types::{El, Rf, VertexId};
use crate::wire::elmore::{RcTree, elmore};
use crate::wire::pi::{Pi, pi_model};
use crate::wire::unit_rc::UnitRc;
use crate::wire::{Fallback, NetPin, located_pins};
use sc_steiner::{Lut, SteinerKnobs, Tree, steiner};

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

impl WireIn<'_> {
    /// The unit RC of the net that driver vertex `driver` drives: the clock estimate for a
    /// net whose driver is in the clock network, the signal estimate for every other net.
    /// (A net of the clock network that carries no data is ideal and has no wire model; the
    /// members that launch data, such as the register outputs behind a generated clock, have
    /// one.)
    ///
    /// # Errors
    /// `TIM0403` or `TIM0408` for the clock estimate, when it is the one in use and its
    /// layers cannot give a unit RC.
    fn unit_of(&self, driver: u32) -> Result<&UnitRc, Diagnostic> {
        if self.clk.is_member(VertexId(driver)) {
            self.clock_unit.as_ref().map_err(Clone::clone)
        } else {
            Ok(self.unit)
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
    /// The unit RC of signal nets (`wire.layers`).
    pub unit: &'a UnitRc,
    /// The unit RC of the nets of the clock network (`wire.clock_layers` or the explicit RC).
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
    let nets: Vec<u32> =
        (0..u32::try_from(w.graph.nets.driver.len()).unwrap_or(u32::MAX)).collect();
    let built = try_map(&nets, |_, &n| one_net(w, n))?;
    let mut fallbacks = Vec::new();
    let mut out = Vec::with_capacity(built.len());
    for (n, b) in built.into_iter().enumerate() {
        match b {
            Some((nw, fb)) => {
                for f in fb {
                    fallbacks.push((u32::try_from(n).unwrap_or(NONE), f));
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
    let built = try_map(nets, |_, &n| one_net(w, n))?;
    let mut fallbacks: Vec<(u32, Fallback)> = model
        .fallbacks
        .iter()
        .filter(|(n, _)| nets.binary_search(n).is_err())
        .copied()
        .collect();
    for (&n, b) in nets.iter().zip(built) {
        model.nets[n as usize] = match b {
            Some((nw, fb)) => {
                fallbacks.extend(fb.into_iter().map(|f| (n, f)));
                Some(nw)
            }
            None => None,
        };
    }
    // A stable sort keeps the order of the fallbacks of one net.
    fallbacks.sort_by_key(|f| f.0);
    model.fallbacks = fallbacks;
    Ok(())
}

/// The Steiner tree of net `n`, with the driver vertex as tree node 0 and the sinks, in sink
/// order, as the nodes after it. `None` for a net that has no wire model: no driver, no sink,
/// or a net of the clock network.
///
/// # Errors
/// `TIM0401` when a pin of the net has no location.
fn net_tree(w: &WireIn<'_>, n: u32) -> Result<Option<Tree>, Diagnostic> {
    let g = w.graph;
    let driver = g.nets.driver[n as usize];
    let sinks = g.nets.sinks.row(n as usize);
    if driver == NONE
        || sinks.is_empty()
        || w.clk.is_ideal(VertexId(driver))
        || w.clk.in_ideal_net(VertexId(driver))
        || w.hfn.is_some_and(|h| h.caps(g, w.clk, n as usize))
    {
        return Ok(None);
    }
    let pin_of = |v: u32| -> SrcPin { g.vertex_src[v as usize] };
    let net_name = w.names.net(g.nets.name_id[n as usize]);
    let pins: Vec<NetPin> = std::iter::once(driver)
        .chain(sinks.iter().copied())
        .map(|v| NetPin {
            at: w.src.location(pin_of(v)),
            id: pin_of(v).0,
            name: w.names.pin(pin_of(v)),
        })
        .collect();
    let located: Vec<(Point, u32)> = located_pins(&net_name, &pins)?;
    Ok(Some(steiner(&located, &w.knobs, w.lut)))
}

/// The wiring of one net as the wire model builds it, for a parasitics writer.
#[derive(Clone, Debug, PartialEq)]
pub struct NetParasitics {
    /// The net index.
    pub net: u32,
    /// The driver vertex, then the sink vertices in sink order: tree node `i` below
    /// `pins.len()` is `pins[i]`; the nodes after them are Steiner points.
    pub pins: Vec<VertexId>,
    /// The Steiner tree, in DBU.
    pub tree: Tree,
    /// The RC tree of `tree` without pin capacitances: `c` is the wire capacitance at each
    /// node, half of each incident edge.
    pub rc: RcTree,
}

/// The wiring of all nets of a wire model, from [`crate::Timer::net_parasitics`].
#[derive(Clone, Debug, PartialEq)]
pub struct Parasitics {
    /// The unit RC of the signal wires.
    pub unit: UnitRc,
    /// The unit RC of the wires of the clock network, when it can be made.
    pub clock_unit: Option<UnitRc>,
    /// Database units per micron, for the tree coordinates.
    pub dbu_per_um: f64,
    /// The nets that have a wire model, in net order.
    pub nets: Vec<NetParasitics>,
}

/// The wiring of every net that has a wire model, in net order: the trees and the unit RC
/// that [`build`] times, without pin capacitances.
///
/// # Errors
/// `TIM0401` for the lowest net that has a pin without a location.
pub fn parasitics(w: &WireIn<'_>) -> Result<Vec<NetParasitics>, Diagnostic> {
    let nets: Vec<u32> =
        (0..u32::try_from(w.graph.nets.driver.len()).unwrap_or(u32::MAX)).collect();
    let built = try_map(&nets, |_, &n| {
        let Some(tree) = net_tree(w, n)? else {
            return Ok(None);
        };
        let g = w.graph;
        let pins: Vec<VertexId> = std::iter::once(g.nets.driver[n as usize])
            .chain(g.nets.sinks.row(n as usize).iter().copied())
            .map(VertexId)
            .collect();
        let rc = RcTree::build(
            &tree,
            w.unit_of(g.nets.driver[n as usize])?,
            w.dbu_per_um,
            &[],
        );
        Ok(Some(NetParasitics {
            net: n,
            pins,
            tree,
            rc,
        }))
    })?;
    Ok(built.into_iter().flatten().collect())
}

fn one_net(w: &WireIn<'_>, n: u32) -> Result<Option<(NetWire, Vec<Fallback>)>, Diagnostic> {
    let g = w.graph;
    let sinks = g.nets.sinks.row(n as usize);
    let Some(tree) = net_tree(w, n)? else {
        return Ok(None);
    };
    let caps: [Vec<f64>; 2] =
        Rf::ALL.map(|rf| sinks.iter().map(|&s| sink_caps(w, s)[rf.idx()]).collect());
    Ok(Some(wire_of_tree(
        w,
        w.unit_of(g.nets.driver[n as usize])?,
        &tree,
        &caps,
    )))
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

/// The pi model and the Elmore delays of the sinks of `tree`, whose sink capacitances by edge
/// at the sinks are `caps` (in sink order).
fn wire_of_tree(
    w: &WireIn<'_>,
    unit: &UnitRc,
    tree: &Tree,
    caps: &[Vec<f64>; 2],
) -> (NetWire, Vec<Fallback>) {
    let mut fallbacks = Vec::new();
    let mut pi = [Pi::lumped(0.0); 2];
    let mut el = [Vec::new(), Vec::new()];
    for rf in Rf::ALL {
        let mut cs = vec![0.0];
        cs.extend_from_slice(&caps[rf.idx()]);
        let rc = RcTree::build(tree, unit, w.dbu_per_um, &cs);
        let (p, fb) = pi_model(&rc);
        if let Some(f) = fb {
            fallbacks.push(f);
        }
        pi[rf.idx()] = p;
        let delays = elmore(&rc);
        el[rf.idx()] = (0..caps[rf.idx()].len())
            .map(|s| delays[rc.node[s + 1] as usize])
            .collect();
    }
    (NetWire { pi, elmore: el }, fallbacks)
}

/// A pin of a net that does not exist in the graph: where it is, a number that orders it among
/// the pins of its net, its name for messages and its capacitance by edge at the sinks (0 for
/// a driver).
pub struct HypoPin {
    /// Where the pin is.
    pub at: Option<Point>,
    /// The ID that breaks ties among the pins of the tree.
    pub id: u32,
    /// The name, for the message of an unplaced pin.
    pub name: String,
    /// The capacitance of the pin by edge, in fF.
    pub cap: [f64; 2],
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
    let pins: Vec<NetPin> = std::iter::once(drv)
        .chain(sinks)
        .map(|p| NetPin {
            at: p.at,
            id: p.id,
            name: p.name.clone(),
        })
        .collect();
    let located: Vec<(Point, u32)> = located_pins(name, &pins)?;
    let tree = steiner(&located, &w.knobs, w.lut);
    let caps = Rf::ALL.map(|rf| sinks.iter().map(|s| s.cap[rf.idx()]).collect());
    Ok(wire_of_tree(w, w.unit, &tree, &caps))
}
