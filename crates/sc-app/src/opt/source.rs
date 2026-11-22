//! A flat net as the tree builder reads it: its segments from the hierarchy index, and for each
//! terminal the place, the pin capacitance, the fanout load and the transition limit from the
//! timer.

use std::collections::HashMap;

use sc_api::diag::Diagnostic;
use sc_buffer::{BufferCell, BuildKnobs, DriverIn, Src, StageModel, Term};
use sc_core::geom::Point;
use sc_core::id::{LibCellId, NetId};
use sc_core::names::NameLookup;
use sc_db::{Design, HierRecord, LibSet, PlaceStatus, PortDir};
use sc_opt::codes::{SKIP_BUFFER_AREA, SKIP_BUFFER_TIMING};
use sc_opt::{Entry, Hier, Link, NetInput, SegError, SegInput, Segments};
use sc_timing::codes::PIN_UNPLACED;
use sc_timing::drc::{GenericLimits, NetKind, NetLimits};
use sc_timing::stage::BufferTiming;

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
    /// A net, the driver or a pin of the net is `dont_touch`: [`Source::touched`] names them.
    DontTouch,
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

impl NetJob {
    /// The terminals of the net over all its segments (leaf sinks, child pins and fixed ports):
    /// the cost estimate that orders the builds, the largest first.
    pub(super) fn terminals(&self) -> u64 {
        self.segs
            .segs
            .iter()
            .map(|s| (s.sinks.len() + s.pins.len() + s.ports.len()) as u64)
            .sum()
    }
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
    /// `select = stage`: the root also has to be one stage of the largest buffer, besides
    /// meeting the limits of its driver.
    pub root_stage: bool,
    /// The objects `set_dont_touch` marks.
    pub dont_touch: &'a sc_db::dont_touch::DontTouch,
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
    /// The marked objects a tree or a resize on flat net `flat` would change: its design
    /// nets, its driver and the instances of its pins, with the fix each stops. The pins of a
    /// marked instance stay on their net, so a tree (which moves pins) is not built.
    pub(super) fn touched(&self, flat: u32) -> Vec<(sc_opt::Object, sc_opt::Fix)> {
        use sc_opt::{Fix, Object};
        let dt = self.dont_touch;
        let mut out = Vec::new();
        if dt.is_empty() {
            return out;
        }
        let nets = self.timer.design_nets(flat);
        for &n in &nets {
            if dt.net(n) {
                out.push((Object::Net(n), Fix::Buffer));
            }
        }
        let d = self.design;
        for &n in &nets {
            for &p in self.hier.pins_of(n) {
                let inst = *d.pins.inst.get(p.raw());
                if dt.inst(inst) {
                    let fix = if self.hier.pin_drives(d, p) == Some(true) {
                        Fix::Resize
                    } else {
                        Fix::Buffer
                    };
                    out.push((Object::Inst(inst), fix));
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }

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
        if !self.touched(flat).is_empty() {
            return Err(Skip::DontTouch);
        }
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

    /// The buffer list as the builder reads it for a net with the generic limits `g`.
    fn buffer_cells(&self, g: &GenericLimits, bufs: &[Buf], logical: bool) -> Vec<BufferCell> {
        let t = self.timer;
        bufs.iter()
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
                    in_off: if logical { Point::default() } else { b.in_off },
                    out_off: if logical { Point::default() } else { b.out_off },
                }
            })
            .collect()
    }

    /// The load terminals of a net for the stage rule, from its sinks as the timer lists them:
    /// a leaf pin at its place with its pin capacitance, fanout load and transition limit; an
    /// output port of the top module at its I/O pin with the `set_load` of the constraints and
    /// fanout 1, as the builder reads it. A sink for which `skip` is true is left out. No slack
    /// is read.
    fn stage_terms(
        &self,
        net: &str,
        sinks: &[&sc_timing::drc::SinkLimit],
        skip: &dyn Fn(u32) -> bool,
    ) -> Result<Vec<Term>, Diagnostic> {
        let t = self.timer;
        let origin = Point { x: 0, y: 0 };
        let mut terms: Vec<Term> = Vec::with_capacity(sinks.len());
        let mut unplaced: Vec<usize> = Vec::new();
        for s in sinks {
            if skip(s.src_pin) {
                continue;
            }
            let pin_id = sc_core::id::PinId::new(s.src_pin);
            let (at, cap_ff, fanout) =
                if let Some(pin) = t.leaf_pin(sc_timing::Scenario(0), pin_id, self.at) {
                    let at = if self.logical {
                        Some(origin)
                    } else {
                        Some(pin.at.ok_or_else(|| {
                            Diagnostic::new(
                                PIN_UNPLACED,
                                format!("sink pin {} of net {net} has no place", s.src_pin),
                            )
                        })?)
                    };
                    (at, pin.cap_ff, pin.fanout_load.unwrap_or(1.0))
                } else if let Some((at, cap)) = t.top_port_of(s.src_pin, self.at) {
                    (if self.logical { Some(origin) } else { at }, cap, 1.0)
                } else {
                    continue;
                };
            if at.is_none() {
                unplaced.push(terms.len());
            }
            terms.push(Term {
                src: Src::Pin(pin_id),
                at: at.unwrap_or(origin),
                cap_ff,
                fanout,
                max_trans: s.min_transition().unwrap_or(f64::INFINITY),
                q_ps: sc_buffer::Q_FREE,
                pts: None,
            });
        }
        // A port with no placed I/O pin sits at the centroid of the others, as the builder puts
        // it.
        if !unplaced.is_empty() {
            let c = sc_buffer::cluster::centroid(
                terms
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !unplaced.contains(i))
                    .map(|(_, x)| x.at),
            );
            for i in unplaced {
                terms[i].at = c;
            }
        }
        Ok(terms)
    }

    /// Whether one stage of the largest allowed buffer cannot carry `terms`
    /// (`sc_opt::stage_over`), under the generic limits `generic` of the net.
    fn stage_hit(
        &self,
        flat: u32,
        terms: &[Term],
        generic: &GenericLimits,
        bufs: &[Buf],
        model: &dyn StageModel,
        knobs: &BuildKnobs,
    ) -> Result<Option<super::buffer::StageHit>, Diagnostic> {
        if terms.len() < 2 {
            return Ok(None);
        }
        let cells = self.buffer_cells(generic, bufs, knobs.logical);
        Ok(
            sc_opt::stage_over(&cells, model, knobs, terms)?.map(|(over, buffer)| {
                super::buffer::StageHit {
                    net: flat,
                    sinks: terms.len(),
                    load_ff: terms.iter().map(|x| x.cap_ff).sum(),
                    over,
                    buffer,
                }
            }),
        )
    }

    /// Whether one stage of the largest allowed buffer cannot carry the load terminals of flat
    /// net `flat` (`select = stage`): the net, its sinks, the limit it breaks and the buffer.
    /// `None` for a net the timer has no limits for or that one stage carries.
    pub(super) fn stage_check(
        &self,
        ix: &sc_timing::drc::DrcIndex<'_>,
        flat: u32,
        bufs: &[Buf],
        model: &dyn StageModel,
        knobs: &BuildKnobs,
    ) -> Result<Option<super::buffer::StageHit>, Diagnostic> {
        let t = self.timer;
        let Some(limits) = t.net_limits(ix, flat) else {
            return Ok(None);
        };
        let sinks: Vec<&sc_timing::drc::SinkLimit> = limits.sinks.iter().collect();
        let terms = self.stage_terms(&t.net_name(flat), &sinks, &|_| false)?;
        self.stage_hit(flat, &terms, &limits.generic, bufs, model, knobs)
    }

    /// The stage rule for the net a tree of inserted buffers restores: the sinks of the flat nets
    /// `flats` joined, less the pins of the tree's own buffers (`own`, by pin). The limits are
    /// those of the first net.
    pub(super) fn stage_check_joined(
        &self,
        ix: &sc_timing::drc::DrcIndex<'_>,
        flats: &[u32],
        own: &dyn Fn(u32) -> bool,
        bufs: &[Buf],
        model: &dyn StageModel,
        knobs: &BuildKnobs,
    ) -> Result<bool, Diagnostic> {
        let t = self.timer;
        let all: Vec<_> = flats.iter().filter_map(|&f| t.net_limits(ix, f)).collect();
        let Some(first) = all.first() else {
            return Ok(false);
        };
        let sinks: Vec<&sc_timing::drc::SinkLimit> =
            all.iter().flat_map(|l| l.sinks.iter()).collect();
        let terms = self.stage_terms(&t.net_name(flats[0]), &sinks, own)?;
        Ok(self
            .stage_hit(flats[0], &terms, &first.generic, bufs, model, knobs)?
            .is_some())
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
                let pin = t
                    .leaf_pin(sc_timing::Scenario(0), p, self.at)
                    .ok_or_else(|| {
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
                Entry::Driver(p) => place(
                    "the driver pin",
                    t.leaf_pin(sc_timing::Scenario(0), p, self.at)
                        .and_then(|l| l.at),
                )?,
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
                let pin = t
                    .leaf_pin(sc_timing::Scenario(0), p, self.at)
                    .ok_or_else(|| {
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
                    pin: pin.vertex,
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
        let buffers = self.buffer_cells(&job.limits.generic, bufs, knobs.logical);
        Ok(NetInput {
            net_name: t.net_name(job.flat),
            segs: &job.segs,
            segments,
            driver,
            buffers,
            model,
            knobs,
            root_stage: self.root_stage,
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
