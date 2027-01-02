//! A stage of a worst path as `sc_opt::setup` reads it: the driver instance, its net, the sinks
//! with their slack, the stage in front of it and the limits, read from the timer.
//! [`Basis`] is what a read starts from, [`stage_moves`] reads a stage with its candidates and
//! its best swap, [`split_plan`] makes the edit of a split and [`site_area`] gives the area unit.
//!
//! Everything here reads the timer through [`sc_timing::TimingReady`] (`&self`), so the stages
//! of a round are read in parallel, one unit per stage. The cost of a stage is its net (the
//! sinks, their slack and the limits of the net) and the net of its fan-in stage.

use std::collections::BTreeSet;

use crate::buffers::{Buf, cells_of};
use crate::plan::{BufferPlan, NetRef as PlanNet, NewBuffer, PinMove};
use crate::setup::{
    Candidate, CellData, Cells, Class, Env, FanIn, Limits, NetRef, Next, PinData, Side, Sink,
    Stage, candidates,
};
use crate::swap::{SwapPlan, best_swap};
use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{InstId, LibCellId, NetId, PortId};
use craft_db::library::PinDirection;
use craft_db::{Design, LibSet, PlaceStatus, PlacementView};
use sc_buffer::{Sizes, StageDetail, StageModel, StageSink};
use sc_timing::drc::{DrcIndex, DrcReady, GenericLimits, NetKind, NetLimits, SinkLimit};
use sc_timing::path::PointKind;
use sc_timing::stage::{DriverInputs, StageCalc};
use sc_timing::types::{El, VertexId};
use sc_timing::{Path, TimingReady};

/// What a stage is read from.
pub struct Reader<'a> {
    pub tr: TimingReady<'a>,
    pub drc: DrcReady<'a>,
    pub ix: &'a DrcIndex<'a>,
    pub design: &'a Design,
    pub libs: &'a LibSet,
    pub at: &'a dyn PlacementView,
    /// The fanout limit of a driver that has none from the constraints or the library.
    pub fallback: Option<f64>,
}

/// What a read of stages starts from: the limit index and the driver inputs of the timer, and
/// what the stages are read against. Built in `O(|res.drc|)` (never `O(design)`).
pub struct Basis<'a> {
    tr: TimingReady<'a>,
    pub drc: DrcReady<'a>,
    inputs: DriverInputs<'a>,
    design: &'a Design,
    libs: &'a LibSet,
    at: &'a dyn PlacementView,
    fallback: Option<f64>,
}

impl<'a> Basis<'a> {
    /// The basis of the reads of `tr`: `fallback` is the fanout limit of a driver that has none.
    ///
    /// # Errors
    /// What the timer reports for the limits.
    pub fn new(
        tr: TimingReady<'a>,
        design: &'a Design,
        libs: &'a LibSet,
        at: &'a dyn PlacementView,
        fallback: Option<f64>,
    ) -> Result<Basis<'a>, Diagnostic> {
        let drc = tr.drc()?;
        Ok(Basis {
            tr,
            drc,
            inputs: drc.driver_inputs(),
            design,
            libs,
            at,
            fallback,
        })
    }

    /// The reader of the stages.
    #[must_use]
    pub fn reader(&self) -> Reader<'_> {
        Reader {
            tr: self.tr,
            drc: self.drc,
            ix: self.inputs.drc_index(),
            design: self.design,
            libs: self.libs,
            at: self.at,
            fallback: self.fallback,
        }
    }

    /// The stage model at the input slews of the timer.
    ///
    /// # Errors
    /// What the timer reports for the model.
    pub fn model(&self) -> Result<StageCalc<'_>, Diagnostic> {
        Ok(self.tr.stage()?.with_inputs(&self.inputs))
    }
}

/// Design-rule reads without slacks or required times (`DrcReady` only).
pub struct DrcReader<'a> {
    pub drc: DrcReady<'a>,
    pub ix: &'a DrcIndex<'a>,
    pub design: &'a Design,
    pub libs: &'a LibSet,
    pub at: &'a dyn PlacementView,
    /// The fanout limit of a driver that has none from the constraints or the library.
    pub fallback: Option<f64>,
}

/// What a design-rule read starts from: the limit index and the driver inputs of the forward
/// pass, without computing slacks or required times. Built in `O(|res.drc|)` (the SDC design-rule
/// limits only, never `O(design)`).
pub struct DrcBasis<'a> {
    pub drc: DrcReady<'a>,
    inputs: DriverInputs<'a>,
    design: &'a Design,
    libs: &'a LibSet,
    at: &'a dyn PlacementView,
    fallback: Option<f64>,
}

impl<'a> DrcBasis<'a> {
    /// The basis of the design-rule reads of `drc`: `fallback` is the fanout limit of a driver
    /// that has none.
    #[must_use]
    pub fn new(
        drc: DrcReady<'a>,
        design: &'a Design,
        libs: &'a LibSet,
        at: &'a dyn PlacementView,
        fallback: Option<f64>,
    ) -> DrcBasis<'a> {
        DrcBasis {
            drc,
            inputs: drc.driver_inputs(),
            design,
            libs,
            at,
            fallback,
        }
    }

    /// The reader of the design rules.
    #[must_use]
    pub fn reader(&self) -> DrcReader<'_> {
        DrcReader {
            drc: self.drc,
            ix: self.inputs.drc_index(),
            design: self.design,
            libs: self.libs,
            at: self.at,
            fallback: self.fallback,
        }
    }

    /// The stage model at the input slews of the timer.
    ///
    /// # Errors
    /// What the timer reports for the model.
    pub fn model(&self) -> Result<StageCalc<'_>, Diagnostic> {
        Ok(self.drc.stage()?.with_inputs(&self.inputs))
    }
}

/// Shared driver resolution from a `DrcReady` view: the port or library cell, output pin and
/// limits of net `f`.
pub(crate) fn driver_of(
    drc: &DrcReady<'_>,
    fallback: Option<f64>,
    f: u32,
    ns: &sc_timing::stage::NetStage,
    nl: &NetLimits,
) -> Option<(Option<PortId>, LibCellId, u16, Limits)> {
    if let Some((_, cell, out_pin)) = ns.driver {
        return Some((
            None,
            cell,
            out_pin,
            limits(drc.pin_limits(&nl.driver_sdc, cell, out_pin), fallback),
        ));
    }
    let port = drc.net_driver_port(f)?;
    let cap = nl.cap.map_or(f64::INFINITY, |l| l.0);
    let trans = nl
        .driver_transition
        .iter()
        .flatten()
        .map(|l| l.0)
        .fold(f64::INFINITY, f64::min);
    Some((
        Some(port),
        LibCellId::new(0),
        0,
        Limits {
            max_cap_ff: cap,
            max_trans_ps: trans,
            max_fanout: f64::INFINITY,
        },
    ))
}

/// The driver of net `f` when it is an output pin of an instance of a cut block (the top of the
/// stage `buffer` on block units): the pin and the limits of the net's driver pin. The block
/// keeps its own cell, so the pin has no library cell and no resize (`OPT0238`); `None` for any
/// other net.
pub(in crate::engine) fn cut_driver_of(
    drc: &DrcReady<'_>,
    f: u32,
    ns: &sc_timing::stage::NetStage,
    nl: &NetLimits,
) -> Option<(craft_core::id::PinId, Limits)> {
    if ns.driver.is_some() || drc.net_driver_port(f).is_some() {
        return None;
    }
    let v = drc.net_driver(f)?;
    // A pin of the netlist with no library cell is a pin of a block instance.
    let pin = drc
        .vertex_pin(v)
        .filter(|_| drc.vertex_cell_pin(v).is_none())?;
    let cap = nl.cap.map_or(f64::INFINITY, |l| l.0);
    let trans = nl
        .driver_transition
        .iter()
        .flatten()
        .map(|l| l.0)
        .fold(f64::INFINITY, f64::min);
    Some((
        pin,
        Limits {
            max_cap_ff: cap,
            max_trans_ps: trans,
            max_fanout: nl.fanout.map_or(f64::INFINITY, |l| l.0),
        },
    ))
}

impl DrcReader<'_> {
    /// The cut block output pin that drives net `f`: see [`cut_driver_of`].
    pub(in crate::engine) fn cut_driver_of(
        &self,
        f: u32,
        ns: &sc_timing::stage::NetStage,
        nl: &NetLimits,
    ) -> Option<(craft_core::id::PinId, Limits)> {
        cut_driver_of(&self.drc, f, ns, nl)
    }

    /// The driver of net `f` as a stage: see [`driver_of`].
    pub(in crate::engine) fn driver_of(
        &self,
        f: u32,
        ns: &sc_timing::stage::NetStage,
        nl: &NetLimits,
    ) -> Option<(Option<PortId>, LibCellId, u16, Limits)> {
        driver_of(&self.drc, self.fallback, f, ns, nl)
    }
}

/// The pin vertices of a path, from the start to the endpoint.
#[must_use]
pub fn pins(path: &Path) -> Vec<VertexId> {
    path.points
        .iter()
        .filter(|p| p.kind == PointKind::Pin)
        .map(|p| p.vertex)
        .collect()
}

/// The edge (0 rise, 1 fall) at each pin of a path, parallel to [`pins`].
#[must_use]
pub fn edges(path: &Path) -> Vec<usize> {
    path.points
        .iter()
        .filter(|p| p.kind == PointKind::Pin)
        .map(|p| p.rf.idx())
        .collect()
}

/// A stage of a path as three positions in the pin list: the input pin of the driver, its output
/// pin and the next pin, the sink the path goes on to.
#[derive(Clone, Copy, Debug)]
pub struct Req {
    pub input: usize,
    pub output: usize,
    pub sink: usize,
}

/// An output pin of an instance with what an input slew change is judged by.
#[derive(Clone, Copy, Debug)]
pub struct OutPin {
    /// The library cell of the instance.
    pub cell: LibCellId,
    /// The index of the pin among the pins of the cell.
    pub lib_pin: u16,
    /// The load on its net in fF.
    pub load_ff: f64,
    /// The worst setup slack at the pin in ps (infinity for none).
    pub slack_ps: f64,
}

/// The room on the net in front of an input pin of an instance.
#[derive(Clone, Copy, Debug)]
pub struct InRoom {
    /// The index of the pin among the pins of the cell.
    pub lib_pin: u16,
    /// The graph net in front of the pin.
    pub flat: u32,
    /// The load on the net in fF, as the timer has it.
    pub load_ff: f64,
    /// The capacitance limit of the driver of the net in fF.
    pub limit_ff: f64,
}

impl Reader<'_> {
    /// The worst late slack in ps through the output pins of `inst`; infinity when it has none
    /// that is timed.
    #[must_use]
    pub fn inst_slack(&self, inst: InstId) -> f64 {
        let mut worst = f64::INFINITY;
        for q in self.design.pins_of(inst) {
            let Some(lp) = self.tr.leaf_pin(sc_timing::Scenario(0), q, self.at) else {
                continue;
            };
            if self.direction(lp.cell, lp.lib_pin) != Some(PinDirection::Output) {
                continue;
            }
            if let Some(s) = self.tr.slack(VertexId(lp.vertex), El::Late) {
                worst = worst.min(s[0].min(s[1]));
            }
        }
        worst
    }

    /// The load and the limit of the net in front of each data input pin of `inst`, read as a
    /// stage in front of that pin is (`replacementPreservesMaxCap` reads the same figures). A
    /// pin on a clock or ideal net, or on a net the timer cannot describe, has none.
    ///
    /// # Errors
    /// What the stage model reports.
    pub fn in_rooms(&self, inst: InstId, calc: &StageCalc<'_>) -> Result<Vec<InRoom>, Diagnostic> {
        let mut out = Vec::new();
        for q in self.design.pins_of(inst) {
            let Some(lp) = self.tr.leaf_pin(sc_timing::Scenario(0), q, self.at) else {
                continue;
            };
            if self.direction(lp.cell, lp.lib_pin) != Some(PinDirection::Input) {
                continue;
            }
            let Some(f) = (*self.design.pins.net.get(q.raw())).and_then(|n| self.tr.flat_net(n))
            else {
                continue;
            };
            if !matches!(self.tr.net_kind(f), NetKind::Data) {
                continue;
            }
            let (Some(ns), Some(nl)) = (
                self.drc.net_stage(f, self.at),
                self.drc.net_limits(self.ix, f),
            ) else {
                continue;
            };
            let (Some(at), Some((port, cell, out_pin, lim))) = (ns.at, self.driver_of(f, &ns, &nl))
            else {
                continue;
            };
            let detail = match port {
                Some(p) => self.tr.port_stage_detail(
                    sc_timing::Scenario(0),
                    p,
                    at,
                    &ns.sinks,
                    !self.tr.has_wire_model(),
                )?,
                None => {
                    Some(calc.driver_stage_detail(cell, out_pin, nl.driver.0, at, &ns.sinks)?)
                }
            };
            if let Some(d) = detail {
                out.push(InRoom {
                    lib_pin: lp.lib_pin,
                    flat: f,
                    load_ff: d.est().load_ff,
                    limit_ff: lim.max_cap_ff,
                });
            }
        }
        Ok(out)
    }

    /// The output pins of `inst` with their cell, load and slack: what an estimate of a changed
    /// input slew of the instance reads. A pin on a net the timer cannot describe is left out.
    ///
    /// # Errors
    /// What the stage model reports.
    pub fn out_pins(&self, inst: InstId, calc: &StageCalc<'_>) -> Result<Vec<OutPin>, Diagnostic> {
        let mut out = Vec::new();
        for q in self.design.pins_of(inst) {
            let Some(lp) = self.tr.leaf_pin(sc_timing::Scenario(0), q, self.at) else {
                continue;
            };
            if self.direction(lp.cell, lp.lib_pin) != Some(PinDirection::Output) {
                continue;
            }
            let slack = self
                .tr
                .slack(VertexId(lp.vertex), El::Late)
                .map_or(f64::INFINITY, |s| s[0].min(s[1]));
            let load_ff = (*self.design.pins.net.get(q.raw()))
                .and_then(|n| self.tr.flat_net(n))
                .and_then(|f| {
                    let ns = self.drc.net_stage(f, self.at)?;
                    let nl = self.drc.net_limits(self.ix, f)?;
                    let at = ns.at?;
                    let (port, cell, pin, _) = self.driver_of(f, &ns, &nl)?;
                    port.is_none().then_some(())?;
                    calc.driver_stage_detail(cell, pin, nl.driver.0, at, &ns.sinks)
                        .ok()
                        .map(|d| d.est().load_ff)
                });
            out.push(OutPin {
                cell: lp.cell,
                lib_pin: lp.lib_pin,
                load_ff: load_ff.unwrap_or(0.0),
                slack_ps: slack,
            });
        }
        Ok(out)
    }

    /// The direction of the library pin `pin` of `cell`.
    fn direction(&self, cell: LibCellId, pin: u16) -> Option<PinDirection> {
        self.libs
            .master(cell)
            .pins
            .get(usize::from(pin))
            .map(|p| p.direction)
    }

    /// The instance and library cell of vertex `v` when it is a pin of a leaf cell with the
    /// direction `dir`.
    fn leaf(&self, v: VertexId, dir: PinDirection) -> Option<(InstId, sc_timing::stage::LeafPin)> {
        let pin = self.tr.vertex_pin(v)?;
        let lp = self.tr.leaf_pin(sc_timing::Scenario(0), pin, self.at)?;
        (self.direction(lp.cell, lp.lib_pin) == Some(dir))
            .then(|| (*self.design.pins.inst.get(pin.raw()), lp))
    }

    /// The stages of the path with the pins `pv` that are not in `seen` yet, which takes their
    /// output pins: a stage is read once, on the worst path that has it.
    pub fn new_requests(&self, pv: &[VertexId], seen: &mut BTreeSet<u32>) -> Vec<Req> {
        let mut out = self.requests(pv);
        out.retain(|rq| seen.insert(pv[rq.output].0));
        out
    }

    /// The stages of a path in order: every output pin of a leaf cell that is entered through an
    /// input pin of the same cell and followed by a pin.
    #[must_use]
    pub fn requests(&self, pv: &[VertexId]) -> Vec<Req> {
        let mut out = Vec::new();
        for j in 1..pv.len().saturating_sub(1) {
            let (Some((io, _)), Some((ii, _))) = (
                self.leaf(pv[j], PinDirection::Output),
                self.leaf(pv[j - 1], PinDirection::Input),
            ) else {
                continue;
            };
            if io == ii {
                out.push(Req {
                    input: j - 1,
                    output: j,
                    sink: j + 1,
                });
            }
        }
        out
    }
}

/// The data pin of a flop: the one input pin its next-state function reads; `None` when it reads
/// more than one (a scan flop), so no setup time is read.
fn data_pin(m: &craft_db::library::Master) -> Option<u16> {
    use craft_db::library::{FnVar, Function};
    let Some(Function::TruthTable { vars, .. }) = m.seq.as_ref()?.next_state.as_ref() else {
        return None;
    };
    let mut pins = vars.iter().filter_map(|v| match v {
        FnVar::Pin(p) => Some(*p),
        FnVar::State(_) => None,
    });
    let (first, second) = (pins.next()?, pins.next());
    second.is_none().then_some(first)
}

/// Limits of a driver pin as the generator takes them: no limit is infinity.
pub(crate) fn limits(l: sc_timing::drc::DriverLimits, fallback: Option<f64>) -> Limits {
    Limits {
        max_cap_ff: l.max_cap.unwrap_or(f64::INFINITY),
        max_trans_ps: l.max_transition.unwrap_or(f64::INFINITY),
        max_fanout: l.max_fanout.or(fallback).unwrap_or(f64::INFINITY),
    }
}

fn sink_trans(nl: &NetLimits) -> f64 {
    nl.sinks
        .iter()
        .filter_map(SinkLimit::min_transition)
        .fold(f64::INFINITY, f64::min)
}

/// What the cell data of a stage needs besides the stage.
pub struct Extra {
    /// The graph net the driver drives.
    pub flat: u32,
    /// The graph nets on the input pins of the driver, ascending, without repeats.
    pub in_flats: Vec<u32>,
    /// The limits of the net the driver drives.
    pub nl: NetLimits,
    /// The generic limits of the net in front of the path pin (what a larger input pin must
    /// meet), `None` without a fan-in stage.
    pub fan_generic: Option<GenericLimits>,
    /// The generic limits of the net of each side input, parallel to `Stage::sides`.
    pub side_generic: Vec<GenericLimits>,
    /// The pin of each load of the net, parallel to `Stage::sinks` (what a split moves).
    pub sink_pins: Vec<Option<craft_core::id::PinId>>,
    /// The graph vertex of each load, parallel to `Stage::sinks`.
    pub sink_vertex: Vec<u32>,
    /// The input pins of the driver (what a swap trades).
    pub in_pins: Vec<InPin>,
    /// The data pin of a flop with the slews its setup time is read at.
    pub setup: Option<SetupRead>,
}

/// The late clock slew at clock pin `ck` in ps, the larger of the two edges: the slew the timer
/// reads at the pin for the setup table (the transition of an ideal clock, the propagated
/// slew otherwise); `None` for a scenario the timer does not have.
#[must_use]
pub fn setup_clock_slew_ps(timer: &sc_timing::Timer, ck: VertexId) -> Option<f64> {
    let s = timer
        .clock_slew_ready(ck, sc_timing::Scenario(0), El::Late)
        .ok()?;
    let m = s[0].max(s[1]);
    Some(if m.is_finite() { m } else { 0.0 })
}

/// What the setup time of a flop is read from (the data slews come from the stages).
pub struct SetupRead {
    /// The data pin of the cell.
    pub d_pin: u16,
    /// The late clock slew at the clock pin of the stage in ps, as the timer reads it for the
    /// setup table (the transition of an ideal clock, the propagated slew otherwise).
    pub clk_slew_ps: f64,
}

/// An input pin of a stage's driver.
pub struct InPin {
    pub pin: craft_core::id::PinId,
    /// The index of the pin among the pins of the cell.
    pub lib_pin: u16,
    pub net: NetId,
    /// The graph net.
    pub flat: u32,
    /// The worst setup slack through the pin in ps.
    pub slack_ps: f64,
}

/// The result of reading one stage.
pub enum Read<T = (Stage, Extra)> {
    /// A stage that is not a plain data stage, with its class.
    Left(Class),
    /// A stage the timer cannot describe (no place, no limits, a sink off the net).
    Shape,
    /// A data stage.
    Stage(Box<T>),
}

impl Reader<'_> {
    /// Reads the stage `rq` of `path` with the index `id`.
    #[allow(clippy::too_many_lines, reason = "one read of a stage in order")]
    #[must_use]
    pub fn stage(&self, id: u32, path: &Path, pv: &[VertexId], pe: &[usize], rq: Req) -> Read {
        let d = self.design;
        let (Some((inst, out)), Some((_, inp))) = (
            self.leaf(pv[rq.output], PinDirection::Output),
            self.leaf(pv[rq.input], PinDirection::Input),
        ) else {
            return Read::Shape;
        };
        let Some(flat) = self.tr.vertex_net(pv[rq.output]) else {
            return Read::Shape;
        };
        let seq = self.libs.master(out.cell).seq.is_some();
        if *d.insts.status.get(inst.raw()) == PlaceStatus::Fixed {
            return Read::Left(Class::Fixed);
        }
        if self.tr.net_kind(flat) != NetKind::Data {
            return Read::Left(Class::Clock);
        }
        // The nets on the input pins: a resize changes the load on each of them.
        let mut in_nets: Vec<NetId> = Vec::new();
        let mut in_flats: Vec<u32> = Vec::new();
        // The input pins that are not the path pin: the graph net, the vertex and the pin of
        // the cell.
        let mut side_pins: Vec<(u32, u32, u16)> = Vec::new();
        let mut in_pins: Vec<InPin> = Vec::new();
        for q in d.pins_of(inst) {
            let Some(lp) = self.tr.leaf_pin(sc_timing::Scenario(0), q, self.at) else {
                continue;
            };
            if self.direction(lp.cell, lp.lib_pin) != Some(PinDirection::Input) {
                continue;
            }
            let Some(n) = *d.pins.net.get(q.raw()) else {
                continue;
            };
            if seq
                && self
                    .tr
                    .flat_net(n)
                    .is_some_and(|f| matches!(self.tr.net_kind(f), NetKind::Clock | NetKind::Ideal))
            {
                continue;
            }
            in_nets.push(n);
            if let Some(f) = self.tr.flat_net(n) {
                in_pins.push(InPin {
                    pin: q,
                    lib_pin: lp.lib_pin,
                    net: n,
                    flat: f,
                    slack_ps: self
                        .tr
                        .slack(VertexId(lp.vertex), El::Late)
                        .map_or(f64::INFINITY, |s| s[0].min(s[1])),
                });
                if matches!(self.tr.net_kind(f), NetKind::Clock | NetKind::Ideal) {
                    return Read::Left(Class::Clock);
                }
                in_flats.push(f);
                if lp.lib_pin != inp.lib_pin {
                    side_pins.push((f, lp.vertex, lp.lib_pin));
                }
            }
        }
        in_nets.sort_unstable();
        in_nets.dedup();
        in_flats.sort_unstable();
        in_flats.dedup();
        let Some(ns) = self.drc.net_stage(flat, self.at) else {
            return Read::Shape;
        };
        let Some(nl) = self.drc.net_limits(self.ix, flat) else {
            return Read::Shape;
        };
        let Some(crit) = ns.sink_vertex.iter().position(|&v| v == pv[rq.sink].0) else {
            return Read::Shape;
        };
        let Some(at) = out.at.or(ns.at) else {
            return Read::Shape;
        };
        // The generator sums the fanout loads of the sinks: the total of the net goes on the
        // path sink and the others carry none (a resize does not read them one by one).
        let sinks: Vec<Sink> = ns
            .sinks
            .iter()
            .zip(&ns.sink_vertex)
            .enumerate()
            .map(|(i, (s, &v))| Sink {
                at: s.at,
                cap_ff: s.cap_ff,
                fanout: if i == crit { ns.fanout_load } else { 0.0 },
                slack_ps: self
                    .tr
                    .slack(VertexId(v), El::Late)
                    .map_or(f64::INFINITY, |s| s[0].min(s[1])),
                pin: s.pin,
            })
            .collect();
        let Some(net) = self
            .tr
            .vertex_pin(pv[rq.output])
            .and_then(|p| *d.pins.net.get(p.raw()))
        else {
            return Read::Shape;
        };
        let path_net = self.tr.vertex_net(pv[rq.input]);
        let tie_pins: Vec<(u32, u16)> = side_pins
            .iter()
            .filter(|p| Some(p.0) == path_net)
            .map(|p| (p.1, p.2))
            .collect();
        let (fanin, fan_generic) = if seq {
            (None, None)
        } else {
            self.fanin(pv, rq, &tie_pins, pe.get(rq.input).copied())
        };
        // A net in front of an input pin that the timer cannot describe blocks the resize: its
        // limits would go unchecked.
        let Some((sides, side_generic)) = self.sides(&side_pins, path_net) else {
            return Read::Shape;
        };
        let sink_pins = ns
            .sink_vertex
            .iter()
            .map(|&v| self.tr.vertex_pin(VertexId(v)))
            .collect();
        let sink_vertex = ns.sink_vertex.clone();
        let setup = seq
            .then(|| data_pin(self.libs.master(out.cell)))
            .flatten()
            .and_then(|dp| {
                side_pins.iter().find(|p| p.2 == dp)?;
                Some(SetupRead {
                    d_pin: dp,
                    clk_slew_ps: setup_clock_slew_ps(self.tr.timer(), VertexId(pv[rq.input].0))?,
                })
            });
        let stage = Stage {
            id,
            class: Class::Data,
            inst,
            cell: out.cell,
            out_pin: out.lib_pin,
            in_pin: inp.lib_pin,
            driver: pv[rq.output].0,
            at,
            net,
            in_nets,
            sinks,
            crit,
            slack_ps: path.slack,
            sink_trans_ps: sink_trans(&nl),
            fanin,
            sides,
            next: self.next(pv, pe, rq),
            edge: pe.get(rq.output).copied(),
            restrict: None,
            setup_pin: setup.as_ref().map(|s| s.d_pin),
        };
        Read::Stage(Box::new((
            stage,
            Extra {
                flat,
                in_flats,
                nl,
                fan_generic,
                side_generic,
                sink_pins,
                sink_vertex,
                in_pins,
                setup,
            },
        )))
    }

    /// The stage behind the path sink: the cell the path enters at `pv[rq.sink]` and leaves
    /// through the pin after it, when the path goes on through a plain cell. `None` for a sink
    /// that is a port, an endpoint or a pin of a sequential cell.
    fn next(&self, pv: &[VertexId], pe: &[usize], rq: Req) -> Option<Next> {
        let (vin, vout, vnext) = (
            *pv.get(rq.sink)?,
            *pv.get(rq.sink + 1)?,
            *pv.get(rq.sink + 2)?,
        );
        let (ii, inp) = self.leaf(vin, PinDirection::Input)?;
        let (io, out) = self.leaf(vout, PinDirection::Output)?;
        if ii != io || self.libs.master(out.cell).seq.is_some() {
            return None;
        }
        let flat = self.tr.vertex_net(vout)?;
        let ns = self.drc.net_stage(flat, self.at)?;
        let crit = ns.sink_vertex.iter().position(|&v| v == vnext.0)?;
        let at = out.at.or(ns.at)?;
        Some(Next {
            cell: out.cell,
            out_pin: out.lib_pin,
            driver: vout.0,
            at,
            sinks: ns.sinks,
            in_pin: inp.lib_pin,
            crit,
            edge: pe.get(rq.sink + 1).copied(),
        })
    }

    /// The stages in front of the side input pins `pins` (graph net, vertex, pin of the cell),
    /// one per net, leaving out the net of the path pin `path_net`, with the generic limits of
    /// each net. A net can be driven by a cell or by an input port. `None` when a net cannot be
    /// described: no driver, no place or a pin of the driver that is not a sink of it.
    fn sides(
        &self,
        pins: &[(u32, u32, u16)],
        path_net: Option<u32>,
    ) -> Option<(Vec<Side>, Vec<GenericLimits>)> {
        let mut nets: Vec<u32> = pins.iter().map(|p| p.0).collect();
        nets.sort_unstable();
        nets.dedup();
        let mut out = Vec::new();
        let mut generic = Vec::new();
        for f in nets.into_iter().filter(|&f| Some(f) != path_net) {
            let ns = self.drc.net_stage(f, self.at)?;
            let nl = self.drc.net_limits(self.ix, f)?;
            let at = ns.at?;
            let mine: Vec<(usize, u16)> = pins
                .iter()
                .filter(|p| p.0 == f)
                .map(|&(_, v, lib_pin)| {
                    ns.sink_vertex
                        .iter()
                        .position(|&sv| sv == v)
                        .map(|i| (i, lib_pin))
                })
                .collect::<Option<_>>()?;
            let (port, cell, out_pin, lim) = self.driver_of(f, &ns, &nl)?;
            let slack_ps = self.sink_slacks(&ns.sink_vertex);
            out.push(Side {
                port,
                cell,
                out_pin,
                driver: nl.driver.0,
                at,
                sinks: ns.sinks,
                pins: mine,
                limits: lim,
                sink_trans_ps: sink_trans(&nl),
                slack_ps,
            });
            generic.push(nl.generic);
        }
        Some((out, generic))
    }

    /// The worst late slack through each of the sink vertices (`f64::INFINITY` for none).
    fn sink_slacks(&self, vertices: &[u32]) -> Vec<f64> {
        vertices
            .iter()
            .map(|&v| {
                self.tr
                    .slack(VertexId(v), El::Late)
                    .map_or(f64::INFINITY, |s| s[0].min(s[1]))
            })
            .collect()
    }

    /// The driver of net `f` as a stage in front of an input pin: its input port, its cell and
    /// output pin, and its limits. A port has no cell (the cell is a placeholder) and the
    /// limits of the net's driver pin; `None` when the net has no driver.
    pub(in crate::engine) fn driver_of(
        &self,
        f: u32,
        ns: &sc_timing::stage::NetStage,
        nl: &NetLimits,
    ) -> Option<(Option<PortId>, LibCellId, u16, Limits)> {
        driver_of(&self.drc, self.fallback, f, ns, nl)
    }

    /// The stage in front of the path pin: the driver of the net the input pin is on, a cell
    /// that the path goes through or an input port. `tie_pins` are the other input pins of the
    /// driver (vertex, pin of the cell) that are on the same net. No stage when the net cannot
    /// be described or a cell drives it that the path does not go through.
    fn fanin(
        &self,
        pv: &[VertexId],
        rq: Req,
        tie_pins: &[(u32, u16)],
        edge: Option<usize>,
    ) -> (Option<FanIn>, Option<GenericLimits>) {
        let vin = pv[rq.input];
        let Some(fan_flat) = self.tr.vertex_net(vin) else {
            return (None, None);
        };
        let (Some(fns), Some(fnl)) = (
            self.drc.net_stage(fan_flat, self.at),
            self.drc.net_limits(self.ix, fan_flat),
        ) else {
            return (None, None);
        };
        let Some(pin) = fns.sink_vertex.iter().position(|&v| v == vin.0) else {
            return (None, None);
        };
        let Some(at) = fns.at else {
            return (None, None);
        };
        let Some((port, cell, out_pin, lim)) = self.driver_of(fan_flat, &fns, &fnl) else {
            return (None, None);
        };
        if port.is_none() {
            // A cell drives the net: the path must go through it for its delay to count.
            let on_path = rq.input > 0
                && self
                    .leaf(pv[rq.input - 1], PinDirection::Output)
                    .is_some_and(|(_, zp)| zp.cell == cell && zp.lib_pin == out_pin)
                && self.tr.vertex_net(pv[rq.input - 1]) == Some(fan_flat);
            if !on_path {
                return (None, None);
            }
        }
        let ties: Option<Vec<(usize, u16)>> = tie_pins
            .iter()
            .map(|&(v, lib_pin)| {
                fns.sink_vertex
                    .iter()
                    .position(|&sv| sv == v)
                    .map(|i| (i, lib_pin))
            })
            .collect();
        let Some(ties) = ties else {
            return (None, None);
        };
        let slack_ps = self.sink_slacks(&fns.sink_vertex);
        (
            Some(FanIn {
                port,
                cell,
                out_pin,
                driver: fnl.driver.0,
                at,
                sinks: fns.sinks,
                pin,
                ties,
                limits: lim,
                sink_trans_ps: sink_trans(&fnl),
                edge,
                slack_ps,
                sink_vertex: fns.sink_vertex.clone(),
            }),
            Some(fnl.generic),
        )
    }
}

/// The cell data of the candidates of one stage.
pub struct StageCells<'a> {
    pub rd: &'a Reader<'a>,
    pub extra: &'a Extra,
}

impl Cells for StageCells<'_> {
    fn pin_data(&self, _stage: &Stage, net: NetRef, cell: LibCellId, pin: u16) -> Option<PinData> {
        let rd = self.rd;
        let cap_ff = rd.tr.pin_cap_ff(sc_timing::Scenario(0), cell, pin)?;
        let generic = match net {
            NetRef::Path => self.extra.fan_generic.as_ref(),
            NetRef::Side(i) => self.extra.side_generic.get(i),
        };
        let max_trans_ps = generic.map_or(f64::INFINITY, |g| {
            rd.drc
                .pin_limits(g, cell, pin)
                .max_transition
                .unwrap_or(f64::INFINITY)
        });
        Some(PinData {
            cap_ff,
            max_trans_ps,
        })
    }

    fn setup_gain_ps(
        &self,
        stage: &Stage,
        to: LibCellId,
        before_ps: f64,
        after_ps: f64,
    ) -> Option<f64> {
        let st = self.extra.setup.as_ref()?;
        let t = self.rd.tr.timer();
        let sc = sc_timing::Scenario(0);
        let now = t.setup_ps(sc, stage.cell, st.d_pin, before_ps, st.clk_slew_ps)?;
        let new = t.setup_ps(sc, to, st.d_pin, after_ps, st.clk_slew_ps)?;
        Some(now - new)
    }

    fn port_detail(
        &self,
        port: PortId,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<Option<StageDetail>, Diagnostic> {
        let tr = &self.rd.tr;
        tr.port_stage_detail(
            sc_timing::Scenario(0),
            port,
            at,
            sinks,
            !tr.has_wire_model(),
        )
    }

    fn data(&self, stage: &Stage, cell: LibCellId) -> Option<CellData> {
        let rd = self.rd;
        let m = rd.libs.master(cell);
        let area_um2 = m.area_um2.filter(|a| a.is_finite())?;
        let in_cap_ff = rd
            .tr
            .pin_cap_ff(sc_timing::Scenario(0), cell, stage.in_pin)?;
        let in_max_trans_ps = self.extra.fan_generic.as_ref().map_or(f64::INFINITY, |g| {
            rd.drc
                .pin_limits(g, cell, stage.in_pin)
                .max_transition
                .unwrap_or(f64::INFINITY)
        });
        let out_at = rd
            .at
            .inst_place(stage.inst)
            .and_then(|pl| {
                sc_timing::stage::pin_at(m, usize::from(stage.out_pin), pl.at, pl.orient)
            })
            .unwrap_or(stage.at);
        let lim = rd
            .drc
            .pin_limits(&self.extra.nl.driver_sdc, cell, stage.out_pin);
        Some(CellData {
            area_um2,
            in_cap_ff,
            in_max_trans_ps,
            out_at,
            limits: limits(lim, rd.fallback),
        })
    }
}

/// What [`stage_moves`] reads a stage with. `bufs` (with their `widths`) are the buffers a split
/// may use, none for no split; `swap` whether the best swap of the path pin is read.
pub struct StageIn<'a> {
    pub rd: &'a Reader<'a>,
    pub model: &'a dyn StageModel,
    pub sizes: &'a Sizes,
    pub bufs: &'a [Buf],
    pub widths: &'a [u32],
    pub limit_share: f64,
    pub site_um2: f64,
    pub swap: bool,
}

/// A stage of a path with its moves: every resize and split with a positive estimated gain, best
/// first, and the best swap of the path pin.
pub struct StageMoves {
    pub stage: Stage,
    pub extra: Extra,
    pub candidates: Vec<Candidate>,
    pub swap: Option<(Candidate, SwapPlan)>,
}

/// Reads the stage `rq` of `path` with the index `id` and gives its candidates and its best swap.
///
/// # Errors
/// What the stage model reports.
pub fn stage_moves(
    i: &StageIn<'_>,
    id: u32,
    path: &Path,
    pv: &[VertexId],
    pe: &[usize],
    rq: Req,
) -> Result<Read<StageMoves>, Diagnostic> {
    let rd = i.rd;
    let (stage, extra) = match rd.stage(id, path, pv, pe, rq) {
        Read::Left(c) => return Ok(Read::Left(c)),
        Read::Shape => return Ok(Read::Shape),
        Read::Stage(b) => *b,
    };
    let cells = StageCells { rd, extra: &extra };
    let blist = cells_of(&rd.drc, &extra.nl.generic, i.bufs, i.widths, None);
    let env = Env {
        model: i.model,
        sizes: i.sizes,
        cells: &cells,
        buffers: &blist,
        limit_share: i.limit_share,
        split_margin_ps: 0.0,
        site_um2: i.site_um2,
    };
    let candidates = candidates(&stage, &env)?;
    let swap = if i.swap {
        best_swap(&env, rd.libs, &stage, &extra)?
    } else {
        None
    };
    Ok(Read::Stage(Box::new(StageMoves {
        stage,
        extra,
        candidates,
        swap,
    })))
}

/// The area of one core site in um^2.
///
/// # Errors
/// `NO_LIBRARY` with `why` after "the library set has no core site" when there is none.
pub fn site_area(libs: &LibSet, why: &str) -> Result<f64, Diagnostic> {
    let dbu = f64::from(libs.dbu_per_micron());
    libs.sites()
        .iter()
        .filter(|s| s.class == craft_db::library::SiteClass::Core)
        .map(|s| f64::from(s.size.x) * f64::from(s.size.y) / (dbu * dbu))
        .filter(|a| a.is_finite() && *a > 0.0)
        .min_by(f64::total_cmp)
        .ok_or_else(|| {
            Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                format!("the library set has no core site{why}"),
            )
        })
}

/// The edit of a split of the stage `stage`: the sinks `sinks` (indices into its loads) move
/// behind a new buffer `buffer` with its origin at `at`. `None` when a pin is not on the net of
/// the driver in the module of that net (the edit makes one new net in that module).
#[must_use]
pub fn split_plan(
    design: &Design,
    stage: &Stage,
    extra: &Extra,
    sinks: &[u32],
    buffer: LibCellId,
    at: Point,
) -> Option<BufferPlan> {
    let mut pins = Vec::with_capacity(sinks.len());
    for &i in sinks {
        pins.push((*extra.sink_pins.get(i as usize)?)?);
    }
    split_pins(design, stage.net, &pins, buffer, at)
}

/// The edit that moves the pins `pins` of the net `net` behind a new buffer `buffer` with its
/// origin at `at`: one new net in the module of `net`, the buffer between the two. `None` when
/// a pin is not on `net` or its cell is not in the module of `net`.
#[must_use]
pub fn split_pins(
    design: &Design,
    net: NetId,
    pins: &[craft_core::id::PinId],
    buffer: LibCellId,
    at: Point,
) -> Option<BufferPlan> {
    let module = *design.nets.parent.get(net.raw());
    let mut moves = Vec::with_capacity(pins.len());
    for &pin in pins {
        let inst = *design.pins.inst.get(pin.raw());
        if *design.pins.net.get(pin.raw()) != Some(net)
            || *design.insts.parent.get(inst.raw()) != module
        {
            return None;
        }
        moves.push(PinMove {
            pin,
            to: PlanNet::New(0),
        });
    }
    Some(BufferPlan {
        net: Some(net),
        nets: vec![module],
        buffers: vec![NewBuffer {
            module,
            cell: buffer,
            at,
            input: PlanNet::Existing(net),
            output: PlanNet::New(0),
        }],
        moves,
        punches: Vec::new(),
        port_moves: Vec::new(),
    })
}
