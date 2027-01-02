//! A flat net as the tree builder reads it: its segments from the hierarchy index, and for each
//! terminal the place, the pin capacitance, the fanout load and the transition limit from the
//! timer.

use std::collections::HashMap;

use crate::buffers::Buf;
use crate::{Entry, Hier, Link, NetInput, SegError, SegInput, Segments};
use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::NetId;
use craft_core::names::NameLookup;
use craft_db::{Design, HierRecord, LibSet, PlaceStatus, PortDir};
use sc_buffer::{BufferCell, BuildKnobs, DriverIn, Src, StageModel, Term};
use sc_timing::codes::PIN_UNPLACED;
use sc_timing::drc::{GenericLimits, NetKind, NetLimits};

use super::drc_view::Ready;

/// The slacks that tell a sink with no required time (`sc_buffer::Term::timed`): a vertex whose
/// late and early slack are both unbounded, so no constrained setup or hold path reaches it.
/// The default (empty) reads every sink as timed.
#[derive(Clone, Copy, Default)]
pub struct Untimed<'a> {
    /// The late slack of every vertex (`Timer::pin_slack_all`).
    pub late: &'a [f64],
    /// The early slack of every vertex.
    pub early: &'a [f64],
    /// The fault `trees.all_untimed`: every sink reads as untimed.
    pub all: bool,
}

impl Untimed<'_> {
    /// Whether vertex `v` has a required time; a vertex the slices do not hold is timed.
    #[must_use]
    pub fn timed(&self, v: usize) -> bool {
        if self.all {
            return false;
        }
        let free = |s: &[f64]| s.get(v).is_some_and(|&x| x == f64::INFINITY);
        !(free(self.late) && free(self.early))
    }
}

/// Why a net gets no tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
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
pub struct NetJob {
    /// The net of the graph.
    pub flat: u32,
    /// The design net the segments start from: the lowest ID of the flat net.
    pub root: NetId,
    pub segs: Segments,
    pub limits: NetLimits,
    /// A net the step model prices as a tree (`opt.buffer.timing_trees`), set by the caller.
    pub crit: Option<crate::CritNet>,
}

impl NetJob {
    /// The terminals of the net over all its segments (leaf sinks, child pins and fixed ports):
    /// the cost estimate that orders the builds, the largest first.
    #[must_use]
    pub fn terminals(&self) -> u64 {
        self.segs
            .segs
            .iter()
            .map(|s| (s.sinks.len() + s.pins.len() + s.ports.len()) as u64)
            .sum()
    }
}

/// What a net is read from.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one independent switch per way the callers read a net"
)]
pub struct Source<'a> {
    /// The timer, its forward pass up to date for every read.
    pub timer: Ready<'a>,
    /// The positions the timer was built at: the trial overlay or the committed placement.
    pub at: &'a dyn craft_db::PlacementView,
    pub hier: &'a Hier<'a>,
    pub design: &'a Design,
    pub libs: &'a LibSet,
    pub logical: bool,
    /// The slack in ps of every vertex of the timer (mode `full`), else empty.
    pub slacks: &'a [f64],
    /// The sinks no required time reaches (`select = threshold`).
    pub untimed: Untimed<'a>,
    /// The late slack in ps of every vertex, the required time of the sinks of a net the step
    /// model prices as a tree (`NetJob::crit`); empty when no net is one.
    pub crit_slacks: &'a [f64],
    /// `select = stage`: the root also has to be one stage of the largest buffer, besides
    /// meeting the limits of its driver.
    pub root_stage: bool,
    /// The driver of a net that an exception names stays on it (`NetInput::keep_driver`).
    pub keep_through: bool,
    /// An output port of the top with a place is a sink of the trees (bound to the net of its
    /// cluster): on the committed placement only. On a trial placement and on the logical
    /// topology the I/O pins are not the ones the design ends with, so the port is a load that
    /// stays (`Fixed`).
    pub movable_ports: bool,
    /// The objects `set_dont_touch` marks.
    pub dont_touch: &'a craft_db::dont_touch::DontTouch,
}

/// What the builder reads of a pin of a net.
struct Terminal {
    at: Option<Point>,
    cap_ff: f64,
    fanout: f64,
    vertex: u32,
}

fn guarded(d: &Design, module: craft_core::id::ModuleId) -> bool {
    d.extensions
        .get(craft_db::HIER.name)
        .and_then(|e| e.downcast_ref::<HierRecord>())
        .is_some_and(|r| {
            r.guard_of(d.name(*d.modules.name.get(module.raw())))
                .is_some()
        })
}

impl Source<'_> {
    /// The marked nets a tree on flat net `flat` would change: its design nets. A marked
    /// instance on the net stays as it is when a tree moves its pin, so it does not count.
    #[must_use]
    pub fn touched(&self, flat: u32) -> Vec<(crate::Object, crate::Fix)> {
        use crate::{Fix, Object};
        let dt = self.dont_touch;
        if dt.is_empty() {
            return Vec::new();
        }
        self.timer
            .design_nets(flat)
            .into_iter()
            .filter(|&n| dt.net(n))
            .map(|n| (Object::Net(n), Fix::Buffer))
            .collect()
    }

    /// Reads flat net `flat`, or says why it gets no tree.
    pub fn classify(&self, ix: &sc_timing::drc::DrcIndex<'_>, flat: u32) -> Result<NetJob, Skip> {
        self.classify_with(ix, flat, false)
    }

    /// [`Source::classify`] that reads a net of the clock network like a data net when
    /// `clock_as_data` is set (the fault `rebuffer.clock_net_taken`).
    pub fn classify_with(
        &self,
        ix: &sc_timing::drc::DrcIndex<'_>,
        flat: u32,
        clock_as_data: bool,
    ) -> Result<NetJob, Skip> {
        match self.timer.net_kind(flat) {
            NetKind::NoDriver => return Err(Skip::Shape),
            NetKind::Ideal => return Err(Skip::Ideal),
            NetKind::Constant => return Err(Skip::Constant),
            NetKind::Clock if !clock_as_data => return Err(Skip::Clock),
            NetKind::Clock | NetKind::Data => {}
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
            if let craft_db::MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) {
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
            crit: None,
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
                    width_sites: 0,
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
            let pin_id = craft_core::id::PinId::new(s.src_pin);
            let (at, cap_ff, fanout) = if let Some(pin) = self.terminal(pin_id) {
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
                (at, pin.cap_ff, pin.fanout)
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
                timed: true,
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
    /// (`crate::stage_over`), under the generic limits `generic` of the net.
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
            crate::stage_over(&cells, model, knobs, terms)?.map(|(over, buffer)| {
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
    pub fn stage_check(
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
    pub fn stage_check_joined(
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

    /// The pin `p` as a terminal of a net: a pin of a leaf cell, or a pin of an instance of a
    /// cut block (a load has the capacitance of the seeded block input and its place, a driver
    /// is a fixed root).
    fn terminal(&self, p: craft_core::id::PinId) -> Option<Terminal> {
        let t = self.timer;
        // A source pin from the pin base of the timer on is a port of the top, which is no pin of
        // an instance.
        if t.pin_base().is_some_and(|b| p.raw() < b)
            && self.hier.is_cut_inst(*self.design.pins.inst.get(p.raw()))
        {
            let c = t.cut_pin(sc_timing::Scenario(0), p, self.at)?;
            return Some(Terminal {
                at: c.at,
                cap_ff: c.cap_ff,
                fanout: 1.0,
                vertex: c.vertex,
            });
        }
        let l = t.leaf_pin(sc_timing::Scenario(0), p, self.at)?;
        Some(Terminal {
            at: l.at,
            cap_ff: l.cap_ff,
            fanout: l.fanout_load.unwrap_or(1.0),
            vertex: l.vertex,
        })
    }

    /// The output port of the top with the name and bit of the net of the root segment of
    /// `job`, when the net has one segment in the top and a cell pin drives it.
    fn keep_port_of(&self, job: &NetJob) -> Option<craft_core::id::PortId> {
        use craft_core::names::NameLookup as _;
        let d = self.design;
        let [seg] = job.segs.segs.as_slice() else {
            return None;
        };
        let Entry::Driver(p) = seg.entry else {
            return None;
        };
        if d.top != Some(seg.module) || self.hier.is_cut_inst(*d.pins.inst.get(p.raw())) {
            return None;
        }
        let (net, bit) = (d.net_name(seg.net), d.nets.bit_of(seg.net));
        seg.ports.iter().map(|e| e.port).find(|&q| {
            *d.ports.dir.get(q.raw()) == PortDir::Output
                && d.name(*d.ports.name.get(q.raw())) == net
                && d.ports.bit_of(q) == bit
        })
    }

    /// The input of the builder for `job`.
    #[allow(
        clippy::many_single_char_names,
        clippy::too_many_lines,
        reason = "design d, timer t, generic limits g; one pass over the segments"
    )]
    pub fn input<'a>(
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
                let pin = self.terminal(p).ok_or_else(|| {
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
                    fanout: pin.fanout,
                    max_trans: by_pin.get(&p.raw()).copied().unwrap_or(f64::INFINITY),
                    q_ps: if job.crit.is_some() {
                        self.crit_slacks.get(pin.vertex as usize)
                    } else {
                        self.slacks.get(pin.vertex as usize)
                    }
                    .map_or(sc_buffer::Q_FREE, |s| s.min(sc_buffer::Q_FREE)),
                    timed: self.untimed.timed(pin.vertex as usize),
                    pts: None,
                });
            }
            let mut port_loads = Vec::with_capacity(seg.ports.len());
            let mut port_at = Vec::with_capacity(seg.ports.len());
            let mut port_terms: Vec<Option<Term>> = Vec::with_capacity(seg.ports.len());
            for pe in &seg.ports {
                let open_out = pe.link == Link::Open
                    && d.top == Some(seg.module)
                    && *d.ports.dir.get(pe.port.raw()) == PortDir::Output;
                let mut term = None;
                match t.top_port(pe.port, self.at) {
                    Some((at, cap)) if open_out => {
                        port_loads.push((cap, 1.0));
                        port_at.push(if self.logical { None } else { at });
                        // A placed output port of the top is a sink like a pin: a net with a
                        // far port gets a buffer for it, and the port is bound to the net of
                        // that buffer. The logical topology puts every pin at the driver.
                        let vertex = t.timer().port_vertex(pe.port);
                        let placed = if self.logical { Some(origin) } else { at };
                        // A port on a net that an exception names with more than one load stays:
                        // a load that moves to another net leaves the exception.
                        let named = self.keep_through && t.timer().is_shared_through(job.flat);
                        if let (Some(at), Some(v), true, false) =
                            (placed, vertex, self.movable_ports, named)
                        {
                            term = Some(Term {
                                src: Src::Port(pe.port),
                                at,
                                cap_ff: cap,
                                fanout: 1.0,
                                max_trans: t
                                    .pin_base()
                                    .and_then(|b| by_pin.get(&(b + pe.port.raw())))
                                    .copied()
                                    .unwrap_or(f64::INFINITY),
                                q_ps: if job.crit.is_some() {
                                    self.crit_slacks.get(v as usize)
                                } else {
                                    self.slacks.get(v as usize)
                                }
                                .map_or(sc_buffer::Q_FREE, |s| s.min(sc_buffer::Q_FREE)),
                                timed: self.untimed.timed(v as usize),
                                pts: None,
                            });
                        }
                    }
                    _ => {
                        port_loads.push((0.0, 0.0));
                        port_at.push(None);
                    }
                }
                port_terms.push(term);
            }
            let entry_at = match seg.entry {
                Entry::Driver(p) => place("the driver pin", self.terminal(p).and_then(|l| l.at))?,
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
                block: self.hier.is_block(seg.module),
                port_out: seg
                    .ports
                    .iter()
                    .map(|pe| *d.ports.dir.get(pe.port.raw()) == PortDir::Output)
                    .collect(),
                port_terms,
            });
        }
        let driver = match job.segs.driver() {
            // The output pin of a block instance is a fixed root: it has no driver cell.
            Entry::Driver(p) if self.hier.is_cut_inst(*d.pins.inst.get(p.raw())) => None,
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
        // A net of `opt.buffer.gain_trees` has its own fanout bound, for the driver and for
        // every buffer of its tree.
        let knobs = BuildKnobs {
            max_fanout: job
                .crit
                .map_or(knobs.max_fanout, |c| knobs.max_fanout.min(c.max_fanout)),
            ..knobs
        };
        Ok(NetInput {
            net_name: t.net_name(job.flat),
            segs: &job.segs,
            segments,
            driver,
            buffers,
            model,
            knobs,
            root_stage: self.root_stage,
            keep_driver: self.keep_through && t.timer().is_shared_through(job.flat),
            crit: job.crit,
            keep_port: self.keep_port_of(job),
        })
    }
}
