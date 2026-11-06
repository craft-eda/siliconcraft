//! What a buffering pass asks the timer: the estimate of one buffer stage, the pins of a
//! buffer cell, and the place, capacitance and fanout load of a pin of the design.
//!
//! The estimate goes through the same wire model as the timed nets (`prop::wire::hypothetical_net`:
//! the Steiner tree of the pins, the unit RC of `wire.*`, the pi model and the Elmore delays), so
//! the wire resistance of a stage is the one `timing.drc` sees. Without a wire model, or on
//! request, the load is lumped: the sum of the pin capacitances. The functions take `&self` and
//! read the packed library and the unit RC only, so they can run in parallel.

use sc_api::diag::Diagnostic;
use sc_core::geom::Point;
use sc_core::id::{LibCellId, PinId, PortId};
use sc_db::library::{ArcKind as LibArcKind, Sense};
use sc_steiner::Lut;

use crate::delay::calc;
use crate::para::{HypoPin, Placed, hypothetical_net_of};
use crate::prop::fwd::sink_hop;
use crate::source::SrcPin;
use crate::timer::Timer;
use crate::types::{El, Rf, VertexId};
use sc_db::PlacementView;

/// The arcs of a driver to its output pin, each with its input slew, and the thresholds of the
/// pin.
type DriverArcs<'a> = (Vec<(&'a crate::delay::ArcRec, f64)>, crate::delay::PinThr);

/// The wire of a stage estimate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageWire {
    /// No wire: the load is the sum of the pin capacitances.
    Lumped,
    /// The Steiner tree of the stage on the unit RC of signal nets.
    Signal,
    /// The Steiner tree of the stage on the unit RC of the clock nets (`wire.clock_*`), as the
    /// timer times a net driven from the clock network.
    Clock,
}

impl StageWire {
    /// `Lumped` for `lumped`, else `Signal`.
    #[must_use]
    pub fn of(lumped: bool) -> StageWire {
        if lumped {
            StageWire::Lumped
        } else {
            StageWire::Signal
        }
    }
}

/// A sink of a stage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StageSink {
    /// Where the pin is.
    pub at: Point,
    /// Its input capacitance in fF, for both edges.
    pub cap_ff: f64,
}

/// The estimate of one stage: a buffer driving some sinks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StageEst {
    /// The load on the buffer output in fF, the larger edge: sink pins and wire.
    pub load_ff: f64,
    /// The delay of the buffer in ps, the larger edge, at the load.
    pub delay_ps: f64,
    /// The largest slew in ps at the buffer output and at the sinks, over both edges.
    pub worst_slew_ps: f64,
}

/// Where pin `pin` of `master` is for an instance placed at `at` in orientation `orient`: the
/// centre of its shapes, as the netlist source places the pin. `None` for a pin without shapes
/// or out of range (such a pin has no location in the timer).
#[must_use]
pub fn pin_at(
    master: &sc_db::library::Master,
    pin: usize,
    at: Point,
    orient: sc_core::geom::Orient,
) -> Option<Point> {
    crate::source::netlist::NetlistSource::point_in(master, pin, at, orient)
}

/// Where pin `pin` of `master` is from the origin of an instance placed in orientation N
/// ([`pin_at`]); (0, 0) for a pin without a location.
#[must_use]
pub fn pin_offset(master: &sc_db::library::Master, pin: usize) -> Point {
    let o = Point { x: 0, y: 0 };
    pin_at(master, pin, o, sc_core::geom::Orient::N).unwrap_or(o)
}

/// The pins of a buffer cell, as the timer knows them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BufferTiming {
    /// The index of the input pin among the pins of the cell.
    pub in_pin: u16,
    /// The index of the output pin.
    pub out_pin: u16,
    /// The input capacitance in fF, the larger edge.
    pub in_cap_ff: f64,
    /// The `fanout_load` of the input pin, when the library gives one.
    pub in_fanout_load: Option<f64>,
}

/// A pin of a leaf cell of the design, as the timer knows it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LeafPin {
    /// The library cell of the instance.
    pub cell: LibCellId,
    /// The index of the pin among the pins of the cell.
    pub lib_pin: u16,
    /// The location, when the timer's source has one for the pin.
    pub at: Option<Point>,
    /// The input capacitance in fF, the larger edge.
    pub cap_ff: f64,
    /// The `fanout_load` of the pin when the library gives one (the pin's own, else the
    /// library default).
    pub fanout_load: Option<f64>,
    /// The vertex of the pin in the graph, an index into [`Timer::pin_slack_all`].
    pub vertex: u32,
}

/// A net of the graph as its driver sees it: for the repair of a design-rule violation.
#[derive(Clone, Debug, PartialEq)]
pub struct NetStage {
    /// The driver when it is a pin of a leaf cell: the pin, its cell and the index of the
    /// output pin among the pins of the cell. `None` for an input port.
    pub driver: Option<(PinId, LibCellId, u16)>,
    /// Where the driver is.
    pub at: Option<Point>,
    /// The sinks in the order of the graph: pin or port load and place (the driver's place,
    /// else the origin, where the source gives none).
    pub sinks: Vec<StageSink>,
    /// The `fanout_load` of the sinks.
    pub fanout_load: f64,
}

impl Timer {
    /// The driver and the sinks of net `n` of the graph, as a stage, at the positions of
    /// `placement`. `None` when nothing drives the net. A debug build asserts that no forward
    /// work is pending: run [`Timer::forward_ready`] first.
    #[must_use]
    pub fn net_stage(&self, n: u32, placement: &dyn PlacementView) -> Option<NetStage> {
        debug_assert!(
            !self.forward_pending(),
            "net_stage: forward work pending, call forward_ready first"
        );
        let placed = Placed::of(placement);
        let d = self.graph.nets.driver[n as usize];
        if d == crate::graph::NONE {
            return None;
        }
        let di = self.info[d as usize];
        let dsrc = self.graph.vertex_src[d as usize];
        let at = self.src.location(dsrc, &placed);
        let driver = di.cell.map(|c| (PinId::new(dsrc.0), c, di.pin));
        let mut sinks = Vec::new();
        for &s in self.graph.nets.sinks.row(n as usize) {
            let i = self.info[s as usize];
            let src = self.graph.vertex_src[s as usize];
            let loc = self.src.location(src, &placed);
            let cap_ff = match i
                .cell
                .and_then(|c| self.lib.pins_of(c).get(usize::from(i.pin)))
            {
                Some(p) => p.cap_ff[0].max(p.cap_ff[1]),
                None => self
                    .res
                    .out_load
                    .binary_search_by_key(&VertexId(s), |l| l.0)
                    .map_or(0.0, |k| self.res.out_load[k].1[El::Late.idx()]),
            };
            sinks.push(StageSink {
                at: loc.or(at).unwrap_or(Point { x: 0, y: 0 }),
                cap_ff,
            });
        }
        Some(NetStage {
            driver,
            at,
            sinks,
            fanout_load: self.fanout_load(n as usize).0,
        })
    }

    /// The driver pin of net `n` of the graph, `None` when nothing drives it.
    #[must_use]
    pub fn net_driver(&self, n: u32) -> Option<VertexId> {
        let d = self.graph.nets.driver[n as usize];
        (d != crate::graph::NONE).then_some(VertexId(d))
    }

    /// The number of nets of the graph.
    #[must_use]
    pub fn net_count(&self) -> u32 {
        u32::try_from(self.graph.nets.driver.len()).unwrap_or(u32::MAX)
    }

    /// The number of load terminals of net `n` of the graph: sink pins and output ports.
    #[must_use]
    pub fn net_sinks(&self, n: u32) -> usize {
        self.graph.nets.sinks.row(n as usize).len()
    }

    /// Whether the timer has a wire model (`timing.wire = steiner`).
    #[must_use]
    pub fn has_wire_model(&self) -> bool {
        self.wire_ctx.is_some()
    }

    /// The pins of `cell` when it is a buffer for the timer: one input, one output and one
    /// positive unate combinational arc. `None` for any other cell.
    #[must_use]
    pub fn buffer_timing(&self, cell: LibCellId) -> Option<BufferTiming> {
        if cell.raw() as usize >= self.lib.cells.len() {
            return None;
        }
        let arcs = self.lib.arcs_of(cell);
        let [rec] = arcs else {
            return None;
        };
        if rec.kind != LibArcKind::Combinational || rec.sense != Sense::Positive {
            return None;
        }
        let in_cap_ff = Rf::ALL
            .iter()
            .map(|&rf| self.lib.pin_cap_ff(cell, rec.from_pin, rf))
            .fold(0.0, f64::max);
        Some(BufferTiming {
            in_pin: rec.from_pin,
            out_pin: rec.to_pin,
            in_cap_ff,
            in_fanout_load: self
                .lib
                .pins_of(cell)
                .get(usize::from(rec.from_pin))
                .and_then(|p| p.limits.fanout_load)
                .map(|l| l.value),
        })
    }

    /// The location (at the positions of `placement`), input capacitance and fanout load of the
    /// pin `pin` of a leaf cell of the design. `None` when the pin is not a vertex of the graph
    /// or has no library pin.
    #[must_use]
    pub fn leaf_pin(&self, pin: PinId, placement: &dyn PlacementView) -> Option<LeafPin> {
        let s = SrcPin(pin.raw());
        let v = self.graph.vertex(s)?;
        let i = self.info[v as usize];
        let cell = i.cell?;
        let rec = self.lib.pins_of(cell).get(usize::from(i.pin))?;
        Some(LeafPin {
            cell,
            lib_pin: i.pin,
            at: self.src.location(s, &Placed::of(placement)),
            cap_ff: rec.cap_ff[0].max(rec.cap_ff[1]),
            fanout_load: rec.limits.fanout_load.map(|l| l.value),
            vertex: v,
        })
    }

    /// The resistance in kOhm and the capacitance in fF of one database unit of wire, the mean
    /// of the two directions. `None` without a wire model.
    #[must_use]
    pub fn wire_rc_per_dbu(&self) -> Option<(f64, f64)> {
        let ctx = self.wire_ctx.as_ref()?;
        let u = ctx.unit;
        let d = ctx.dbu_per_um;
        Some((
            f64::midpoint(u.h.0, u.v.0) / d,
            f64::midpoint(u.h.1, u.v.1) / d,
        ))
    }

    /// The resistance in kOhm and the capacitance in fF of one database unit of the wire `wire`,
    /// the mean of the two directions; `None` for [`StageWire::Lumped`] or without a wire
    /// model.
    ///
    /// # Errors
    /// `TIM0403` or `TIM0408` when the clock wire is asked for and its layers cannot give a
    /// unit RC.
    pub fn wire_rc_of(&self, wire: StageWire) -> Result<Option<(f64, f64)>, Diagnostic> {
        let Some(ctx) = self.wire_ctx.as_ref() else {
            return Ok(None);
        };
        let u = match wire {
            StageWire::Lumped => return Ok(None),
            StageWire::Signal => &ctx.unit,
            StageWire::Clock => ctx.clock_unit.as_ref().map_err(Clone::clone)?,
        };
        let d = ctx.dbu_per_um;
        Ok(Some((
            f64::midpoint(u.h.0, u.v.0) / d,
            f64::midpoint(u.h.1, u.v.1) / d,
        )))
    }

    /// Database units per micron of the wire model, `None` without one.
    #[must_use]
    pub fn dbu_per_um(&self) -> Option<f64> {
        self.wire_ctx.as_ref().map(|c| c.dbu_per_um)
    }

    /// The live design nets that join in net `n` of the graph, ascending; empty for another
    /// source.
    #[must_use]
    pub fn design_nets(&self, n: u32) -> Vec<sc_core::id::NetId> {
        self.src.as_netlist().map_or_else(Vec::new, |nl| {
            nl.members_of(n)
                .iter()
                .map(|&d| sc_core::id::NetId::new(d))
                .collect()
        })
    }

    /// The location of the pin of top-level port `port` (an I/O pin of `placement`) and the
    /// load the constraints put on it (`set_load`), in fF.
    #[must_use]
    pub fn top_port(
        &self,
        port: PortId,
        placement: &dyn PlacementView,
    ) -> Option<(Option<Point>, f64)> {
        let nl = self.src.as_netlist()?;
        let s = SrcPin(nl.pin_base() + port.raw());
        let v = self.graph.vertex(s)?;
        let load = self
            .res
            .out_load
            .binary_search_by_key(&VertexId(v), |l| l.0)
            .map_or(0.0, |k| self.res.out_load[k].1[El::Late.idx()]);
        Some((self.src.location(s, &Placed::of(placement)), load))
    }

    /// The estimate of one stage: the buffer `cell` placed at `at`, driving `sinks`, with an
    /// input slew of `in_slew_ps`. The load is the pi model of the Steiner tree of the stage
    /// (wire and pins); with `lumped`, or without a wire model, the sum of the pin capacitances.
    /// The delay and the slews are the table lookup of the buffer at that load and the Elmore
    /// slew degradation to each sink, as the timed nets have them.
    ///
    /// # Errors
    /// `TIM0401` for a pin without a location (cannot happen here: every pin has one), and the
    /// error of the FLUTE tables.
    pub fn stage_estimate(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
        lumped: bool,
    ) -> Result<StageEst, Diagnostic> {
        let bad = |m: &str| Diagnostic::new(crate::codes::MOVE_UNUSABLE, m.to_owned());
        let b = self
            .buffer_timing(cell)
            .ok_or_else(|| bad("a stage estimate needs a buffer cell"))?;
        let rec = &self.lib.arcs_of(cell)[0];
        let thr = self.lib.pins_of(cell)[usize::from(b.out_pin)].thresholds;
        self.stage_core(
            &[(rec, in_slew_ps)],
            thr,
            at,
            sinks,
            StageWire::of(lumped),
            None,
        )
    }

    /// [`Timer::stage_estimate`] on the wire `wire` that also gives, per sink in the order of
    /// `sinks`, the wire delay from the buffer output and the slew at the sink, each the larger
    /// of the two edges (`(0, output slew)` without a wire model or for [`StageWire::Lumped`]).
    ///
    /// # Errors
    /// As [`Timer::stage_estimate`]; `TIM0403` or `TIM0408` when the clock wire is asked for
    /// and its layers cannot give a unit RC.
    pub fn stage_sinks(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
        wire: StageWire,
        per_sink: &mut Vec<(f64, f64)>,
    ) -> Result<StageEst, Diagnostic> {
        let bad = |m: &str| Diagnostic::new(crate::codes::MOVE_UNUSABLE, m.to_owned());
        let b = self
            .buffer_timing(cell)
            .ok_or_else(|| bad("a stage estimate needs a buffer cell"))?;
        let rec = &self.lib.arcs_of(cell)[0];
        let thr = self.lib.pins_of(cell)[usize::from(b.out_pin)].thresholds;
        self.stage_core(&[(rec, in_slew_ps)], thr, at, sinks, wire, Some(per_sink))
    }

    /// [`Timer::driver_stage_estimate`] on the wire `wire` with the wire delay and slew of each
    /// sink, as [`Timer::stage_sinks`].
    ///
    /// # Errors
    /// As [`Timer::stage_sinks`].
    pub fn driver_stage_sinks(
        &self,
        cell: LibCellId,
        out_pin: u16,
        at: Point,
        sinks: &[StageSink],
        wire: StageWire,
        per_sink: &mut Vec<(f64, f64)>,
    ) -> Result<StageEst, Diagnostic> {
        let (arcs, thr) = self.driver_arcs(cell, out_pin)?;
        self.stage_core(&arcs, thr, at, sinks, wire, Some(per_sink))
    }

    /// The estimate of the stage of a driver that is any cell: `cell` driving `sinks` from its
    /// output pin `out_pin` at `at`. Every arc to the pin counts, each with the input slew of
    /// the transition limit of its input pin (else of the output pin, else 0), and the result
    /// is the worst over the arcs and both edges. A cell with no arc to the pin gives a load
    /// and a slew of 0. See [`Timer::stage_estimate`] for the load.
    ///
    /// # Errors
    /// As [`Timer::stage_estimate`].
    pub fn driver_stage_estimate(
        &self,
        cell: LibCellId,
        out_pin: u16,
        at: Point,
        sinks: &[StageSink],
        lumped: bool,
    ) -> Result<StageEst, Diagnostic> {
        let (arcs, thr) = self.driver_arcs(cell, out_pin)?;
        self.stage_core(&arcs, thr, at, sinks, StageWire::of(lumped), None)
    }

    /// The arcs of `cell` to `out_pin`, each with the input slew of the transition limit of
    /// its input pin (else of the output pin, else 0), and the thresholds of the pin.
    fn driver_arcs(&self, cell: LibCellId, out_pin: u16) -> Result<DriverArcs<'_>, Diagnostic> {
        let pins = self.lib.pins_of(cell);
        let limit = |p: u16| {
            pins.get(usize::from(p))
                .and_then(|r| r.limits.max_transition)
                .map(|l| l.value)
        };
        let arcs: Vec<(&crate::delay::ArcRec, f64)> = self
            .lib
            .arcs_of(cell)
            .iter()
            .filter(|a| a.to_pin == out_pin)
            .map(|a| {
                (
                    a,
                    limit(a.from_pin).or_else(|| limit(out_pin)).unwrap_or(0.0),
                )
            })
            .collect();
        let thr = pins
            .get(usize::from(out_pin))
            .map(|r| r.thresholds)
            .ok_or_else(|| {
                Diagnostic::new(
                    crate::codes::MOVE_UNUSABLE,
                    "the driver has no such pin".to_owned(),
                )
            })?;
        Ok((arcs, thr))
    }

    /// The load and the worst delay and slew of a stage over `arcs` (each with its input slew);
    /// with `per_sink`, also the wire delay and slew of each sink, the larger of the edges.
    fn stage_core(
        &self,
        arcs: &[(&crate::delay::ArcRec, f64)],
        thr: crate::delay::PinThr,
        at: Point,
        sinks: &[StageSink],
        wire: StageWire,
        mut per_sink: Option<&mut Vec<(f64, f64)>>,
    ) -> Result<StageEst, Diagnostic> {
        if let Some(v) = per_sink.as_deref_mut() {
            v.clear();
            v.resize(sinks.len(), (0.0, 0.0));
        }
        let wire = match (&self.wire_ctx, wire) {
            (Some(ctx), StageWire::Signal | StageWire::Clock) => {
                let lut = Lut::load()?;
                let env = ctx.env(lut);
                let drv = HypoPin {
                    at: Some(at),
                    id: 0,
                    name: "the buffer output".to_owned(),
                    cap: [0.0; 2],
                };
                let pins: Vec<HypoPin> = sinks
                    .iter()
                    .enumerate()
                    .map(|(k, s)| HypoPin {
                        at: Some(s.at),
                        id: u32::try_from(k + 1).unwrap_or(u32::MAX),
                        name: "a sink of the stage".to_owned(),
                        cap: [s.cap_ff; 2],
                    })
                    .collect();
                let clock = wire == StageWire::Clock;
                Some(hypothetical_net_of(&env, clock, "the stage", &drv, &pins)?.0)
            }
            _ => None,
        };
        let lumped_load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        let mut est = StageEst {
            load_ff: 0.0,
            delay_ps: 0.0,
            worst_slew_ps: 0.0,
        };
        let calc = calc(self.mode);
        for rf in Rf::ALL {
            let load = wire
                .as_ref()
                .map_or(lumped_load, |nw| nw.pi[rf.idx()].total());
            est.load_ff = est.load_ff.max(load);
            for &(rec, in_slew_ps) in arcs {
                let Some(out) = calc.arc(&self.lib, rec, in_slew_ps, load, rf) else {
                    continue;
                };
                est.delay_ps = est.delay_ps.max(out.delay);
                est.worst_slew_ps = est.worst_slew_ps.max(out.slew);
                if let Some(nw) = wire.as_ref() {
                    for k in 0..sinks.len() {
                        let (delay, slew, _) =
                            sink_hop(false, Some(nw), k, Some(&thr), Some(&thr), rf, out.slew);
                        est.worst_slew_ps = est.worst_slew_ps.max(slew);
                        if let Some(v) = per_sink.as_deref_mut() {
                            v[k].0 = v[k].0.max(delay);
                            v[k].1 = v[k].1.max(slew);
                        }
                    }
                } else if let Some(v) = per_sink.as_deref_mut() {
                    for x in v.iter_mut() {
                        x.1 = x.1.max(out.slew);
                    }
                }
            }
        }
        Ok(est)
    }
}
