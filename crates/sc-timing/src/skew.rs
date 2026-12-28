//! Clock latency and skew queries: `Timer::clock_latency` and `Timer::clock_skew`.
//!
//! The latency of a clock at a clock pin is its source latency plus its network latency: the
//! propagated delay of the clock pre-pass for a propagated clock, the latency of the
//! constraints for an ideal one (`prop::clock::ClockView`). The sinks are the clock pins of
//! registers and latches (the pins a clock-to-output arc starts from), and the clock pins of
//! clock gates, marked apart.
//!
//! Global skew is the largest minus the smallest latency over the register sinks of a clock
//! (BC09 section 2.6, p. 30), per edge at the pin: the late latency for the largest, the
//! early one for the smallest.
//!
//! The skew of a launch and capture pair is the definition of the reference timer's clock skew
//! report: for setup, the late latency of the launch clock pin at its active edge, plus the
//! setup uncertainty of the check, minus the early latency of the capture clock pin at the
//! edge of the check; for hold, the early launch latency, minus the hold uncertainty, minus
//! the late capture latency. The pairs are every register (or latch) clock pin and every
//! clock pin of a setup or hold check that a data path from its output reaches through nets
//! and combinational arcs, both of the same clock; the worst pair has the largest skew in
//! magnitude. No common path pessimism is removed (one scenario, no derates).
//!
//! Everything runs in parallel: the latencies one clock pin per item (`try_map`), the global
//! skew by a fixed-tree reduction over the sinks (`tree_reduce`), and the pairs in one forward
//! pass over the levels of the graph, per level in parallel (`for_chunks_mut`): each vertex
//! keeps, per clock and launch edge, the largest and smallest launch latency that reaches it
//! (late and early) and the launch pin of each, merged from its fan-in, and an endpoint checks
//! its pairs as it is computed. Ties go to the launch pin first in `Graph::key` order, and the
//! worst pair to the pair first in that order, so the answer is the same at any thread count.
//! The serial parts are the barrier of each level, which places the lists and folds one
//! candidate per clock and check of an endpoint, in the order of the level. Memory: one empty
//! list per vertex (24 bytes), and the lists of the vertices a later level still reads, 80
//! bytes per clock and launch edge each; a list is dropped after the last level that reads it.
//! The order of the drops takes 4 bytes per vertex, and 8 while it is made.

#![allow(
    clippy::float_cmp,
    reason = "exact ties of latencies and skews go to the pin first by key"
)]
#![allow(
    clippy::many_single_char_names,
    reason = "v a vertex, e an endpoint, g the graph, as in the graph code"
)]

use sc_api::diag::Diagnostic;
use sc_db::constraints::SetupHold;
use sc_db::library::ArcKind as LibArcKind;
use std::collections::BTreeMap;

use sc_kernel::{GRAIN, Job, for_chunks_mut, tree_reduce, try_map};

use crate::checks::uncertainty;
use crate::delay::ArcModel;
use crate::graph::{ArcKind, Graph, NONE};
use crate::timer::Timer;
use crate::types::{ClockId, El, Rf, Scenario, VertexId};

/// What a clock pin is, for the latency queries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SinkKind {
    /// The clock pin of a register or latch: a clock-to-output arc starts there.
    Register,
    /// Any other clock pin with a check: the clock pin of a clock gate.
    Gate,
}

/// A timer for a query that needs only the latency and slew of the clocks: wire models on the
/// nets of the propagated clock network and no others, and the clock pre-pass (parallel per
/// level, with its barrier) as its one update. The values are those of a full timer bit for bit:
/// the pre-pass reads only the clock network, and a full update runs the same pass.
///
/// Only the wires and the update are scoped. The build is that of a full timer: it finds the
/// endpoints, computes the load of every net, allocates the slew array and gives all its notes,
/// also those on data nets and endpoints (`TIM0275`, `TIM0501`, `TIM0509`). A data
/// net with a pin that has no location does not stop it, where a full timer gives `TIM0401`; a
/// net of the clock network still does. It has no buffered-net model, whatever
/// `timing.buffered` is: the model never takes a net of the clock network and no clock value
/// reads a data net, so a full timer with the model has the same latencies. It has no data pass
/// and no data query. Memory: that of
/// the build, and the arrays of `prop::clock::ClockTimes`.
pub struct ClockNetworkTimer {
    t: Timer,
}

impl ClockNetworkTimer {
    /// The timer of the committed placement of `snap`, with the notes of the build.
    ///
    /// # Errors
    /// As [`Timer::new`].
    pub fn new(
        snap: &sc_db::Snapshot,
        knobs: &crate::knobs::TimingKnobs,
        wire: &crate::knobs::WireKnobs,
        job: &Job,
    ) -> Result<(Self, Vec<Diagnostic>), Diagnostic> {
        Self::build(snap, knobs, wire, None, job)
    }

    /// As [`ClockNetworkTimer::new`] for the constraints of the mode `mode` alone, in the first
    /// corner, whatever scenarios the design declares.
    ///
    /// # Errors
    /// As [`Timer::new`].
    pub fn new_in_mode(
        snap: &sc_db::Snapshot,
        mode: &str,
        knobs: &crate::knobs::TimingKnobs,
        wire: &crate::knobs::WireKnobs,
        job: &Job,
    ) -> Result<(Self, Vec<Diagnostic>), Diagnostic> {
        Self::build(snap, knobs, wire, Some(mode), job)
    }

    fn build(
        snap: &sc_db::Snapshot,
        knobs: &crate::knobs::TimingKnobs,
        wire: &crate::knobs::WireKnobs,
        mode: Option<&str>,
        job: &Job,
    ) -> Result<(Self, Vec<Diagnostic>), Diagnostic> {
        let (t, notes) = Timer::new_scoped(
            snap,
            &sc_db::DesignPlacement::new(snap),
            &mut crate::para::Estimator::new(),
            (knobs, wire, None),
            (
                true,
                mode.map_or(
                    crate::timer::ModeSel::Design,
                    crate::timer::ModeSel::Corner0,
                ),
            ),
            job,
        )?;
        Ok((Self { t }, notes))
    }

    /// The result of [`Timer::clock_latency`]: runs the clock pre-pass and reads the sinks of
    /// scenario `sc`. [`Scenario::WORST`] is refused (a time has no minimum over scenarios).
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have; `KRN0002` or
    /// `KRN0003` from the job.
    pub fn latency(&mut self, sc: Scenario, job: &Job) -> Result<Vec<SinkLatency>, Diagnostic> {
        let s = self.t.one_scenario(sc)?;
        self.t.with_scenario(s, |t| {
            t.clock_pre_pass(job)?;
            t.sink_latencies(job)
        })
    }

    /// The notes of the update, in the order of a full update: the wire fallbacks of the nets of
    /// the clock network and of the queries of the pre-pass, then `TIM0286` and `TIM0287`. A full
    /// timer adds the queries and nets of its data pass. There are none until
    /// [`ClockNetworkTimer::latency`] has run for the same scenario `sc`.
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have.
    pub fn notes(&self, sc: Scenario) -> Result<Vec<Diagnostic>, Diagnostic> {
        let s = usize::from(self.t.one_scenario(sc)?);
        let t = &self.t;
        let names = t.src.names();
        let mut log = crate::wire::FallbackLog::default();
        if let Some(w) = &t.wire {
            let mut done = std::collections::BTreeSet::new();
            for &(n, f) in &w.fallbacks {
                if done.insert((f as usize, n)) {
                    log.record(f, &names.net(t.graph.nets.name_id[n as usize]));
                }
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        // In vertex order, as the data pass of a full update gives them.
        let mut by_vertex: Vec<(u32, &crate::prop::clock::Found)> = t.sv[s]
            .ct
            .found
            .iter()
            .chain(&t.sv[s].ct.counted_by_data)
            .map(|(&v, f)| (v, f))
            .collect();
        by_vertex.sort_by_key(|x| x.0);
        for (_, f) in by_vertex {
            for &(k, net, resid) in &f.fallbacks {
                if seen.insert((k as usize, net)) {
                    let name = names.net(t.graph.nets.name_id[net as usize]);
                    let detail = resid.map(|r| k.detail(r));
                    log.record_with(k, &name, detail.as_deref());
                }
            }
        }
        let mut notes = Vec::new();
        notes.extend(log.notes());
        notes.extend(crate::prop::clock::value_notes(
            &t.res,
            &t.clk,
            &t.sv[s].ct,
            names,
            &t.graph,
        ));
        Ok(notes)
    }

    /// The inner timer, for the tests of this crate.
    #[cfg(test)]
    pub(crate) fn timer_for_tests(&self) -> &Timer {
        &self.t
    }

    /// The clock times at `pins` after [`ClockNetworkTimer::latency`] of the same scenario, as
    /// [`Timer::clock_pin_times_alone`]: nothing runs when the clock times are current.
    ///
    /// # Errors
    /// As [`Timer::clock_pin_times_alone`].
    pub fn clock_pin_times(
        &mut self,
        sc: Scenario,
        pins: &[VertexId],
        job: &Job,
    ) -> Result<Vec<Option<PinClockTimes>>, Diagnostic> {
        self.t.clock_pin_times_alone(sc, pins, job)
    }

    /// The vertex of a pin, as [`Timer::pin_vertex`].
    #[must_use]
    pub fn pin_vertex(&self, pin: sc_core::id::PinId) -> Option<VertexId> {
        self.t.pin_vertex(pin)
    }

    /// The vertex of a port of the top module, as [`Timer::port_vertex`].
    #[must_use]
    pub fn port_vertex(&self, port: sc_core::id::PortId) -> Option<VertexId> {
        self.t.port_vertex(port).map(VertexId)
    }

    /// The resolved constraints.
    #[must_use]
    pub fn resolved(&self) -> &crate::cons::Resolved {
        &self.t.res
    }

    /// The clock network, as [`Timer::clock_net`]: a caller that needs to know which pins are
    /// on it, and no data time, reads it from this timer.
    #[must_use]
    pub fn clock_net(&self) -> &crate::cons::clocks::ClockNet {
        self.t.clock_net()
    }

    /// The objects the constraints of `snap` name ([`Timer::named_objects`]).
    ///
    /// # Errors
    /// As [`Timer::named_objects`].
    pub fn named_objects(
        &self,
        snap: &sc_db::Snapshot,
    ) -> Result<Vec<crate::cons::named::NamedBy>, crate::cons::named::Unresolved> {
        self.t.named_objects(snap)
    }

    /// The clock of the constraints with this name.
    #[must_use]
    pub fn clock(&self, name: &str) -> Option<ClockId> {
        let i = self.t.res.clocks.iter().position(|c| c.name == name)?;
        u32::try_from(i).ok().map(ClockId)
    }

    /// The name of a vertex, as [`Timer::name`].
    #[must_use]
    pub fn name(&self, v: VertexId) -> String {
        self.t.name(v)
    }

    /// The global skew over `sinks`, as [`Timer::global_skew`].
    #[must_use]
    pub fn global_skew(&self, sinks: &[&SinkLatency]) -> [Option<GlobalSkew>; 2] {
        self.t.global_skew(sinks)
    }
}

/// The latency of one clock at one clock pin.
#[derive(Clone, Debug, PartialEq)]
pub struct SinkLatency {
    /// The clock pin.
    pub pin: VertexId,
    /// The clock.
    pub clock: ClockId,
    /// The polarity of the clock at the pin: `Fall` when the network inverts it.
    pub pol: Rf,
    /// What the pin is.
    pub kind: SinkKind,
    /// Whether the clock is propagated at the pin.
    pub propagated: bool,
    /// The source latency `[el][edge at the pin]`, in ps (for the source edge that makes the
    /// pin edge).
    pub source: [[f64; 2]; 2],
    /// The network latency `[el][edge at the pin]`, in ps: the propagated delay, or the latency
    /// of the constraints of an ideal clock.
    pub network: [[f64; 2]; 2],
    /// The slew of the clock at the pin `[el][edge]`, in ps; 0 for an ideal clock.
    pub slew: [[f64; 2]; 2],
}

impl SinkLatency {
    /// The latency, source plus network, for `el` and edge `rf` at the pin.
    #[must_use]
    pub fn latency(&self, el: El, rf: Rf) -> f64 {
        self.source[el.idx()][rf.idx()] + self.network[el.idx()][rf.idx()]
    }
}

/// The propagated clock at one pin of the clock network, merged over its clocks and
/// polarities (`Timer::clock_pin_times`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PinClockTimes {
    /// The latency, source plus network, `[el][edge at the pin]` in ps: the earliest early
    /// and the latest late value; NaN for an edge no entry has a value for.
    pub latency: [[f64; 2]; 2],
    /// The slew `[el][edge at the pin]` in ps, merged the same way.
    pub slew: [[f64; 2]; 2],
    /// The edges at the pin `[rise, fall]` at which a register or latch is clocked there
    /// (its clock-to-output arcs); none for any other pin.
    pub active: [bool; 2],
}

/// The smallest or largest latency of a clock and the pin that has it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extreme {
    /// The latency in ps.
    pub latency: f64,
    /// The clock pin.
    pub pin: VertexId,
}

/// The global skew of one clock for one edge at the pins.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlobalSkew {
    /// The smallest early latency.
    pub min: Extreme,
    /// The largest late latency.
    pub max: Extreme,
    /// The largest early latency (the end of the spread of the early latencies).
    pub early_max: Extreme,
    /// The smallest late latency (the start of the spread of the late latencies).
    pub late_min: Extreme,
}

impl GlobalSkew {
    /// The spread of the early latencies: the largest minus the smallest.
    #[must_use]
    pub fn early_skew(&self) -> f64 {
        self.early_max.latency - self.min.latency
    }

    /// The spread of the late latencies: the largest minus the smallest.
    #[must_use]
    pub fn late_skew(&self) -> f64 {
        self.max.latency - self.late_min.latency
    }

    /// The largest minus the smallest latency.
    #[must_use]
    pub fn skew(&self) -> f64 {
        self.max.latency - self.min.latency
    }
}

/// The skew of one launch and capture pair.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PairSkew {
    /// The launch clock pin and its active edge.
    pub launch: (VertexId, Rf),
    /// The capture clock pin and the edge of its check.
    pub capture: (VertexId, Rf),
    /// The launch latency (late for setup, early for hold).
    pub launch_latency: f64,
    /// The capture latency (early for setup, late for hold).
    pub capture_latency: f64,
    /// What the clock uncertainty adds: the setup uncertainty, or minus the hold uncertainty.
    pub uncertainty: f64,
    /// `launch_latency + uncertainty - capture_latency`.
    pub skew: f64,
}

/// The skew of one clock.
#[derive(Clone, Debug, PartialEq)]
pub struct ClockSkew {
    /// The clock.
    pub clock: ClockId,
    /// The global skew over the register sinks for each edge at the pins; `None` when no
    /// register sink sees that edge.
    pub global: [Option<GlobalSkew>; 2],
    /// The worst setup pair (`El::Late`) and the worst hold pair (`El::Early`), by `El` index;
    /// `None` when no data path joins two registers of the clock.
    pub worst: [Option<PairSkew>; 2],
}

/// One bound of the pass: a latency and the launch pin that has it.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Bound {
    lat: f64,
    pin: u32,
}

/// What reaches a vertex from the launches of one clock and launch edge: for each `El`, the
/// largest and the smallest launch latency.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Reach {
    clock: ClockId,
    /// The edge at the launch clock pin.
    pin_rf: Rf,
    /// The edge at the clock source.
    edge: Rf,
    /// `[el][0 = max, 1 = min]`.
    b: [[Bound; 2]; 2],
}

/// The worst pair of each clock and check found at the endpoint checks of one vertex:
/// `(clock, el, pair)`.
type Worst = Vec<(ClockId, El, PairSkew)>;

/// The result of one vertex of the pass: what reaches it and the worst pairs of its checks.
#[derive(Clone, Debug, Default)]
struct VReach {
    reach: Vec<Reach>,
    worst: Worst,
}

/// Whether `cand` is a worse pair than `cur`: a larger skew in magnitude, ties to the pair
/// first by `Graph::key` of the launch, then of the capture pin.
fn worse(g: &Graph, cand: &PairSkew, cur: &PairSkew) -> bool {
    let key = |v: VertexId| g.key(v.0);
    cand.skew.abs() > cur.skew.abs()
        || (cand.skew.abs() == cur.skew.abs()
            && (key(cand.launch.0), key(cand.capture.0)) < (key(cur.launch.0), key(cur.capture.0)))
}

/// `x` folded into the global skew `gs` of one edge, ties to the pin first by `Graph::key`.
fn fold_global(g: &Graph, gs: &mut Option<GlobalSkew>, x: GlobalSkew) {
    let key = |v: VertexId| g.key(v.0);
    *gs = Some(match *gs {
        None => x,
        Some(cur) => {
            let min = if x.min.latency < cur.min.latency
                || (x.min.latency == cur.min.latency && key(x.min.pin) < key(cur.min.pin))
            {
                x.min
            } else {
                cur.min
            };
            let max = if x.max.latency > cur.max.latency
                || (x.max.latency == cur.max.latency && key(x.max.pin) < key(cur.max.pin))
            {
                x.max
            } else {
                cur.max
            };
            let early_max = if x.early_max.latency > cur.early_max.latency
                || (x.early_max.latency == cur.early_max.latency
                    && key(x.early_max.pin) < key(cur.early_max.pin))
            {
                x.early_max
            } else {
                cur.early_max
            };
            let late_min = if x.late_min.latency < cur.late_min.latency
                || (x.late_min.latency == cur.late_min.latency
                    && key(x.late_min.pin) < key(cur.late_min.pin))
            {
                x.late_min
            } else {
                cur.late_min
            };
            GlobalSkew {
                min,
                max,
                early_max,
                late_min,
            }
        }
    });
}

/// The global skew of each clock, by clock and edge at the pins.
type Globals = BTreeMap<ClockId, [Option<GlobalSkew>; 2]>;

fn merge_globals(g: &Graph, mut a: Globals, b: Globals) -> Globals {
    for (c, edges) in b {
        let e = a.entry(c).or_insert([None, None]);
        for (k, x) in edges.into_iter().enumerate() {
            if let Some(x) = x {
                fold_global(g, &mut e[k], x);
            }
        }
    }
    a
}

impl Timer {
    fn is_launch_pin(&self, v: VertexId) -> Option<Vec<(Rf, u32)>> {
        let g = &self.graph;
        let mut out = Vec::new();
        for &a in g.fanout.row(v.0 as usize) {
            let ai = a.0 as usize;
            if g.arcs.disabled[ai] || !g.arcs.cut[ai] {
                continue;
            }
            let ArcKind::Cell(m) = g.arcs.kind[ai] else {
                continue;
            };
            let ArcModel::Lib(la) = g.models[m as usize] else {
                continue;
            };
            let rf = match self.sv[self.cur].lib.arcs[la as usize].kind {
                LibArcKind::RisingEdge => Rf::Rise,
                LibArcKind::FallingEdge => Rf::Fall,
                _ => continue,
            };
            out.push((rf, g.arcs.to[ai]));
        }
        (!out.is_empty()).then_some(out)
    }

    /// The latency of every clock at every clock pin of a register, latch or clock gate, in
    /// the order of the pins of the clock network (vertex, clock, polarity), one pin per item
    /// of a parallel map. The timer is brought up to date as far as arrivals go
    /// (`Timer::forward_ready`).
    ///
    /// The values are those of scenario `sc`; [`Scenario::WORST`] is refused (a time has no
    /// minimum over scenarios).
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have; the errors of
    /// the update; `KRN0002` or `KRN0003` from the job.
    pub fn clock_latency(
        &mut self,
        sc: Scenario,
        job: &Job,
    ) -> Result<Vec<SinkLatency>, Diagnostic> {
        let s = self.one_scenario(sc)?;
        self.with_scenario(s, |t| {
            t.forward_ready(job)?;
            t.sink_latencies(job)
        })
    }

    /// The latency of every clock at its clock pins from the clock values as they are.
    fn sink_latencies(&self, job: &Job) -> Result<Vec<SinkLatency>, Diagnostic> {
        job.charge(self.clk.pins.len() as u64)?;
        let cv = self.clocks();
        try_map(&self.clk.pins, |_, &entry| {
            Ok(self.sink_latency_of(&cv, entry))
        })
    }

    /// The latency of one entry (pin, clock, polarity) of the clock network.
    fn sink_latency_of(
        &self,
        cv: &crate::prop::clock::ClockView<'_>,
        (v, c, pol): (VertexId, ClockId, Rf),
    ) -> SinkLatency {
        let kind = if self.is_launch_pin(v).is_some() {
            SinkKind::Register
        } else {
            SinkKind::Gate
        };
        let mut s = SinkLatency {
            pin: v,
            clock: c,
            pol,
            kind,
            propagated: cv.propagated(v, c, pol),
            source: [[0.0; 2]; 2],
            network: [[0.0; 2]; 2],
            slew: [[0.0; 2]; 2],
        };
        for el in El::ALL {
            for rf in Rf::ALL {
                let edge = if pol == Rf::Rise { rf } else { rf.flip() };
                s.source[el.idx()][rf.idx()] = cv.source_latency(c, edge, el);
                s.network[el.idx()][rf.idx()] = cv.network(Some(v), c, pol, rf, el);
                s.slew[el.idx()][rf.idx()] = cv.clock_slew(v, el, rf).0;
            }
        }
        s
    }

    /// The entries of [`Timer::clock_latency`] at the pins `pins` only, in the order of
    /// `clock_latency` for these pins (by vertex, clock, polarity; a pin given twice gives
    /// its entries twice). The values are those of `clock_latency` bit for bit. A pin that is
    /// not a pin of the clock network gives none. Cost: a binary search per pin and the entries
    /// found, in parallel per pin; the timer is brought up to date as far as arrivals go.
    ///
    /// As [`Timer::clock_latency`] for the scenario.
    ///
    /// # Errors
    /// As [`Timer::clock_latency`].
    pub fn clock_latency_at(
        &mut self,
        sc: Scenario,
        pins: &[VertexId],
        job: &Job,
    ) -> Result<Vec<Vec<SinkLatency>>, Diagnostic> {
        let s = self.one_scenario(sc)?;
        self.with_scenario(s, |t| {
            t.forward_ready(job)?;
            job.charge(pins.len() as u64)?;
            let cv = t.clocks();
            let all = &t.clk.pins;
            try_map(pins, |_, &v| {
                let lo = all.partition_point(|e| e.0 < v);
                let hi = all.partition_point(|e| e.0 <= v);
                Ok(all[lo..hi]
                    .iter()
                    .map(|&e| t.sink_latency_of(&cv, e))
                    .collect())
            })
        })
    }

    /// The number of pins of the clock network, counted over the entries without building the list.
    #[must_use]
    pub fn clock_network_pin_count(&self) -> usize {
        let mut n = 0;
        let mut last = None;
        for r in &self.clk.reach {
            if last != Some(r.0) {
                n += 1;
                last = Some(r.0);
            }
        }
        n
    }

    /// The pins of the clock network (every pin a clock reaches), ascending, each once.
    #[must_use]
    pub fn clock_network_pins(&self) -> Vec<VertexId> {
        let mut out: Vec<VertexId> = self.clk.reach.iter().map(|r| r.0).collect();
        out.dedup();
        out
    }

    /// The propagated clock at each pin of `pins` (any pin of the clock network: a buffer
    /// input or output, a clock pin), in the order of `pins`. The latency of an entry (a clock
    /// and polarity at the pin) is its source latency plus its network latency, as
    /// `clock_latency` gives it: a generated clock counts from the master's source, the delay
    /// of the master to its source pins included, so the entries of different clocks have one
    /// reference. Per analysis kind and edge at the pin the latest late and the earliest early
    /// value over the propagated entries is taken; the slews merge the same way. An entry
    /// without a value at an edge leaves that edge out, and an edge no entry has a value for
    /// is NaN. `None` for a pin with no propagated entry that has a value. The edges a register
    /// or latch is clocked at come from the clock-to-output arcs of the pin. The timer is
    /// brought up to date as far as arrivals go (`Timer::forward_ready`); the pins are read in
    /// parallel, one binary search each.
    ///
    /// The times are those of scenario `sc`; [`Scenario::WORST`] is refused.
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have; the errors of
    /// the update; `KRN0002` or `KRN0003` from the job.
    pub fn clock_pin_times(
        &mut self,
        sc: Scenario,
        pins: &[VertexId],
        job: &Job,
    ) -> Result<Vec<Option<PinClockTimes>>, Diagnostic> {
        let s = self.one_scenario(sc)?;
        self.with_scenario(s, |t| {
            t.forward_ready(job)?;
            t.pin_times_now(pins, job)
        })
    }

    /// [`Timer::clock_pin_times`] with the clock network brought up to date alone: when an edit
    /// of the clock network made the clock times out of date, the clock pre-pass runs (the first
    /// step of a full update, which reads only the clock network) and the data arrivals stay
    /// stale for the next query that needs them; when the clock times are current (after a
    /// pre-pass, a full update or the refresh of a sync of a scenario whose values are not
    /// stale, `Timer::settle_clock_times`, with no clock edit since) nothing runs. The
    /// values are those of `clock_pin_times` bit for bit. For a caller that edits the clock
    /// network and reads only its times between the edits (`cts.refine`).
    ///
    /// Only the clock times of scenario `sc` are brought up to date.
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have; the error of
    /// the last sync when it failed; `KRN0002` or `KRN0003` from the job.
    pub fn clock_pin_times_alone(
        &mut self,
        sc: Scenario,
        pins: &[VertexId],
        job: &Job,
    ) -> Result<Vec<Option<PinClockTimes>>, Diagnostic> {
        let s = self.one_scenario(sc)?;
        self.usable()?;
        self.with_scenario(s, |t| {
            if t.sv[t.cur].clock_times != crate::timer::ClockTimesState::Current {
                t.clock_pre_pass(job)?;
                t.stats.clock_passes += 1;
            }
            t.pin_times_now(pins, job)
        })
    }

    /// The propagated clock at each pin of `pins` from the clock times as they are.
    fn pin_times_now(
        &self,
        pins: &[VertexId],
        job: &Job,
    ) -> Result<Vec<Option<PinClockTimes>>, Diagnostic> {
        job.charge(pins.len() as u64)?;
        let cv = self.clocks();
        try_map(pins, |_, &v| {
            if cv.ct.lat.is_empty() {
                return Ok(None);
            }
            let r = &cv.clk.reach;
            let lo = r.partition_point(|p| p.0 < v);
            let hi = r.partition_point(|p| p.0 <= v);
            let (e, l) = (El::Early.idx(), El::Late.idx());
            let mut lat = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
            let mut slew = [[f64::INFINITY; 2], [f64::NEG_INFINITY; 2]];
            let mut any = false;
            for (i, &(_, clock, pol)) in r.iter().enumerate().take(hi).skip(lo) {
                let (nl, sl) = (&cv.ct.lat[i], &cv.ct.slew[i]);
                // Only propagated entries with a value, as `ClockView::member_slew`.
                if !cv.ct.prop[i] || nl.iter().flatten().all(|x| x.is_nan()) {
                    continue;
                }
                any = true;
                for rf in Rf::ALL {
                    let edge = if pol == Rf::Rise { rf } else { rf.flip() };
                    let k = rf.idx();
                    let src = |el: El| cv.source_latency(clock, edge, el);
                    // `f64::min` and `max` leave out a NaN: an edge without a value.
                    lat[e][k] = lat[e][k].min(src(El::Early) + nl[e][k]);
                    lat[l][k] = lat[l][k].max(src(El::Late) + nl[l][k]);
                    slew[e][k] = slew[e][k].min(sl[e][k]);
                    slew[l][k] = slew[l][k].max(sl[l][k]);
                }
            }
            if !any {
                return Ok(None);
            }
            let fin = |x: f64| if x.is_finite() { x } else { f64::NAN };
            let mut active = [false; 2];
            for (rf, _) in self.is_launch_pin(v).unwrap_or_default() {
                active[rf.idx()] = true;
            }
            Ok(Some(PinClockTimes {
                latency: lat.map(|x| x.map(fin)),
                slew: slew.map(|x| x.map(fin)),
                active,
            }))
        })
    }

    /// The global skew and the worst launch and capture pair of every clock, in clock order
    /// (see the module comment).
    ///
    /// The skew of scenario `sc`; [`Scenario::WORST`] is refused (a skew is of the latencies
    /// of one corner).
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have; the errors of
    /// the update; `KRN0002` or `KRN0003` from the job.
    pub fn clock_skew(&mut self, sc: Scenario, job: &Job) -> Result<Vec<ClockSkew>, Diagnostic> {
        let s = self.one_scenario(sc)?;
        let sinks = self.clock_latency(sc, job)?;
        self.with_scenario(s, |t| {
            let regs: Vec<&SinkLatency> = sinks
                .iter()
                .filter(|s| s.kind == SinkKind::Register)
                .collect();
            let globals = t.globals(&regs);
            let worst = t.worst_pairs(job)?;
            let nc = t.res.clocks.len();
            Ok((0..nc)
                .map(|c| {
                    let clock = ClockId(u32::try_from(c).unwrap_or(NONE));
                    ClockSkew {
                        clock,
                        global: globals.get(&clock).copied().unwrap_or([None, None]),
                        worst: worst.get(&clock).copied().unwrap_or([None, None]),
                    }
                })
                .collect())
        })
    }

    /// The global skew of each clock over `sinks` (latencies of `Timer::clock_latency`), per
    /// edge at the pins, by a fixed-tree reduction over the sinks.
    fn globals(&self, sinks: &[&SinkLatency]) -> Globals {
        let g = &self.graph;
        tree_reduce(
            sinks,
            GRAIN,
            |chunk| {
                let mut out = Globals::new();
                for s in chunk {
                    let e = out.entry(s.clock).or_insert([None, None]);
                    for rf in Rf::ALL {
                        let (lo, hi) = (s.latency(El::Early, rf), s.latency(El::Late, rf));
                        if !(lo.is_finite() && hi.is_finite()) {
                            continue;
                        }
                        let x = GlobalSkew {
                            min: Extreme {
                                latency: lo,
                                pin: s.pin,
                            },
                            max: Extreme {
                                latency: hi,
                                pin: s.pin,
                            },
                            early_max: Extreme {
                                latency: lo,
                                pin: s.pin,
                            },
                            late_min: Extreme {
                                latency: hi,
                                pin: s.pin,
                            },
                        };
                        fold_global(g, &mut e[rf.idx()], x);
                    }
                }
                out
            },
            |a, b| merge_globals(g, a, b),
        )
        .unwrap_or_default()
    }

    /// The global skew over `sinks` (latencies of `Timer::clock_latency`), per edge at the
    /// pins, over all their clocks: the smallest early and the largest late latency, ties to
    /// the pin first by `Graph::key`. `None` for an edge no sink has a finite latency for.
    #[must_use]
    pub fn global_skew(&self, sinks: &[&SinkLatency]) -> [Option<GlobalSkew>; 2] {
        let mut out = [None, None];
        for (_, edges) in self.globals(sinks) {
            for (k, x) in edges.into_iter().enumerate() {
                if let Some(x) = x {
                    fold_global(&self.graph, &mut out[k], x);
                }
            }
        }
        out
    }

    /// The worst pairs of the endpoint checks of vertex `v` from what reaches it.
    fn worst_at(&self, v: u32, at: &[Reach]) -> Worst {
        let mut out: Worst = Vec::new();
        let e = self.ep_of[v as usize];
        if e == NONE || at.is_empty() {
            return out;
        }
        let g = &self.graph;
        let cv = self.clocks();
        for &arc in &self.endpoints[e as usize].check {
            let ArcKind::Check(m) = g.arcs.kind[arc.0 as usize] else {
                continue;
            };
            let ArcModel::Lib(la) = g.models[m as usize] else {
                continue;
            };
            let (el, tgt_rf) = match self.sv[self.cur].lib.arcs[la as usize].kind {
                LibArcKind::SetupRising => (El::Late, Rf::Rise),
                LibArcKind::SetupFalling => (El::Late, Rf::Fall),
                LibArcKind::HoldRising => (El::Early, Rf::Rise),
                LibArcKind::HoldFalling => (El::Early, Rf::Fall),
                _ => continue,
            };
            let tgt = VertexId(g.arcs.from[arc.0 as usize]);
            // Setup reads the early capture latency, hold the late one.
            let (tgt_el, sh) = match el {
                El::Late => (El::Early, SetupHold::Setup),
                El::Early => (El::Late, SetupHold::Hold),
            };
            for &(_, c, pol) in self.clk.pins_at(tgt) {
                let cap_edge = if pol == Rf::Rise {
                    tgt_rf
                } else {
                    tgt_rf.flip()
                };
                let tgt_lat = cv.source_latency(c, cap_edge, tgt_el)
                    + cv.network(Some(tgt), c, pol, tgt_rf, tgt_el);
                for r in at.iter().filter(|r| r.clock == c) {
                    let u = uncertainty(&self.res, (c, r.edge), (c, cap_edge), Some(tgt), sh);
                    let unc = match el {
                        El::Late => u,
                        El::Early => -u,
                    };
                    for b in r.b[el.idx()] {
                        let skew = b.lat + unc - tgt_lat;
                        if !skew.is_finite() {
                            continue;
                        }
                        let cand = PairSkew {
                            launch: (VertexId(b.pin), r.pin_rf),
                            capture: (tgt, tgt_rf),
                            launch_latency: b.lat,
                            capture_latency: tgt_lat,
                            uncertainty: unc,
                            skew,
                        };
                        match out.iter_mut().find(|w| w.0 == c && w.1 == el) {
                            Some(w) => {
                                if worse(g, &cand, &w.2) {
                                    w.2 = cand;
                                }
                            }
                            None => out.push((c, el, cand)),
                        }
                    }
                }
            }
        }
        out
    }

    /// The forward pass of the pairs: per level and in parallel, what reaches each vertex from
    /// the launch pins (merged from its fan-in) and the worst pairs of its endpoint checks.
    /// The list of a vertex is dropped after the last level that reads it, so the memory is
    /// one empty list per vertex (24 bytes) plus the lists of the vertices with fan-out in a
    /// later level, 80 bytes per clock and launch edge each. The worst pairs of a level are
    /// folded into the result at its barrier, in the order of the level: one candidate per
    /// clock and check of an endpoint, small against the merges of the level.
    #[allow(
        clippy::too_many_lines,
        reason = "the drop levels, the seeds, then the levels with their barrier"
    )]
    fn worst_pairs(
        &self,
        job: &Job,
    ) -> Result<BTreeMap<ClockId, [Option<PairSkew>; 2]>, Diagnostic> {
        let g = &self.graph;
        let cv = self.clocks();
        let nv = g.vertices();
        let nl = g.levels();
        job.charge(nv as u64)?;
        let mut reach: Vec<Vec<Reach>> = vec![Vec::new(); nv];
        // The level after which each list is read no more, and the vertices to drop there.
        let mut drop_at: Vec<Vec<u32>> = vec![Vec::new(); nl];
        for (l, list) in drop_at.iter_mut().enumerate() {
            list.extend(g.level_verts(l));
        }
        let mut last_of: Vec<Vec<u32>> = vec![Vec::new(); nl];
        for (l, list) in drop_at.iter().enumerate() {
            for &v in list {
                let mut last = l;
                for &a in g.fanout.row(v as usize) {
                    let ai = a.0 as usize;
                    if g.arcs.disabled[ai]
                        || g.arcs.cut[ai]
                        || matches!(g.arcs.kind[ai], ArcKind::Check(_))
                    {
                        continue;
                    }
                    let to = g.vlevel[g.arcs.to[ai] as usize] as usize;
                    last = last.max(to.min(nl.saturating_sub(1)));
                }
                last_of[last].push(v);
            }
        }
        drop(drop_at);
        // The seeds: the outputs of the launch arcs, with the latency of their clock pins.
        let mut seeds: Vec<(u32, Reach)> = Vec::new();
        for &(v, c, pol) in &self.clk.pins {
            let Some(outs) = self.is_launch_pin(v) else {
                continue;
            };
            for (pin_rf, q) in outs {
                let edge = if pol == Rf::Rise {
                    pin_rf
                } else {
                    pin_rf.flip()
                };
                let lat =
                    |el| cv.source_latency(c, edge, el) + cv.network(Some(v), c, pol, pin_rf, el);
                let b = El::ALL.map(|el| {
                    let x = Bound {
                        lat: lat(el),
                        pin: v.0,
                    };
                    [x, x]
                });
                seeds.push((
                    q,
                    Reach {
                        clock: c,
                        pin_rf,
                        edge,
                        b,
                    },
                ));
            }
        }
        seeds.sort_by_key(|s| g.key(s.0));
        for (q, r) in seeds {
            merge(g, &mut reach[q as usize], &r);
        }
        let mut out: BTreeMap<ClockId, [Option<PairSkew>; 2]> = BTreeMap::new();
        for (l, dropped) in last_of.iter().enumerate() {
            let verts = g.level_verts(l);
            job.charge(verts.len() as u64)?;
            let mut outs: Vec<VReach> = vec![VReach::default(); verts.len()];
            {
                let reach_ref = &reach;
                for_chunks_mut(&mut outs, self.grain, |start, chunk| {
                    for (k, o) in chunk.iter_mut().enumerate() {
                        let v = verts[start + k] as usize;
                        let mut acc = reach_ref[v].clone();
                        for &a in g.fanin.row(v) {
                            let ai = a.0 as usize;
                            if g.arcs.disabled[ai]
                                || g.arcs.cut[ai]
                                || matches!(g.arcs.kind[ai], ArcKind::Check(_))
                            {
                                continue;
                            }
                            for r in &reach_ref[g.arcs.from[ai] as usize] {
                                merge(g, &mut acc, r);
                            }
                        }
                        let worst = self.worst_at(verts[start + k], &acc);
                        *o = VReach { reach: acc, worst };
                    }
                });
            }
            for (k, o) in outs.into_iter().enumerate() {
                reach[verts[k] as usize] = o.reach;
                for (c, el, p) in o.worst {
                    let slot = &mut out.entry(c).or_insert([None, None])[el.idx()];
                    if slot.is_none_or(|w| worse(g, &p, &w)) {
                        *slot = Some(p);
                    }
                }
            }
            for &v in dropped {
                reach[v as usize] = Vec::new();
            }
        }
        Ok(out)
    }
}

/// Merges `r` into the list `acc`: per clock and launch edge, the largest and the smallest
/// latency of each `El`, ties to the launch pin first by `Graph::key`.
fn merge(g: &Graph, acc: &mut Vec<Reach>, r: &Reach) {
    let Some(x) = acc
        .iter_mut()
        .find(|x| x.clock == r.clock && x.pin_rf == r.pin_rf && x.edge == r.edge)
    else {
        acc.push(*r);
        return;
    };
    for el in El::ALL {
        let (mine, theirs) = (&mut x.b[el.idx()], r.b[el.idx()]);
        let earlier = |a: &Bound, b: &Bound| g.key(a.pin) < g.key(b.pin);
        let max = theirs[0];
        if max.lat > mine[0].lat || (max.lat == mine[0].lat && earlier(&max, &mine[0])) {
            mine[0] = max;
        }
        let min = theirs[1];
        if min.lat < mine[1].lat || (min.lat == mine[1].lat && earlier(&min, &mine[1])) {
            mine[1] = min;
        }
    }
}
