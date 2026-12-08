//! Propagation: arrival, slew and required times over the levelised graph.
//!
//! - `tags`: [`Tag`](tags::Tag) and the interned [`TagTable`](tags::TagTable).
//! - `exc`: the exception states of tags.
//! - `fwd`: the forward pass, which finds arrival times and slews.
//! - `delays`: the delays of all arcs, stored compactly.
//! - `bwd`: the backward pass, which finds required times from the endpoint checks.
//! - `wire`: the per-net wire model of `timing.wire = steiner`.
//! - `untimed`: the slews of the design-rule check from sources no launch reaches.
//!
//! Both passes go a level at a time (the timer's own formulation): all vertices of
//! a level read only lower levels (forward) or only higher levels (backward), so a level is
//! computed in parallel with `for_chunks_mut` and the results are placed at the barrier of the
//! level, in vertex order. See the design page `timing-graph`, section "Propagation".

use sc_core::id::LibCellId;
use sc_db::library::Sense;

use crate::cons::Resolved;
use crate::cons::clocks::ClockNet;
use crate::delay::{ArcModel, ArcRec, DelayCalc, PackedLib, PinThr};
use crate::graph::Graph;
use crate::source::{Names, PinKind};
use crate::types::VertexId;
use crate::wire::Fallback;

pub mod bwd;
pub mod clock;
pub mod delays;
pub mod exc;
pub mod fwd;
pub mod tags;
pub mod untimed;
pub mod wire;

/// Values by analysis kind and edge: `[el][rf]`. NaN where there is no value.
pub type Arr = [[f64; 2]; 2];

/// An arc's delays by `[el][input edge][output edge]`. NaN where the arc has no delay.
pub type ArcDelay = [[[f64; 2]; 2]; 2];

/// An array of NaN.
pub const NAN_ARR: Arr = [[f64::NAN; 2]; 2];

/// An arc delay that is nowhere set.
pub const NAN_DELAY: ArcDelay = [[[f64::NAN; 2]; 2]; 2];

/// What a vertex is in the library.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VInfo {
    /// The kind of pin.
    pub kind: PinKind,
    /// The library cell of the cell the pin belongs to, if it is one.
    pub cell: Option<LibCellId>,
    /// The position of the pin in its cell.
    pub pin: u16,
}

/// The load of a net that its pins and ports put on it, in fF.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct NetLoad {
    /// The sum of the input capacitances of the sink pins, by edge at the sinks.
    pub pin: [f64; 2],
    /// The sum of the loads of the output ports on the net, by analysis kind: early takes the
    /// minimum load, late the maximum.
    pub port: [f64; 2],
}

/// How the driver and the sinks of a net read it: the one answer to "what does this net cost",
/// so every reader of a load or a net hop agrees ([`Env::net_hop`]).
#[derive(Clone, Copy, Debug)]
pub enum NetHop<'a> {
    /// A row of the buffered-net model: the driver sees its lumped load (no effective
    /// capacitance), each sink `delay0 + per_slew * driver slew` and the slew of the row, no
    /// fallback.
    Buffered(crate::para::BufRef<'a>),
    /// Under a wire context, a net without a row: the pi model, effective capacitance and
    /// Elmore delays of its model, or, for a net without one (ideal, unwired), 0 fF and no
    /// wire delay.
    Wire(Option<&'a wire::NetWire>),
    /// No wire context, or a constant net: the pin and port load (`NetLoad`), no wire delay.
    Lumped,
}

impl NetHop<'_> {
    /// The total load the driver of this net sees for analysis kind `el` and edge `rf` at the
    /// sinks, in fF; `l` is the pin and port load of the net.
    #[must_use]
    pub fn load(&self, l: &NetLoad, el: crate::types::El, rf: crate::types::Rf) -> f64 {
        match self {
            NetHop::Buffered(b) => b.load_ff(rf),
            NetHop::Wire(w) => w.map_or(0.0, |nw| nw.pi[rf.idx()].total()),
            NetHop::Lumped => l.pin[rf.idx()] + l.port[el.idx()],
        }
    }
}

/// How net `n` is read, in the order of the rule: a row, else a wire context with the exception
/// of a constant net, else lumped. The one place that reads the wire models and the table.
#[inline]
#[must_use]
pub(crate) fn hop_of<'a>(
    bufnets: &'a crate::para::BufTable,
    wire: Option<&'a wire::WireModel>,
    tie: &[bool],
    n: usize,
) -> NetHop<'a> {
    if let Some(b) = bufnets.get(n) {
        return NetHop::Buffered(b);
    }
    match wire {
        // A constant net has no wire model: its driver sees the pin and port load.
        Some(w) if !tie[n] => match w.nets[n].as_deref() {
            None if w.stored_only => NetHop::Lumped,
            nw => NetHop::Wire(nw),
        },
        _ => NetHop::Lumped,
    }
}

/// What both passes read. Everything is shared and read-only.
#[derive(Clone, Copy)]
pub struct Env<'a> {
    /// The graph.
    pub graph: &'a Graph,
    /// The packed library.
    pub lib: &'a PackedLib,
    /// The delay calculator.
    pub calc: &'a dyn DelayCalc,
    /// The resolved constraints.
    pub res: &'a Resolved,
    /// The clock network.
    pub clk: &'a ClockNet,
    /// The propagated clock values of the clock pre-pass (`clock`); empty when every clock is
    /// ideal.
    pub ct: &'a clock::ClockTimes,
    /// What each vertex is in the library.
    pub info: &'a [VInfo],
    /// The load of each net.
    pub loads: &'a [NetLoad],
    /// The net each vertex drives, or `graph::NONE`.
    pub drives: &'a [u32],
    /// The wire model of `timing.wire = steiner`, if on. Read through [`Env::net_hop`] only.
    pub wire: Option<&'a wire::WireModel>,
    /// The rows of the buffered-net model; empty with the model off. Read through
    /// [`Env::net_hop`] only.
    pub bufnets: &'a crate::para::BufTable,
    /// `timing.net_model = ceff` or `waveform`.
    pub ceff: bool,
    /// `timing.net_model = waveform` with the tables of correlate mode.
    pub wave: bool,
    /// `timing.ceff_iterations`.
    pub iters: u32,
    /// Names for the notes.
    pub names: &'a dyn Names,
    /// The I/O delays of each input port: the range in `res.io_delays`, by vertex.
    pub in_delays: &'a std::collections::BTreeMap<VertexId, std::ops::Range<usize>>,
    /// The time the data of each latch that borrows leaves its data pin, by the vertex of
    /// the data pin: the borrows of the round before (`checks::latch`).
    pub seeds: &'a crate::checks::latch::Seeds,
    /// `timing.exc_states`: the most exception states the tags may name.
    pub exc_states: usize,
}

impl Env<'_> {
    /// How net `n` is read. Every reader of a load or a net hop goes through here.
    #[inline]
    #[must_use]
    pub fn net_hop(&self, n: usize) -> NetHop<'_> {
        hop_of(self.bufnets, self.wire, &self.graph.nets.tie, n)
    }

    /// The clock side: constraints, network and propagated values.
    #[must_use]
    pub fn clocks(&self) -> clock::ClockView<'_> {
        clock::ClockView {
            res: self.res,
            clk: self.clk,
            ct: self.ct,
        }
    }

    /// The library arc of model `m`, if it is a library arc.
    #[must_use]
    pub fn rec(&self, m: u32) -> Option<&ArcRec> {
        match self.graph.models[m as usize] {
            ArcModel::Lib(a) => Some(&self.lib.arcs[a as usize]),
            ArcModel::Line { .. } => None,
        }
    }

    /// The thresholds of the pin at vertex `v`, if it is a pin of a library cell.
    #[must_use]
    pub fn thresholds(&self, v: usize) -> Option<&PinThr> {
        let i = &self.info[v];
        i.cell
            .map(|c| &self.lib.pins_of(c)[usize::from(i.pin)].thresholds)
    }
}

/// The result of one vertex of the forward pass, before it is placed in the arrays.
#[derive(Clone, Debug, Default)]
pub struct VOut {
    /// The arrivals by tag.
    pub tags: Vec<(tags::Tag, Arr)>,
    /// The slew by `[el][rf]`.
    pub slew: Arr,
    /// The delays of the arcs that end at the vertex.
    pub arcs: Vec<(u32, ArcDelay)>,
    /// An input delay of the port was dropped: its driving cell has no table for the edge.
    pub dropped_input: bool,
    /// The number of delay queries that lay outside the fit range of an estimate.
    pub clamped: u32,
    /// The number of clock-to-output queries at an ideal clock pin (slew 0) that lay outside
    /// the fit range of an estimate (`TIM0309`); not in `clamped`.
    pub clamped_ideal: u32,
    /// The number of delay queries whose gain lay above the fit range of an estimate (an
    /// overloaded driver, `TIM0718`); a subset of `clamped`. The zero-load query of a driving
    /// cell (gain 0, below the range by construction) never counts here.
    pub overload: u32,
    /// The fallbacks of the wire model: the kind, the net and the residual of a solve.
    pub fallbacks: Vec<(Fallback, u32, Option<f64>)>,
    /// The exception states of the tags that the tag table does not have yet (`prop::exc`).
    pub states: Vec<Vec<crate::cons::paths::Entry>>,
}

/// What the vertices of one level leave for the barrier of the forward pass, in one flat
/// buffer for the whole level: the tag of each new slot in the order the level runs its
/// vertices, the number of slots of each vertex, and the pending exception states the tags
/// name. The arrivals of the slots are already in the value arrays; only the tags wait.
#[derive(Default)]
pub(crate) struct LevelOut {
    /// The tag of each slot of the level, vertex after vertex.
    pub(crate) tags: Vec<tags::Tag>,
    /// The number of slots of each vertex of the level.
    pub(crate) counts: Vec<u32>,
    /// The exception states of the tags that the tag table does not have yet (`prop::exc`),
    /// for the whole level: a pending state of a tag indexes this list.
    pub(crate) states: Vec<Vec<crate::cons::paths::Entry>>,
}

impl VOut {
    /// An empty result: no tags, no slew.
    #[must_use]
    pub fn new() -> Self {
        VOut {
            slew: NAN_ARR,
            ..VOut::default()
        }
    }
}

/// `x` merged into `cur` for analysis kind `el`: late takes the larger, early the smaller. A
/// NaN on either side stands for no value.
pub fn merge_into(el: crate::types::El, cur: &mut f64, x: f64) {
    if x.is_nan() {
        return;
    }
    *cur = if cur.is_nan() {
        x
    } else {
        match el {
            crate::types::El::Late => cur.max(x),
            crate::types::El::Early => cur.min(x),
        }
    };
}

/// The edges at the output of an arc of unateness `sense` that edge `in_rf` at its input makes.
#[must_use]
pub fn out_edges(sense: Sense, in_rf: crate::types::Rf) -> &'static [crate::types::Rf] {
    crate::delay::out_edges(sense, in_rf)
}
