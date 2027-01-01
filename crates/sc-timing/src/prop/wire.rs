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

use sc_api::diag::Diagnostic;
use sc_core::id::NetId;
use sc_db::RcNet;
use std::sync::Arc;

use sc_kernel::try_map;
use sc_steiner::Lut;

use super::VInfo;
use crate::cons::Resolved;
use crate::cons::clocks::ClockNet;
use crate::delay::PackedLib;
use crate::graph::{Graph, NONE};
use crate::para::estimator::Models;
use crate::para::{
    self, BufPiece, BufReq, BufTable, BufWireKind, Estimator, NetSpec, ParaEnv, Placed, WireCtx,
    net_parasitics, wire_of_rc,
};
use crate::source::{Names, PinKind, SrcPin, TimingSource};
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
    /// The buffered-net model and the drive class of the drivers, when it is on.
    pub buffered: Option<(&'a Buffered, &'a DriveClasses)>,
    /// The stored parasitics of the RC corner of the timer, read before the estimate. `None`
    /// for a design that has none in that RC corner (and for a scratch model of a move: the
    /// edit would drop the network of the nets it changes).
    pub stored: Option<&'a sc_db::Parasitics>,
}

/// A buffered-net model and how the wire of a selected net reaches it.
#[derive(Clone, Debug)]
pub struct Buffered {
    /// The model.
    pub model: std::sync::Arc<dyn sc_buffer::buffered::BufferedModel>,
    /// `timing.buffered_wire`.
    pub wire: BufWireKind,
}

/// The drive class of every output pin of the library for the buffered-net model, and of a source
/// without a drive. `None` for a pin with no delay slope in the load: its net is not offered.
/// Made once per timer build, 2 stage queries per pin; memory: 2 bytes per pin of the library.
#[derive(Clone, Debug, Default)]
pub struct DriveClasses {
    /// By library cell, then by pin.
    cells: Vec<Box<[Option<u8>]>>,
    ideal: Option<u8>,
}

impl DriveClasses {
    /// The classes of the output pins of `lib`, read through the stage calculation of
    /// `stage`. One task per cell of the library.
    ///
    /// # Errors
    /// What the stage model reports.
    pub fn build(
        model: &dyn sc_buffer::buffered::BufferedModel,
        stage: &dyn sc_buffer::StageModel,
        lib: &PackedLib,
    ) -> Result<DriveClasses, Diagnostic> {
        let ids: Vec<u32> = (0..u32::try_from(lib.cells.len()).unwrap_or(NONE)).collect();
        let cells = try_map(&ids, |_, &c| {
            let id = sc_core::id::LibCellId::new(c);
            let arcs = lib.arcs_of(id);
            lib.pins_of(id)
                .iter()
                .enumerate()
                .map(|(p, _)| {
                    let p = u16::try_from(p).unwrap_or(u16::MAX);
                    if arcs.iter().any(|a| a.to_pin == p) {
                        model.drive_class_of(stage, 0, id, p, sc_core::geom::Point::default())
                    } else {
                        Ok(None)
                    }
                })
                .collect::<Result<Box<[Option<u8>]>, Diagnostic>>()
        })?;
        Ok(DriveClasses {
            cells,
            ideal: model.ideal_drive_class(0),
        })
    }

    /// The class of pin `pin` of `cell`.
    #[must_use]
    pub fn of(&self, cell: sc_core::id::LibCellId, pin: u16) -> Option<u8> {
        self.cells
            .get(cell.raw() as usize)
            .and_then(|c| c.get(usize::from(pin)))
            .copied()
            .flatten()
    }

    /// The class of a source without a drive.
    #[must_use]
    pub fn ideal(&self) -> Option<u8> {
        self.ideal
    }
}

/// The drive class of driver vertex `d`: that of its cell pin, for an input port that of its
/// driving cell (the first of its drives) or of a source without a drive.
fn drive_class(res: &Resolved, info: &[VInfo], classes: &DriveClasses, d: u32) -> Option<u8> {
    let i = &info[d as usize];
    if let Some(c) = i.cell {
        return classes.of(c, i.pin);
    }
    let k = res.port_drive.partition_point(|p| p.port < VertexId(d));
    match res.port_drive.get(k) {
        Some(p) if p.port == VertexId(d) => classes.of(p.cell, p.to_pin),
        _ => classes.ideal(),
    }
}

/// Whether a buffered-net model may time net `n`: a data net with a driver and a sink. Never a
/// net whose driver is in the clock network (the propagated clock nets and the data nets driven
/// by clock members behind a generated clock), an ideal net or a constant net.
#[must_use]
pub fn offered(graph: &Graph, clk: &ClockNet, n: u32) -> bool {
    let driver = graph.nets.driver[n as usize];
    if driver == NONE || graph.nets.sinks.row(n as usize).is_empty() || graph.nets.tie[n as usize] {
        return false;
    }
    let d = VertexId(driver);
    !(clk.is_member(d) || clk.is_ideal(d) || clk.in_ideal_net(d))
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
/// built and stored otherwise), in their order, and with a buffered-net model the rows of the
/// selected nets, which have no model; `old` is the table of the timer that asks.
///
/// # Errors
/// `TIM0401` for the lowest of `nets` that has a pin without a location.
pub fn request(
    w: &WireIn<'_>,
    para: &mut Estimator,
    nets: &[u32],
    old: &BufTable,
) -> Result<(Models, Vec<BufPiece>), Diagnostic> {
    let spec = |n| spec_for(w, n);
    match w.buffered {
        None => Ok((para.request(w.ctx, w.lut, nets, spec)?, Vec::new())),
        Some((b, _)) => para.request_buffered(
            w.ctx,
            w.lut,
            nets,
            spec,
            &BufReq {
                model: &*b.model,
                wire: b.wire,
                old,
            },
            |n| pins_of(w.graph, n),
        ),
    }
}

/// As [`request`], for the scratch models of the cone of a move: nothing of `para` changes.
///
/// # Errors
/// As [`request`].
pub fn scratch(
    w: &WireIn<'_>,
    para: &Estimator,
    nets: &[u32],
    old: &BufTable,
) -> Result<(Models, Vec<BufPiece>), Diagnostic> {
    let spec = |n| spec_for(w, n);
    match w.buffered {
        None => Ok((para.scratch(w.ctx, w.lut, nets, spec)?, Vec::new())),
        Some((b, _)) => para.scratch_buffered(
            w.ctx,
            w.lut,
            nets,
            spec,
            &BufReq {
                model: &*b.model,
                wire: b.wire,
                old,
            },
            |n| pins_of(w.graph, n),
        ),
    }
}

/// The pins of net `n` (the driver and the sinks): its cost in a split.
fn pins_of(graph: &Graph, n: u32) -> u32 {
    u32::try_from(graph.nets.sinks.row(n as usize).len())
        .unwrap_or(u32::MAX)
        .saturating_add(1)
}

/// What the buffered-net rows of `timing.wire = none` read: no estimator and no position.
pub struct NoWireIn<'a> {
    /// The graph.
    pub graph: &'a Graph,
    /// The packed library.
    pub lib: &'a PackedLib,
    /// The clock network.
    pub clk: &'a ClockNet,
    /// What each vertex is.
    pub info: &'a [VInfo],
    /// The resolved constraints.
    pub res: &'a Resolved,
    /// The model and the drive classes.
    pub model: &'a dyn sc_buffer::buffered::BufferedModel,
    /// The drive classes.
    pub classes: &'a DriveClasses,
    /// The stored parasitics of the RC corner of the timer: a net with a network has no row,
    /// the network wins.
    pub stored: Option<&'a sc_db::Parasitics>,
}

/// The rows of the selected nets of `nets` with `timing.wire = none` (`BufWire::None`), one piece
/// per task of a split by cost, in net order; each task writes its own piece, so the rows are the
/// same at any thread count. Nothing positional is read or cached.
///
/// # Errors
/// An invariant error when the pins of `nets` do not fit the prefix sum of the split.
pub fn rows_without_wire(w: &NoWireIn<'_>, nets: &[u32]) -> Result<Vec<BufPiece>, Diagnostic> {
    use sc_buffer::buffered::{BufNetIn, BufSink, BufWire};
    let prefix =
        sc_kernel::row_offsets(nets.len(), |i| pins_of(w.graph, nets[i]).saturating_mul(8))
            .ok_or_else(|| {
                Diagnostic::new(
                    crate::codes::INVARIANT,
                    "the pins of the nets of one request do not fit 32 bits",
                )
            })?;
    let tasks = sc_kernel::cost_ranges(&prefix);
    Ok(sc_kernel::map_range(tasks.len(), |t| {
        let mut piece = BufPiece::default();
        let mut sinks: Vec<BufSink> = Vec::new();
        for &n in &nets[tasks[t].clone()] {
            if !offered(w.graph, w.clk, n)
                || w.stored
                    .is_some_and(|p| p.get(key_of(w.graph, n)).is_some())
            {
                continue;
            }
            let driver = w.graph.nets.driver[n as usize];
            let Some(drive) = drive_class(w.res, w.info, w.classes, driver) else {
                continue;
            };
            sinks.clear();
            sinks.extend(w.graph.nets.sinks.row(n as usize).iter().map(|&s| BufSink {
                at: None,
                cap_ff: caps_of(w.lib, w.res, w.info, s),
            }));
            let q = BufNetIn {
                group: 0,
                drive,
                driver_at: None,
                sinks: &sinks,
                wire: BufWire::None,
            };
            let _ = piece.eval(n, [0; 2], w.model, &q);
        }
        piece
    }))
}

/// The key and the spec of net `n` for the estimator, `None` for a net with no wire model.
#[must_use]
pub fn spec_for(w: &WireIn<'_>, n: u32) -> Option<(NetId, NetSpec)> {
    spec_of(w, n).map(|s| (key_of(w.graph, n), s))
}

/// The key of net `n` in the estimator: the source key of its name, which for the netlist
/// source is the database net that names the flat net (the shallowest of its class).
#[must_use]
pub fn key_of(graph: &Graph, n: u32) -> NetId {
    NetId::new(graph.nets.name_id[n as usize])
}

/// Whether net `n` has a wire model: a driver and a sink, not a net of the ideal clock network
/// (a net of a clock the clock pre-pass times has one) or an ideal data net, and not a constant
/// net (a tied net or a tie cell output: its net arcs are disabled and the design-rule check
/// skips the net, so nothing behind it reads the model; a driver with enabled cell arcs is timed
/// with the pin load).
#[must_use]
pub fn wired(graph: &Graph, clk: &ClockNet, n: u32) -> bool {
    !graph.nets.tie[n as usize] && routed(graph, clk, n)
}

/// [`wired`] without the rule of constant nets: the nets the parasitics writer gives trees.
fn routed(graph: &Graph, clk: &ClockNet, n: u32) -> bool {
    let driver = graph.nets.driver[n as usize];
    !(driver == NONE
        || graph.nets.sinks.row(n as usize).is_empty()
        || (clk.is_ideal(VertexId(driver)) && !clk.is_propagated(VertexId(driver)))
        || clk.in_ideal_net(VertexId(driver)))
}

/// What the estimator is told about net `n`: the driver and the sinks in sink order with their
/// locations, the sink capacitances and the unit RC class. `None` for a net that has no wire
/// model ([`wired`]).
fn spec_of(w: &WireIn<'_>, n: u32) -> Option<NetSpec> {
    wired(w.graph, w.clk, n).then(|| spec_any(w, n))
}

/// The spec of net `n` for the parasitics writer: also a constant net. `None` for a net
/// [`routed`] leaves out.
fn spec_written(w: &WireIn<'_>, n: u32) -> Option<NetSpec> {
    routed(w.graph, w.clk, n).then(|| spec_any(w, n))
}

/// The spec of net `n`, whatever its kind. A net with a stored network is not offered to the
/// buffered-net model: the stored network wins.
fn spec_any(w: &WireIn<'_>, n: u32) -> NetSpec {
    let g = w.graph;
    let stored = w.stored.and_then(|p| p.get(key_of(g, n)).cloned());
    let drive = w.buffered.and_then(|(_, classes)| {
        if stored.is_none() && offered(g, w.clk, n) {
            drive_class(w.res, w.info, classes, g.nets.driver[n as usize])
        } else {
            None
        }
    });
    let driver = g.nets.driver[n as usize];
    spec_core(&w.spec_in(), n, w.uses_clock_unit(driver), drive, stored)
}

/// What the description of a net reads: [`WireIn`] without the parts of an estimate.
pub struct SpecIn<'a> {
    /// The graph.
    pub graph: &'a Graph,
    /// The packed library.
    pub lib: &'a PackedLib,
    /// The clock network.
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
    /// The stored parasitics of the RC corner of the timer.
    pub stored: Option<&'a sc_db::Parasitics>,
}

impl<'a> WireIn<'a> {
    /// The parts of this input that describe a net.
    #[must_use]
    pub fn spec_in(&self) -> SpecIn<'a> {
        SpecIn {
            graph: self.graph,
            lib: self.lib,
            clk: self.clk,
            info: self.info,
            res: self.res,
            src: self.src,
            at: self.at,
            names: self.names,
            stored: self.stored,
        }
    }
}

/// The spec of net `n` from its description.
fn spec_core(
    c: &SpecIn<'_>,
    n: u32,
    clock_unit: bool,
    drive: Option<u8>,
    stored: Option<std::sync::Arc<sc_db::RcNet>>,
) -> NetSpec {
    let g = c.graph;
    let driver = g.nets.driver[n as usize];
    let sinks = g.nets.sinks.row(n as usize);
    let pin_of = |v: u32| -> SrcPin { g.vertex_src[v as usize] };
    let pins: Vec<NetPin> = std::iter::once(driver)
        .chain(sinks.iter().copied())
        .map(|v| NetPin {
            at: c.src.location(pin_of(v), &c.at),
            id: pin_of(v).0,
            name: c.names.pin(pin_of(v)),
            port: matches!(
                c.info[v as usize].kind,
                PinKind::InPort | PinKind::OutPort | PinKind::InOutPort
            ),
        })
        .collect();
    NetSpec {
        name: c.names.net(g.nets.name_id[n as usize]),
        pins,
        sink_caps: Rf::ALL.map(|rf| {
            sinks
                .iter()
                .map(|&s| caps_of(c.lib, c.res, c.info, s)[rf.idx()])
                .collect()
        }),
        clock_unit,
        buffered_ok: drive.is_some(),
        drive: drive.unwrap_or(0),
        stored,
    }
}

/// The box of the placed pins of every signal net of the graph, by net: a net that has a wire
/// model and is not on the clock unit, with two or more located pins; `None` for any other. One
/// task per net.
#[must_use]
pub fn signal_boxes(c: &SpecIn<'_>) -> Vec<Option<sc_grid::rudy::NetBox>> {
    let g = c.graph;
    sc_kernel::map_range(g.nets.driver.len(), |i| {
        let n = u32::try_from(i).unwrap_or(NONE);
        let driver = g.nets.driver[i];
        if !wired(g, c.clk, n) || c.clk.is_member(VertexId(driver)) {
            return None;
        }
        let at: Vec<_> = std::iter::once(driver)
            .chain(g.nets.sinks.row(i).iter().copied())
            .filter_map(|v| c.src.location(g.vertex_src[v as usize], &c.at))
            .collect();
        if at.len() < 2 {
            return None;
        }
        crate::para::density::box_of(at).map(crate::para::density::net_box)
    })
}

/// The wire density map of the placement `c` reads: the boxes of the pins of the signal nets
/// ([`signal_boxes`]) on tiles of `tile_um` ([`crate::para::WireDensity::build`]).
///
/// # Errors
/// As [`crate::para::WireDensity::build`].
pub fn density_map(
    c: &SpecIn<'_>,
    tile_um: f64,
    dbu_per_um: f64,
) -> Result<Arc<crate::para::WireDensity>, Diagnostic> {
    let boxes = signal_boxes(c);
    Ok(Arc::new(crate::para::WireDensity::build(
        &boxes, tile_um, dbu_per_um,
    )?))
}

/// The stored model of each net of `nets` that has a usable stored network, `None` for every
/// other net; the second part says which nets have a network that is not usable. For the timer
/// with `timing.wire = none`, whose estimate is no wire: only the nets with a stored network
/// are read, one task per net, and nothing positional is read except the location of a port.
#[must_use]
pub fn stored_models(c: &SpecIn<'_>, nets: &[u32]) -> (Models, Vec<u32>) {
    let built = sc_kernel::map_range(nets.len(), |i| {
        let n = nets[i];
        let stored = c.stored.and_then(|p| p.get(key_of(c.graph, n)).cloned());
        let net = stored.clone()?;
        if !wired(c.graph, c.clk, n) {
            return None;
        }
        let spec = spec_core(c, n, false, None, stored);
        Some(match para::wire_of_rc(&spec, &net) {
            Ok((w, fb)) => (Some((Arc::new(w), fb)), n),
            Err(_) => (None, n),
        })
    });
    let mut models = Vec::with_capacity(nets.len());
    let mut unusable = Vec::new();
    for b in built {
        match b {
            Some((Some(m), _)) => models.push(Some(m)),
            Some((None, n)) => {
                unusable.push(n);
                models.push(None);
            }
            None => models.push(None),
        }
    }
    (models, unusable)
}

/// The wiring of every net that has a wire model, and of every constant net (which the timer
/// does not time), in net order: the trees and the unit RC that the timer times, without pin
/// capacitances.
///
/// # Errors
/// `TIM0401` for the lowest net that has a pin without a location.
pub fn parasitics(w: &WireIn<'_>) -> Result<Vec<NetParasitics>, Diagnostic> {
    let nets: Vec<u32> =
        (0..u32::try_from(w.graph.nets.driver.len()).unwrap_or(u32::MAX)).collect();
    let env = w.env();
    let built = try_map(&nets, |_, &n| {
        let Some(spec) = spec_written(w, n) else {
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

/// The networks of the global route that the wire models of `timing.wire = table` are made from, by net
/// in net order: of the nets without a stored network that the table serves
/// ([`table_or`](crate::para::table_or) takes the same). Empty for another wire model.
///
/// # Errors
/// None of its own; those of the parallel map.
pub fn route_networks(w: &WireIn<'_>) -> Result<Vec<(u32, Arc<RcNet>)>, Diagnostic> {
    let env = w.env();
    let Some(table) = env.table else {
        return Ok(Vec::new());
    };
    let nets: Vec<u32> =
        (0..u32::try_from(w.graph.nets.driver.len()).unwrap_or(u32::MAX)).collect();
    let found = try_map(&nets, |_, &n| {
        let of = spec_written(w, n).filter(|s| s.stored.is_none() && table.applies(s.clock_unit));
        Ok(of.and_then(|spec| {
            let net = table.network(key_of(w.graph, n), &spec.pins)?;
            wire_of_rc(&spec, &net).is_ok().then_some((n, net))
        }))
    })?;
    Ok(found.into_iter().flatten().collect())
}

/// The capacitance sink vertex `s` puts on its net by edge at the sinks, in fF: the input
/// capacitance of a cell pin, or the largest load the constraints give an output port.
#[must_use]
pub fn sink_caps(w: &WireIn<'_>, s: u32) -> [f64; 2] {
    caps_of(w.lib, w.res, w.info, s)
}

/// [`sink_caps`] from its tables; the one lookup of the capacitance of a sink, also read by the
/// stage model (`Timer::net_stage`).
pub(crate) fn caps_of(lib: &PackedLib, res: &Resolved, info: &[VInfo], s: u32) -> [f64; 2] {
    let i = &info[s as usize];
    // A cut input pin of a block has no library cell: it carries the load of the block.
    let seeded = if res.seed_cap.is_empty() {
        [0.0; 2]
    } else {
        res.seed_cap
            .binary_search_by_key(&VertexId(s), |l| l.0)
            .map_or([0.0; 2], |k| res.seed_cap[k].1)
    };
    Rf::ALL.map(|rf| {
        seeded[rf.idx()]
            + match i.cell {
                Some(c) => lib.pin_cap_ff(c, i.pin, rf),
                None => res
                    .out_load
                    .binary_search_by_key(&VertexId(s), |l| l.0)
                    .map_or(0.0, |k| res.out_load[k].1[El::Late.idx()]),
            }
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

/// [`hypothetical_net`] for a net that replaces the flat net `origin` of the graph (a buffer
/// splits it): a table with a source of routes routes it with the route of `origin` left out.
///
/// # Errors
/// As [`hypothetical_net`].
pub fn hypothetical_net_replacing(
    w: &WireIn<'_>,
    origin: u32,
    name: &str,
    drv: &HypoPin,
    sinks: &[HypoPin],
) -> Result<(NetWire, Vec<Fallback>), Diagnostic> {
    para::hypothetical_net_from(
        &w.env(),
        Some(key_of(w.graph, origin)),
        false,
        name,
        drv,
        sinks,
    )
    .map(|(wire, fb, _)| (wire, fb))
}
