//! The clock network: the pins a clock reaches from its sources.
//!
//! The pass runs after [`resolve`](super::resolve). From each source of each clock it follows
//! net connections and the combinational arcs of cells (buffers, inverters, gates, muxes and the
//! clock to gated clock arc of a clock gate) to the clock pins of registers, latches and clock
//! gates.
//! The network is ideal (spec section 4): the arrival of a clock at a register is the edge time
//! plus the latency the constraints give, not a propagated delay. Every pin the trace passes
//! is a member of the network and carries no data arrival.
//!
//! The polarity of a clock at a pin is [`Rf::Rise`] when a rising edge at the source is a
//! rising edge at the pin and [`Rf::Fall`] when the path inverts it. A non-unate arc gives both
//! (`TIM0276`). The trace follows nets and every combinational arc that is not cut (the data
//! to output arc of a latch is cut). At any other pin (a data pin, an asynchronous pin, an
//! output port) the clock stops being a clock: the pin is a start of the clock as data
//! (`TIM0274`, except at an output port). The other inputs of a cell that the clock passes,
//! outside the network, gate the clock; their clock gating checks are not done (`TIM0514`).
//!
//! The clocks are traced one at a time in clock order. A generated clock finds its master
//! among the clocks before it (those that reach its source pins) and takes its period and
//! edges from it before it is traced from its own pins (BC09 section 7.3). A clock stops at a
//! pin that another clock is defined on: the clocks of that pin are the ones defined there.
//! See the design page `timing-graph`, section "Clock network".

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_db::constraints::SenseKind;
use sc_db::library::ArcKind as LibArcKind;
use sc_db::library::Sense;

use super::{Clock, Exact, GenSpec, Resolved};
use crate::checks::{exact, to_ps};
use crate::codes::{
    CLOCK_AT_DATA, CLOCK_MULTI_PULSE, CLOCK_NON_UNATE, CLOCK_WAVEFORM_BAD, GATING_NOT_CHECKED,
    GEN_MASTER_UNCLEAR, GEN_SOURCE_BOTH, GEN_SOURCE_OPPOSITE, GEN_SOURCE_UNREACHED, GEN_TOO_FINE,
    INVARIANT,
};
use crate::delay::{ArcModel, PackedLib};
use crate::graph::{ArcKind, Graph, NONE};
use crate::source::{Names, PinKind};
use crate::types::{ArcId, ClockId, Rf, VertexId};

/// How many names a folded note lists.
const NAMED: usize = 3;

/// A set of vertices.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BitSet {
    words: Vec<u64>,
}

impl BitSet {
    /// A set for `n` vertices, empty.
    #[must_use]
    pub fn new(n: usize) -> Self {
        BitSet {
            words: vec![0; n.div_ceil(64)],
        }
    }

    /// The set of the vertices `v < n` for which `has(v)` holds, made in parallel, a word per
    /// writer.
    #[must_use]
    pub fn from_fn(n: usize, has: impl Fn(usize) -> bool + Sync) -> Self {
        let mut words = vec![0_u64; n.div_ceil(64)];
        sc_kernel::for_chunks_mut(&mut words, sc_kernel::GRAIN / 64, |start, chunk| {
            for (k, w) in chunk.iter_mut().enumerate() {
                let base = (start + k) * 64;
                for b in 0..64.min(n - base) {
                    if has(base + b) {
                        *w |= 1 << b;
                    }
                }
            }
        });
        BitSet { words }
    }

    /// Adds vertex `v`.
    pub fn insert(&mut self, v: VertexId) {
        self.words[v.0 as usize / 64] |= 1 << (v.0 % 64);
    }

    /// Grows the set to hold `n` vertices; the new ones are not in it.
    pub fn ensure(&mut self, n: usize) {
        if self.words.len() < n.div_ceil(64) {
            self.words.resize(n.div_ceil(64), 0);
        }
    }

    /// Takes vertex `v` out of the set.
    pub fn remove(&mut self, v: VertexId) {
        if let Some(w) = self.words.get_mut(v.0 as usize / 64) {
            *w &= !(1 << (v.0 % 64));
        }
    }

    /// Whether the set holds `v`.
    #[must_use]
    pub fn contains(&self, v: VertexId) -> bool {
        self.words
            .get(v.0 as usize / 64)
            .is_some_and(|w| w >> (v.0 % 64) & 1 == 1)
    }

    /// The number of vertices in the set.
    #[must_use]
    pub fn count(&self) -> usize {
        self.words.iter().map(|w| w.count_ones() as usize).sum()
    }

    /// Whether the two sets hold the same vertices, whatever number of vertices each was
    /// made for.
    #[must_use]
    pub fn same(&self, other: &BitSet) -> bool {
        let n = self.words.len().max(other.words.len());
        (0..n).all(|i| {
            self.words.get(i).copied().unwrap_or(0) == other.words.get(i).copied().unwrap_or(0)
        })
    }
}

/// The clock network of a design.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClockNet {
    /// The clock pins of registers, latches and clock gates, with the clock and the polarity at
    /// the pin, sorted by `(vertex, clock, polarity)`.
    pub pins: Vec<(VertexId, ClockId, Rf)>,
    /// Every vertex the trace passed, the sources and the clock pins among them. Members are
    /// left out of data paths.
    pub members: BitSet,
    /// The pins where a clock stops being a clock: a pin that is not a clock pin and leads to
    /// none, such as a data pin, a pin with a check, the input of a gate that leads to no clock
    /// pin, or an output port. The clock is data from there: it launches at the ideal arrival
    /// of the clock. Sorted like `pins`, with the same polarity.
    pub starts: Vec<(VertexId, ClockId, Rf)>,
    /// Every member with the clock and the polarity that reach it, sorted like `pins`.
    pub reach: Vec<(VertexId, ClockId, Rf)>,
    /// The members that also carry data: the members of the network of a generated clock on
    /// register outputs between its pins and its first clock pins (its pins and the buffers
    /// between), which carry the data that the register launches with its master.
    pub launches: BitSet,
    /// The vertices of the ideal data networks of `set_ideal_network` (module `cons::ideal`).
    /// An arc with both ends in the set has delay 0 and slew 0, and its net has no wire model;
    /// a net with an ideal driver must be skipped by design-rule checks and by the cap of
    /// high-fanout nets (neither exists in the timer yet; they call `in_ideal_net`).
    pub ideal_net: BitSet,
    /// The members of the network of the clocks the clock pre-pass times
    /// (`prop::clock::ClockModes::members`): their nets have a wire model. Set by the timer
    /// after the trace; empty when every clock is ideal.
    pub propagated: BitSet,
}

impl ClockNet {
    /// Whether `v` is a pin of an ideal data network.
    #[must_use]
    pub fn in_ideal_net(&self, v: VertexId) -> bool {
        self.ideal_net.contains(v)
    }

    /// Whether the two networks are the same, whatever number of vertices each was traced
    /// on.
    #[must_use]
    pub fn same(&self, other: &ClockNet) -> bool {
        self.pins == other.pins
            && self.starts == other.starts
            && self.reach == other.reach
            && self.members.same(&other.members)
            && self.launches.same(&other.launches)
            && self.ideal_net.same(&other.ideal_net)
    }

    /// The `(vertex, clock, polarity)` entries at clock pin `v`.
    #[must_use]
    pub fn pins_at(&self, v: VertexId) -> &[(VertexId, ClockId, Rf)] {
        let lo = self.pins.partition_point(|p| p.0 < v);
        let hi = self.pins.partition_point(|p| p.0 <= v);
        &self.pins[lo..hi]
    }

    /// The `(vertex, clock, polarity)` entries of the clocks that reach member `v`.
    #[must_use]
    pub fn reach_at(&self, v: VertexId) -> &[(VertexId, ClockId, Rf)] {
        let lo = self.reach.partition_point(|p| p.0 < v);
        let hi = self.reach.partition_point(|p| p.0 <= v);
        &self.reach[lo..hi]
    }

    /// The `(vertex, clock, polarity)` entries where a clock starts as data at `v`.
    #[must_use]
    pub fn starts_at(&self, v: VertexId) -> &[(VertexId, ClockId, Rf)] {
        let lo = self.starts.partition_point(|p| p.0 < v);
        let hi = self.starts.partition_point(|p| p.0 <= v);
        &self.starts[lo..hi]
    }

    /// Whether `v` is a member of the network.
    #[must_use]
    pub fn is_member(&self, v: VertexId) -> bool {
        self.members.contains(v)
    }

    /// Whether `v` is a member of the network of a clock the clock pre-pass times, so its
    /// net has a wire model.
    #[must_use]
    pub fn is_propagated(&self, v: VertexId) -> bool {
        self.propagated.contains(v)
    }

    /// Whether `v` is a member of the network that carries no data arrival: every member but
    /// the [`ClockNet::launches`].
    #[must_use]
    pub fn is_ideal(&self, v: VertexId) -> bool {
        self.members.contains(v) && !self.launches.contains(v)
    }
}

/// The checks on the clocks themselves: the period is a positive finite number and the waveform
/// holds two finite edge times in strictly increasing order.
///
/// One `TIM0277` per clock that fails, naming the clock and the fault; `TIM0278` for a
/// waveform with more than two edges.
#[must_use]
pub fn check_waveforms(res: &Resolved) -> Vec<Diagnostic> {
    let mut out = Vec::new();
    for c in &res.clocks {
        if c.edges.len() > 2
            && c.edges.len() % 2 == 0
            && c.edges.iter().all(|e| e.is_finite())
            && c.edges.windows(2).all(|w| w[0] < w[1])
        {
            out.push(Diagnostic::new(
                CLOCK_MULTI_PULSE,
                format!(
                    "clock `{}`: its waveform has {} edges; the timer supports one rising and \
                     one falling edge per period",
                    c.name,
                    c.edges.len()
                ),
            ));
            continue;
        }
        let fault = if !(c.period.is_finite() && c.period > 0.0) {
            Some(format!(
                "its period is {} ps, not a positive number",
                c.period
            ))
        } else if c.edges.is_empty() || c.edges.len() % 2 != 0 {
            Some(format!(
                "its waveform has {} edges, not a positive even number",
                c.edges.len()
            ))
        } else if c.edges.iter().any(|e| !e.is_finite()) {
            Some("its waveform has an edge time that is not finite".to_owned())
        } else if c.edges.windows(2).any(|w| w[0] >= w[1]) {
            Some("its waveform edges are not in strictly increasing order".to_owned())
        } else if c.edges[c.edges.len() - 1] >= c.edges[0] + c.period {
            Some(
                "its waveform does not fit one period: the last edge is at or beyond the \
                 first edge plus the period, so one pulse has no width"
                    .to_owned(),
            )
        } else {
            None
        };
        if let Some(f) = fault {
            out.push(Diagnostic::new(
                CLOCK_WAVEFORM_BAD,
                format!("clock `{}`: {f}", c.name),
            ));
        }
    }
    out
}

/// What the trace finds at a vertex.
#[derive(Default)]
struct Roles {
    /// The vertex is the clock pin of a register, latch or clock gate.
    clock_pin: bool,
    /// A net arc or a combinational arc that is not cut leaves the vertex.
    passes: bool,
    /// Something else is behind the vertex: a check, a cut arc, an asynchronous or three-state
    /// arc.
    stops: bool,
}

pub(super) fn lib_kind(g: &Graph, lib: &PackedLib, m: u32) -> Option<(LibArcKind, Sense, u32)> {
    match g.models[m as usize] {
        ArcModel::Lib(a) => {
            let r = &lib.arcs[a as usize];
            Some((r.kind, r.sense, a))
        }
        ArcModel::Line { .. } | ArcModel::Through(_) => None,
    }
}

/// Whether the combinational arc `a` is a repeater or a clock gate (`Master::clock_pass`) or the
/// only combinational arc of its cell (a latch from D to Q, a three-state buffer): no gate.
fn transparent(lib: &PackedLib, a: u32) -> bool {
    let cell = lib.cell_of_arc(a);
    let one = |r: &&crate::delay::ArcRec| r.kind == LibArcKind::Combinational;
    lib.arcs[a as usize].clock_pass.is_some()
        || lib.arcs[cell.arcs.start as usize..cell.arcs.end as usize]
            .iter()
            .filter(one)
            .count()
            == 1
}

/// Traces every clock of `res` through `g`, and makes the period and the edges of each
/// generated clock. `kinds` is the kind of the pin of each vertex.
///
/// A clock goes through nets and the combinational arcs of cells. At any other pin it stops
/// being a clock and starts as data (see [`ClockNet::starts`]). At a pin that another clock
/// is defined on (a source of `create_clock` or a pin of `create_generated_clock`) it stops.
///
/// The diagnostics are the errors of the generated clocks (`TIM0001`, `TIM0270`, `TIM0271`,
/// `TIM0279`, `TIM0280`, `TIM0281`), `TIM0274` (one per pin where a clock starts as data that
/// is not an output port, in vertex order), one folded `TIM0276` for the non-unate arcs of
/// the network and one folded `TIM0514` for the pins that gate a clock. The waveforms of the clocks are checked after it (`check_waveforms`, `TIM0277`
/// and `TIM0278`). Everything is visited in clock and vertex order, so the
/// result does not depend on anything but the design.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one walk with the roles of a pin and the notes"
)]
pub fn trace(
    g: &Graph,
    lib: &PackedLib,
    res: &mut Resolved,
    names: &dyn Names,
    kinds: &[PinKind],
) -> (ClockNet, Vec<Diagnostic>) {
    let n = g.vertices();
    let mut main = Found::new(n);
    let mut diags = Vec::new();
    // The clocks defined on each vertex: another clock stops there.
    let mut defined: BTreeMap<u32, Vec<ClockId>> = BTreeMap::new();
    for &(v, c) in &res.clock_sources {
        defined.entry(v.0).or_default().push(c);
    }
    let mut stack: Vec<(u32, ClockId, Rf)> = Vec::new();
    let mut sense: BTreeMap<u32, Vec<(Vec<ClockId>, SenseKind)>> = BTreeMap::new();
    for s in &res.sense {
        sense
            .entry(s.vertex.0)
            .or_default()
            .push((s.clocks.clone(), s.kind));
    }
    // One clock at a time, in clock order, so a generated clock finds its master traced.
    for ci in 0..res.clocks.len() {
        let c = ClockId(u32::try_from(ci).unwrap_or(u32::MAX));
        if res.clocks[ci].generated.is_some() && !generate(res, c, &main, names, g, &mut diags) {
            continue;
        }
        // The stack pops the last, so reverse for source order.
        stack.extend(
            res.clocks[ci]
                .sources
                .iter()
                .rev()
                .map(|v| (v.0, c, Rf::Rise)),
        );
        let on_register = res.clocks[ci].generated.is_some()
            && res.clocks[ci]
                .sources
                .iter()
                .any(|v| register_output(g, lib, v.0));
        let mut t = Found::new(n);
        trace_from(g, lib, kinds, &defined, &sense, &mut stack, &mut t);
        keep_gate_paths(&mut t, &res.clocks[ci].sources, n);
        if on_register {
            keep_clock_paths(g, &mut main, t, &res.clocks[ci].sources);
        } else {
            main.merge(t);
        }
    }
    let (mut net, mut diags) = finish(g, lib, res, names, kinds, main, diags);
    let (ideal, notes) = super::ideal::trace(g, lib, res, names);
    net.ideal_net = ideal;
    diags.extend(notes);
    (net, diags)
}

/// What the trace has found.
struct Found {
    members: BitSet,
    pins: BTreeSet<(VertexId, ClockId, Rf)>,
    starts: BTreeSet<(VertexId, ClockId, Rf)>,
    seen: BTreeSet<(u32, ClockId, Rf)>,
    non_unate: BTreeSet<ArcId>,
    /// The steps of the trace of the current clock: from a member to the next vertex.
    links: Vec<(u32, u32)>,
    /// The steps of `links` through a cell that is not a buffer, an inverter or a clock gate.
    gate_links: BTreeSet<(u32, u32)>,
    /// The pins of generated clocks on register outputs that also carry data.
    launches: BitSet,
}

impl Found {
    fn new(n: usize) -> Self {
        Found {
            members: BitSet::new(n),
            pins: BTreeSet::new(),
            starts: BTreeSet::new(),
            seen: BTreeSet::new(),
            non_unate: BTreeSet::new(),
            links: Vec::new(),
            gate_links: BTreeSet::new(),
            launches: BitSet::new(n),
        }
    }

    /// Adds what the trace of one clock found to `self`.
    fn merge(&mut self, t: Found) {
        for &(v, ..) in &t.seen {
            if t.members.contains(VertexId(v)) {
                self.members.insert(VertexId(v));
            }
        }
        self.pins.extend(t.pins);
        self.starts.extend(t.starts);
        self.seen.extend(t.seen);
        self.non_unate.extend(t.non_unate);
    }
}

/// Keeps, of the trace of one clock from `sources`, the part behind a plain gate (a cell that
/// is not a buffer, an inverter or a clock gate) only where it leads to a clock pin. A gate
/// output that leads to no clock pin is a start of the clock as data, as a data pin is, so a
/// clock used as data stays data and the other inputs of the gate keep their paths.
fn keep_gate_paths(t: &mut Found, sources: &[VertexId], n: usize) {
    if t.gate_links.is_empty() {
        return;
    }
    let mut back: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut ahead: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &(from, to) in &t.links {
        back.entry(to).or_default().push(from);
        ahead.entry(from).or_default().push(to);
    }
    let mut leads: BTreeSet<u32> = BTreeSet::new();
    let mut todo: Vec<u32> = t.pins.iter().map(|p| p.0.0).collect();
    while let Some(v) = todo.pop() {
        if leads.insert(v) {
            todo.extend(back.get(&v).into_iter().flatten().copied());
        }
    }
    // The vertices the sources reach through buffers, inverters, clock gates and the gates
    // that lead to a clock pin.
    let mut kept: BTreeSet<u32> = BTreeSet::new();
    let mut cut: BTreeSet<u32> = BTreeSet::new();
    let mut todo: Vec<u32> = sources.iter().map(|v| v.0).collect();
    while let Some(v) = todo.pop() {
        if kept.contains(&v) || cut.contains(&v) {
            continue;
        }
        let (on, off): (Vec<u32>, Vec<u32>) = ahead
            .get(&v)
            .into_iter()
            .flatten()
            .partition(|&&w| !t.gate_links.contains(&(v, w)) || leads.contains(&w));
        // A gate input whose every step leads to no clock pin is where the clock becomes data.
        if on.is_empty() && !off.is_empty() && !sources.contains(&VertexId(v)) {
            cut.insert(v);
            continue;
        }
        kept.insert(v);
        cut.extend(off.iter().filter(|w| !on.contains(w)));
        todo.extend(on);
    }
    let starts: BTreeSet<(VertexId, ClockId, Rf)> = t
        .starts
        .iter()
        .copied()
        .filter(|s| {
            sources.contains(&s.0)
                || back
                    .get(&s.0.0)
                    .is_some_and(|us| us.iter().any(|u| kept.contains(u)))
        })
        .chain(
            t.seen
                .iter()
                .filter(|e| cut.contains(&e.0) && !kept.contains(&e.0))
                .map(|&(v, c, pol)| (VertexId(v), c, pol)),
        )
        .collect();
    let started: BTreeSet<u32> = starts.iter().map(|s| s.0.0).collect();
    let mut members = BitSet::new(n);
    for &v in &kept {
        if t.members.contains(VertexId(v)) {
            members.insert(VertexId(v));
        }
    }
    t.members = members;
    t.starts = starts;
    t.seen
        .retain(|e| kept.contains(&e.0) || started.contains(&e.0));
    t.links
        .retain(|l| kept.contains(&l.0) && (kept.contains(&l.1) || started.contains(&l.1)));
    t.gate_links.clear();
}

/// The vertices that reach a clock pin: every clock pin of a register, latch or clock gate
/// (the rule of `trace_from`: an enabled check arc or clock edge arc leaves it) and every
/// vertex with a path to one over net arcs and cell arcs, disabled and cut arcs included
/// (a superset of what the trace passes). A topology edit that touches no member of the
/// clock network and no such vertex cannot change the trace: this is the "reaches a clock pin"
/// flag of the local clock rule (`incr::edit`).
///
/// Memory: one bit per vertex. Time: the vertices and arcs of the graph, once at a build.
#[must_use]
pub fn reaches_clock_pin(g: &Graph, lib: &PackedLib) -> BitSet {
    let n = g.vertices();
    let seeds = sc_kernel::compact(n, |v| {
        g.is_live(u32::try_from(v).unwrap_or(NONE))
            && g.fanout.row(v).iter().any(|a| {
                let ai = a.0 as usize;
                !g.arcs.disabled[ai]
                    && match g.arcs.kind[ai] {
                        ArcKind::Check(_) => true,
                        ArcKind::Cell(m) => matches!(
                            lib_kind(g, lib, m),
                            Some((LibArcKind::RisingEdge | LibArcKind::FallingEdge, ..))
                        ),
                        ArcKind::Net(_) => false,
                    }
            })
    });
    let words = sc_kernel::reach(n, seeds, |v, visit| {
        for a in g.fanin.row(v as usize) {
            let ai = a.0 as usize;
            if !matches!(g.arcs.kind[ai], ArcKind::Check(_)) {
                visit(g.arcs.from[ai]);
            }
        }
    });
    BitSet { words }
}

/// Whether vertex `v` is the output of a register: a clock-to-output arc ends at it.
fn register_output(g: &Graph, lib: &PackedLib, v: u32) -> bool {
    g.fanin.row(v as usize).iter().any(|a| {
        let ai = a.0 as usize;
        g.arcs.cut[ai]
            && match g.arcs.kind[ai] {
                ArcKind::Cell(m) => matches!(
                    lib_kind(g, lib, m),
                    Some((LibArcKind::RisingEdge | LibArcKind::FallingEdge, ..))
                ),
                _ => false,
            }
    })
}

/// Merges the trace `t` of a generated clock on register outputs `sources` into `main`.
///
/// Between the sources and the first clock pins (the part that a clock-to-output arc of the
/// register also drives), the trace keeps only the paths that lead to a clock pin: elsewhere
/// the output is data that the register launches with its master (a toggle divider feeds its
/// own output back to its data pin), so the clock does not start as data there, and every
/// kept member of that part but a clock pin carries that data too (`ClockNet::launches`), so a
/// buffer between the output and the feedback passes it on. Behind a clock pin (through a clock
/// gate) the network is an ordinary one: all of it is kept, with no data, and a pin where the
/// clock starts as data there is a start (`TIM0274`), as with a clock defined on a port.
fn keep_clock_paths(g: &Graph, main: &mut Found, t: Found, sources: &[VertexId]) {
    let clock_pins: BTreeSet<u32> = t.pins.iter().map(|p| p.0.0).collect();
    let mut back: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    let mut ahead: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for &(from, to) in &t.links {
        back.entry(to).or_default().push(from);
        ahead.entry(from).or_default().push(to);
    }
    // The vertices from which a clock pin can be reached.
    let mut leads: BTreeSet<u32> = BTreeSet::new();
    let mut todo: Vec<u32> = clock_pins.iter().copied().collect();
    while let Some(v) = todo.pop() {
        if leads.insert(v) {
            todo.extend(back.get(&v).into_iter().flatten().copied());
        }
    }
    // The vertices behind a clock pin, the clock pins among them.
    let mut behind: BTreeSet<u32> = BTreeSet::new();
    let mut todo: Vec<u32> = clock_pins.iter().copied().collect();
    while let Some(v) = todo.pop() {
        if behind.insert(v) {
            todo.extend(ahead.get(&v).into_iter().flatten().copied());
        }
    }
    // The vertices between the sources and the first clock pins.
    let mut before: BTreeSet<u32> = BTreeSet::new();
    let mut todo: Vec<u32> = sources.iter().map(|v| v.0).collect();
    while let Some(v) = todo.pop() {
        if before.insert(v) && !clock_pins.contains(&v) {
            todo.extend(ahead.get(&v).into_iter().flatten().copied());
        }
    }
    // The clock is at the pins it is defined on, whether or not a clock pin is behind them: a
    // divider that only drives a pad is the master of the clock of the pad, which reads it
    // there (`generate`).
    let kept: BTreeSet<u32> = leads
        .union(&behind)
        .copied()
        .chain(sources.iter().map(|v| v.0))
        .collect();
    for &v in &kept {
        if t.members.contains(VertexId(v)) {
            main.members.insert(VertexId(v));
            if before.contains(&v) && !behind.contains(&v) {
                main.launches.insert(VertexId(v));
            }
        }
    }
    main.pins.extend(t.pins.iter().copied());
    // A start behind a clock pin stays a start; one that the register output reaches is data.
    let starts: Vec<(VertexId, ClockId, Rf)> = t
        .starts
        .iter()
        .copied()
        .filter(|s| {
            back.get(&s.0.0)
                .is_some_and(|us| us.iter().any(|u| behind.contains(u)))
        })
        .collect();
    let started: BTreeSet<u32> = starts.iter().map(|s| s.0.0).collect();
    main.starts.extend(starts);
    main.seen.extend(
        t.seen
            .iter()
            .copied()
            .filter(|e| kept.contains(&e.0) || started.contains(&e.0)),
    );
    // A non-unate arc counts only when the network keeps its output.
    main.non_unate.extend(t.non_unate.into_iter().filter(|a| {
        let to = g.arcs.to[a.0 as usize];
        kept.contains(&to) || started.contains(&to)
    }));
}

/// Faults of a derivation: one the SDC reader refuses, so only constraints built in memory
/// have it, or one the exact arithmetic cannot hold.
enum Fault {
    Refused(String),
    TooFine,
}

/// The finest fraction of a femtosecond that exact clock times count in.
const MAX_DEN: u64 = 1 << 40;

/// A derived clock: period and edges in ps, held exactly, and the master edge kind behind its
/// rising and falling edge.
struct Derived {
    period: f64,
    edges: Vec<f64>,
    exact: Exact,
    master_edge: [Rf; 2],
}

/// The period, the waveform and the master edge kinds of a generated clock with `spec` whose
/// master is `master` (BC09 section 7.3, pp. 190 to 199), counted on the master as the source
/// pin sees it: through an inverting path (`inverted`) its first edge is the falling edge of
/// the master, so a divider clocked on the inverted master rises at the falling edge of the
/// master. Edge 1 is the first rising edge at the source pin, edge 2 the first falling edge,
/// and so on (p. 196). Then:
///
/// - `-edges {e1 e2 ... en}`: the waveform is the times of edges `e1` to `e(n-1)` and the
///   period the time from `e1` to `en` (p. 196, Figure 7-15; p. 197, Figure 7-16);
/// - `-divide_by N`: the edges `{1, N+1, 2N+1}`, which p. 198 gives as the divide-by-2 clock
///   for `N = 2` (`-edges {1 3 5}`);
/// - `-multiply_by N`: the period and every edge time divided by `N` (p. 193, Figure 7-13 at
///   `N = 2`), held exactly in units of `1 / N` of those of the master;
/// - `-invert` after the others (p. 199): the waveform starts at its second edge, and the
///   first moves one period on.
fn derive(master: &Clock, spec: &GenSpec, inverted: bool) -> Result<Derived, Fault> {
    let refused = |m: &str| Err(Fault::Refused(m.to_owned()));
    let given = [
        spec.divide_by.is_some(),
        spec.multiply_by.is_some(),
        spec.edges.is_some(),
    ];
    if given.iter().filter(|&&b| b).count() != 1 {
        return refused("it has not exactly one of `-divide_by`, `-multiply_by` and `-edges`");
    }
    let m = exact(master);
    let n = m.edges.len();
    // The master as the source pin sees it.
    let (seen, first) = if inverted {
        let mut e = m.edges[1..].to_vec();
        e.push(m.edges[0].checked_add(m.period).ok_or(Fault::TooFine)?);
        (e, Rf::Fall)
    } else {
        (m.edges.clone(), Rf::Rise)
    };
    let kind = |pos: usize| {
        if pos.is_multiple_of(2) {
            first
        } else {
            first.flip()
        }
    };
    let (mut ex, mut kinds) = if let Some(f) = spec.multiply_by {
        if f == 0 {
            return refused("its `-multiply_by` factor is 0");
        }
        let den = m
            .den
            .checked_mul(u64::from(f))
            .filter(|&d| d <= MAX_DEN)
            .ok_or(Fault::TooFine)?;
        (
            Exact {
                den,
                period: m.period,
                edges: seen,
            },
            (0..n).map(kind).collect::<Vec<Rf>>(),
        )
    } else {
        let list: Vec<u64> = match (&spec.edges, spec.divide_by) {
            (Some(e), _) => e.iter().map(|&x| u64::from(x)).collect(),
            (None, Some(0)) => return refused("its `-divide_by` factor is 0"),
            (None, Some(d)) => {
                let d = u64::from(d);
                vec![1, d + 1, 2 * d + 1]
            }
            (None, None) => return refused("it has no derivation"),
        };
        if list.len() < 3 || list.len().is_multiple_of(2) || list.contains(&0) {
            return refused(
                "its `-edges` list is not an odd number of at least three edges from 1",
            );
        }
        let mut at = Vec::with_capacity(list.len());
        for &k in &list {
            let i = k - 1;
            let pos = usize::try_from(i % n as u64).unwrap_or(0);
            let t = i128::from(i / n as u64)
                .checked_mul(m.period)
                .and_then(|x| x.checked_add(seen[pos]))
                .ok_or(Fault::TooFine)?;
            at.push((t, kind(pos)));
        }
        let end = at[at.len() - 1].0;
        let wave = &at[..at.len() - 1];
        (
            Exact {
                den: m.den,
                period: end - at[0].0,
                edges: wave.iter().map(|e| e.0).collect(),
            },
            wave.iter().map(|e| e.1).collect(),
        )
    };
    if spec.invert {
        let head = ex.edges.remove(0);
        ex.edges
            .push(head.checked_add(ex.period).ok_or(Fault::TooFine)?);
        kinds.rotate_left(1);
    }
    let den = i128::from(ex.den);
    Ok(Derived {
        period: to_ps(ex.period, den),
        edges: ex.edges.iter().map(|&e| to_ps(e, den)).collect(),
        master_edge: [kinds[0], kinds.get(1).copied().unwrap_or(kinds[0])],
        exact: ex,
    })
}

/// Finds the master of generated clock `c` among the clocks traced so far (those that reach
/// every source pin through the clock network, of its `-master_clock` if it has one) and makes
/// its period and edges, counted on the master as the source pins see it. `TIM0271` when no
/// candidate reaches the source pins, `TIM0270` when more than one does, `TIM0279` when the
/// master reaches a source pin with both polarities, `TIM0281` when it reaches two source pins
/// with opposite polarities, `TIM0001` for a derivation the reader refuses and `TIM0280` when
/// it cannot be held exactly. False after an error.
#[allow(
    clippy::too_many_lines,
    reason = "one check after the other, each with its message"
)]
fn generate(
    res: &mut Resolved,
    c: ClockId,
    found: &Found,
    names: &dyn Names,
    g: &Graph,
    diags: &mut Vec<Diagnostic>,
) -> bool {
    let Some(spec) = res.clocks[c.0 as usize].generated.clone() else {
        return true;
    };
    let name = res.clocks[c.0 as usize].name.clone();
    let cands: Vec<ClockId> = if spec.candidates.is_empty() {
        (0..c.0).map(ClockId).collect()
    } else {
        spec.candidates
            .iter()
            .copied()
            .filter(|&m| m != c)
            .collect()
    };
    // The polarities in which `m` reaches `v` through the clock network.
    let pols = |m: ClockId, v: VertexId| -> [bool; 2] {
        let on = |p: Rf| found.members.contains(v) && found.seen.contains(&(v.0, m, p));
        [on(Rf::Rise), on(Rf::Fall)]
    };
    let hits: Vec<ClockId> = cands
        .iter()
        .copied()
        .filter(|&m| spec.source.iter().all(|&v| pols(m, v) != [false, false]))
        .collect();
    let pin = |v: VertexId| names.pin(g.vertex_src[v.0 as usize]);
    let clock_names = |cs: &[ClockId]| {
        cs.iter()
            .map(|m| format!("`{}`", res.clocks[m.0 as usize].name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let master = match hits.as_slice() {
        [m] => *m,
        [] => {
            let who = if spec.candidates.is_empty() {
                "no clock defined before it".to_owned()
            } else {
                format!("none of its master clocks {}", clock_names(&cands))
            };
            let first = spec.source.first().map_or_else(String::new, |&v| pin(v));
            diags.push(
                Diagnostic::new(
                    GEN_SOURCE_UNREACHED,
                    format!(
                        "generated clock `{name}`: {who} reaches its source pin `{first}` \
                         through the clock network"
                    ),
                )
                .at(spec.at.clone()),
            );
            return false;
        }
        _ => {
            diags.push(
                Diagnostic::new(
                    GEN_MASTER_UNCLEAR,
                    format!(
                        "generated clock `{name}`: the clocks {} all reach its source pins; \
                         name one with `-master_clock`",
                        clock_names(&hits)
                    ),
                )
                .at(spec.at.clone()),
            );
            return false;
        }
    };
    let master_name = res.clocks[master.0 as usize].name.clone();
    let both = spec
        .source
        .iter()
        .copied()
        .find(|&v| pols(master, v) == [true, true]);
    let rising = spec
        .source
        .iter()
        .copied()
        .find(|&v| pols(master, v) == [true, false]);
    let falling = spec
        .source
        .iter()
        .copied()
        .find(|&v| pols(master, v) == [false, true]);
    if both.is_none()
        && let (Some(r), Some(f)) = (rising, falling)
    {
        // The two pins in the order of the `-source` list.
        let at = |x: VertexId| spec.source.iter().position(|&v| v == x);
        let (a, b) = if at(r) < at(f) { (r, f) } else { (f, r) };
        diags.push(
            Diagnostic::new(
                GEN_SOURCE_OPPOSITE,
                format!(
                    "generated clock `{name}`: its master clock `{master_name}` reaches its \
                     source pins `{}` and `{}` with opposite polarities",
                    pin(a),
                    pin(b)
                ),
            )
            .at(spec.at.clone()),
        );
        return false;
    }
    let seen_pols = [rising.is_some(), falling.is_some()];
    if let Some(at) = both {
        diags.push(
            Diagnostic::new(
                GEN_SOURCE_BOTH,
                format!(
                    "generated clock `{name}`: its master clock `{master_name}` reaches its \
                     source pin `{}` as both a rising and a falling clock",
                    pin(at)
                ),
            )
            .at(spec.at.clone()),
        );
        return false;
    }
    let m = &res.clocks[master.0 as usize];
    if m.edges.is_empty()
        || !m.edges.len().is_multiple_of(2)
        || !(m.period.is_finite() && m.period > 0.0)
    {
        // The waveform of the master is `TIM0277` itself, which the timer reports after the
        // clock network.
        return true;
    }
    match derive(m, &spec, seen_pols == [false, true]) {
        Ok(d) => {
            let clock = &mut res.clocks[c.0 as usize];
            clock.period = d.period;
            clock.edges = d.edges;
            clock.exact = Some(d.exact);
            if let Some(s) = &mut clock.generated {
                s.master = Some(master);
                s.master_edge = d.master_edge;
            }
            true
        }
        Err(Fault::Refused(fault)) => {
            diags.push(
                Diagnostic::new(
                    INVARIANT,
                    format!("generated clock `{name}`: {fault}, which the SDC reader refuses"),
                )
                .at(spec.at.clone()),
            );
            false
        }
        Err(Fault::TooFine) => {
            diags.push(
                Diagnostic::new(
                    GEN_TOO_FINE,
                    format!(
                        "generated clock `{name}`: its edges cannot be held exactly in \
                         2^-40 fs and 128 bits"
                    ),
                )
                .at(spec.at.clone()),
            );
            false
        }
    }
}

/// Follows the clock network from the entries of `stack` until it is empty.
fn trace_from(
    g: &Graph,
    lib: &PackedLib,
    kinds: &[PinKind],
    defined: &BTreeMap<u32, Vec<ClockId>>,
    sense: &BTreeMap<u32, Vec<(Vec<ClockId>, SenseKind)>>,
    stack: &mut Vec<(u32, ClockId, Rf)>,
    f: &mut Found,
) {
    while let Some((v, c, mut pol)) = stack.pop() {
        // A pin that another clock is defined on: the clocks there are the ones defined on it.
        if defined.get(&v).is_some_and(|cs| !cs.contains(&c)) {
            continue;
        }
        // `set_sense` at the pin: a polarity for the clock there, or an end to its way.
        let mut stop = false;
        for (clocks, kind) in sense.get(&v).into_iter().flatten() {
            if !clocks.is_empty() && !clocks.contains(&c) {
                continue;
            }
            match kind {
                SenseKind::Positive => pol = Rf::Rise,
                SenseKind::Negative => pol = Rf::Fall,
                SenseKind::Stop => stop = true,
            }
        }
        if !f.seen.insert((v, c, pol)) {
            continue;
        }
        let mut roles = Roles::default();
        let mut next: Vec<(u32, ClockId, Rf)> = Vec::new();
        let mut gate_to: Vec<u32> = Vec::new();
        for &a in g.fanout.row(v as usize) {
            let ai = a.0 as usize;
            if g.arcs.disabled[ai] {
                continue;
            }
            let to = g.arcs.to[ai];
            match g.arcs.kind[ai] {
                ArcKind::Net(_) => {
                    roles.passes = true;
                    next.push((to, c, pol));
                }
                ArcKind::Check(_) => roles.clock_pin = true,
                ArcKind::Cell(m) => match lib_kind(g, lib, m) {
                    Some((LibArcKind::RisingEdge | LibArcKind::FallingEdge, ..)) => {
                        roles.clock_pin = true;
                    }
                    Some((LibArcKind::Combinational, sense, la)) if !g.arcs.cut[ai] => {
                        roles.passes = true;
                        if !transparent(lib, la) {
                            gate_to.push(to);
                        }
                        match sense {
                            Sense::Positive => next.push((to, c, pol)),
                            Sense::Negative => next.push((to, c, pol.flip())),
                            Sense::Non => {
                                f.non_unate.insert(a);
                                next.push((to, c, Rf::Rise));
                                next.push((to, c, Rf::Fall));
                            }
                        }
                    }
                    _ => roles.stops = true,
                },
            }
        }
        for &a in g.fanin.row(v as usize) {
            if matches!(g.arcs.kind[a.0 as usize], ArcKind::Check(_)) {
                roles.stops = true;
            }
        }
        if stop {
            next.clear();
            gate_to.clear();
        }
        if roles.clock_pin {
            f.pins.insert((VertexId(v), c, pol));
        }
        let source_pin = matches!(kinds[v as usize], PinKind::InPort | PinKind::CellOut);
        // A pin with an arc on and a check or another arc that stops the clock (the data pin
        // of a cell with a flow-through arc) is a start, so its check is kept.
        if roles.clock_pin || ((roles.passes || source_pin) && !roles.stops) {
            f.members.insert(VertexId(v));
            f.links.extend(next.iter().map(|x| (v, x.0)));
            f.gate_links.extend(gate_to.iter().map(|&w| (v, w)));
            stack.extend(next.into_iter().rev());
        } else {
            f.starts.insert((VertexId(v), c, pol));
        }
    }
}

/// The notes on the clock network and the network itself from what the trace found.
fn finish(
    g: &Graph,
    lib: &PackedLib,
    res: &Resolved,
    names: &dyn Names,
    kinds: &[PinKind],
    f: Found,
    mut diags: Vec<Diagnostic>,
) -> (ClockNet, Vec<Diagnostic>) {
    let Found {
        members,
        pins,
        starts,
        seen,
        non_unate,
        launches,
        ..
    } = f;
    let mut warned: BTreeSet<(VertexId, ClockId)> = BTreeSet::new();
    for &(v, c, _) in &starts {
        let port = matches!(kinds[v.0 as usize], PinKind::OutPort | PinKind::InOutPort);
        if !port && warned.insert((v, c)) {
            diags.push(Diagnostic::new(
                CLOCK_AT_DATA,
                format!(
                    "clock `{}` stops at pin `{}`, which is not a clock pin and leads to no \
                     clock pin; the clock is timed as data from there",
                    res.clocks[c.0 as usize].name,
                    names.pin(g.vertex_src[v.0 as usize])
                ),
            ));
        }
    }
    if !non_unate.is_empty() {
        let first: Vec<String> = non_unate
            .iter()
            .take(NAMED)
            .map(|a| {
                format!(
                    "`{}`",
                    names.pin(g.vertex_src[g.arcs.to[a.0 as usize] as usize])
                )
            })
            .collect();
        diags.push(Diagnostic::new(
            CLOCK_NON_UNATE,
            format!(
                "{} clock arcs are not unate, so their output pins see both edges of the clock \
                 as rising and falling edges; first: {}",
                non_unate.len(),
                first.join(", ")
            ),
        ));
    }
    diags.extend(gating_note(g, lib, names, &members, &launches, &seen));
    let reach: Vec<(VertexId, ClockId, Rf)> = seen
        .iter()
        .filter(|&&(v, ..)| members.contains(VertexId(v)))
        .map(|&(v, c, pol)| (VertexId(v), c, pol))
        .collect();
    (
        ClockNet {
            pins: pins.into_iter().collect(),
            members,
            starts: starts.into_iter().collect(),
            reach,
            launches,
            ideal_net: BitSet::default(),
            propagated: BitSet::default(),
        },
        diags,
    )
}

/// Whether arc `a` is a combinational cell arc that the clock network may pass, the rule of
/// `trace_from`: enabled, not cut, and its cell arc combinational.
fn passes(g: &Graph, lib: &PackedLib, a: ArcId) -> Option<u32> {
    let ai = a.0 as usize;
    if g.arcs.disabled[ai] || g.arcs.cut[ai] {
        return None;
    }
    match g.arcs.kind[ai] {
        ArcKind::Cell(m) => match lib_kind(g, lib, m) {
            Some((LibArcKind::Combinational, _, la)) => Some(la),
            _ => None,
        },
        _ => None,
    }
}

/// The note on the pins that gate a clock (`TIM0514`): the inputs outside the network of a cell
/// that is not a clock gate, whose output the clock reaches through another input, in vertex
/// order. A pin whose net arcs are all disabled (a tied pin) carries no data and is left out,
/// and so is a gate output that carries data (`launches`).
fn gating_note(
    g: &Graph,
    lib: &PackedLib,
    names: &dyn Names,
    members: &BitSet,
    launches: &BitSet,
    seen: &BTreeSet<(u32, ClockId, Rf)>,
) -> Option<Diagnostic> {
    let from = |a: &ArcId| VertexId(g.arcs.from[a.0 as usize]);
    let tied = |u: VertexId| {
        let row = g.fanin.row(u.0 as usize);
        !row.is_empty() && row.iter().all(|a| g.arcs.disabled[a.0 as usize])
    };
    let mut gates: BTreeSet<u32> = BTreeSet::new();
    let mut last = None;
    for &(m, ..) in seen {
        let mid = VertexId(m);
        if last == Some(m) || !members.contains(mid) || launches.contains(mid) {
            continue;
        }
        last = Some(m);
        let row = g.fanin.row(m as usize);
        let through_member = row.iter().any(|a| {
            passes(g, lib, *a).is_some_and(|la| !lib.cell_of_arc(la).clock_gate)
                && members.contains(from(a))
        });
        if !through_member {
            continue;
        }
        gates.extend(
            row.iter()
                .filter(|a| {
                    passes(g, lib, **a).is_some() && !members.contains(from(a)) && !tied(from(a))
                })
                .map(|a| from(a).0),
        );
    }
    if gates.is_empty() {
        return None;
    }
    let first: Vec<String> = gates
        .iter()
        .take(NAMED)
        .map(|&v| format!("`{}`", names.pin(g.vertex_src[v as usize])))
        .collect();
    Some(Diagnostic::new(
        GATING_NOT_CHECKED,
        format!(
            "{} pins gate a clock in a cell that is not a clock gate; their clock gating checks \
             are not done (#848), so they are not checked; first: {}",
            gates.len(),
            first.join(", ")
        ),
    ))
}
