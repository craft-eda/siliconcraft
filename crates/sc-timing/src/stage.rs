//! What a buffering pass asks the timer: the detail and the estimate of one stage
//! ([`StageCalc`], the `sc_buffer::StageModel` of the timer), the pins of a buffer cell, and
//! the place, capacitance and fanout load of a pin of the design.
//!
//! A stage goes through the same wire model as the timed nets (`para::hypothetical_net_of`: the
//! Steiner tree of the pins, the unit RC of `wire.*`, the pi model and the Elmore delays), so
//! the wire resistance of a stage is the one `timing.drc` sees. Without a wire model, or on
//! request, the load is lumped: the sum of the pin capacitances. The functions take `&self` and
//! read the packed library and the unit RC only, so they can run in parallel.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{LibCellId, PinId, PortId};
use craft_db::library::{ArcKind as LibArcKind, Sense};
use sc_steiner::Lut;

mod gate;

pub use sc_buffer::{SinkWire, StageDetail, StageEst, StageSink};

use crate::delay::{ArcOut, ArcRec, DelayMode, PackedLib, PinThr, calc, out_edges};
use crate::drc::DrcIndex;
use crate::para::{HypoPin, NetSpec, Placed, WireCtx, bounded_wire, hypothetical_net_len};
use crate::prop::fwd::{
    Rules, arc_in_edges, cell_hop_with, drive_resistance, drive_shape, resistance_over, shape_over,
    sink_hop_with,
};
use crate::prop::merge_into;
use crate::source::SrcPin;
use crate::timer::Timer;
use crate::types::{El, Rf, Scenario, TagId, VertexId};
use crate::wire::Fallback;
use crate::wire::NetPin;
use crate::wire::pi::Pi;
use crate::wire::shape::Shape;
use crate::wire::unit_rc::UnitRc;
use craft_db::PlacementView;

/// The bit that tells a port key from a pin key in [`Timer::vertex_key`].
const PORT_KEY_BIT: u32 = 0x8000_0000;

/// The wire of a stage.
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

/// Where pin `pin` of `master` is for an instance placed at `at` in orientation `orient`: the
/// centre of its shapes, as the netlist source places the pin. `None` for a pin without shapes
/// or out of range (such a pin has no location in the timer).
#[must_use]
pub fn pin_at(
    master: &craft_db::library::Master,
    pin: usize,
    at: Point,
    orient: craft_core::geom::Orient,
) -> Option<Point> {
    crate::source::netlist::NetlistSource::point_in(master, pin, at, orient)
}

/// Where pin `pin` of `master` is from the origin of an instance placed in orientation N
/// ([`pin_at`]); (0, 0) for a pin without a location.
#[must_use]
pub fn pin_offset(master: &craft_db::library::Master, pin: usize) -> Point {
    let o = Point { x: 0, y: 0 };
    pin_at(master, pin, o, craft_core::geom::Orient::N).unwrap_or(o)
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

/// A pin of an instance of a cut block (`Timer::new_cut_blocks`), as the timer knows it: the
/// pin has no library cell.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CutPin {
    /// The location, when the placement view has one for the pin
    /// ([`PlacementView::block_pin`]).
    pub at: Option<Point>,
    /// The capacitance in fF, the larger edge: the load a seeded input pin folds in
    /// (`Resolved::seed_cap`), 0 for an output pin and without seeds.
    pub cap_ff: f64,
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
    /// Parallel to `sinks`: the top-level port of a sink that is one (an output port), for a
    /// source with ports (the netlist source).
    pub sink_ports: Vec<Option<PortId>>,
    /// The `fanout_load` of the sinks.
    pub fanout_load: f64,
    /// Parallel to `sinks`: the vertex of each sink.
    pub sink_vertex: Vec<u32>,
}

impl Timer {
    /// The driver and the sinks of net `n` of the graph, as a stage, at the positions of
    /// `placement`. `None` when nothing drives the net. A debug build asserts that no forward
    /// work is pending: run [`Timer::forward_ready`] first.
    #[must_use]
    pub(crate) fn net_stage(&self, n: u32, placement: &dyn PlacementView) -> Option<NetStage> {
        debug_assert!(
            !self.forward_pending_in(self.cur),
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
            // The one lookup of the wire model, with the load of the other side of a cut pin.
            let cap_ff =
                crate::prop::wire::caps_of(&self.sv[self.cur].lib, &self.res, &self.info, s)
                    .into_iter()
                    .fold(0.0_f64, f64::max);
            sinks.push(StageSink {
                at: loc.or(at).unwrap_or(Point { x: 0, y: 0 }),
                cap_ff,
                pin: i.cell.map(|c| (c, i.pin)),
            });
        }
        let pin_base = self
            .src
            .as_netlist()
            .map(crate::source::netlist::NetlistSource::pin_base);
        let sink_ports = self
            .graph
            .nets
            .sinks
            .row(n as usize)
            .iter()
            .map(|&s| {
                let src = self.graph.vertex_src[s as usize].0;
                pin_base.and_then(|b| src.checked_sub(b)).map(PortId::new)
            })
            .collect();
        Some(NetStage {
            driver,
            at,
            sinks,
            sink_ports,
            fanout_load: self.fanout_load(n as usize, true).0,
            sink_vertex: self.graph.nets.sinks.row(n as usize).to_vec(),
        })
    }

    /// The input capacitance in fF of pin `pin` of `cell` (the larger edge), as
    /// [`LeafPin::cap_ff`]; `None` for a pin the library does not have.
    /// The pin is read in the corner of scenario `sc`; `None` also for [`Scenario::WORST`] and a
    /// scenario the timer does not have (a library lookup has no minimum over scenarios).
    #[must_use]
    pub fn pin_cap_ff(&self, sc: Scenario, cell: LibCellId, pin: u16) -> Option<f64> {
        let s = usize::from(self.one_scenario(sc).ok()?);
        let p = self.sv[s].lib.pins_of(cell).get(usize::from(pin))?;
        Some(p.cap_ff[0].max(p.cap_ff[1]))
    }

    /// The setup time in ps of data pin `d_pin` of `cell` at the data slew `d_slew_ps` and the
    /// clock slew `clk_slew_ps`: the largest over its setup arcs and the two data edges; `None`
    /// when the pin has no setup table. The value can be negative.
    #[must_use]
    pub fn setup_ps(
        &self,
        sc: Scenario,
        cell: LibCellId,
        d_pin: u16,
        d_slew_ps: f64,
        clk_slew_ps: f64,
    ) -> Option<f64> {
        let s = usize::from(self.one_scenario(sc).ok()?);
        let lib = &self.sv[s].lib;
        let calc = calc(self.mode);
        let mut worst: Option<f64> = None;
        for a in lib.arcs_of(cell).iter().filter(|a| {
            a.to_pin == d_pin
                && matches!(a.kind, LibArcKind::SetupRising | LibArcKind::SetupFalling)
        }) {
            for rf in Rf::ALL {
                if let Some(v) = calc.check(lib, a, d_slew_ps, clk_slew_ps, rf) {
                    worst = Some(worst.map_or(v, |w| w.max(v)));
                }
            }
        }
        worst
    }

    /// The database pin of vertex `v` when it is a pin of a leaf cell; `None` for a port, a
    /// spare slot or another source.
    #[must_use]
    pub fn vertex_pin(&self, v: VertexId) -> Option<PinId> {
        let nl = self.src.as_netlist()?;
        let p = *self.graph.vertex_src.get(v.0 as usize)?;
        (p != crate::graph::NO_PIN && p.0 < nl.pin_base()).then(|| PinId::new(p.0))
    }

    /// The library cell and the pin of the master of vertex `v`; `None` for a port or a spare
    /// slot.
    #[must_use]
    pub fn vertex_cell_pin(&self, v: VertexId) -> Option<(LibCellId, u16)> {
        let i = self.info.get(v.0 as usize)?;
        i.cell.map(|c| (c, i.pin))
    }

    /// The late load in fF that the output ports on net `n` put on it (0 for none).
    #[must_use]
    pub fn net_port_load_ff(&self, n: u32) -> f64 {
        self.sv[self.cur]
            .loads
            .get(n as usize)
            .map_or(0.0, |l| l.port[El::Late.idx()])
    }

    /// A key of vertex `v` that survives a renumbering of the graph: the number of its source
    /// pin (a pin of the netlist, or `0x8000_0000` plus the port, whatever the number of pins); `None` for a spare
    /// slot. Equal keys are the same pin or port.
    #[must_use]
    pub fn vertex_key(&self, v: VertexId) -> Option<u32> {
        let p = *self.graph.vertex_src.get(v.0 as usize)?;
        if p == crate::graph::NO_PIN {
            return None;
        }
        // Ports are numbered after the pins: a port keeps its key when pins are added.
        match self.src.as_netlist() {
            Some(nl) if p.0 >= nl.pin_base() => Some(PORT_KEY_BIT + (p.0 - nl.pin_base())),
            _ => Some(p.0),
        }
    }

    /// The vertex that `key` (from [`Timer::vertex_key`]) names now; `None` when the pin or port
    /// has no vertex. A vertex ID is valid only until the next sync or full update, which may
    /// renumber the graph; a caller that holds a vertex across one holds its key and reads it
    /// back here.
    #[must_use]
    pub fn key_vertex(&self, key: u32) -> Option<VertexId> {
        if key & PORT_KEY_BIT != 0 {
            self.port_vertex(PortId::new(key & !PORT_KEY_BIT))
                .map(VertexId)
        } else {
            self.pin_vertex(PinId::new(key))
        }
    }

    /// The net of the graph that vertex `v` is on (the net its pin drives or loads); `None`
    /// for a spare slot or another source.
    #[must_use]
    pub fn vertex_net(&self, v: VertexId) -> Option<u32> {
        let nl = self.src.as_netlist()?;
        let p = *self.graph.vertex_src.get(v.0 as usize)?;
        if p == crate::graph::NO_PIN {
            return None;
        }
        nl.net_of(p)
    }

    /// The driver pin of net `n` of the graph, `None` when nothing drives it.
    #[must_use]
    pub fn net_driver(&self, n: u32) -> Option<VertexId> {
        let d = self.graph.nets.driver[n as usize];
        (d != crate::graph::NONE).then_some(VertexId(d))
    }

    /// The level of the driver pin of net `n` of the graph, `None` when nothing drives it. The
    /// timer keeps the levels up to date through its edits, so a net made since the build has one.
    #[must_use]
    pub fn net_level(&self, n: u32) -> Option<u32> {
        let d = self.net_driver(n)?;
        self.graph
            .vlevel
            .get(d.0 as usize)
            .copied()
            .filter(|&l| l != crate::graph::NONE)
    }

    /// The top-level input port that drives net `n` of the graph; `None` when a cell drives it,
    /// nothing does, or the source has no ports.
    #[must_use]
    pub fn net_driver_port(&self, n: u32) -> Option<PortId> {
        let d = self.net_driver(n)?;
        if self.info[d.0 as usize].cell.is_some() {
            return None;
        }
        let src = self.graph.vertex_src[d.0 as usize].0;
        let base = self.src.as_netlist()?.pin_base();
        src.checked_sub(base).map(PortId::new)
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
    /// positive unate combinational arc. `None` for any other cell. See
    /// [`StageCalc::buffer_timing`].
    /// The library is that of the corner of scenario `sc`; `None` also for [`Scenario::WORST`]
    /// and a scenario the timer does not have.
    #[must_use]
    pub fn buffer_timing(&self, sc: Scenario, cell: LibCellId) -> Option<BufferTiming> {
        let s = usize::from(self.one_scenario(sc).ok()?);
        StageCalc::lumped(&self.sv[s].lib, self.mode).buffer_timing(cell)
    }

    /// The location (at the positions of `placement`), input capacitance and fanout load of the
    /// pin `pin` of a leaf cell of the design. `None` when the pin is not a vertex of the graph
    /// or has no library pin.
    /// The library pin is that of the corner of scenario `sc`; `None` also for
    /// [`Scenario::WORST`] and a scenario the timer does not have.
    #[must_use]
    pub fn leaf_pin(
        &self,
        sc: Scenario,
        pin: PinId,
        placement: &dyn PlacementView,
    ) -> Option<LeafPin> {
        let sci = usize::from(self.one_scenario(sc).ok()?);
        let s = SrcPin(pin.raw());
        let v = self.graph.vertex(s)?;
        let i = self.info[v as usize];
        let cell = i.cell?;
        let rec = self.sv[sci].lib.pins_of(cell).get(usize::from(i.pin))?;
        Some(LeafPin {
            cell,
            lib_pin: i.pin,
            at: self.src.location(s, &Placed::of(placement)),
            cap_ff: rec.cap_ff[0].max(rec.cap_ff[1]),
            fanout_load: rec.limits.fanout_load.map(|l| l.value),
            vertex: v,
        })
    }

    /// The number of pins of the netlist the timer reads: a source pin from this number on is a
    /// port of the top, not a pin of an instance. `None` when the source is no netlist.
    #[must_use]
    pub fn pin_base(&self) -> Option<u32> {
        self.src
            .as_netlist()
            .map(crate::source::netlist::NetlistSource::pin_base)
    }

    /// The location and capacitance of `pin`, a pin of an instance of a cut block (no library
    /// cell). `None` when the pin is no vertex of the graph, belongs to a leaf cell or is a
    /// port. The capacitance is the seeded load of a cut input pin (the larger edge), which
    /// the wire model and the stage model read alike.
    #[must_use]
    pub fn cut_pin(
        &self,
        sc: Scenario,
        pin: PinId,
        placement: &dyn PlacementView,
    ) -> Option<CutPin> {
        let sci = usize::from(self.one_scenario(sc).ok()?);
        let nl = self.src.as_netlist()?;
        if pin.raw() >= nl.pin_base() {
            return None;
        }
        let s = SrcPin(pin.raw());
        let v = self.graph.vertex(s)?;
        if self.info[v as usize].cell.is_some() {
            return None;
        }
        let caps = crate::prop::wire::caps_of(&self.sv[sci].lib, &self.res, &self.info, v);
        Some(CutPin {
            at: self.src.location(s, &Placed::of(placement)),
            cap_ff: caps[0].max(caps[1]),
            vertex: v,
        })
    }

    /// The resistance in kOhm and the capacitance in fF of one database unit of wire, the mean
    /// of the two directions. `None` without a wire model.
    #[must_use]
    pub fn wire_rc_per_dbu(&self) -> Option<(f64, f64)> {
        let ctx = self.wire_ctx.as_ref()?;
        Some(per_dbu(&ctx.unit, ctx.dbu_per_um))
    }

    /// [`Timer::wire_rc_per_dbu`] for a data net of Steiner length `length_dbu` database units
    /// and `sinks` sinks: the rates are the ones the timer gives that net (the detour factor of
    /// its sink count and the tables by length at its detoured length), with no density term: a
    /// rate by length has no place. A wire that is no net yet has one sink. The sink stubs are
    /// not in a rate per length; the stages the engine times have them.
    #[must_use]
    pub fn wire_rc_per_dbu_at(&self, length_dbu: i64, sinks: usize) -> Option<(f64, f64)> {
        let ctx = self.wire_ctx.as_ref()?;
        Some(per_dbu(
            &ctx.unit_at(
                &ctx.unit,
                false,
                dbu_to_um(length_dbu, ctx.dbu_per_um),
                sinks,
                None,
            ),
            ctx.dbu_per_um,
        ))
    }

    /// Database units per micron of the wire model, `None` without one.
    #[must_use]
    pub fn dbu_per_um(&self) -> Option<f64> {
        self.wire_ctx.as_ref().map(|c| c.dbu_per_um)
    }

    /// The live design nets that join in net `n` of the graph, ascending; empty for another
    /// source.
    #[must_use]
    pub fn design_nets(&self, n: u32) -> Vec<craft_core::id::NetId> {
        self.src.as_netlist().map_or_else(Vec::new, |nl| {
            nl.members_of(n)
                .iter()
                .map(|&d| craft_core::id::NetId::new(d))
                .collect()
        })
    }

    /// The net of the graph that design net `n` joins, the inverse of [`Timer::design_nets`];
    /// `None` for a net outside the graph or another source. A topology edit can number the
    /// nets of the graph again, so look it up after each sync.
    #[must_use]
    pub fn flat_net(&self, n: craft_core::id::NetId) -> Option<u32> {
        self.src.as_netlist().and_then(|nl| nl.flat_net_of(n))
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

    /// [`Timer::top_port`] for the source pin `src_pin` of a sink of a net (`SinkLimit::src_pin`):
    /// `None` when that pin is no port of the top module.
    #[must_use]
    pub fn top_port_of(
        &self,
        src_pin: u32,
        placement: &dyn PlacementView,
    ) -> Option<(Option<Point>, f64)> {
        let base = self.src.as_netlist()?.pin_base();
        self.top_port(PortId::new(src_pin.checked_sub(base)?), placement)
    }

    /// The stage calculation of the timer on the wire `wire`: its packed library, its delay
    /// mode and its wire context. Without a wire model every wire is lumped.
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have; `TIM0403` or
    /// `TIM0408` for [`StageWire::Clock`] when the layers of the clock nets cannot give a unit
    /// RC.
    pub fn stage_calc(&self, sc: Scenario, wire: StageWire) -> Result<StageCalc<'_>, Diagnostic> {
        let s = usize::from(self.one_scenario(sc)?);
        self.stage_calc_in(s, wire)
    }

    /// The stage model of the timer (first scenario) using its wire setting.
    pub(crate) fn stage(&self) -> Result<StageCalc<'_>, Diagnostic> {
        self.stage_calc(Scenario(0), StageWire::of(!self.has_wire_model()))
    }

    /// As [`Timer::stage_calc`] for the scenario `s` (an index of `sv`).
    pub(crate) fn stage_calc_in(
        &self,
        s: usize,
        wire: StageWire,
    ) -> Result<StageCalc<'_>, Diagnostic> {
        self.stage_calc_ctx(s, wire, self.wire_ctx.as_ref(), self.mode)
    }

    /// [`Timer::stage_calc`] on the wire context `ctx` (`para::wire_ctx` of the knobs) in the
    /// delay mode `mode`, for a timer built without a wire model (`timing.wire = none`) and in a
    /// mode of its own (the checks of `cts.build` read the Liberty tables) whose caller times
    /// stages as the timer of the knobs does: the net model and strip bound of this timer with
    /// the wires and the mode of the knobs.
    ///
    /// # Errors
    /// As [`Timer::stage_calc`].
    pub fn stage_calc_on<'a>(
        &'a self,
        sc: Scenario,
        wire: StageWire,
        ctx: &'a WireCtx,
        mode: DelayMode,
    ) -> Result<StageCalc<'a>, Diagnostic> {
        let s = usize::from(self.one_scenario(sc)?);
        self.stage_calc_ctx(s, wire, Some(ctx), mode)
    }

    fn stage_calc_ctx<'a>(
        &'a self,
        s: usize,
        wire: StageWire,
        ctx: Option<&'a WireCtx>,
        mode: DelayMode,
    ) -> Result<StageCalc<'a>, Diagnostic> {
        Ok(StageCalc::new(&self.sv[s].lib, ctx, wire, mode)?
            .with_timer_rules(mode == DelayMode::Correlate, self.iters)
            .with_strip_bound(self.para_bound))
    }

    /// The estimate of one stage: the buffer `cell` placed at `at`, driving `sinks`, with an
    /// input slew of `in_slew_ps` ([`StageCalc::stage_estimate`]) on the signal wire, or lumped
    /// with `lumped`.
    ///
    /// # Errors
    /// As [`StageCalc::stage_detail`].
    pub fn stage_estimate(
        &self,
        sc: Scenario,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
        lumped: bool,
    ) -> Result<StageEst, Diagnostic> {
        self.stage_calc(sc, StageWire::of(lumped))?
            .stage_estimate(cell, at, sinks, in_slew_ps)
    }

    /// The estimate of the stage of top-level input port `port` driving `sinks` from `at`, with
    /// the drive the design-rule check gives the port (`prop::fwd::port_start_at`, the one rule
    /// of the timed port and of the check): with `set_driving_cell` the arc of that cell at the
    /// input slew of the constraints and the load of the stage, else the `set_input_transition`
    /// of the port, else no slew of the port (0, the default the timer notes as `TIM0209`). The
    /// delay is the incremental delay of the driving cell, 0 without one. The wire delays and the
    /// slews at the sinks are the timer's: the port has no thresholds, so each sink takes its own,
    /// and the driver resistance of the sink waveform is that of the driving cell (an ideal ramp
    /// without one). `None` when the port is no vertex of the graph. The load and the wire are
    /// those of [`StageCalc::stage_detail`] on the signal wire, or lumped with
    /// `lumped`.
    ///
    /// # Errors
    /// As [`StageCalc::stage_detail`].
    pub fn port_stage_estimate(
        &self,
        sc: Scenario,
        port: PortId,
        at: Point,
        sinks: &[StageSink],
        lumped: bool,
    ) -> Result<Option<StageEst>, Diagnostic> {
        Ok(self
            .port_stage_detail(sc, port, at, sinks, lumped)?
            .map(|d| d.est()))
    }

    /// The detail of the stage of top-level input port `port`: what [`Timer::port_stage_estimate`]
    /// takes the maxima of, per edge and per sink.
    ///
    /// # Errors
    /// As [`StageCalc::stage_detail`].
    pub fn port_stage_detail(
        &self,
        sc: Scenario,
        port: PortId,
        at: Point,
        sinks: &[StageSink],
        lumped: bool,
    ) -> Result<Option<StageDetail>, Diagnostic> {
        self.port_stage_detail_on(sc, port, at, sinks, lumped, El::Late)
    }

    /// [`Timer::port_stage_detail`] on the side `el`: the drive of the port on that side
    /// (`prop::fwd::port_start_at`), the smallest driver resistance of its driving cell for the
    /// sink waveform on the early side.
    ///
    /// # Errors
    /// As [`StageCalc::stage_detail`].
    pub fn port_stage_detail_on(
        &self,
        sc: Scenario,
        port: PortId,
        at: Point,
        sinks: &[StageSink],
        lumped: bool,
        el: El,
    ) -> Result<Option<StageDetail>, Diagnostic> {
        let s = usize::from(self.one_scenario(sc)?);
        let Some(v) = self.port_vertex(port) else {
            return Ok(None);
        };
        let env = self.env_of(s);
        let drive = |rf: Rf, load: f64, _pi: Option<Pi>| -> Vec<(f64, f64)> {
            crate::prop::fwd::port_start_at(&env, v as usize, el, rf, false, || load)
                .into_iter()
                .collect()
        };
        // The timer has no thresholds at a port: the sinks take their own.
        let rd =
            |rf: Rf, slew: f64, ctot: f64| drive_resistance(&env, v as usize, el, rf, slew, ctot);
        // A port reads the arcs of its driving cell at the slew of the constraint.
        let shape =
            |rf: Rf, pi: Pi| drive_shape(&env, v as usize, el, rf, pi, &|_, _, _, _| f64::NAN);
        let calc = self.stage_calc_in(s, StageWire::of(lumped))?.on_side(el);
        Ok(Some(calc.detail_with(
            None,
            at,
            sinks,
            drive,
            (rd, shape),
        )?))
    }

    /// The detail of the stage of the output pin `pin` of an instance of a cut block (no
    /// library cell), driven at the slew the seeding of the boundary gives it: an ideal ramp of
    /// that late slew behind no resistance, as the forward pass times the pin. `None` when the
    /// pin is no cut pin ([`Timer::cut_pin`] has the rule) or has no late slew.
    ///
    /// # Errors
    /// As [`StageCalc::stage_detail`].
    pub fn cut_stage_detail(
        &self,
        sc: Scenario,
        pin: PinId,
        at: Point,
        sinks: &[StageSink],
        lumped: bool,
    ) -> Result<Option<StageDetail>, Diagnostic> {
        let s = usize::from(self.one_scenario(sc)?);
        let Some(nl) = self.src.as_netlist() else {
            return Ok(None);
        };
        if pin.raw() >= nl.pin_base() {
            return Ok(None);
        }
        let Some(v) = self.graph.vertex(SrcPin(pin.raw())) else {
            return Ok(None);
        };
        if self.info[v as usize].cell.is_some() {
            return Ok(None);
        }
        let slew = self.slew_ready(VertexId(v), sc)?[El::Late.idx()];
        if !slew.iter().any(|s| s.is_finite()) {
            return Ok(None);
        }
        let env = self.env_of(s);
        let drive = |rf: Rf, _load: f64, _pi: Option<Pi>| -> Vec<(f64, f64)> {
            let s = slew[rf.idx()];
            if s.is_finite() {
                vec![(0.0, s)]
            } else {
                Vec::new()
            }
        };
        let rd = |rf: Rf, slew: f64, ctot: f64| {
            drive_resistance(&env, v as usize, El::Late, rf, slew, ctot)
        };
        let shape = |rf: Rf, pi: Pi| {
            drive_shape(&env, v as usize, El::Late, rf, pi, &|_, _, _, _| f64::NAN)
        };
        let calc = self
            .stage_calc_in(s, StageWire::of(lumped))?
            .on_side(El::Late);
        Ok(Some(calc.detail_with(
            None,
            at,
            sinks,
            drive,
            (rd, shape),
        )?))
    }

    /// The driving cell of top-level input port `port` (`set_driving_cell`): the library cell
    /// and its output pin, `None` when the port has none (`set_driving_cell`) or is no vertex.
    #[must_use]
    pub fn port_driving_cell(&self, port: PortId) -> Option<(LibCellId, u16)> {
        let v = self.port_vertex(port)?;
        self.driving_cell(VertexId(v), Rf::Rise)
    }

    /// The tag that a path of tag `tag` has at vertex `v` for the edge `rf` there, in scenario
    /// `sc` (`prop::exc::Stepper`): the same tag unless `v` is a `-through` pin of an exception
    /// the path is in. `None` when the tag does not exist in the scenario or the scenario is not
    /// one scenario.
    #[must_use]
    pub fn step_tag(&self, sc: Scenario, tag: TagId, v: VertexId, rf: Rf) -> Option<TagId> {
        let s = usize::from(self.one_scenario(sc).ok()?);
        crate::prop::exc::Stepper {
            res: &self.res,
            tags: &self.sv[s].tags,
        }
        .at(tag, v.0 as usize, rf)
    }

    /// The stage model of this timer on the wire `wire`, with the input slews `inputs` for the
    /// stages of drivers: [`StageCalc`] and the stage of a top-level input port.
    ///
    /// # Errors
    /// As [`Timer::stage_calc`].
    pub fn placed_stage<'a>(
        &'a self,
        sc: Scenario,
        wire: StageWire,
        inputs: &'a DriverInputs<'a>,
    ) -> Result<PlacedStage<'a>, Diagnostic> {
        Ok(PlacedStage {
            calc: self.stage_calc(sc, wire)?.with_inputs(inputs),
            timer: self,
            sc,
            lumped: matches!(wire, StageWire::Lumped),
            flat_wire: false,
        })
    }

    /// The vertex of top-level port `port`, by its ID: one array read. `None` when the source is
    /// not the netlist source or the port is none of the graph.
    #[must_use]
    pub fn port_vertex(&self, port: PortId) -> Option<u32> {
        let nl = self.src.as_netlist()?;
        self.graph
            .vertex(SrcPin(nl.pin_base().checked_add(port.raw())?))
    }

    /// The estimate of the stage of a driver that is any cell
    /// ([`StageCalc::driver_stage_estimate`]); `lumped` as in [`Timer::stage_estimate`].
    ///
    /// # Errors
    /// As [`StageCalc::driver_stage_detail`].
    pub fn driver_stage_estimate(
        &self,
        sc: Scenario,
        cell: LibCellId,
        out_pin: u16,
        at: Point,
        sinks: &[StageSink],
        lumped: bool,
    ) -> Result<StageEst, Diagnostic> {
        self.stage_calc(sc, StageWire::of(lumped))?
            .driver_stage_estimate(cell, out_pin, sc_buffer::NO_DRIVER, at, sinks)
    }
}

/// The resistance in kOhm and the capacitance in fF of one database unit of `u` at `dbu_per_um`
/// units per micron, the mean of the two directions.
#[allow(
    clippy::cast_precision_loss,
    reason = "a length in DBU, far below 2^52"
)]
fn dbu_to_um(length_dbu: i64, dbu_per_um: f64) -> f64 {
    length_dbu as f64 / dbu_per_um
}

fn per_dbu(u: &UnitRc, dbu_per_um: f64) -> (f64, f64) {
    (
        f64::midpoint(u.h.0, u.v.0) / dbu_per_um,
        f64::midpoint(u.h.1, u.v.1) / dbu_per_um,
    )
}

/// The stage calculation of a buffering pass, without a design: a packed library, a wire and a
/// delay mode. It evaluates the arcs of the cell with the delay calculation of the timer and
/// the net to the sinks with the wire model of the timed nets (`hypothetical_net_of`: the
/// Steiner tree of the pins, the unit RC of the wire, the pi model and the Elmore delays;
/// `sink_hop` to each sink), so its numbers are those `timing.drc` sees. A lumped stage has the
/// sum of the pin capacitances as its load, and each sink has no wire delay and the slew of the
/// output. It reads only what it borrows, so it can run in parallel. It is the
/// `sc_buffer::StageModel` of the timer; [`Timer::stage_calc`] gives the one of a timer.
#[derive(Clone, Copy, Debug)]
pub struct StageCalc<'a> {
    lib: &'a PackedLib,
    /// The wire context, the unit RC of the wire and whether it is the clock wire; `None` for
    /// a lumped stage.
    net: Option<(&'a WireCtx, &'a UnitRc, bool)>,
    mode: DelayMode,
    /// The input slews of a driver stage ([`StageCalc::with_inputs`]); `None`: the transition
    /// limit of each input pin of the cell.
    inputs: Option<&'a DriverInputs<'a>>,
    /// The rules of the timer the stages are timed for ([`StageCalc::with_timer_rules`]); without
    /// a timer the lumped sink rule.
    rules: Rules,
    /// The terminal bound of the estimator the timer judges with ([`StageCalc::with_strip_bound`]):
    /// a stage of that many sinks or more takes the strip bound of its wire, as the timed net.
    strip: Option<u32>,
    /// The side the stage is timed on: late for setup work, early for hold work
    /// ([`StageCalc::on_side`]).
    el: El,
    /// Whether the stages of [`sc_buffer::StageModel::stage_detail_on`] (the ranking of the
    /// dynamic program) share one wire per candidate and take the closed-form rule
    /// ([`StageCalc::with_ranking`]); otherwise a stage is never on a shared wire.
    ranking: bool,
    /// Whether the limits of a stage are judged by the rule of the timer
    /// ([`StageCalc::with_exact_limits`], [`sc_buffer::StageModel::stage_exact_est`]).
    exact_limits: bool,
}

/// The factor over a limit from which the ranking of [`StageCalc::with_exact_limits`] is final
/// ([`sc_buffer::StageModel::rank_over_estimate`]). Measured on a design of 1268 nets with
/// 143 million stages of the dynamic program: of the 41.6 million stages that the ranking put
/// over a limit, the full rule let 3.8 million pass, all of them with the ranking under 1.5
/// times the limit but 7 (under 2); none above.
const RANK_OVER_ESTIMATE: f64 = 2.0;

/// The input slews of the stage of a driver of the design: at each input pin of the driver's
/// instance, the late slew the timer has there, else the transition limit the check applies
/// there (`Timer::driver_in_slew`). Made by [`DrcReady::driver_inputs`](crate::drc::DrcReady::driver_inputs); the forward pass of the
/// timer must be up to date.
pub struct DriverInputs<'a> {
    timer: &'a Timer,
    ix: DrcIndex<'a>,
}

impl<'a> DriverInputs<'a> {
    /// The design-rule index built for these driver inputs.
    #[must_use]
    pub fn drc_index(&self) -> &DrcIndex<'a> {
        &self.ix
    }
}

impl std::fmt::Debug for DriverInputs<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("DriverInputs")
    }
}

impl Timer {
    /// The input slews of the driver stages of this timer, for [`StageCalc::with_inputs`]. A
    /// debug build asserts that no forward work is pending: run [`Timer::forward_ready`] first.
    #[must_use]
    pub(crate) fn driver_inputs(&self) -> DriverInputs<'_> {
        debug_assert!(
            !self.forward_pending_in(self.cur),
            "driver_inputs: forward work pending, call forward_ready first"
        );
        DriverInputs {
            timer: self,
            ix: self.drc_index(),
        }
    }
}

impl<'a> StageCalc<'a> {
    /// The calculation on the library `lib` with the wire `wire` of the context `ctx` (`None`:
    /// every wire is lumped) in the delay mode `mode`. Gain mode reads the reference buffer of
    /// the library (`PackedLib::gain`, set by `Timer::with_source`).
    ///
    /// # Errors
    /// `TIM0403` or `TIM0408` for [`StageWire::Clock`] when the clock unit RC of `ctx` could not
    /// be made.
    pub fn new(
        lib: &'a PackedLib,
        ctx: Option<&'a WireCtx>,
        wire: StageWire,
        mode: DelayMode,
    ) -> Result<Self, Diagnostic> {
        let net = match (ctx, wire) {
            (None, _) | (_, StageWire::Lumped) => None,
            (Some(c), StageWire::Signal) => Some((c, &c.unit, false)),
            (Some(c), StageWire::Clock) => {
                Some((c, c.clock_unit.as_ref().map_err(Clone::clone)?, true))
            }
        };
        Ok(StageCalc {
            lib,
            net,
            mode,
            inputs: None,
            rules: Rules::LUMPED,
            strip: None,
            el: El::Late,
            ranking: false,
            exact_limits: false,
        })
    }

    /// The lumped calculation on `lib` in mode `mode`.
    #[must_use]
    pub fn lumped(lib: &'a PackedLib, mode: DelayMode) -> Self {
        StageCalc {
            lib,
            net: None,
            mode,
            inputs: None,
            rules: Rules::LUMPED,
            strip: None,
            el: El::Late,
            ranking: false,
            exact_limits: false,
        }
    }

    /// This calculation with the ranking rule of [`sc_buffer::StageModel::stage_detail_on`]:
    /// the stages on a shared wire (the dynamic program of `rebuffer` ranks its solutions by
    /// them) take the driver at the total load of the wire and the closed-form sink rule, not the
    /// effective capacitance and the waveform of the timer; the result is a ranking, and what is
    /// kept is judged by [`StageCalc::stage_detail`]. Without this call (the default) no stage
    /// shares a wire and every stage is the rule of the timer.
    #[must_use]
    pub fn with_ranking(self) -> Self {
        StageCalc {
            ranking: true,
            ..self
        }
    }

    /// This calculation with the ranking rule of [`StageCalc::with_ranking`] for the delays and
    /// the required times, and the rule of the timer for the limits of a stage: a stage that the
    /// ranking puts over a limit is read again by [`StageCalc::stage_detail`]
    /// ([`sc_buffer::StageModel::stage_exact_est`]), so the ranking never drops a stage that the
    /// timer lets pass (the closed-form sink rule over-estimates the slew).
    #[must_use]
    pub fn with_exact_limits(self) -> Self {
        StageCalc {
            ranking: true,
            exact_limits: true,
            ..self
        }
    }

    /// This calculation on the side `el`: the early side reads the early slews of the driver's
    /// inputs (an input with no timed early slew gives no arc, never the transition limit, which
    /// is a late bound), takes the smallest delay and slew over the arcs and the smallest driver
    /// resistance, as the timer does for hold. Late is the default.
    #[must_use]
    pub fn on_side(self, el: El) -> Self {
        StageCalc { el, ..self }
    }

    /// This calculation with the terminal bound of the estimator of the timer it models
    /// (`Estimator::bounded`, from `timing.hfn.threshold` in the stage `buffer`): a stage of that many
    /// sinks or more has the strip bound of its wire (`para::bounded_wire`) instead of the Steiner
    /// tree, the wire rule the timer applies to such a net. [`Timer::stage_calc`] sets it from
    /// the estimator the timer last read; `None` builds a tree for every stage.
    #[must_use]
    pub fn with_strip_bound(self, terminals: Option<u32>) -> Self {
        StageCalc {
            strip: terminals,
            ..self
        }
    }

    /// Whether the driver is read through its waveform (correlate mode).
    #[must_use]
    pub fn reads_waveform(&self) -> bool {
        self.rules.wave
    }

    /// This calculation with the rules of a timer: the effective capacitance of the pi model of
    /// the net, the sink waveform of the driver through the Elmore pole of the sink, the driver
    /// read through its waveform with `wave` (correlate mode) and `iters` iterations of the
    /// effective capacitance solve. [`Timer::stage_calc`] sets them from the timer; without them
    /// a stage has the lumped one-pole sink rule.
    #[must_use]
    pub fn with_timer_rules(self, wave: bool, iters: u32) -> Self {
        StageCalc {
            rules: Rules {
                ceff: true,
                wave,
                iters,
            },
            ..self
        }
    }

    /// This calculation with the input slews of the driver stages from `inputs`: the stage of a
    /// driver with a handle (`sc_buffer::DriverIn::pin`, the vertex of the driver pin) takes the
    /// slew at each input pin of its instance.
    #[must_use]
    pub fn with_inputs(self, inputs: &'a DriverInputs<'a>) -> Self {
        StageCalc {
            inputs: Some(inputs),
            ..self
        }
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

    /// The resistance in kOhm and the capacitance in fF of one database unit of the wire, the
    /// mean of the two directions. `None` for a lumped stage.
    #[must_use]
    pub fn wire_rc_per_dbu(&self) -> Option<(f64, f64)> {
        self.net.map(|(ctx, u, _)| per_dbu(u, ctx.dbu_per_um))
    }

    /// [`StageCalc::wire_rc_per_dbu`] for a data net of Steiner length `length_dbu` database
    /// units and `sinks` sinks: the rates are the ones the timer gives that net, the detour
    /// factor of its sink count and the tables by length at its detoured length (the clock wire
    /// never reads them), with no density term: a rate by length has no place. The one lookup
    /// the engine plans with: a caller passes the sinks of the net it plans, and 1 for a wire
    /// that is no net yet. The sink stubs are not in a rate per length; the stages the engine
    /// times have them.
    #[must_use]
    pub fn wire_rc_per_dbu_at(&self, length_dbu: i64, sinks: usize) -> Option<(f64, f64)> {
        self.net.map(|(ctx, u, clock)| {
            let um = dbu_to_um(length_dbu, ctx.dbu_per_um);
            per_dbu(&ctx.unit_at(u, clock, um, sinks, None), ctx.dbu_per_um)
        })
    }

    /// The rate of a wire of unbounded length: the last row of the table (the flat unit
    /// without one), with the detour factor of one sink. For the asymptotics of a repeater on
    /// a long wire, which is no net.
    #[must_use]
    pub fn wire_rc_per_dbu_long(&self) -> Option<(f64, f64)> {
        self.wire_rc_per_dbu_at(i64::MAX / 4, 1)
    }

    /// The estimate of one stage: [`StageDetail::est`] of [`StageCalc::stage_detail`].
    ///
    /// # Errors
    /// As [`StageCalc::stage_detail`].
    pub fn stage_estimate(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageEst, Diagnostic> {
        Ok(self.est_of(&self.stage_detail(cell, at, sinks, in_slew_ps)?))
    }

    /// The detail of one stage: the buffer `cell` placed at `at`, driving `sinks`, with an input
    /// slew of `in_slew_ps`. Per edge of the output: the load (the pi model of the Steiner tree
    /// of the stage, wire and pins; lumped without a wire), the delay and output slew of the
    /// buffer at that load (the delay calculation of the mode), and per sink the wire delay and
    /// the slew at the sink (the Elmore delay and slew degradation of the timed nets).
    ///
    /// # Errors
    /// `TIM0606` when `cell` is not a buffer ([`StageCalc::buffer_timing`]), `TIM0401` for a
    /// pin without a location (cannot happen here: every pin has one), and the error of the
    /// FLUTE tables.
    pub fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        self.stage_detail_in(cell, at, sinks, in_slew_ps, None)
    }

    /// [`StageCalc::stage_detail`] on the tree of the stage ([`StageCalc::stage_tree`], made for
    /// the same place and sinks): the same numbers bit for bit, with no tree built.
    ///
    /// # Errors
    /// `TIM0606` when `cell` is not a buffer.
    pub fn stage_detail_on(
        &self,
        tree: &StageTree,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        self.stage_detail_in(cell, at, sinks, in_slew_ps, Some(tree))
    }

    fn stage_detail_in(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
        tree: Option<&StageTree>,
    ) -> Result<StageDetail, Diagnostic> {
        let b = self.buffer_timing(cell).ok_or_else(|| {
            Diagnostic::new(
                crate::codes::MOVE_UNUSABLE,
                "a stage estimate needs a buffer cell".to_owned(),
            )
        })?;
        self.arc_stage_detail_in(cell, b.in_pin, b.out_pin, at, sinks, [in_slew_ps; 2], tree)
    }

    /// The detail of the stage of `cell` driving `sinks` from its output pin `to` at `at`
    /// through its arcs from input pin `from`, per input edge: each arc reads the slew of the
    /// input edge it times (`in_slew_ps`, index 0 rise, 1 fall; NaN for an edge that does not
    /// reach the pin), as the forward pass of the timer does. [`StageCalc::stage_detail`] is
    /// this for the one arc of a buffer with one slew on both edges. Each value is the worst
    /// over the arcs; see [`StageCalc::stage_detail`] for the load and the sinks.
    ///
    /// # Errors
    /// `TIM0606` for a cell or an output pin the library does not have; else as
    /// [`StageCalc::stage_detail`].
    pub fn arc_stage_detail(
        &self,
        cell: LibCellId,
        from: u16,
        to: u16,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: [f64; 2],
    ) -> Result<StageDetail, Diagnostic> {
        self.arc_stage_detail_in(cell, from, to, at, sinks, in_slew_ps, None)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the arc, the stage, the slews and the tree"
    )]
    fn arc_stage_detail_in(
        &self,
        cell: LibCellId,
        from: u16,
        to: u16,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: [f64; 2],
        tree: Option<&StageTree>,
    ) -> Result<StageDetail, Diagnostic> {
        let thr = (cell.raw() as usize)
            .lt(&self.lib.cells.len())
            .then(|| self.lib.pins_of(cell).get(usize::from(to)))
            .flatten()
            .map(|r| r.thresholds)
            .ok_or_else(|| {
                Diagnostic::new(
                    crate::codes::MOVE_UNUSABLE,
                    "the driver has no such pin".to_owned(),
                )
            })?;
        let arcs: Vec<(&ArcRec, [f64; 2])> = self
            .lib
            .arcs_of(cell)
            .iter()
            .filter(|a| a.from_pin == from && a.to_pin == to)
            .map(|a| (a, in_slew_ps))
            .collect();
        self.detail(&arcs, thr, at, sinks, tree)
    }

    /// The detail of a stage with an ideal driver at `at`: no delay, the slew of each input edge
    /// (`in_slew_ps`, index 0 rise, 1 fall) at its output and no resistance, the rule of the
    /// timer for an input port without a driving cell (`prop::fwd::drive_resistance`: an ideal
    /// ramp). As at a port, the driver has no thresholds and each sink takes its own.
    ///
    /// # Errors
    /// As [`StageCalc::stage_detail`].
    pub fn ideal_stage_detail(
        &self,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: [f64; 2],
    ) -> Result<StageDetail, Diagnostic> {
        self.detail_with(
            None,
            at,
            sinks,
            |rf, _, _| vec![(0.0, in_slew_ps[rf.idx()])],
            (|_, _, _| Ok(0.0), |_, _| Ok(Shape::ramp())),
        )
    }

    /// The estimate of the stage of a driver that is any cell: [`StageDetail::est`] of
    /// [`StageCalc::driver_stage_detail`], the worst over the arcs and both edges.
    ///
    /// # Errors
    /// As [`StageCalc::driver_stage_detail`].
    pub fn driver_stage_estimate(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageEst, Diagnostic> {
        Ok(self.est_of(&self.driver_stage_detail(cell, out_pin, driver, at, sinks)?))
    }

    /// The detail of the stage of a driver that is any cell: `cell` driving `sinks` from its
    /// output pin `out_pin` at `at`. Every arc to the pin counts. With the input slews of the
    /// timer ([`StageCalc::with_inputs`]) and a driver handle `driver` (the vertex of the driver
    /// pin, not `sc_buffer::NO_DRIVER`), each arc takes the slew at the input pin of the same
    /// name of the driver's instance (`Timer::driver_in_slew`: the timer's late slew, else the
    /// transition limit the check applies there), and an input whose arcs into the driver the
    /// timer disabled (a constant input) gives no arc; otherwise each arc takes the transition
    /// limit of its input pin (else of the output pin, else 0). Each value is the worst over the
    /// arcs. A cell with no arc to the pin has no delay and no slew (NaN). See
    /// [`StageCalc::stage_detail`] for the load.
    ///
    /// # Errors
    /// `TIM0606` for an output pin the cell does not have; else as
    /// [`StageCalc::stage_detail`].
    pub fn driver_stage_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.driver_stage_detail_in(cell, out_pin, driver, at, sinks, None, None)
    }

    /// [`StageCalc::driver_stage_detail`] through one input pin: only the arcs from `from_pin`,
    /// each input edge at `in_slew_ps[edge]` when that is not NaN, else at the slew the model has
    /// there ([`sc_buffer::StageModel::driver_arc_detail`]).
    ///
    /// # Errors
    /// As [`StageCalc::driver_stage_detail`].
    #[allow(
        clippy::too_many_arguments,
        reason = "the stage and the pin it is read through"
    )]
    pub fn driver_arc_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
        from_pin: u16,
        in_slew_ps: [f64; 2],
    ) -> Result<StageDetail, Diagnostic> {
        self.driver_stage_detail_in(
            cell,
            out_pin,
            driver,
            at,
            sinks,
            None,
            Some((from_pin, in_slew_ps)),
        )
    }

    /// [`StageCalc::driver_stage_detail`] on the tree of the stage ([`StageCalc::stage_tree`],
    /// made for the same place and sinks): the same numbers bit for bit, with no tree built.
    ///
    /// # Errors
    /// `TIM0606` for an output pin the cell does not have.
    pub fn driver_stage_detail_on(
        &self,
        tree: &StageTree,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.driver_stage_detail_in(cell, out_pin, driver, at, sinks, Some(tree), None)
    }

    /// [`StageCalc::driver_arc_detail`] on the tree of the stage ([`StageCalc::stage_tree`],
    /// made for the same place and sinks): `drv` is `(cell, out_pin, driver)` and `arc` is
    /// `(from_pin, in_slew_ps)`. The same numbers bit for bit, with no tree built.
    ///
    /// # Errors
    /// `TIM0606` for an output pin the cell does not have.
    pub fn driver_arc_detail_on(
        &self,
        tree: &StageTree,
        drv: (LibCellId, u16, u32),
        at: Point,
        sinks: &[StageSink],
        arc: (u16, [f64; 2]),
    ) -> Result<StageDetail, Diagnostic> {
        let (cell, out_pin, driver) = drv;
        self.driver_stage_detail_in(cell, out_pin, driver, at, sinks, Some(tree), Some(arc))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "the stage, its tree and the arc selection"
    )]
    fn driver_stage_detail_in(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
        tree: Option<&StageTree>,
        arc: Option<(u16, [f64; 2])>,
    ) -> Result<StageDetail, Diagnostic> {
        let pins = self.lib.pins_of(cell);
        let limit = |p: u16| {
            pins.get(usize::from(p))
                .and_then(|r| r.limits.max_transition)
                .map(|l| l.value)
        };
        let inputs = self.inputs.filter(|_| driver != sc_buffer::NO_DRIVER);
        let arcs: Vec<(&ArcRec, [f64; 2])> = self
            .lib
            .arcs_of(cell)
            .iter()
            .filter(|a| a.to_pin == out_pin && arc.is_none_or(|(p, _)| a.from_pin == p))
            .filter_map(|a| {
                let slew = match inputs {
                    Some(i) => i.timer.driver_in_slews(
                        &i.ix,
                        VertexId(driver),
                        cell,
                        a.from_pin,
                        out_pin,
                        self.el,
                    )?,
                    None if self.el == El::Late => {
                        [limit(a.from_pin).or_else(|| limit(out_pin)).unwrap_or(0.0); 2]
                    }
                    None => return None,
                };
                // The slew the stage in front would give replaces the model's, per edge.
                let slew = match arc {
                    Some((_, o)) => [0, 1].map(|e| if o[e].is_nan() { slew[e] } else { o[e] }),
                    None => slew,
                };
                Some((a, slew))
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
        self.detail(&arcs, thr, at, sinks, tree)
    }

    /// The delay of `cell` through each of its input pins to `out_pin`, per output edge, at the
    /// load of [`StageCalc::driver_stage_detail`] and with the input slew the model has for the
    /// pin: the worst over the arcs of the pin, NaN for an edge without a table.
    ///
    /// # Errors
    /// As [`StageCalc::driver_stage_detail`].
    pub fn driver_pin_delays(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
        trade: Option<(u16, u16)>,
    ) -> Result<Vec<(u16, [f64; 2])>, Diagnostic> {
        let tree = self.stage_tree(at, sinks)?;
        let d = self.driver_stage_detail_on(&tree, cell, out_pin, driver, at, sinks)?;
        let pins = self.lib.pins_of(cell);
        let limit = |p: u16| {
            pins.get(usize::from(p))
                .and_then(|r| r.limits.max_transition)
                .map(|l| l.value)
        };
        let thr = pins.get(usize::from(out_pin)).map(|r| r.thresholds);
        let inputs = self.inputs.filter(|_| driver != sc_buffer::NO_DRIVER);
        let mut out: Vec<(u16, [f64; 2])> = Vec::new();
        for a in self
            .lib
            .arcs_of(cell)
            .iter()
            .filter(|a| a.to_pin == out_pin)
        {
            // With `trade` the two pins trade their nets, so the arc of one reads the slew of the
            // other.
            let from = match trade {
                Some((x, y)) if a.from_pin == x => y,
                Some((x, y)) if a.from_pin == y => x,
                _ => a.from_pin,
            };
            let slews = match inputs {
                Some(i) => {
                    i.timer
                        .driver_in_slews(&i.ix, VertexId(driver), cell, from, out_pin, self.el)
                }
                None if self.el == El::Late => {
                    Some([limit(from).or_else(|| limit(out_pin)).unwrap_or(0.0); 2])
                }
                None => None,
            };
            let Some(slews) = slews else { continue };
            let k = if let Some(k) = out.iter().position(|o| o.0 == a.from_pin) {
                k
            } else {
                out.push((a.from_pin, [f64::NAN; 2]));
                out.len() - 1
            };
            for rf in Rf::ALL {
                let pi = tree.0.as_ref().map(|nw| nw.pi[rf.idx()]);
                for &in_rf in arc_in_edges(a) {
                    if !out_edges(a.sense, in_rf).contains(&rf) || slews[in_rf.idx()].is_nan() {
                        continue;
                    }
                    if let Some(o) = self.hop(
                        a,
                        thr.as_ref(),
                        pi,
                        d.load_ff[rf.idx()],
                        slews[in_rf.idx()],
                        rf,
                    ) {
                        merge_into(self.el, &mut out[k].1[rf.idx()], o.delay);
                    }
                }
            }
        }
        Ok(out)
    }

    /// The estimate of a detail on this side: the larger edge on the late side
    /// ([`StageDetail::est`]), the delay of the smaller edge on the early side, where the
    /// load and the slews stay the larger edge ([`StageDetail::est_early`]).
    fn est_of(&self, d: &StageDetail) -> StageEst {
        match self.el {
            El::Late => d.est(),
            El::Early => d.est_early(),
        }
    }

    /// The capacitance of a sink per edge: that of its library pin when it names one, else its
    /// `cap_ff` for both edges. The timer reads the same per-edge capacitance in the pi model, the
    /// Elmore delays and the load.
    fn sink_caps(&self, s: &StageSink) -> [f64; 2] {
        match s.pin {
            Some((c, p)) if self.lib.pins_of(c).get(usize::from(p)).is_some() => {
                Rf::ALL.map(|rf| self.lib.pin_cap_ff(c, p, rf))
            }
            _ => [s.cap_ff; 2],
        }
    }

    /// One arc of a driver at input slew `in_slew` driving edge `rf` of a stage: the timer's
    /// `cell_hop` (the effective capacitance of the pi `pi` with the timer rules, else
    /// the table at `load`); in gain mode an explicit wire reads the table with no ideal tree, since
    /// the stage is the tree. `None` for an edge without a table.
    fn hop(
        &self,
        rec: &ArcRec,
        thr: Option<&PinThr>,
        pi: Option<Pi>,
        load: f64,
        in_slew: f64,
        rf: Rf,
    ) -> Option<ArcOut> {
        let calc = calc(self.mode);
        if self.mode == DelayMode::Gain && pi.is_some() {
            return calc.arc_no_tree(self.lib, rec, in_slew, load, rf);
        }
        cell_hop_with(self.rules, self.lib, calc, rec, thr, pi, load, in_slew, rf).0
    }

    /// The detail of a stage over `arcs` (each with its input slew): each value the worst over
    /// the arcs that have a table for the edge, NaN where none has. On `tree` when given, else
    /// on the tree it builds.
    fn detail(
        &self,
        arcs: &[(&ArcRec, [f64; 2])],
        thr: PinThr,
        at: Point,
        sinks: &[StageSink],
        tree: Option<&StageTree>,
    ) -> Result<StageDetail, Diagnostic> {
        let calc = calc(self.mode);
        let drive = |rf: Rf, load: f64, pi: Option<Pi>| -> Vec<(f64, f64)> {
            let mut out = Vec::new();
            for &(rec, slews) in arcs {
                for &in_rf in arc_in_edges(rec) {
                    if !out_edges(rec.sense, in_rf).contains(&rf) || slews[in_rf.idx()].is_nan() {
                        continue;
                    }
                    if let Some(o) = self.hop(rec, Some(&thr), pi, load, slews[in_rf.idx()], rf) {
                        out.push((o.delay, o.slew));
                    }
                }
            }
            out
        };
        // The driver resistance of the timer: the arcs into the pin at the merged slew.
        let rd = |rf: Rf, slew: f64, ctot: f64| {
            resistance_over(
                self.lib,
                calc,
                &thr,
                self.el,
                rf,
                slew,
                ctot,
                arcs.iter().map(|a| a.0),
            )
            .ok_or(Fallback::DriveRes)
        };
        // The driving-point waveform of the timer: the arcs into the pin at their input slews.
        let shape =
            |rf: Rf, pi: Pi| shape_over(self.lib, &thr, self.el, rf, pi, arcs.iter().copied());
        match tree {
            Some(tree) => Ok(self.detail_on_tree(Some(&thr), tree, sinks, drive, (rd, shape))),
            None => self.detail_with(Some(&thr), at, sinks, drive, (rd, shape)),
        }
    }

    /// The detail of a stage whose driver gives, per output edge and load,
    /// `drive(edge, load)`: the delay and the output slew of each of its arcs (each value the
    /// worst over them, NaN where none gives one). `thr` are the thresholds of the driver for
    /// the slews at the sinks; `rules` are `rd(edge, slew, load)`, the driver resistance the sink
    /// waveform reads (the effective capacitance rule), and `shape(edge, slew, pi)`, the driving-point
    /// waveform it reads in correlate mode.
    pub(crate) fn detail_with(
        &self,
        thr: Option<&PinThr>,
        at: Point,
        sinks: &[StageSink],
        drive: impl Fn(Rf, f64, Option<Pi>) -> Vec<(f64, f64)>,
        rules: (
            impl Fn(Rf, f64, f64) -> Result<f64, Fallback>,
            impl Fn(Rf, Pi) -> Result<Shape, Fallback>,
        ),
    ) -> Result<StageDetail, Diagnostic> {
        let tree = self.stage_tree(at, sinks)?;
        Ok(self.detail_on_tree(thr, &tree, sinks, drive, rules))
    }

    /// The wire of a stage whose driver output is at `at` and whose sinks are `sinks`: the
    /// Steiner tree of the pins, the pi models and the Elmore delays of the wire model of the
    /// timed nets. It does not depend on the driver cell, so one tree serves every cell with the
    /// same output pin place ([`StageCalc::stage_detail_on`],
    /// [`StageCalc::driver_stage_detail_on`]); the numbers are those of the calls that build it
    /// themselves, bit for bit. A lumped calculation gives a tree with no wire.
    ///
    /// # Errors
    /// `TIM0401` for a pin without a location (cannot happen here: every pin has one), and the
    /// error of the FLUTE tables.
    pub fn stage_tree(&self, at: Point, sinks: &[StageSink]) -> Result<StageTree, Diagnostic> {
        let mut len_um = 0.0;
        let wire = match self.net {
            Some((ctx, _, clock)) => {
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
                        // Every sink has its place, so the name is never read; an empty one
                        // does not allocate, in a call made once per buffer and solution.
                        name: String::new(),
                        cap: self.sink_caps(s),
                    })
                    .collect();
                let bounded = self.strip.is_some_and(|b| sinks.len() >= b as usize);
                if bounded {
                    let spec = NetSpec {
                        name: "the stage".to_owned(),
                        pins: std::iter::once(&drv)
                            .chain(&pins)
                            .map(|p| NetPin {
                                at: p.at,
                                id: p.id,
                                name: p.name.clone(),
                                port: false,
                            })
                            .collect(),
                        sink_caps: Rf::ALL.map(|rf| pins.iter().map(|p| p.cap[rf.idx()]).collect()),
                        clock_unit: clock,
                        buffered_ok: false,
                        drive: 0,
                        stored: None,
                    };
                    len_um = crate::para::strips_of(&env, &spec)?.length();
                    Some(bounded_wire(&env, &spec)?.0)
                } else {
                    let (w, _, um) = hypothetical_net_len(&env, clock, "the stage", &drv, &pins)?;
                    len_um = um;
                    Some(w)
                }
            }
            None => None,
        };
        Ok(StageTree(wire, len_um))
    }

    /// The detail of a stage on its tree: what [`StageCalc::detail_with`] does after the tree.
    fn detail_on_tree(
        &self,
        thr: Option<&PinThr>,
        tree: &StageTree,
        sinks: &[StageSink],
        drive: impl Fn(Rf, f64, Option<Pi>) -> Vec<(f64, f64)>,
        (rd, shape): (
            impl Fn(Rf, f64, f64) -> Result<f64, Fallback>,
            impl Fn(Rf, Pi) -> Result<Shape, Fallback>,
        ),
    ) -> StageDetail {
        let wire = tree.0.as_ref();
        let lumped_load: [f64; 2] = Rf::ALL.map(|rf| {
            sinks
                .iter()
                .map(|s| self.sink_caps(s)[rf.idx()])
                .sum::<f64>()
        });
        let none = SinkWire {
            delay_ps: f64::NAN,
            slew_ps: f64::NAN,
        };
        let mut d = StageDetail {
            load_ff: [0.0; 2],
            delay_ps: [f64::NAN; 2],
            out_slew_ps: [f64::NAN; 2],
            sink: [vec![none; sinks.len()], vec![none; sinks.len()]],
        };
        for rf in Rf::ALL {
            let i = rf.idx();
            let pi = wire.map(|nw| nw.pi[i]);
            let load = pi.map_or(lumped_load[i], |p| p.total());
            d.load_ff[i] = load;
            for (out_delay, out_slew) in drive(rf, load, pi) {
                // The first arc sets the value, a NaN counts for nothing.
                merge_into(self.el, &mut d.delay_ps[i], out_delay);
                merge_into(self.el, &mut d.out_slew_ps[i], out_slew);
            }
            // The sinks see the slew the timer merges at the driver pin, measured at the
            // thresholds of each sink pin (those of the driver for a sink with no cell pin).
            let slew = d.out_slew_ps[i];
            if slew.is_nan() {
                continue;
            }
            // The driver resistance depends on the edge, the slew and the total load of the
            // net, not on the sink: read once for the sinks of the edge.
            let rd_once: std::cell::OnceCell<Result<f64, Fallback>> = std::cell::OnceCell::new();
            for (k, s) in d.sink[i].iter_mut().enumerate() {
                let sthr = sinks[k]
                    .pin
                    .and_then(|(c, p)| self.lib.pins_of(c).get(usize::from(p)))
                    .map(|r| &r.thresholds);
                let (delay, slew, _) = sink_hop_with(
                    self.rules.ceff,
                    wire,
                    k,
                    (thr, sthr),
                    rf,
                    slew,
                    (
                        |ctot| *rd_once.get_or_init(|| rd(rf, slew, ctot)),
                        self.rules.wave.then_some(|pi: Pi| shape(rf, pi)),
                    ),
                );
                s.delay_ps = delay;
                s.slew_ps = slew;
            }
        }
        d
    }
}

/// The wire of one stage ([`StageCalc::stage_tree`]): the tree of its pins with the pi models and
/// the Elmore delays per edge, or no wire for a lumped stage.
#[derive(Clone, Debug)]
pub struct StageTree(Option<crate::para::NetWire>, f64);

impl StageTree {
    /// The wire of the stage, for the tests.
    #[cfg(test)]
    pub(crate) fn wire(&self) -> Option<&crate::para::NetWire> {
        self.0.as_ref()
    }

    /// The tree of the same stage with its driver moved by `(dx, dy)` database units, for
    /// ranking: a series wire of that Manhattan length (horizontal and vertical parts on the
    /// unit RC of their directions, each a uniform distributed segment) in front of the wire of
    /// the tree, so the pi models take [`crate::wire::pi::series`] and each sink the Elmore
    /// delay of the segment over everything behind it. The topology is that of the tree made
    /// for the original place, so this is not the tree the timer would build for the moved
    /// driver, and a moved driver nearer to the sinks gets a longer wire, not a shorter one.
    /// Its error is bounded by the offset (a few microns) and it serves ranking only; a result
    /// that is kept is judged on a fresh tree. No wire: the same tree.
    #[must_use]
    fn offset(&self, dx: i64, dy: i64, unit: &UnitRc, dbu_per_um: f64) -> StageTree {
        let Some(nw) = &self.0 else {
            return StageTree(None, self.1);
        };
        let seg = |d: i64, (r, c): (f64, f64)| {
            #[allow(clippy::cast_precision_loss, reason = "an offset of a few microns")]
            let um = d.unsigned_abs() as f64 / dbu_per_um;
            (r * um, c * um)
        };
        // The vertical part is nearer the sinks, the horizontal one nearer the driver.
        let segs = [seg(dy, unit.v), seg(dx, unit.h)];
        let mut pi = nw.pi;
        let mut elmore = [nw.elmore(Rf::Rise).to_vec(), nw.elmore(Rf::Fall).to_vec()];
        for rf in Rf::ALL {
            let i = rf.idx();
            let mut y = pi[i].moments();
            let mut cdown = y[0];
            for (r, c) in segs {
                if r == 0.0 && c == 0.0 {
                    continue;
                }
                let add = r * (c / 2.0 + cdown);
                for e in &mut elmore[i] {
                    *e += add;
                }
                y = crate::wire::pi::series(y, r, c);
                cdown = y[0];
            }
            pi[i] = crate::wire::pi::pi_of_moments(y).0;
        }
        StageTree(Some(crate::para::NetWire::new(pi, elmore)), self.1)
    }
}

/// The stage model of the timer: the detail of [`StageCalc`], and its wire RC ((0, 0) for a
/// lumped stage).
impl sc_buffer::StageModel for StageCalc<'_> {
    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        StageCalc::stage_detail(self, cell, at, sinks, in_slew_ps)
    }

    fn stage_detail_edges(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: [f64; 2],
    ) -> Result<StageDetail, Diagnostic> {
        let b = self.buffer_timing(cell).ok_or_else(|| {
            Diagnostic::new(
                crate::codes::MOVE_UNUSABLE,
                "a stage estimate needs a buffer cell".to_owned(),
            )
        })?;
        self.arc_stage_detail(cell, b.in_pin, b.out_pin, at, sinks, in_slew_ps)
    }

    fn arc_stage_detail_edges(
        &self,
        cell: LibCellId,
        from: u16,
        to: u16,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: [f64; 2],
    ) -> Result<StageDetail, Diagnostic> {
        self.arc_stage_detail(cell, from, to, at, sinks, in_slew_ps)
    }

    fn ideal_stage_detail(
        &self,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: [f64; 2],
    ) -> Result<Option<StageDetail>, Diagnostic> {
        StageCalc::ideal_stage_detail(self, at, sinks, in_slew_ps).map(Some)
    }

    fn stage_wire(
        &self,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<Option<sc_buffer::WireHandle>, Diagnostic> {
        if !self.ranking {
            return Ok(None);
        }
        Ok(Some(Box::new(self.stage_tree(at, sinks)?)))
    }

    fn stage_detail_on(
        &self,
        wire: Option<&sc_buffer::WireHandle>,
        wire_at: Point,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let Some(tree) = wire.and_then(|w| w.downcast_ref::<StageTree>()) else {
            return StageCalc::stage_detail(self, cell, at, sinks, in_slew_ps);
        };
        let (dx, dy) = (
            i64::from(at.x) - i64::from(wire_at.x),
            i64::from(at.y) - i64::from(wire_at.y),
        );
        let this = StageCalc {
            rules: if self.ranking {
                Rules::LUMPED
            } else {
                self.rules
            },
            ..*self
        };
        let me = &this;
        match self.net {
            Some((ctx, unit, clock)) if (dx, dy) != (0, 0) => {
                // The wire in front of the tree is part of the net: its rate is the one of the
                // net with the tree's length and the offset.
                #[allow(clippy::cast_precision_loss, reason = "an offset of a few microns")]
                let um = tree.1 + (dx.unsigned_abs() + dy.unsigned_abs()) as f64 / ctx.dbu_per_um;
                // Its place is the box of the buffer pin and the sinks, so the density term reads
                // the map there.
                let over = crate::para::density::box_of(
                    std::iter::once(at).chain(sinks.iter().map(|k| k.at)),
                );
                let moved = tree.offset(
                    dx,
                    dy,
                    &ctx.unit_at(unit, clock, um, sinks.len(), over),
                    ctx.dbu_per_um,
                );
                me.stage_detail_on(&moved, cell, at, sinks, in_slew_ps)
            }
            _ => me.stage_detail_on(tree, cell, at, sinks, in_slew_ps),
        }
    }

    fn rank_over_estimate(&self) -> f64 {
        if self.exact_limits {
            RANK_OVER_ESTIMATE
        } else {
            f64::INFINITY
        }
    }

    fn stage_exact_est(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<Option<sc_buffer::StageEst>, Diagnostic> {
        if !self.exact_limits {
            return Ok(None);
        }
        Ok(Some(
            StageCalc::stage_detail(self, cell, at, sinks, in_slew_ps)?.est(),
        ))
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        StageCalc::driver_stage_detail(self, cell, out_pin, driver, at, sinks)
    }

    fn driver_arc_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
        from_pin: u16,
        in_slew_ps: [f64; 2],
    ) -> Result<StageDetail, Diagnostic> {
        StageCalc::driver_arc_detail(self, cell, out_pin, driver, at, sinks, from_pin, in_slew_ps)
    }

    fn driver_pin_delays(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
        trade: Option<(u16, u16)>,
    ) -> Result<Vec<(u16, [f64; 2])>, Diagnostic> {
        StageCalc::driver_pin_delays(self, cell, out_pin, driver, at, sinks, trade)
    }

    fn wire_rc(&self) -> (f64, f64) {
        self.wire_rc_per_dbu().unwrap_or((0.0, 0.0))
    }

    fn wire_rc_at(&self, length_dbu: i64, sinks: usize) -> (f64, f64) {
        self.wire_rc_per_dbu_at(length_dbu, sinks)
            .unwrap_or((0.0, 0.0))
    }

    fn load_axis(&self, cell: LibCellId) -> Vec<f64> {
        use craft_db::library::{ArcKind, TableVar};
        let Some(c) = self.lib.cells.get(cell.raw() as usize) else {
            return Vec::new();
        };
        let mut pts = Vec::new();
        for arc in &self.lib.arcs[c.arcs.start as usize..c.arcs.end as usize] {
            if arc.kind != ArcKind::Combinational {
                continue;
            }
            for t in arc.delay.iter().flatten() {
                for (var, r) in [(t.var1, &t.i1), (t.var2, &t.i2)] {
                    if var == Some(TableVar::LoadFf) {
                        pts.extend_from_slice(&self.lib.data[r.start as usize..r.end as usize]);
                    }
                }
            }
        }
        pts.sort_by(f64::total_cmp);
        pts.dedup();
        pts
    }
}

/// The stage model of a timer for the buffering of placed nets: [`StageCalc`] with the input
/// slews of the drivers, and the stage of a top-level input port as the design-rule check gives
/// it ([`Timer::port_stage_detail`]), for the root of a tree of stages that is a port. Made by
/// [`Timer::placed_stage`]; it reads what it borrows, so it can run in parallel.
#[derive(Clone, Copy)]
pub struct PlacedStage<'a> {
    calc: StageCalc<'a>,
    timer: &'a Timer,
    sc: Scenario,
    lumped: bool,
    /// [`PlacedStage::with_flat_wire`].
    flat_wire: bool,
}

impl PlacedStage<'_> {
    /// The model whose wire for a net (`StageModel::wire_rc_at`) is the flat rate at every
    /// length and sink count, where the model reads the rate the timer gives that net
    /// ([`StageCalc::wire_rc_per_dbu_at`]). Only for the fault hook `rebuffer.flat_wire` of
    /// `sc-opt`: no production caller may use it.
    #[doc(hidden)]
    #[must_use]
    pub fn with_flat_wire(self) -> Self {
        PlacedStage {
            flat_wire: true,
            ..self
        }
    }

    /// [`StageCalc::with_ranking`].
    #[must_use]
    pub fn with_ranking(self) -> Self {
        PlacedStage {
            calc: self.calc.with_ranking(),
            ..self
        }
    }

    /// [`StageCalc::drive_resistance_pin`]: the drive resistance of an output pin in ps per fF.
    #[must_use]
    pub fn drive_resistance_pin(&self, cell: LibCellId, out_pin: u16, out_rf: Option<Rf>) -> f64 {
        self.calc.drive_resistance_pin(cell, out_pin, out_rf)
    }
}

impl sc_buffer::StageModel for PlacedStage<'_> {
    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        sc_buffer::StageModel::stage_detail(&self.calc, cell, at, sinks, in_slew_ps)
    }

    fn stage_wire(
        &self,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<Option<sc_buffer::WireHandle>, Diagnostic> {
        sc_buffer::StageModel::stage_wire(&self.calc, at, sinks)
    }

    fn stage_detail_on(
        &self,
        wire: Option<&sc_buffer::WireHandle>,
        wire_at: Point,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        sc_buffer::StageModel::stage_detail_on(
            &self.calc, wire, wire_at, cell, at, sinks, in_slew_ps,
        )
    }

    fn rank_over_estimate(&self) -> f64 {
        sc_buffer::StageModel::rank_over_estimate(&self.calc)
    }

    fn stage_exact_est(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<Option<sc_buffer::StageEst>, Diagnostic> {
        sc_buffer::StageModel::stage_exact_est(&self.calc, cell, at, sinks, in_slew_ps)
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        sc_buffer::StageModel::driver_stage_detail(&self.calc, cell, out_pin, driver, at, sinks)
    }

    fn driver_arc_detail(
        &self,
        cell: LibCellId,
        out_pin: u16,
        driver: u32,
        at: Point,
        sinks: &[StageSink],
        from_pin: u16,
        in_slew_ps: [f64; 2],
    ) -> Result<StageDetail, Diagnostic> {
        StageCalc::driver_arc_detail(
            &self.calc, cell, out_pin, driver, at, sinks, from_pin, in_slew_ps,
        )
    }

    fn port_stage_detail(
        &self,
        port: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<Option<StageDetail>, Diagnostic> {
        self.timer
            .port_stage_detail(self.sc, PortId::new(port), at, sinks, self.lumped)
    }

    fn wire_rc(&self) -> (f64, f64) {
        sc_buffer::StageModel::wire_rc(&self.calc)
    }

    fn wire_rc_at(&self, length_dbu: i64, sinks: usize) -> (f64, f64) {
        if self.flat_wire {
            return sc_buffer::StageModel::wire_rc(&self.calc);
        }
        sc_buffer::StageModel::wire_rc_at(&self.calc, length_dbu, sinks)
    }

    fn load_axis(&self, cell: LibCellId) -> Vec<f64> {
        sc_buffer::StageModel::load_axis(&self.calc, cell)
    }
}
