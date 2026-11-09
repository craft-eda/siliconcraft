//! A stage of a worst path as `sc_opt::setup` reads it: the driver instance, its net, the sinks
//! with their slack, the stage in front of it and the limits, read from the timer.
//!
//! Everything here reads the timer through [`sc_timing::TimingReady`] (`&self`), so the stages
//! of a round are read in parallel, one unit per stage. The cost of a stage is its net (the
//! sinks, their slack and the limits of the net) and the net of its fan-in stage.

use sc_api::diag::Diagnostic;
use sc_core::id::{InstId, LibCellId, NetId};
use sc_db::library::PinDirection;
use sc_db::{Design, LibSet, PlaceStatus, PlacementView};
use sc_opt::setup::{CellData, Cells, Class, FanIn, Limits, Sink, Stage};
use sc_timing::drc::{DrcIndex, DrcReady, GenericLimits, NetKind, NetLimits, SinkLimit};
use sc_timing::path::PointKind;
use sc_timing::types::{El, VertexId};
use sc_timing::{Path, TimingReady};

/// What a stage is read from.
pub(super) struct Reader<'a> {
    pub tr: TimingReady<'a>,
    pub drc: DrcReady<'a>,
    pub ix: &'a DrcIndex<'a>,
    pub design: &'a Design,
    pub libs: &'a LibSet,
    pub at: &'a dyn PlacementView,
    /// The fanout limit of a driver that has none from the constraints or the library.
    pub fallback: Option<f64>,
}

/// The pin vertices of a path, from the start to the endpoint.
pub(super) fn pins(path: &Path) -> Vec<VertexId> {
    path.points
        .iter()
        .filter(|p| p.kind == PointKind::Pin)
        .map(|p| p.vertex)
        .collect()
}

/// A stage of a path as three positions in the pin list: the input pin of the driver, its output
/// pin and the next pin, the sink the path goes on to.
#[derive(Clone, Copy, Debug)]
pub(super) struct Req {
    pub input: usize,
    pub output: usize,
    pub sink: usize,
}

impl Reader<'_> {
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
        let lp = self.tr.leaf_pin(pin, self.at)?;
        (self.direction(lp.cell, lp.lib_pin) == Some(dir))
            .then(|| (*self.design.pins.inst.get(pin.raw()), lp))
    }

    /// The stages of a path in order: every output pin of a leaf cell that is entered through an
    /// input pin of the same cell and followed by a pin.
    pub(super) fn requests(&self, pv: &[VertexId]) -> Vec<Req> {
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

/// Limits of a driver pin as the generator takes them: no limit is infinity.
fn limits(l: sc_timing::drc::DriverLimits, fallback: Option<f64>) -> Limits {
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
pub(super) struct Extra {
    /// The graph net the driver drives.
    pub flat: u32,
    /// The graph nets on the input pins of the driver, ascending, without repeats.
    pub in_flats: Vec<u32>,
    /// The limits of the net the driver drives.
    pub nl: NetLimits,
    /// The generic limits of the net in front of the path pin (what a larger input pin must
    /// meet), `None` without a fan-in stage.
    pub fan_generic: Option<GenericLimits>,
}

/// The result of reading one stage.
pub(super) enum Read {
    /// A stage that is not a plain data stage, with its class.
    Left(Class),
    /// A stage the timer cannot describe (no place, no limits, a sink off the net).
    Shape,
    /// A data stage.
    Stage(Box<(Stage, Extra)>),
}

impl Reader<'_> {
    /// Reads the stage `rq` of `path` with the index `id`.
    ///
    /// # Errors
    /// What the timer reports.
    #[allow(clippy::too_many_lines, reason = "one read of a stage in order")]
    pub(super) fn stage(
        &self,
        id: u32,
        path: &Path,
        pv: &[VertexId],
        rq: Req,
    ) -> Result<Read, Diagnostic> {
        let d = self.design;
        let (Some((inst, out)), Some((_, inp))) = (
            self.leaf(pv[rq.output], PinDirection::Output),
            self.leaf(pv[rq.input], PinDirection::Input),
        ) else {
            return Ok(Read::Shape);
        };
        let Some(flat) = self.tr.vertex_net(pv[rq.output]) else {
            return Ok(Read::Shape);
        };
        if self.libs.master(out.cell).seq.is_some() {
            return Ok(Read::Left(Class::Sequential));
        }
        if *d.insts.status.get(inst.raw()) == PlaceStatus::Fixed {
            return Ok(Read::Left(Class::Fixed));
        }
        if self.tr.net_kind(flat) != NetKind::Data {
            return Ok(Read::Left(Class::Clock));
        }
        // The nets on the input pins: a resize changes the load on each of them.
        let mut in_nets: Vec<NetId> = Vec::new();
        let mut in_flats: Vec<u32> = Vec::new();
        for q in d.pins_of(inst) {
            let Some(lp) = self.tr.leaf_pin(q, self.at) else {
                continue;
            };
            if self.direction(lp.cell, lp.lib_pin) != Some(PinDirection::Input) {
                continue;
            }
            let Some(n) = *d.pins.net.get(q.raw()) else {
                continue;
            };
            in_nets.push(n);
            if let Some(f) = self.tr.flat_net(n) {
                if matches!(self.tr.net_kind(f), NetKind::Clock | NetKind::Ideal) {
                    return Ok(Read::Left(Class::Clock));
                }
                in_flats.push(f);
            }
        }
        in_nets.sort_unstable();
        in_nets.dedup();
        in_flats.sort_unstable();
        in_flats.dedup();
        let Some(ns) = self.drc.net_stage(flat, self.at) else {
            return Ok(Read::Shape);
        };
        let Some(nl) = self.drc.net_limits(self.ix, flat) else {
            return Ok(Read::Shape);
        };
        let Some(crit) = ns.sink_vertex.iter().position(|&v| v == pv[rq.sink].0) else {
            return Ok(Read::Shape);
        };
        let Some(at) = out.at.or(ns.at) else {
            return Ok(Read::Shape);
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
            })
            .collect();
        let (fanin, fan_generic) = self.fanin(pv, rq, inp.lib_pin)?;
        let stage = Stage {
            id,
            class: Class::Data,
            inst,
            cell: out.cell,
            out_pin: out.lib_pin,
            in_pin: inp.lib_pin,
            driver: pv[rq.output].0,
            at,
            net: (*d
                .pins
                .net
                .get(self.tr.vertex_pin(pv[rq.output]).map_or(0, |p| p.raw())))
            .unwrap_or(NetId::new(0)),
            in_nets,
            sinks,
            crit,
            slack_ps: path.slack,
            sink_trans_ps: sink_trans(&nl),
            fanin,
            restrict: None,
        };
        Ok(Read::Stage(Box::new((
            stage,
            Extra {
                flat,
                in_flats,
                nl,
                fan_generic,
            },
        ))))
    }

    /// The stage in front of the path pin: the driver of the net the input pin is on.
    fn fanin(
        &self,
        pv: &[VertexId],
        rq: Req,
        _in_pin: u16,
    ) -> Result<(Option<FanIn>, Option<GenericLimits>), Diagnostic> {
        if rq.input == 0 {
            return Ok((None, None));
        }
        let (vin, z) = (pv[rq.input], pv[rq.input - 1]);
        let Some((_, zp)) = self.leaf(z, PinDirection::Output) else {
            return Ok((None, None));
        };
        let Some(fan_flat) = self.tr.vertex_net(vin) else {
            return Ok((None, None));
        };
        if self.tr.vertex_net(z) != Some(fan_flat) {
            return Ok((None, None));
        }
        let (Some(fns), Some(fnl)) = (
            self.drc.net_stage(fan_flat, self.at),
            self.drc.net_limits(self.ix, fan_flat),
        ) else {
            return Ok((None, None));
        };
        let Some(pin) = fns.sink_vertex.iter().position(|&v| v == vin.0) else {
            return Ok((None, None));
        };
        let Some(at) = zp.at.or(fns.at) else {
            return Ok((None, None));
        };
        let lim = limits(
            self.drc.driver_limits(&fnl, zp.cell, zp.lib_pin),
            self.fallback,
        );
        Ok((
            Some(FanIn {
                cell: zp.cell,
                out_pin: zp.lib_pin,
                driver: z.0,
                at,
                sinks: fns.sinks,
                pin,
                limits: lim,
                sink_trans_ps: sink_trans(&fnl),
            }),
            Some(fnl.generic),
        ))
    }
}

/// The cell data of the candidates of one stage.
pub(super) struct StageCells<'a> {
    pub rd: &'a Reader<'a>,
    pub extra: &'a Extra,
}

impl Cells for StageCells<'_> {
    fn data(&self, stage: &Stage, cell: LibCellId) -> Option<CellData> {
        let rd = self.rd;
        let m = rd.libs.master(cell);
        let area_um2 = m.area_um2.filter(|a| a.is_finite())?;
        let in_cap_ff = rd.tr.pin_cap_ff(cell, stage.in_pin)?;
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
