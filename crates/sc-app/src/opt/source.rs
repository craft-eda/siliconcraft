//! A flat net as the tree builder reads it: its segments from the hierarchy index, and for each
//! terminal the place, the pin capacitance, the fanout load and the transition limit from the
//! timer.

use std::collections::HashMap;

use sc_api::diag::Diagnostic;
use sc_buffer::{
    BufferCell, BuildKnobs, DriverIn, SinkEst, Src, StageEst, StageModel, StageSink, Term,
};
use sc_core::geom::Point;
use sc_core::id::{LibCellId, NetId};
use sc_core::names::NameLookup;
use sc_db::{Design, HierRecord, LibSet, PlaceStatus, PortDir};
use sc_opt::codes::{SKIP_BUFFER_AREA, SKIP_BUFFER_TIMING};
use sc_opt::{Entry, Hier, Link, NetInput, SegError, SegInput, Segments};
use sc_timing::codes::PIN_UNPLACED;
use sc_timing::drc::{NetKind, NetLimits};
use sc_timing::stage::BufferTiming;
use sc_timing::stage::StageWire;

use super::drc_view::Ready;

/// Why a net gets no tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Skip {
    Clock,
    Ideal,
    Fixed,
    Multi,
    TriState,
    Constant,
    Guarded,
    Shape,
}

/// A net that gets a tree.
pub(super) struct NetJob {
    /// The net of the graph.
    pub flat: u32,
    /// The design net the segments start from: the lowest ID of the flat net.
    pub root: NetId,
    pub segs: Segments,
    pub limits: NetLimits,
}

/// The buffers that may be inserted, with what the timer knows of them.
pub(super) struct Buf {
    pub cell: LibCellId,
    pub name: String,
    pub area: f64,
    pub timing: BufferTiming,
    /// Where its input and output pins are from the place of the cell (`stage::pin_offset`).
    pub in_off: Point,
    pub out_off: Point,
}

/// A cell of the buffer list with what the library and the timer know of it.
pub(super) struct Cand {
    pub cell: LibCellId,
    pub name: String,
    pub area: Option<f64>,
    pub timing: Option<BufferTiming>,
    /// Where its input and output pins are from the place of the cell (`stage::pin_offset`),
    /// (0, 0) without `timing`.
    pub offs: (Point, Point),
}

/// The buffers that may be used, in list order, and a note for each cell left out: one without
/// a buffer arc for the timer (`OPT0029`) or without an area (`OPT0030`).
pub(super) fn usable(cands: Vec<Cand>) -> (Vec<Buf>, Vec<Diagnostic>) {
    let mut bufs = Vec::new();
    let mut notes = Vec::new();
    for c in cands {
        match (c.timing, c.area) {
            (Some(timing), Some(area)) => {
                bufs.push(Buf {
                    cell: c.cell,
                    name: c.name,
                    area,
                    in_off: c.offs.0,
                    out_off: c.offs.1,
                    timing,
                });
            }
            (None, _) => notes.push(Diagnostic::new(
                SKIP_BUFFER_TIMING,
                format!(
                    "buffer `{}` is left out: the timer has no buffer arc for it (one input, \
                     one output, one positive unate combinational arc)",
                    c.name
                ),
            )),
            (_, None) => notes.push(Diagnostic::new(
                SKIP_BUFFER_AREA,
                format!(
                    "buffer `{}` is left out: the library gives it no area",
                    c.name
                ),
            )),
        }
    }
    (bufs, notes)
}

/// The stage model on the timer.
pub(super) struct TimerModel<'a> {
    pub timer: Ready<'a>,
    pub lumped: bool,
}

impl StageModel for TimerModel<'_> {
    fn estimate(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageEst, Diagnostic> {
        let s: Vec<sc_timing::stage::StageSink> = sinks
            .iter()
            .map(|k| sc_timing::stage::StageSink {
                at: k.at,
                cap_ff: k.cap_ff,
            })
            .collect();
        let e = self
            .timer
            .stage_estimate(cell, at, &s, in_slew_ps, self.lumped)?;
        Ok(StageEst {
            load_ff: e.load_ff,
            delay_ps: e.delay_ps,
            worst_slew_ps: e.worst_slew_ps,
        })
    }

    fn estimate_driver(
        &self,
        cell: LibCellId,
        out_pin: u16,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageEst, Diagnostic> {
        let s: Vec<sc_timing::stage::StageSink> = sinks
            .iter()
            .map(|k| sc_timing::stage::StageSink {
                at: k.at,
                cap_ff: k.cap_ff,
            })
            .collect();
        let e = self
            .timer
            .driver_stage_estimate(cell, out_pin, at, &s, self.lumped)?;
        Ok(StageEst {
            load_ff: e.load_ff,
            delay_ps: e.delay_ps,
            worst_slew_ps: e.worst_slew_ps,
        })
    }

    fn wire_rc(&self) -> (f64, f64) {
        self.rc()
    }

    fn estimate_sinks(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
        out: &mut Vec<SinkEst>,
    ) -> Result<StageEst, Diagnostic> {
        let mut v = Vec::new();
        let e = self.timer.stage_sinks(
            cell,
            at,
            &timer_sinks(sinks),
            in_slew_ps,
            StageWire::of(self.lumped),
            &mut v,
        )?;
        per_sink(v, out);
        Ok(StageEst {
            load_ff: e.load_ff,
            delay_ps: e.delay_ps,
            worst_slew_ps: e.worst_slew_ps,
        })
    }

    fn estimate_driver_sinks(
        &self,
        cell: LibCellId,
        out_pin: u16,
        at: Point,
        sinks: &[StageSink],
        out: &mut Vec<SinkEst>,
    ) -> Result<StageEst, Diagnostic> {
        let mut v = Vec::new();
        let e = self.timer.driver_stage_sinks(
            cell,
            out_pin,
            at,
            &timer_sinks(sinks),
            StageWire::of(self.lumped),
            &mut v,
        )?;
        per_sink(v, out);
        Ok(StageEst {
            load_ff: e.load_ff,
            delay_ps: e.delay_ps,
            worst_slew_ps: e.worst_slew_ps,
        })
    }
}

/// The sinks of a stage as the timer takes them.
fn timer_sinks(sinks: &[StageSink]) -> Vec<sc_timing::stage::StageSink> {
    sinks
        .iter()
        .map(|k| sc_timing::stage::StageSink {
            at: k.at,
            cap_ff: k.cap_ff,
        })
        .collect()
}

/// The wire delay and slew per sink of the timer as the stage model gives them.
fn per_sink(v: Vec<(f64, f64)>, out: &mut Vec<SinkEst>) {
    out.clear();
    out.extend(v.into_iter().map(|(w, s)| SinkEst {
        wire_ps: w,
        slew_ps: s,
    }));
}

impl TimerModel<'_> {
    fn rc(&self) -> (f64, f64) {
        if self.lumped {
            (0.0, 0.0)
        } else {
            self.timer.wire_rc_per_dbu().unwrap_or((0.0, 0.0))
        }
    }
}

/// What a net is read from.
pub(super) struct Source<'a> {
    /// The timer, its forward pass up to date for every read.
    pub timer: Ready<'a>,
    /// The positions the timer was built at: the trial overlay or the committed placement.
    pub at: &'a dyn sc_db::PlacementView,
    pub hier: &'a Hier<'a>,
    pub design: &'a Design,
    pub libs: &'a LibSet,
    pub logical: bool,
    /// The slack in ps of every vertex of the timer (mode `full`), else empty.
    pub slacks: &'a [f64],
}

fn guarded(d: &Design, module: sc_core::id::ModuleId) -> bool {
    d.extensions
        .get(sc_db::HIER.name)
        .and_then(|e| e.downcast_ref::<HierRecord>())
        .is_some_and(|r| {
            r.guard_of(d.name(*d.modules.name.get(module.raw())))
                .is_some()
        })
}

impl Source<'_> {
    /// Reads flat net `flat`, or says why it gets no tree.
    pub(super) fn classify(
        &self,
        ix: &sc_timing::drc::DrcIndex<'_>,
        flat: u32,
    ) -> Result<NetJob, Skip> {
        match self.timer.net_kind(flat) {
            NetKind::NoDriver => return Err(Skip::Shape),
            NetKind::Ideal => return Err(Skip::Ideal),
            NetKind::Constant => return Err(Skip::Constant),
            NetKind::Clock => return Err(Skip::Clock),
            NetKind::Data => {}
        }
        let root = *self.timer.design_nets(flat).first().ok_or(Skip::Shape)?;
        let segs = match self.hier.segments(root) {
            Ok(s) => s,
            Err(SegError::MultiDriver(_)) => return Err(Skip::Multi),
            Err(_) => return Err(Skip::Shape),
        };
        if let Entry::Driver(pin) = segs.driver() {
            let d = self.design;
            let inst = *d.pins.inst.get(pin.raw());
            if *d.insts.status.get(inst.raw()) == PlaceStatus::Fixed {
                return Err(Skip::Fixed);
            }
            if let sc_db::MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) {
                let name = d.name(*d.pins.port.get(pin.raw()));
                let m = self.libs.master(c);
                if m.pins
                    .iter()
                    .any(|p| p.name == name && p.three_state.is_some())
                {
                    return Err(Skip::TriState);
                }
            }
        }
        if segs.segs.iter().any(|s| guarded(self.design, s.module)) {
            return Err(Skip::Guarded);
        }
        let limits = self.timer.net_limits(ix, flat).ok_or(Skip::Shape)?;
        Ok(NetJob {
            flat,
            root,
            segs,
            limits,
        })
    }

    /// The input of the builder for `job`.
    #[allow(
        clippy::many_single_char_names,
        clippy::too_many_lines,
        reason = "design d, timer t, generic limits g; one pass over the segments"
    )]
    pub(super) fn input<'a>(
        &self,
        job: &'a NetJob,
        bufs: &[Buf],
        model: &'a dyn StageModel,
        knobs: BuildKnobs,
    ) -> Result<NetInput<'a>, Diagnostic> {
        let d = self.design;
        let t = self.timer;
        let by_pin: HashMap<u32, f64> = job
            .limits
            .sinks
            .iter()
            .filter_map(|s| s.min_transition().map(|l| (s.src_pin, l)))
            .collect();
        let origin = Point { x: 0, y: 0 };
        let place = |what: &str, at: Option<Point>| -> Result<Point, Diagnostic> {
            if self.logical {
                return Ok(origin);
            }
            at.ok_or_else(|| {
                Diagnostic::new(
                    PIN_UNPLACED,
                    format!("{what} has no place in the trial placement"),
                )
            })
        };
        let mut segments = Vec::with_capacity(job.segs.segs.len());
        for seg in &job.segs.segs {
            let mut sinks = Vec::with_capacity(seg.sinks.len());
            for &p in &seg.sinks {
                let pin = t.leaf_pin(p, self.at).ok_or_else(|| {
                    Diagnostic::new(
                        PIN_UNPLACED,
                        format!(
                            "sink pin {p} of net {} is not a pin of the timing graph",
                            job.root
                        ),
                    )
                })?;
                sinks.push(Term {
                    src: Src::Pin(p),
                    at: place("a sink pin", pin.at)?,
                    cap_ff: pin.cap_ff,
                    fanout: pin.fanout_load.unwrap_or(1.0),
                    max_trans: by_pin.get(&p.raw()).copied().unwrap_or(f64::INFINITY),
                    q_ps: self
                        .slacks
                        .get(pin.vertex as usize)
                        .map_or(sc_buffer::Q_FREE, |s| s.min(sc_buffer::Q_FREE)),
                    pts: None,
                });
            }
            let mut port_loads = Vec::with_capacity(seg.ports.len());
            let mut port_at = Vec::with_capacity(seg.ports.len());
            for pe in &seg.ports {
                let open_out = pe.link == Link::Open
                    && d.top == Some(seg.module)
                    && *d.ports.dir.get(pe.port.raw()) == PortDir::Output;
                match t.top_port(pe.port, self.at) {
                    Some((at, cap)) if open_out => {
                        port_loads.push((cap, 1.0));
                        port_at.push(if self.logical { None } else { at });
                    }
                    _ => {
                        port_loads.push((0.0, 0.0));
                        port_at.push(None);
                    }
                }
            }
            let entry_at = match seg.entry {
                Entry::Driver(p) => {
                    place("the driver pin", t.leaf_pin(p, self.at).and_then(|l| l.at))?
                }
                Entry::TopPort(p) => {
                    place("the input port", t.top_port(p, self.at).and_then(|l| l.0))?
                }
                _ => sc_buffer::cluster::centroid(sinks.iter().map(|s| s.at)),
            };
            segments.push(SegInput {
                module_name: d.name(*d.modules.name.get(seg.module.raw())).to_owned(),
                sinks,
                port_loads,
                port_at,
                entry_at,
                parent_inst: self.hier.parent_inst(seg.module),
                port_out: seg
                    .ports
                    .iter()
                    .map(|pe| *d.ports.dir.get(pe.port.raw()) == PortDir::Output)
                    .collect(),
            });
        }
        let driver = match job.segs.driver() {
            Entry::Driver(p) => {
                let pin = t.leaf_pin(p, self.at).ok_or_else(|| {
                    Diagnostic::new(
                        PIN_UNPLACED,
                        format!(
                            "driver pin {p} of net {} is not a pin of the timing graph",
                            job.root
                        ),
                    )
                })?;
                Some(DriverIn {
                    cell: pin.cell,
                    out_pin: pin.lib_pin,
                    max_trans: job
                        .limits
                        .driver_transition
                        .iter()
                        .flatten()
                        .map(|l| l.0)
                        .fold(f64::INFINITY, f64::min),
                    max_cap: job.limits.cap.map_or(f64::INFINITY, |l| l.0),
                    max_fanout: job.limits.fanout.map_or(f64::INFINITY, |l| l.0),
                })
            }
            _ => None,
        };
        let g = &job.limits.generic;
        let buffers = bufs
            .iter()
            .map(|b| {
                let i = t.pin_limits(g, b.cell, b.timing.in_pin);
                let o = t.pin_limits(g, b.cell, b.timing.out_pin);
                let inf = |v: Option<f64>| v.unwrap_or(f64::INFINITY);
                BufferCell {
                    cell: b.cell,
                    name: b.name.clone(),
                    area_um2: b.area,
                    in_cap_ff: b.timing.in_cap_ff,
                    in_fanout: b.timing.in_fanout_load.unwrap_or(1.0),
                    in_max_trans: inf(i.max_transition),
                    out_max_cap: inf(o.max_cap),
                    out_max_fanout: inf(o.max_fanout),
                    out_max_trans: inf(o.max_transition),
                    // The logical topology puts every pin at the driver.
                    in_off: if knobs.logical {
                        Point::default()
                    } else {
                        b.in_off
                    },
                    out_off: if knobs.logical {
                        Point::default()
                    } else {
                        b.out_off
                    },
                }
            })
            .collect();
        Ok(NetInput {
            net_name: t.net_name(job.flat),
            segs: &job.segs,
            segments,
            driver,
            buffers,
            model,
            knobs,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timing() -> BufferTiming {
        BufferTiming {
            in_pin: 0,
            out_pin: 1,
            in_cap_ff: 1.0,
            in_fanout_load: None,
        }
    }

    fn cand(id: u32, name: &str, area: Option<f64>, t: Option<BufferTiming>) -> Cand {
        Cand {
            cell: LibCellId::new(id),
            name: name.to_owned(),
            area,
            timing: t,
            offs: Default::default(),
        }
    }

    #[test]
    fn a_buffer_without_timing_or_area_is_left_out_with_a_note() {
        let (bufs, notes) = usable(vec![
            cand(0, "ok", Some(2.0), Some(timing())),
            cand(1, "no_arc", Some(2.0), None),
            cand(2, "no_area", None, Some(timing())),
            cand(3, "ok2", Some(3.0), Some(timing())),
        ]);
        let names: Vec<_> = bufs.iter().map(|b| b.name.as_str()).collect();
        assert_eq!(names, ["ok", "ok2"]);
        let codes: Vec<_> = notes.iter().map(|n| n.code().as_str()).collect();
        assert_eq!(codes, ["OPT0029", "OPT0030"]);
        assert!(
            notes[0].message.contains("`no_arc`"),
            "{}",
            notes[0].message
        );
        assert!(
            notes[1].message.contains("`no_area`"),
            "{}",
            notes[1].message
        );
    }
}
