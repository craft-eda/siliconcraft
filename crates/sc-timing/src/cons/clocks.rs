//! The clock network: the pins a clock reaches from its sources.
//!
//! The pass runs after [`resolve`](super::resolve). From each source of each clock it follows
//! net connections and the combinational arcs of cells (buffers, inverters, gates and the clock
//! to gated clock arc of a clock gate) to the clock pins of registers, latches and clock gates.
//! The network is ideal (spec section 4): the arrival of a clock at a register is the edge time
//! plus the latency the constraints give, not a propagated delay. Every pin the trace passes
//! is a member of the network and carries no data arrival.
//!
//! The polarity of a clock at a pin is [`Rf::Rise`] when a rising edge at the source is a
//! rising edge at the pin and [`Rf::Fall`] when the path inverts it. A non-unate arc gives both
//! (`TIM0276`). The trace follows nets, buffers, inverters and clock gates. At any other pin
//! (a data pin, an asynchronous pin, an input of another gate, an output port) the clock stops
//! being a clock: the pin is a start of the clock as data (`TIM0274`, except at an output
//! port). See the design page `timing-graph`, section "Clock network".

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_db::library::ArcKind as LibArcKind;
use sc_db::library::Sense;

use super::Resolved;
use crate::codes::{CLOCK_AT_DATA, CLOCK_MULTI_PULSE, CLOCK_NON_UNATE, CLOCK_WAVEFORM_BAD};
use crate::delay::{ArcModel, PackedLib};
use crate::graph::{ArcKind, Graph};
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

    /// Adds vertex `v`.
    pub fn insert(&mut self, v: VertexId) {
        self.words[v.0 as usize / 64] |= 1 << (v.0 % 64);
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
    /// The pins where a clock stops being a clock: a pin that is not a clock pin and not the
    /// input of a buffer, inverter or clock gate, such as a data pin, an input of another gate,
    /// or an output port. The clock is data from there: it launches at the ideal arrival of the
    /// clock. Sorted like `pins`, with the same polarity.
    pub starts: Vec<(VertexId, ClockId, Rf)>,
    /// Every member with the clock and the polarity that reach it, sorted like `pins`.
    pub reach: Vec<(VertexId, ClockId, Rf)>,
}

impl ClockNet {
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
    /// An arc leaves the vertex through a buffer, an inverter or a clock gate, or a net.
    passes: bool,
    /// Something else is behind the vertex: a gate, a check, an asynchronous arc.
    stops: bool,
}

fn lib_kind(g: &Graph, lib: &PackedLib, m: u32) -> Option<(LibArcKind, Sense, u32)> {
    match g.models[m as usize] {
        ArcModel::Lib(a) => {
            let r = &lib.arcs[a as usize];
            Some((r.kind, r.sense, a))
        }
        ArcModel::Line { .. } => None,
    }
}

/// Whether the combinational arc `a` is that of a buffer or an inverter (the only
/// combinational arc of its cell) or the clock to gated clock arc of a clock gate.
fn transparent(lib: &PackedLib, a: u32) -> bool {
    let cell = lib.cell_of_arc(a);
    cell.clock_gate
        || lib.arcs[cell.arcs.start as usize..cell.arcs.end as usize]
            .iter()
            .filter(|r| r.kind == LibArcKind::Combinational)
            .count()
            == 1
}

/// Traces every clock of `res` through `g`. `kinds` is the kind of the pin of each vertex.
///
/// A clock goes through nets, buffers, inverters and clock gates. At any other pin it stops
/// being a clock and starts as data (see [`ClockNet::starts`]).
///
/// The diagnostics are `TIM0274` (one per such pin that is not an output port, in vertex
/// order) and one folded `TIM0276`. Everything is visited in vertex order, so the result does
/// not depend on anything but the design.
#[must_use]
#[allow(
    clippy::too_many_lines,
    reason = "one walk with the roles of a pin and the notes"
)]
pub fn trace(
    g: &Graph,
    lib: &PackedLib,
    res: &Resolved,
    names: &dyn Names,
    kinds: &[PinKind],
) -> (ClockNet, Vec<Diagnostic>) {
    let n = g.vertices();
    let mut members = BitSet::new(n);
    let mut pins: BTreeSet<(VertexId, ClockId, Rf)> = BTreeSet::new();
    let mut starts: BTreeSet<(VertexId, ClockId, Rf)> = BTreeSet::new();
    let mut seen: BTreeSet<(u32, ClockId, Rf)> = BTreeSet::new();
    let mut non_unate: BTreeSet<ArcId> = BTreeSet::new();
    let mut stack: Vec<(u32, ClockId, Rf)> = Vec::new();
    for &(v, c) in &res.clock_sources {
        stack.push((v.0, c, Rf::Rise));
    }
    // Sources come in clock order; the stack pops the last, so reverse for source order.
    stack.reverse();
    while let Some((v, c, pol)) = stack.pop() {
        if !seen.insert((v, c, pol)) {
            continue;
        }
        let mut roles = Roles::default();
        let mut next: Vec<(u32, ClockId, Rf)> = Vec::new();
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
                    Some((LibArcKind::Combinational, sense, la))
                        if !g.arcs.cut[ai] && transparent(lib, la) =>
                    {
                        roles.passes = true;
                        match sense {
                            Sense::Positive => next.push((to, c, pol)),
                            Sense::Negative => next.push((to, c, pol.flip())),
                            Sense::Non => {
                                non_unate.insert(a);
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
        if roles.clock_pin {
            pins.insert((VertexId(v), c, pol));
        }
        let source_pin = matches!(kinds[v as usize], PinKind::InPort | PinKind::CellOut);
        if roles.clock_pin || roles.passes || (source_pin && !roles.stops) {
            members.insert(VertexId(v));
            stack.extend(next.into_iter().rev());
        } else {
            starts.insert((VertexId(v), c, pol));
        }
    }
    let mut diags = Vec::new();
    let mut warned: BTreeSet<(VertexId, ClockId)> = BTreeSet::new();
    for &(v, c, _) in &starts {
        let port = matches!(kinds[v.0 as usize], PinKind::OutPort | PinKind::InOutPort);
        if !port && warned.insert((v, c)) {
            diags.push(Diagnostic::new(
                CLOCK_AT_DATA,
                format!(
                    "clock `{}` reaches pin `{}`, which is not a clock pin or an input of a \
                     buffer, inverter or clock gate; the clock is timed as data from there",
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
        },
        diags,
    )
}
