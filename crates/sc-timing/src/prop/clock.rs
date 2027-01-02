//! The clock pre-pass: the arrivals and slews of propagated clocks, and of every clock where it
//! starts as data.
//!
//! A clock is ideal or propagated. An ideal clock reaches its clock pins at the edge time plus
//! the latency the constraints give, with slew 0. A propagated clock is timed through the
//! clock network: the delays of the net arcs and of the combinational cell arcs (buffers,
//! inverters, the clock arc of a clock gate, the clock input of a plain gate) from its sources
//! to its clock pins, with the delay calculation of the data pass (`fwd::net_eval`,
//! `fwd::eval_cell`). The propagated delay replaces the network latency of the constraints;
//! the source latency stays (BC09 section 7.2, p. 189).
//!
//! The pass runs before the data pass, because the clock-to-output arcs are cut from the
//! levels and a register output sits at level 0 whatever the depth of its clock pin. Its
//! vertices are the members of the network of the propagated clocks and the pins where they
//! start as data, one level of the graph at a time (the net arcs and the arcs it follows count
//! for the levels), in parallel within a level and placed at the barrier in `Graph::key`
//! order, so the values do not depend on the thread count. Generated clocks come after their
//! masters: a generated clock of generation `k` (its master chain is `k` long) runs after all
//! of generation `k - 1`, since its source pin is a register output behind a cut arc.
//!
//! Where an ideal clock starts as data (`ClockNet::starts`) the cells between its source and the
//! pin are real and delay it. Its wires are not: the tree of an ideal clock is not built, and one
//! net may span every register. So a cell arc on the way sees the pin load of its net, and a net
//! arc has no delay and passes the slew on, as without a wire model. The network latency of the constraints, which
//! stands for the tree to the clock pins, does not apply. A second walk (`time_starts`) times
//! these pins, over the members on the way to them alone (`ClockNet::to_data`), after the
//! propagated clocks. Its values at the members are dropped: the clock pins, the latencies and
//! the skews of an ideal clock stay those of the constraints. The delay counts from the source of
//! the clock, with the slew the source has: that of the input port, or of the clock-to-output
//! arc of the register at the ideal slew of its clock pin (`Pass::source_slew`).
//!
//! The values sit in dense arrays, one entry per entry of `ClockNet::reach` (and of
//! `ClockNet::starts`): the network latency and the slew, early and late, rise and fall at the
//! pin, 64 bytes an entry, plus a flag. A design whose clocks are all ideal has no array over
//! `reach`, and one with no start of a clock as data has none at all; every reader of a clock
//! pin then takes the ideal values of the constraints.
//!
//! The slew of a pin of the network is one value per analysis kind and edge, the merge over
//! the arcs from the members before it (late the largest, early the smallest), as in the data
//! pass. Only arcs from members count: the slew at the output of a plain gate in the clock
//! network is that of its clock inputs.

#![allow(
    clippy::many_single_char_names,
    reason = "u and v are the ends of an arc, g the graph, as in the graph code"
)]

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_db::constraints::IoDir;
use craft_db::library::ArcKind as LibArcKind;
use craft_kernel::{GRAIN, Job, for_chunks_mut, try_map};

use super::fwd::{InKind, VFallbacks, eval_cell, ideal_arc, net_eval, port_start};
use super::{Arr, Env, NAN_ARR, VOut, merge_into, out_edges};
use crate::checks::{first_edge, has_own_source_latency, network_latency, source_latency};
use crate::cons::clocks::{BitSet, ClockNet, Entry};
use crate::cons::{IoDelay, Resolved, Target};
use crate::delay::{ArcOut, ArcRec};
use crate::graph::{ArcKind, Graph, NONE};
use crate::source::PinKind;
use crate::types::{ClockId, El, Rf, VertexId};

/// Which clocks and pins are propagated.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClockModes {
    /// Per clock: the clock is propagated from its sources.
    pub clock: Vec<bool>,
    /// The pins and ports named by `set_propagated_clock`, sorted: the clocks through them are
    /// propagated from there on.
    pub pins: Vec<VertexId>,
}

impl ClockModes {
    /// The modes of the clocks of `res` under the knob `timing.clocks`: `sdc` takes
    /// `set_propagated_clock`, `propagated` makes every clock propagated and `ideal` none.
    #[must_use]
    pub fn new(res: &Resolved, knob: &str) -> ClockModes {
        let mut m = Self::by_knob(res, knob);
        // A virtual clock (no source) has no network to propagate: it stays ideal, and the I/O
        // delays that refer to it keep its latency.
        for (x, c) in m.clock.iter_mut().zip(&res.clocks) {
            if c.sources.is_empty() {
                *x = false;
            }
        }
        m
    }

    fn by_knob(res: &Resolved, knob: &str) -> ClockModes {
        let n = res.clocks.len();
        match knob {
            "propagated" => ClockModes {
                clock: vec![true; n],
                pins: Vec::new(),
            },
            "ideal" => ClockModes {
                clock: vec![false; n],
                pins: Vec::new(),
            },
            _ => {
                let mut clock = vec![false; n];
                let mut pins = Vec::new();
                for t in &res.propagated {
                    match *t {
                        Target::Clock(c) => {
                            if let Some(x) = clock.get_mut(c.0 as usize) {
                                *x = true;
                            }
                        }
                        Target::Pin(v) => pins.push(v),
                    }
                }
                pins.sort_unstable();
                pins.dedup();
                ClockModes { clock, pins }
            }
        }
    }

    /// Whether `set_propagated_clock` names pin `v`.
    #[must_use]
    pub fn at_pin(&self, v: VertexId) -> bool {
        self.pins.binary_search(&v).is_ok()
    }

    /// Whether the delay of clock `c` to the pins where it starts as data is timed apart from its
    /// network ([`time_starts`]): it is not propagated from its sources.
    fn ideal(&self, c: ClockId) -> bool {
        self.clock.get(c.0 as usize) == Some(&false)
    }

    /// The clocks the pre-pass computes in full: the propagated clocks and the clocks that reach a
    /// propagated pin. Empty of `true` when every clock is ideal.
    #[must_use]
    pub fn involved(&self, clk: &ClockNet) -> Vec<bool> {
        let mut out = self.clock.clone();
        if !self.pins.is_empty() {
            for &(v, c, _) in &clk.reach {
                if self.at_pin(v)
                    && let Some(x) = out.get_mut(c.0 as usize)
                {
                    *x = true;
                }
            }
        }
        out
    }

    /// The pins of the network of the clocks the pre-pass computes in full: the members, and the
    /// pins where these clocks start as data (an output pin of a gate among them drives the net
    /// that loads its own arc). Their nets have a wire model. One bit per vertex.
    #[must_use]
    pub fn members(&self, clk: &ClockNet, res: &Resolved, n: usize) -> BitSet {
        let involved = self.involved(clk);
        let mut out = BitSet::new(n);
        for &(v, c, _) in &clk.reach {
            if involved.get(c.0 as usize).copied().unwrap_or(false) {
                out.insert(v);
            }
        }
        for &(v, c, _) in &clk.starts {
            if involved.get(c.0 as usize).copied().unwrap_or(false) {
                out.insert(v);
            }
        }
        // The pins of a generated clock whose master the pre-pass times: the load on their
        // nets moves the master's delay to them, the source latency of the generated clock.
        for c in &res.clocks {
            if let Some(m) = c.generated.as_ref().and_then(|g| g.master)
                && involved.get(m.0 as usize).copied().unwrap_or(false)
            {
                for &v in &c.sources {
                    out.insert(v);
                }
            }
        }
        out
    }

    /// The pins whose net the pre-pass reads, so that an edit of it changes the clock times:
    /// `propagated` ([`ClockModes::members`]), the members of an ideal clock on the way to a pin
    /// where it starts as data, and those pins. One bit per vertex.
    #[must_use]
    pub fn timed(&self, clk: &ClockNet, propagated: &BitSet) -> BitSet {
        let mut out = propagated.clone();
        for &(v, c, _) in clk.to_data.iter().chain(&clk.starts) {
            if self.ideal(c) {
                out.insert(v);
            }
        }
        out
    }
}

/// What the pre-pass found at one member: the fallbacks of the wire model, as the data pass
/// counts them at a vertex.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    /// The fallbacks of the wire model: kind, net and residual.
    pub fallbacks: VFallbacks,
}

/// The propagated clock values of a design.
///
/// Memory: 65 bytes per entry of `ClockNet::reach` when a clock is propagated (latency and slew
/// `[el][rf]` and a flag), none when all clocks are ideal; the same per entry of
/// `ClockNet::starts`; one optional insertion per clock; the notes of the members that have some.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ClockTimes {
    /// The network latency `[el][pin edge]` of each entry of `ClockNet::reach`, in ps; NaN
    /// where no arrival reaches. Empty when every clock is ideal.
    pub lat: Vec<Arr>,
    /// The slew `[el][pin edge]` at the pin of each entry of `ClockNet::reach`, in ps.
    pub slew: Vec<Arr>,
    /// Whether each entry of `ClockNet::reach` is propagated; an entry that is not takes the
    /// ideal latency.
    pub prop: Vec<bool>,
    /// The delay from the source of the clock to the pin of each entry of `ClockNet::starts`,
    /// `[el][pin edge]`, for ideal clocks too.
    pub st_lat: Vec<Arr>,
    /// The slew of each entry of `ClockNet::starts`.
    pub st_slew: Vec<Arr>,
    /// Whether each entry of `ClockNet::starts` is propagated; false for an ideal clock, whose
    /// delay and slew there are timed all the same.
    pub st_prop: Vec<bool>,
    /// Per clock: for a generated clock whose master is propagated to its source pins, the
    /// propagated delay of the master from its source to the pins of the generated clock,
    /// `[el][edge of the generated clock]`. It takes the place of the source latency the
    /// constraints give the generated clock.
    pub insertion: Vec<Option<Arr>>,
    /// Per clock: propagated from its sources. The network latency of the constraints on such
    /// a clock is ignored everywhere, also at ports.
    pub prop_clock: Vec<bool>,
    /// What the pass found at each member, for the notes; members with nothing are left out. The
    /// source pins of a generated clock have what the clock-to-output arcs to them gave. A start
    /// has an entry only for an ideal clock: the data pass finds the fallbacks of the last net
    /// itself when the member before the pin has a propagated slew.
    pub found: BTreeMap<u32, Found>,
}

impl ClockTimes {
    /// Adds `f` to what vertex `v` has in [`ClockTimes::found`].
    fn record(&mut self, v: u32, f: Found) {
        if f != Found::default() {
            let e = self.found.entry(v).or_default();
            e.fallbacks.extend(f.fallbacks);
        }
    }

    /// Whether the pre-pass computed anything: some clock is propagated or starts as data.
    #[must_use]
    pub fn active(&self) -> bool {
        !self.lat.is_empty() || !self.st_lat.is_empty()
    }
}

/// The clock side of the timer as the passes read it: the constraints, the network and the
/// propagated values.
#[derive(Clone, Copy)]
pub struct ClockView<'a> {
    /// The resolved constraints.
    pub res: &'a Resolved,
    /// The clock network.
    pub clk: &'a ClockNet,
    /// The propagated values.
    pub ct: &'a ClockTimes,
}

fn pol_edge(pol: Rf, pin_edge: Rf) -> Rf {
    if pol == Rf::Rise {
        pin_edge
    } else {
        pin_edge.flip()
    }
}

impl ClockView<'_> {
    /// The index in `ClockNet::reach` of `(v, clock, pol)` when the pre-pass computed it.
    #[must_use]
    pub fn entry(&self, v: VertexId, clock: ClockId, pol: Rf) -> Option<usize> {
        if self.ct.lat.is_empty() {
            return None;
        }
        self.clk.reach.binary_search(&(v, clock, pol)).ok()
    }

    fn start_entry(&self, v: VertexId, clock: ClockId, pol: Rf) -> Option<usize> {
        if self.ct.st_lat.is_empty() {
            return None;
        }
        self.clk.starts.binary_search(&(v, clock, pol)).ok()
    }

    /// Whether `(v, clock, pol)` is propagated.
    #[must_use]
    pub fn propagated(&self, v: VertexId, clock: ClockId, pol: Rf) -> bool {
        self.entry(v, clock, pol).is_some_and(|i| self.ct.prop[i])
    }

    /// Whether `clock` is propagated at member `v` with either polarity.
    #[must_use]
    pub fn propagated_any(&self, v: VertexId, clock: ClockId) -> bool {
        Rf::ALL.iter().any(|&pol| self.propagated(v, clock, pol))
    }

    /// Whether `clock` starts as data at `v` with a propagated arrival.
    #[must_use]
    pub fn start_propagated(&self, v: VertexId, clock: ClockId) -> bool {
        Rf::ALL.iter().any(|&pol| {
            self.start_entry(v, clock, pol)
                .is_some_and(|i| self.ct.st_prop[i])
        })
    }

    /// The source latency of `clock` for its source edge `edge`: that of the constraints
    /// (`checks::source_latency`), but for a generated clock whose master is propagated to its
    /// source pins the propagated delay of that segment takes the place of the source latency
    /// of the constraints on the generated clock (BC09 section 7.3, p. 200: the source latency
    /// of a generated clock models the segment from the master's definition to its own).
    #[must_use]
    pub fn source_latency(&self, clock: ClockId, edge: Rf, el: El) -> f64 {
        let ins = self.ct.insertion.get(clock.0 as usize).copied().flatten();
        let Some(ins) = ins else {
            return source_latency(self.res, clock, edge, el);
        };
        let c = &self.res.clocks[clock.0 as usize];
        let master = c
            .generated
            .as_ref()
            .and_then(|g| g.master.map(|m| (m, g.master_edge[edge.idx()])))
            .filter(|&(m, _)| m.0 < clock.0)
            .map_or(0.0, |(m, e)| self.source_latency(m, e, el));
        master + ins[el.idx()][edge.idx()]
    }

    /// The network latency of `clock` with polarity `pol` at `pin` for the edge `pin_edge` at
    /// the pin: the propagated delay where the entry is propagated; at no pin (a port of an
    /// I/O delay) the latency of `Cmd::SetIoLatency` when the clock has one, else 0 for a
    /// propagated clock, whose network latency of the constraints is ignored; otherwise that
    /// of the constraints (`checks::network_latency`).
    #[must_use]
    pub fn network(
        &self,
        pin: Option<VertexId>,
        clock: ClockId,
        pol: Rf,
        pin_edge: Rf,
        el: El,
    ) -> f64 {
        if let Some(p) = pin
            && let Some(i) = self.entry(p, clock, pol)
            && self.ct.prop[i]
        {
            return self.ct.lat[i][el.idx()][pin_edge.idx()];
        }
        if pin.is_none() {
            if let Some(&(_, v)) = self.res.io_latency.iter().find(|&&(c, _)| c == clock) {
                return v;
            }
            if self.ct.prop_clock.get(clock.0 as usize) == Some(&true) {
                return 0.0;
            }
        }
        network_latency(self.res, pin, clock, pin_edge, el)
    }

    /// The part of the clock arrival that an I/O delay adds to the clock edge time, for the
    /// clock edge `edge` and analysis kind `el`.
    ///
    /// Without a reference pin it is the source latency unless the delay includes it, plus the
    /// network latency at ports ([`ClockView::network`] with no pin) unless the delay includes
    /// that. With a reference pin it is the arrival of the clock at the pin: the source latency
    /// plus the propagated delay to the pin; where the clock is not propagated at the pin, the
    /// source latency, plus for an output delay the latency the constraints give the pin or the
    /// clock (an input delay from an ideal reference pin has the source latency only, as the
    /// reference timer gives it).
    #[must_use]
    pub fn io_latency(&self, d: &IoDelay, edge: Rf, el: El) -> f64 {
        let (src, net) = self.io_latency_parts(d, edge, el);
        src + net
    }

    /// [`ClockView::io_latency`] as its two terms, the source latency and the rest, so a caller
    /// that adds them to the clock edge time can keep the order of the sum (the forward pass
    /// and the path walk compare sums bit for bit).
    #[must_use]
    pub fn io_latency_parts(&self, d: &IoDelay, edge: Rf, el: El) -> (f64, f64) {
        let Some(pin) = d.ref_pin else {
            let src = if d.source_included {
                0.0
            } else {
                self.source_latency(d.clock, edge, el)
            };
            let net = if d.network_included {
                0.0
            } else {
                self.network(None, d.clock, Rf::Rise, edge, el)
            };
            return (src, net);
        };
        let src = self.source_latency(d.clock, edge, el);
        for pol in Rf::ALL {
            if self.propagated(pin, d.clock, pol) {
                let pin_edge = if pol == Rf::Rise { edge } else { edge.flip() };
                return (src, self.network(Some(pin), d.clock, pol, pin_edge, el));
            }
        }
        if d.dir == IoDir::Input {
            (src, 0.0)
        } else {
            (src, network_latency(self.res, Some(pin), d.clock, edge, el))
        }
    }

    /// The arrival of `clock` with polarity `pol` at clock network pin `pin`, for the edge
    /// `pin_edge` at the pin: the source edge and the time (edge time, source latency, network
    /// latency, added in this order).
    #[must_use]
    pub fn arrival(
        &self,
        pin: VertexId,
        clock: ClockId,
        pol: Rf,
        pin_edge: Rf,
        el: El,
    ) -> (Rf, f64) {
        let edge = pol_edge(pol, pin_edge);
        let t = first_edge(&self.res.clocks[clock.0 as usize], edge)
            + self.source_latency(clock, edge, el)
            + self.network(Some(pin), clock, pol, pin_edge, el);
        (edge, t)
    }

    /// The arrival and slew where a clock starts as data at `pin` (`ClockNet::starts`): the edge
    /// time plus the source latency plus the delay of the network from the source of the clock
    /// to the pin, and the slew there, as the pre-pass timed them. This holds for an ideal clock
    /// too: its network latency stands for the tree to the clock pins and is not added here. A
    /// network latency that `set_clock_latency` or an annotation gives this very pin takes the
    /// place of the delay of an ideal clock and keeps the slew. NaN where the pre-pass found no
    /// arrival at the edge.
    #[must_use]
    pub fn start(
        &self,
        pin: VertexId,
        clock: ClockId,
        pol: Rf,
        pin_edge: Rf,
        el: El,
    ) -> (Rf, f64, f64) {
        let edge = pol_edge(pol, pin_edge);
        let Some(i) = self.start_entry(pin, clock, pol) else {
            return (edge, f64::NAN, f64::NAN);
        };
        let own = if self.ct.st_prop[i] {
            None
        } else {
            self.res.own_latency(pin, clock, pin_edge, el)
        };
        let t = first_edge(&self.res.clocks[clock.0 as usize], edge)
            + self.source_latency(clock, edge, el)
            + own.unwrap_or(self.ct.st_lat[i][el.idx()][pin_edge.idx()]);
        (edge, t, self.ct.st_slew[i][el.idx()][pin_edge.idx()])
    }

    /// The slew `[el][rf]` of member `v`: the merge over its propagated entries; `None` when
    /// it has none (an ideal pin).
    #[must_use]
    pub fn member_slew(&self, v: VertexId) -> Option<Arr> {
        if self.ct.lat.is_empty() {
            return None;
        }
        let r = &self.clk.reach;
        let lo = r.partition_point(|p| p.0 < v);
        let hi = r.partition_point(|p| p.0 <= v);
        let mut s = NAN_ARR;
        let mut any = false;
        for i in lo..hi {
            let x = &self.ct.slew[i];
            // Only propagated entries: an ideal pin before a propagated pin keeps slew 0.
            if self.ct.prop[i] && x.iter().flatten().any(|y| !y.is_nan()) {
                any = true;
                for el in El::ALL {
                    for rf in Rf::ALL {
                        merge_into(el, &mut s[el.idx()][rf.idx()], x[el.idx()][rf.idx()]);
                    }
                }
            }
        }
        any.then_some(s)
    }

    /// The clock slew at clock pin `v` for analysis kind `el` and edge `rf` at the pin, as the
    /// clock-to-output arcs, the check tables and the reports read it. A pin that any ideal
    /// clock reaches is an ideal pin: it has the transition of `set_clock_transition` of the
    /// ideal clocks that reach it (the largest for late, the smallest for early; 0 for a clock
    /// with none, the SDC default). Otherwise it has the slew of the member when a propagated
    /// clock reaches it. The transition of a propagated clock is ignored (SDC 2.2: it applies
    /// to ideal clocks). The second value says whether the slew is propagated.
    #[must_use]
    pub fn clock_slew(&self, v: VertexId, el: El, rf: Rf) -> (f64, bool) {
        let r = &self.clk.reach;
        let lo = r.partition_point(|p| p.0 < v);
        let hi = r.partition_point(|p| p.0 <= v);
        let any_ideal = (lo..hi).any(|i| self.ct.lat.is_empty() || !self.ct.prop[i]);
        if !any_ideal && let Some(s) = self.member_slew(v) {
            let x = s[el.idx()][rf.idx()];
            if !x.is_nan() {
                return (x, true);
            }
        }
        (self.ideal_slew(v, el, rf), false)
    }

    /// The slew a check reads at pin `v`: [`ClockView::clock_slew`] at a pin of the clock
    /// network, `stored` (the slew of the timer) at any other pin.
    #[must_use]
    pub fn pin_slew(&self, v: VertexId, el: El, rf: Rf, stored: f64) -> f64 {
        if self.clk.reach_at(v).is_empty() {
            stored
        } else {
            self.clock_slew(v, el, rf).0
        }
    }

    /// The transition of the ideal clocks that reach `v`, merged by `el`: 0 with none.
    fn ideal_slew(&self, v: VertexId, el: El, rf: Rf) -> f64 {
        if self.res.clock_transition.is_empty() {
            return 0.0;
        }
        let r = &self.clk.reach;
        let lo = r.partition_point(|p| p.0 < v);
        let hi = r.partition_point(|p| p.0 <= v);
        let mut s = f64::NAN;
        for (i, entry) in r.iter().enumerate().take(hi).skip(lo) {
            if !self.ct.lat.is_empty() && self.ct.prop[i] {
                continue;
            }
            let x = self
                .res
                .clock_transition
                .binary_search_by_key(&entry.1, |&(c, _)| c)
                .map_or(0.0, |k| self.res.clock_transition[k].1[el.idx()][rf.idx()]);
            merge_into(el, &mut s, x);
        }
        if s.is_nan() { 0.0 } else { s }
    }
}

/// What one vertex of the pre-pass gives: the latency, slew and flag of each of its entries
/// (index in the list of members of the walk, or in `starts` for the second list) and what it
/// found.
#[derive(Clone, Debug, Default)]
struct VClock {
    entries: Vec<(usize, bool, Arr, Arr)>,
    starts: Vec<(usize, bool, Arr, Arr)>,
    found: Found,
}

/// The read-only inputs of a walk of the pre-pass: the propagated clocks, or the ideal clocks on
/// the way to where they start as data.
struct Pass<'a> {
    env: &'a Env<'a>,
    modes: &'a ClockModes,
    /// The clocks of the walk.
    involved: &'a [bool],
    generation: &'a [u32],
    /// The slews at the pins of generated clocks, by `(clock, pin)`.
    seeds: &'a BTreeMap<(u32, u32), Arr>,
    /// What the walk of the ideal clocks reads besides; `None` in that of the propagated ones.
    ideal: Option<Ideal<'a>>,
}

/// What the walk of the ideal clocks reads besides the inputs of both walks.
struct Ideal<'a> {
    /// The clock as the registers see it, for the slew behind a clock-to-output arc.
    clocks: ClockView<'a>,
    /// The environment without the wire models: how the nets of an ideal clock are read.
    lumped: Env<'a>,
}

/// The members of a walk, sorted, with the values found so far: latency, slew, and whether each
/// is propagated (empty: none is).
#[derive(Clone, Copy)]
struct Store<'a> {
    list: &'a [Entry],
    lat: &'a [Arr],
    slew: &'a [Arr],
    prop: &'a [bool],
}

/// The entries of `list` (sorted by vertex) at vertex `v`.
fn range_at(list: &[(VertexId, ClockId, Rf)], v: VertexId) -> std::ops::Range<usize> {
    list.partition_point(|p| p.0 < v)..list.partition_point(|p| p.0 <= v)
}

impl Pass<'_> {
    fn ours(&self, c: ClockId, generation: u32) -> bool {
        let i = c.0 as usize;
        self.involved.get(i).copied().unwrap_or(false) && self.generation[i] == generation
    }

    /// The environment that gives the nets of the clock network of the walk.
    fn net_env(&self) -> &Env<'_> {
        self.ideal.as_ref().map_or(self.env, |i| &i.lumped)
    }

    /// The environment that gives the net vertex `v` drives: that of the clock network for a
    /// member; a start that is the output of a gate drives a data net, which has its wires.
    fn out_env(&self, v: VertexId) -> &Env<'_> {
        if self.env.clk.is_member(v) {
            self.net_env()
        } else {
            self.env
        }
    }

    /// The slew of member `u` in `st` for the clocks of `generation`: the merge over its
    /// computed entries.
    fn slew_at(&self, st: Store<'_>, u: VertexId, generation: u32) -> Option<Arr> {
        let reach = st.list;
        let mut s = NAN_ARR;
        let mut any = false;
        for i in range_at(reach, u) {
            if !self.ours(reach[i].1, generation) {
                continue;
            }
            let x = &st.slew[i];
            if x.iter().flatten().all(|y| y.is_nan()) {
                continue;
            }
            any = true;
            for el in El::ALL {
                for rf in Rf::ALL {
                    merge_into(el, &mut s[el.idx()][rf.idx()], x[el.idx()][rf.idx()]);
                }
            }
        }
        any.then_some(s)
    }

    /// The slew a clock has at its own source pin `v`: the slew a generated clock is seeded
    /// with by its master, the input slew of a port (its driving cell or input transition,
    /// without the delay of the driving cell, which an input delay gets and a clock source does
    /// not), for an ideal clock on a register output the slew of its clock-to-output arcs at the
    /// slew the clock pin of the register has, else 0 (`TIM0288` for a propagated clock).
    fn source_slew(&self, v: u32, c: ClockId, fallbacks: &mut VFallbacks) -> Arr {
        if let Some(s) = self.seeds.get(&(c.0, v)) {
            return *s;
        }
        let env = self.out_env(VertexId(v));
        if matches!(
            env.info[v as usize].kind,
            PinKind::InPort | PinKind::InOutPort
        ) {
            // Every input port has a slew from the constraints (0 with the note `TIM0209` when
            // they give none); an edge whose driving cell has no arc gets none.
            let mut s = NAN_ARR;
            for el in El::ALL {
                for rf in Rf::ALL {
                    if let Some((_, slew)) = port_start(env, v as usize, el, rf) {
                        s[el.idx()][rf.idx()] = slew;
                    }
                }
            }
            return s;
        }
        if let Some(Ideal { clocks: cv, .. }) = &self.ideal {
            let mut s = NAN_ARR;
            let mut scratch = VOut::new();
            for (u, rec, pin_edge) in edge_arcs(env, v as usize) {
                if env.clk.pins_at(u).is_empty() {
                    continue;
                }
                for el in El::ALL {
                    let (s_in, _) = cv.clock_slew(u, el, pin_edge);
                    for &out_rf in out_edges(rec.sense, pin_edge) {
                        if let Some(r) =
                            eval_cell(env, rec, v as usize, s_in, el, out_rf, &mut scratch)
                        {
                            merge_into(el, &mut s[el.idx()][out_rf.idx()], r.slew);
                        }
                    }
                }
            }
            if s.iter().flatten().any(|x| !x.is_nan()) {
                fallbacks.extend(scratch.fallbacks);
                return s;
            }
        }
        [[0.0; 2]; 2]
    }

    /// The input slew of a driver at vertex `w` for the waveform of its sinks, as the walk reads
    /// it: the slew of a member of `st`, and behind a clock-to-output arc, in the walk of the
    /// ideal clocks, the slew of the clock pin.
    fn in_slew(
        &self,
        st: Store<'_>,
        generation: u32,
        (kind, w, el, rf): (InKind, usize, El, Rf),
    ) -> f64 {
        let w = VertexId(u32::try_from(w).unwrap_or(NONE));
        match (kind, &self.ideal) {
            (InKind::Clock, Some(i)) => i.clocks.clock_slew(w, el, rf).0,
            _ => self
                .slew_at(st, w, generation)
                .map_or(f64::NAN, |s| s[el.idx()][rf.idx()]),
        }
    }

    /// The entries of vertex `v` for the clocks of `generation`, reading the lower levels of
    /// `st`.
    #[allow(
        clippy::too_many_lines,
        reason = "the arcs into the vertex, then the entries"
    )]
    fn vertex(&self, st: Store<'_>, v: u32, generation: u32) -> VClock {
        let env = self.env;
        let g = env.graph;
        let clk = env.clk;
        let vid = VertexId(v);
        let vi = v as usize;
        let mut out = VClock::default();
        let mut scratch = VOut::new();
        // The delays of the arcs from members of this generation, by `[el][in][out]`, with the
        // vertex `u` they come from; and the slew of the vertex.
        let mut arcs: Vec<(VertexId, [[[f64; 2]; 2]; 2])> = Vec::new();
        let mut slew = NAN_ARR;
        for &a in g.fanin.row(vi) {
            let ai = a.0 as usize;
            if g.arcs.disabled[ai] || g.arcs.cut[ai] {
                continue;
            }
            let u = g.arcs.from[ai];
            let Some(us) = self.slew_at(st, VertexId(u), generation) else {
                continue;
            };
            // An arc of an ideal data network (`set_ideal_network`) has no delay, as in the data
            // pass.
            let free = self.ideal.is_some() && ideal_arc(env, u as usize, vi);
            let mut ad = [[[f64::NAN; 2]; 2]; 2];
            match g.arcs.kind[ai] {
                ArcKind::Check(_) => continue,
                ArcKind::Net(n) => {
                    let sinks = g.nets.sinks.row(n.0 as usize);
                    let Ok(sink) = sinks.binary_search_by_key(&g.key(v), |&s| g.key(s)) else {
                        continue;
                    };
                    for el in El::ALL {
                        for rf in Rf::ALL {
                            let s_in = us[el.idx()][rf.idx()];
                            if !s_in.is_finite() {
                                continue;
                            }
                            let (d, s, fb) = if free {
                                (0.0, 0.0, None)
                            } else {
                                net_eval(
                                    self.net_env(),
                                    n.0,
                                    sink,
                                    u as usize,
                                    vi,
                                    el,
                                    rf,
                                    s_in,
                                    &|kind, w, el, rf| {
                                        self.in_slew(st, generation, (kind, w, el, rf))
                                    },
                                )
                            };
                            ad[el.idx()][rf.idx()][rf.idx()] = d;
                            merge_into(el, &mut slew[el.idx()][rf.idx()], s);
                            if let Some(f) = fb {
                                out.found.fallbacks.push((f, n.0, None));
                            }
                        }
                    }
                }
                ArcKind::Cell(m) => {
                    let Some(rec) = env.rec(m) else { continue };
                    if rec.kind != LibArcKind::Combinational {
                        continue;
                    }
                    for el in El::ALL {
                        for in_rf in Rf::ALL {
                            let s_in = us[el.idx()][in_rf.idx()];
                            if !s_in.is_finite() {
                                continue;
                            }
                            for &out_rf in out_edges(rec.sense, in_rf) {
                                let r = if free {
                                    Some(ArcOut {
                                        delay: 0.0,
                                        slew: 0.0,
                                    })
                                } else {
                                    let env = self.out_env(vid);
                                    eval_cell(env, rec, vi, s_in, el, out_rf, &mut scratch)
                                };
                                let Some(r) = r else {
                                    continue;
                                };
                                ad[el.idx()][in_rf.idx()][out_rf.idx()] = r.delay;
                                merge_into(el, &mut slew[el.idx()][out_rf.idx()], r.slew);
                            }
                        }
                    }
                }
            }
            arcs.push((VertexId(u), ad));
        }
        out.found.fallbacks.extend(scratch.fallbacks);
        let mut at_source: VFallbacks = Vec::new();
        // The latency of one entry `(v, c, pol)` over the arcs, and whether a propagated entry
        // reaches it.
        let mut entry = |c: ClockId, pol: Rf| -> (bool, Arr, Arr) {
            let i = c.0 as usize;
            if env.res.clocks[i].sources.contains(&vid) {
                let prop = self.modes.clock[i] || self.modes.at_pin(vid);
                let s = self.source_slew(v, c, &mut at_source);
                return (prop, [[0.0; 2]; 2], s);
            }
            let mut lat = NAN_ARR;
            let mut prop_in = false;
            for (u, ad) in &arcs {
                for iu in range_at(st.list, *u) {
                    let (_, cu, pol_u) = st.list[iu];
                    if cu != c {
                        continue;
                    }
                    prop_in |= st.prop.get(iu) == Some(&true);
                    for el in El::ALL {
                        for pin_rf in Rf::ALL {
                            let src = pol_edge(pol, pin_rf);
                            let in_rf = pol_edge(pol_u, src);
                            let d = ad[el.idx()][in_rf.idx()][pin_rf.idx()];
                            let x = st.lat[iu][el.idx()][in_rf.idx()];
                            if d.is_finite() && x.is_finite() {
                                merge_into(el, &mut lat[el.idx()][pin_rf.idx()], x + d);
                            }
                        }
                    }
                }
            }
            // A propagated pin makes the clock propagated from there on, with its delay from
            // the source: the part before the pin is timed too, only its entries stay ideal.
            let prop = self.modes.clock[i] || prop_in || self.modes.at_pin(vid);
            (prop, lat, slew)
        };
        for i in range_at(st.list, vid) {
            let (_, c, pol) = st.list[i];
            if self.ours(c, generation) {
                let (p, l, s) = entry(c, pol);
                out.entries.push((i, p, l, s));
            }
        }
        for i in range_at(&clk.starts, vid) {
            let (_, c, pol) = clk.starts[i];
            if self.ours(c, generation) {
                let (p, l, s) = entry(c, pol);
                out.starts.push((i, p, l, s));
            }
        }
        out.found.fallbacks.extend(at_source);
        if !clk.is_member(vid) && self.ideal.is_none() {
            // The data pass computes a start behind a propagated member itself and counts what
            // it finds.
            out.found = Found::default();
        }
        out
    }

    /// [`Pass::vertex`] for the vertices `verts` of one level, in parallel, in their order.
    fn level(&self, st: Store<'_>, verts: &[u32], generation: u32, grain: usize) -> Vec<VClock> {
        let mut outs: Vec<VClock> = vec![VClock::default(); verts.len()];
        for_chunks_mut(&mut outs, grain, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                *o = self.vertex(st, verts[start + k], generation);
            }
        });
        outs
    }
}

/// The enabled clock-to-output arcs into vertex `v`: the clock pin, the arc and the edge of the
/// clock pin that it times.
fn edge_arcs<'a>(
    env: &'a Env<'_>,
    v: usize,
) -> impl Iterator<Item = (VertexId, &'a ArcRec, Rf)> + 'a {
    let g = env.graph;
    g.fanin.row(v).iter().filter_map(move |a| {
        let ai = a.0 as usize;
        if g.arcs.disabled[ai] || !g.arcs.cut[ai] {
            return None;
        }
        let ArcKind::Cell(m) = g.arcs.kind[ai] else {
            return None;
        };
        let rec = env.rec(m)?;
        let pin_edge = match rec.kind {
            LibArcKind::RisingEdge => Rf::Rise,
            LibArcKind::FallingEdge => Rf::Fall,
            _ => return None,
        };
        Some((VertexId(g.arcs.from[ai]), rec, pin_edge))
    })
}

/// The generation of each clock: 0 for a clock that is not generated or has no master, the
/// generation of its master plus 1 otherwise.
fn generations(res: &Resolved) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::with_capacity(res.clocks.len());
    for (i, c) in res.clocks.iter().enumerate() {
        let gen_of = c
            .generated
            .as_ref()
            .and_then(|g| g.master)
            .filter(|m| (m.0 as usize) < i)
            .map_or(0, |m| out[m.0 as usize] + 1);
        out.push(gen_of);
    }
    out
}

/// The insertion and the slews at the pins of the generated clocks of `generation`, from the
/// values of their masters in `ct`: at a pin of the master's network its latency and slew
/// there; at a register output the master's latency and slew at the clock pin plus the
/// clock-to-output arc (`fwd::eval_cell`, the code of the data pass). The insertion is set
/// only when the master is propagated at every such pin; it is merged over the pins (late the
/// largest, early the smallest).
fn seed_generated(
    env: &Env<'_>,
    involved: &[bool],
    gens: &[u32],
    generation: u32,
    ct: &mut ClockTimes,
    seeds: &mut BTreeMap<(u32, u32), Arr>,
) {
    let clk = env.clk;
    for (ci, c) in env.res.clocks.iter().enumerate() {
        if gens[ci] != generation {
            continue;
        }
        // A generated clock whose master the pass times, propagated or not itself.
        let Some(m) = c.generated.as_ref().and_then(|s| s.master) else {
            continue;
        };
        if !involved[m.0 as usize] {
            continue;
        }
        let mut ins = NAN_ARR;
        let mut all_prop = true;
        let mut any = false;
        for &v in &c.sources {
            let mut slew = NAN_ARR;
            let mut found = false;
            let mut scratch = VOut::new();
            let mut arcs = Found::default();
            for i in range_at(&clk.reach, v) {
                let (_, cm, _) = clk.reach[i];
                if cm != m || ct.slew[i].iter().flatten().all(|x| x.is_nan()) {
                    continue;
                }
                found = true;
                all_prop &= ct.prop[i];
                for el in El::ALL {
                    for rf in Rf::ALL {
                        merge_into(
                            el,
                            &mut ins[el.idx()][rf.idx()],
                            ct.lat[i][el.idx()][rf.idx()],
                        );
                        merge_into(
                            el,
                            &mut slew[el.idx()][rf.idx()],
                            ct.slew[i][el.idx()][rf.idx()],
                        );
                    }
                }
            }
            for (u, rec, pin_edge) in edge_arcs(env, v.0 as usize) {
                for i in range_at(&clk.reach, u) {
                    let (_, cm, _) = clk.reach[i];
                    if cm != m || ct.slew[i].iter().flatten().all(|x| x.is_nan()) {
                        continue;
                    }
                    found = true;
                    all_prop &= ct.prop[i];
                    for el in El::ALL {
                        let s_in = ct.slew[i][el.idx()][pin_edge.idx()];
                        let at = ct.lat[i][el.idx()][pin_edge.idx()];
                        if !s_in.is_finite() {
                            continue;
                        }
                        for &out_rf in out_edges(rec.sense, pin_edge) {
                            let Some(r) =
                                eval_cell(env, rec, v.0 as usize, s_in, el, out_rf, &mut scratch)
                            else {
                                continue;
                            };
                            merge_into(el, &mut ins[el.idx()][out_rf.idx()], at + r.delay);
                            merge_into(el, &mut slew[el.idx()][out_rf.idx()], r.slew);
                        }
                    }
                }
            }
            arcs.fallbacks = scratch.fallbacks;
            ct.record(v.0, arcs);
            if found {
                any = true;
                seeds.insert((u32::try_from(ci).unwrap_or(NONE), v.0), slew);
            }
        }
        // An edge with no arc keeps no value (NaN): it gets no arrival, as an arc without a
        // table gives none.
        if any && all_prop {
            ct.insertion[ci] = Some(ins);
        }
    }
}

/// The clock pre-pass: the propagated latency and slew of every entry of `env.clk.reach` and
/// `env.clk.starts` of the clocks that `modes` makes propagated (or that reach a propagated
/// pin), level by level, and of every entry of `env.clk.starts` of the other clocks
/// (`time_starts`; see the module comment). Empty values when every clock is ideal and none
/// starts as data. One charge of `job` per level with its vertices.
///
/// Memory: the arrays of [`ClockTimes`] and, for one level, one record per vertex.
///
/// # Errors
/// `KRN0002` or `KRN0003` from the job.
pub fn pre_pass(
    env: &Env<'_>,
    modes: &ClockModes,
    grain: usize,
    job: &Job,
) -> Result<ClockTimes, Diagnostic> {
    let clk = env.clk;
    let g = env.graph;
    let involved = modes.involved(clk);
    let nc = env.res.clocks.len();
    let mut ct = ClockTimes {
        st_lat: vec![NAN_ARR; clk.starts.len()],
        st_slew: vec![NAN_ARR; clk.starts.len()],
        st_prop: vec![false; clk.starts.len()],
        insertion: vec![None; nc],
        prop_clock: modes.clock.clone(),
        ..ClockTimes::default()
    };
    if !involved.iter().any(|&b| b) {
        time_starts(env, modes, &BTreeMap::new(), grain, job, &mut ct)?;
        return Ok(ct);
    }
    ct.lat = vec![NAN_ARR; clk.reach.len()];
    ct.slew = vec![NAN_ARR; clk.reach.len()];
    ct.prop = vec![false; clk.reach.len()];
    let gens = generations(env.res);
    // The vertices of the pass by generation, level and source pin.
    let mut work: Vec<(u32, (u32, crate::source::SrcPin, bool), u32)> = clk
        .reach
        .iter()
        .chain(&clk.starts)
        .filter(|e| involved[e.1.0 as usize])
        .map(|e| (gens[e.1.0 as usize], g.key(e.0.0), e.0.0))
        .collect();
    work.sort_unstable();
    work.dedup();
    let mut seeds: BTreeMap<(u32, u32), Arr> = BTreeMap::new();
    // The generations seeded so far: a generation is seeded before its first vertex, and the
    // ones with no vertex of their own (generated clocks that are ideal) at the end.
    let mut seeded: u32 = 0;
    let last_gen = gens.iter().copied().max().unwrap_or(0);
    let mut at = 0;
    while at < work.len() {
        let (generation, (level, _, _), _) = work[at];
        let end = at + work[at..].partition_point(|w| w.0 == generation && w.1.0 == level);
        while seeded < generation {
            seeded += 1;
            seed_generated(env, &involved, &gens, seeded, &mut ct, &mut seeds);
        }
        let verts: Vec<u32> = work[at..end].iter().map(|w| w.2).collect();
        job.charge(verts.len() as u64)?;
        let pass = Pass {
            env,
            modes,
            involved: &involved,
            generation: &gens,
            seeds: &seeds,
            ideal: None,
        };
        let st = Store {
            list: &clk.reach,
            lat: &ct.lat,
            slew: &ct.slew,
            prop: &ct.prop,
        };
        let outs = pass.level(st, &verts, generation, grain);
        // The barrier: the values in the order of the level.
        for (k, o) in outs.into_iter().enumerate() {
            for (i, p, l, s) in o.entries {
                ct.lat[i] = l;
                ct.slew[i] = s;
                ct.prop[i] = p;
            }
            for (i, p, l, s) in o.starts {
                ct.st_lat[i] = l;
                ct.st_slew[i] = s;
                ct.st_prop[i] = p;
            }
            if o.found != Found::default() {
                let f = ct.found.entry(verts[k]).or_default();
                f.fallbacks.extend(o.found.fallbacks);
            }
        }
        at = end;
    }
    while seeded < last_gen {
        seeded += 1;
        seed_generated(env, &involved, &gens, seeded, &mut ct, &mut seeds);
    }
    time_starts(env, modes, &seeds, grain, job, &mut ct)?;
    Ok(ct)
}

/// The delay and slew of every entry of `env.clk.starts` that `ct` has no propagated value for,
/// over the members on the way there (`ClockNet::to_data`) of the clocks that are not propagated
/// from their sources, level by level as [`pre_pass`]. The clocks run together: none reads the
/// delay of another, since a generated clock counts from its own pins. The values at the members
/// are dropped at the end. Nothing is done when there is no such entry.
///
/// Memory: 64 bytes per entry of `to_data` while it runs.
///
/// # Errors
/// `KRN0002` or `KRN0003` from the job.
fn time_starts(
    env: &Env<'_>,
    modes: &ClockModes,
    seeds: &BTreeMap<(u32, u32), Arr>,
    grain: usize,
    job: &Job,
    ct: &mut ClockTimes,
) -> Result<(), Diagnostic> {
    let (clk, g) = (env.clk, env.graph);
    let mut work: Vec<((u32, crate::source::SrcPin, bool), u32)> = (clk.starts.iter())
        .zip(&ct.st_prop)
        .filter(|&(e, &prop)| !prop && modes.ideal(e.1))
        .map(|(e, _)| (g.key(e.0.0), e.0.0))
        .collect();
    if work.is_empty() {
        return Ok(());
    }
    work.extend(
        (clk.to_data.iter())
            .filter(|e| modes.ideal(e.1))
            .map(|e| (g.key(e.0.0), e.0.0)),
    );
    work.sort_unstable();
    work.dedup();
    let nc = env.res.clocks.len();
    let ours: Vec<bool> = modes.clock.iter().map(|&p| !p).collect();
    let one_generation = vec![0; nc];
    let mut lat = vec![NAN_ARR; clk.to_data.len()];
    let mut slew = vec![NAN_ARR; clk.to_data.len()];
    for level in work.chunk_by(|a, b| a.0.0 == b.0.0) {
        let verts: Vec<u32> = level.iter().map(|w| w.1).collect();
        job.charge(verts.len() as u64)?;
        let pass = Pass {
            env,
            modes,
            involved: &ours,
            generation: &one_generation,
            seeds,
            ideal: Some(Ideal {
                clocks: ClockView {
                    res: env.res,
                    clk,
                    ct,
                },
                lumped: Env { wire: None, ..*env },
            }),
        };
        let st = Store {
            list: &clk.to_data,
            lat: &lat,
            slew: &slew,
            prop: &[],
        };
        let found = pass.level(st, &verts, 0, grain);
        for (&v, o) in verts.iter().zip(found) {
            for (i, _, l, s) in o.entries {
                lat[i] = l;
                slew[i] = s;
            }
            for (i, _, l, s) in o.starts {
                if !ct.st_prop[i] {
                    ct.st_lat[i] = l;
                    ct.st_slew[i] = s;
                }
            }
            ct.record(v, o.found);
        }
    }
    Ok(())
}

/// The nets the pre-pass reads a wire model of, ascending: those driven by a pin of
/// `ClockNet::propagated`, and the data nets driven by a pin where an ideal clock starts as data.
/// No other net is read:
/// the load of a member comes from the sinks of its own net, whatever they are, and no clock
/// value depends on a data net. One test of a bit per net, in parallel in units of [`GRAIN`]
/// nets, then a concatenation of the units in net order.
///
/// # Errors
/// `KRN0002` or `KRN0003` from the parallel map.
pub fn network_nets(g: &Graph, clk: &ClockNet) -> Result<Vec<u32>, Diagnostic> {
    let nn = u32::try_from(g.nets.driver.len()).unwrap_or(NONE);
    let grain = u32::try_from(GRAIN).unwrap_or(NONE);
    let units: Vec<u32> = (0..nn).step_by(GRAIN).collect();
    let picked = try_map(&units, |_, &lo| {
        Ok((lo..nn.min(lo.saturating_add(grain)))
            .filter(|&n| {
                let d = g.nets.driver[n as usize];
                let v = VertexId(d);
                d != NONE && (clk.is_propagated(v) || (clk.is_timed(v) && !clk.is_member(v)))
            })
            .collect::<Vec<u32>>())
    })?;
    Ok(picked.concat())
}

/// The note of the clock modes at a build: `TIM0288` for a propagated clock defined on a pin
/// that is not a port and not seeded by a master the pass times (its slew there is 0, the
/// slew of an ideal clock), in clock order.
#[must_use]
pub fn mode_notes(
    res: &Resolved,
    clk: &ClockNet,
    modes: &ClockModes,
    kinds: &[PinKind],
    names: &dyn crate::source::Names,
    g: &crate::graph::Graph,
) -> Vec<Diagnostic> {
    use crate::codes::PROPAGATED_PIN_SOURCE;
    let mut out = Vec::new();
    let involved = modes.involved(clk);
    for (i, c) in res.clocks.iter().enumerate() {
        // A generated clock whose master the pass times is seeded with the master's slew.
        let seeded = c
            .generated
            .as_ref()
            .and_then(|g| g.master)
            .is_some_and(|m| involved.get(m.0 as usize).copied().unwrap_or(false));
        if !modes.clock.get(i).copied().unwrap_or(false) || seeded {
            continue;
        }
        for &v in &c.sources {
            if !matches!(kinds[v.0 as usize], PinKind::InPort | PinKind::InOutPort) {
                out.push(Diagnostic::new(
                    PROPAGATED_PIN_SOURCE,
                    format!(
                        "propagated clock `{}` is defined on pin `{}`, which is not a port: its \
                         slew there is 0, the slew of an ideal clock, and its propagated delay \
                         counts from there",
                        c.name,
                        names.pin(g.vertex_src[v.0 as usize])
                    ),
                ));
            }
        }
    }
    // A reference pin of an I/O delay that its clock does not reach, once for each pair.
    let mut seen = std::collections::BTreeSet::new();
    for d in &res.io_delays {
        let Some(pin) = d.ref_pin else { continue };
        let reached = Rf::ALL
            .iter()
            .any(|&pol| clk.reach.binary_search(&(pin, d.clock, pol)).is_ok());
        if !reached && seen.insert((pin, d.clock)) {
            out.push(Diagnostic::new(
                crate::codes::REF_PIN_OFF_CLOCK,
                format!(
                    "the reference pin `{}` of an I/O delay is not on the network of clock \
                     `{}`, so the clock has no arrival there; the delay is relative to the \
                     ideal arrival (the source latency, and for an output delay also the \
                     latency of the constraints at the pin)",
                    names.pin(g.vertex_src[pin.0 as usize]),
                    res.clocks[d.clock.0 as usize].name
                ),
            ));
        }
    }
    out
}

/// The notes of the latencies of the constraints that the values of the pre-pass `ct` make
/// void, read from the values themselves so a note is raised exactly where a latency is not
/// used: `TIM0286` for a network latency on a propagated clock, or on a pin whose every entry
/// of the named clocks is propagated (behind a propagated pin too), and `TIM0287` for the
/// source latency of a generated clock that takes the propagated delay of its master. In the
/// order of the commands, then of the clocks.
#[must_use]
pub fn value_notes(
    res: &Resolved,
    clk: &ClockNet,
    ct: &ClockTimes,
    names: &dyn crate::source::Names,
    g: &crate::graph::Graph,
) -> Vec<Diagnostic> {
    use crate::codes::{GEN_SOURCE_LATENCY_VOID, NETWORK_LATENCY_VOID};
    let mut out = Vec::new();
    let clock_name = |c: ClockId| res.clocks[c.0 as usize].name.clone();
    let pin_name = |v: VertexId| names.pin(g.vertex_src[v.0 as usize]);
    let mut seen: Vec<(Target, Option<ClockId>)> = Vec::new();
    for l in &res.latency {
        if l.source || seen.contains(&(l.target, l.clock)) {
            continue;
        }
        let void = match l.target {
            Target::Clock(c) => ct.prop_clock.get(c.0 as usize) == Some(&true),
            Target::Pin(v) => {
                let r = range_at(&clk.reach, v);
                let mut hits = clk.reach[r.clone()]
                    .iter()
                    .zip(r)
                    .filter(|(e, _)| l.clock.is_none_or(|k| k == e.1))
                    .peekable();
                hits.peek().is_some() && !ct.prop.is_empty() && hits.all(|(_, i)| ct.prop[i])
            }
        };
        if !void {
            continue;
        }
        seen.push((l.target, l.clock));
        let what = match l.target {
            Target::Clock(k) => format!("clock `{}`", clock_name(k)),
            Target::Pin(v) => match l.clock {
                Some(k) => format!("pin `{}` for clock `{}`", pin_name(v), clock_name(k)),
                None => format!("pin `{}`", pin_name(v)),
            },
        };
        out.push(Diagnostic::new(
            NETWORK_LATENCY_VOID,
            format!(
                "the network latency of `set_clock_latency` on {what} is ignored: the clock is \
                 propagated there and its propagated delay takes the place of the network latency"
            ),
        ));
    }
    for (i, ins) in ct.insertion.iter().enumerate() {
        let id = ClockId(u32::try_from(i).unwrap_or(NONE));
        if ins.is_some() && has_own_source_latency(res, id) {
            out.push(Diagnostic::new(
                GEN_SOURCE_LATENCY_VOID,
                format!(
                    "the source latency of `set_clock_latency -source` on generated clock `{}` \
                     is ignored: its master is propagated, and the propagated delay of the \
                     master to the pins of the generated clock takes its place",
                    clock_name(id)
                ),
            ));
        }
    }
    out
}
