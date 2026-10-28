//! Timing checks: the clock side of a setup or hold check.
//!
//! - this module: the edge times of a clock, the setup and hold relation between a launch edge
//!   and a capture edge, clock latency and uncertainty lookups, and the endpoint list.
//! - `flop`: the required times at the data pins of registers, latches and clock gates and at
//!   output ports.
//!
//! # The setup and hold edges
//!
//! The setup edge for a launch edge is the nearest capture edge strictly after it; the hold
//! edge is the setup edge minus one capture period. When the two clocks have different periods
//! the tightest relation over all launch edges stands: the smallest setup gap, and for hold the
//! smallest distance of a launch edge from its hold edge (see [`relation`] for the closed
//! form). A falling-edge register captures on the falling edge of its clock pin.
//!
//! This is the timer's rule. SS92 (T. G. Szymanski, N. Shenoy, "Verifying clock schedules",
//! ICCAD 1992, pp. 124 to 131, doi 10.1109/ICCAD.1992.279387) states it for one clock only, in
//! the clock-schedule model of its Figure 2 (p. 125): the time `E(i,j)` from the start of phase
//! `i` to the next phase `j` is `e_j - e_i` when `i < j` and `T + e_j - e_i` otherwise, so the
//! next edge of the same phase is a full period away, never zero. No held source states the
//! rule for clocks of different periods, for falling-edge registers or for the hold edge. The
//! design page `timing-engine` says so.

use sc_api::diag::Diagnostic;
use sc_db::constraints::{RiseFall, SetupHold};

use crate::codes::COMMON_PERIOD_LONG;
use crate::cons::{Clock, Resolved, Target};
use crate::types::{ClockId, El, Rf, VertexId};

pub mod flop;
pub mod latch;

/// A pair of clocks whose least common period is more than this many times the larger period
/// is reported (`TIM0506`). The factor is ours and proposed.
pub const COMMON_PERIOD_FACTOR: i128 = 1000;

/// The kind of an endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndKind {
    /// The data pin of a flop.
    FlopD,
    /// An output port.
    Output,
    /// The enable pin of a clock gate.
    IcgEnable,
    /// The data pin of a latch.
    LatchD,
}

/// A place where paths end and are checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// The vertex.
    pub vertex: VertexId,
    /// What it is.
    pub kind: EndKind,
    /// The check arcs that end at the vertex, in arc order; empty for an output port.
    pub check: Vec<crate::types::ArcId>,
}

/// The setup and hold relation of a launch edge and a capture edge, in ps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Relation {
    /// The smallest time from a launch edge to its setup edge.
    pub setup: f64,
    /// The smallest time from a launch edge back to its hold edge, which is the setup edge
    /// minus one capture period.
    pub hold: f64,
}

const FS_PER_PS: f64 = 1000.0;

/// A time in ps as an integer number of femtoseconds, the unit of the exact edge arithmetic.
#[allow(
    clippy::cast_possible_truncation,
    reason = "clock times are far below 2^63 femtoseconds"
)]
fn to_fs(ps: f64) -> i64 {
    (ps * FS_PER_PS).round() as i64
}

#[allow(
    clippy::cast_precision_loss,
    reason = "femtosecond counts are far below 2^53"
)]
fn from_fs(fs: i64) -> f64 {
    fs as f64 / FS_PER_PS
}

fn gcd(a: i128, b: i128) -> i128 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// The times in ps within the period at which `clock` has an edge of kind `rf`: the even
/// positions of its waveform are rising edges, the odd positions falling edges.
#[must_use]
pub fn edge_times(clock: &Clock, rf: Rf) -> Vec<f64> {
    clock
        .edges
        .iter()
        .enumerate()
        .filter(|(i, _)| i % 2 == rf.idx())
        .map(|(_, &t)| t)
        .collect()
}

/// The time in ps of the first edge of kind `rf` of `clock`: the launch time that arrivals of
/// the clock start from.
///
/// # Panics
/// Panics when the clock has no edge of that kind; [`check_waveforms`](crate::cons::clocks)
/// rules that out.
#[must_use]
pub fn first_edge(clock: &Clock, rf: Rf) -> f64 {
    clock.edges[rf.idx()]
}

/// The first time strictly after `t` at which an edge in `edges` (times within the period `pc`,
/// all in the same unit) repeats with period `pc`.
fn next_edge(edges: &[i64], pc: i128, t: i128) -> i128 {
    edges
        .iter()
        .map(|&c| {
            let c = i128::from(c);
            c + ((t - c).div_euclid(pc) + 1) * pc
        })
        .min()
        .unwrap_or(t + pc)
}

/// The setup edge for a launch at time `t` in ps: the nearest time strictly after `t` at which
/// `capture` has an edge of kind `c_edge`, over the edges of its waveform repeated with its
/// period.
#[must_use]
pub fn setup_edge(capture: &Clock, c_edge: Rf, t: f64) -> f64 {
    let edges: Vec<i64> = edge_times(capture, c_edge).into_iter().map(to_fs).collect();
    let next = next_edge(
        &edges,
        i128::from(to_fs(capture.period)),
        i128::from(to_fs(t)),
    );
    from_fs(i64::try_from(next).unwrap_or(i64::MAX))
}

/// The relation between launch edge `l_edge` of `launch` and capture edge `c_edge` of
/// `capture`. Edges are the edges at the clock sources.
///
/// The launch edges are `e + k pl` and the capture edges `c + m pc` for whole `k` and `m`, with
/// `e` and `c` the first edges of the kinds and `pl` and `pc` the periods. Every difference
/// between a capture and a launch edge is `c - e` plus a multiple of `g = gcd(pl, pc)`, and
/// every such value occurs. So the smallest distance from a launch edge to a capture edge
/// strictly after it is `(c - e) mod g`, or `g` when that is 0, which is the setup relation.
/// For hold, the largest distance from a launch edge to its setup edge is `pc` less
/// `(e - c) mod g`, so the hold relation, `pc` less that, is `(e - c) mod g`. No launch edge is
/// left out, however long the least common period is.
///
/// All arithmetic is in integer femtoseconds, so the result does not depend on rounding order.
#[must_use]
pub fn relation(launch: &Clock, l_edge: Rf, capture: &Clock, c_edge: Rf) -> Relation {
    let (pl, pc) = (
        i128::from(to_fs(launch.period)),
        i128::from(to_fs(capture.period)),
    );
    let g = gcd(pl, pc);
    let e = i128::from(to_fs(first_edge(launch, l_edge)));
    let c = i128::from(to_fs(first_edge(capture, c_edge)));
    let setup = match (c - e).rem_euclid(g) {
        0 => g,
        r => r,
    };
    let hold = (e - c).rem_euclid(g);
    let clamp = |x: i128| i64::try_from(x).unwrap_or(i64::MAX);
    Relation {
        setup: from_fs(clamp(setup)),
        hold: from_fs(clamp(hold)),
    }
}

/// The relations of every pair of launch and capture clock edges, computed once.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Relations {
    n: usize,
    table: Vec<Relation>,
}

impl Relations {
    /// The relations among the clocks of `res`, and a `TIM0506` note for each pair of clocks
    /// whose common period is more than [`COMMON_PERIOD_FACTOR`] times the larger period.
    #[must_use]
    pub fn build(res: &Resolved) -> (Relations, Vec<Diagnostic>) {
        let n = res.clocks.len();
        let mut table = Vec::with_capacity(n * n * 4);
        for l in &res.clocks {
            for l_edge in Rf::ALL {
                for c in &res.clocks {
                    for c_edge in Rf::ALL {
                        table.push(relation(l, l_edge, c, c_edge));
                    }
                }
            }
        }
        let mut notes = Vec::new();
        for (i, l) in res.clocks.iter().enumerate() {
            for c in &res.clocks[i + 1..] {
                let (pl, pc) = (i128::from(to_fs(l.period)), i128::from(to_fs(c.period)));
                let g = gcd(pl, pc);
                let lcm = pl / g * pc;
                if lcm > COMMON_PERIOD_FACTOR * pl.max(pc) {
                    notes.push(Diagnostic::new(
                        COMMON_PERIOD_LONG,
                        format!(
                            "clocks `{}` and `{}` have a common period of {} ps, more than \
                             {COMMON_PERIOD_FACTOR} times the larger period; their closest \
                             edges are {} ps apart",
                            l.name,
                            c.name,
                            from_fs(i64::try_from(lcm).unwrap_or(i64::MAX)),
                            from_fs(i64::try_from(g).unwrap_or(i64::MAX)),
                        ),
                    ));
                }
            }
        }
        (Relations { n, table }, notes)
    }

    /// The relation from `(l, l_edge)` to `(c, c_edge)`.
    ///
    /// # Panics
    /// Panics when a clock is not one of the clocks the table was built for.
    #[must_use]
    pub fn get(&self, l: ClockId, l_edge: Rf, c: ClockId, c_edge: Rf) -> Relation {
        let i = (((l.0 as usize * 2 + l_edge.idx()) * self.n) + c.0 as usize) * 2 + c_edge.idx();
        self.table[i]
    }
}

/// The source latency of `clock` for its source edge `edge` and analysis kind `el`, in ps.
/// Without a `set_clock_latency -source` the latency is 0, the value of an ideal clock.
#[must_use]
pub fn source_latency(res: &Resolved, clock: ClockId, edge: Rf, el: El) -> f64 {
    let c = &res.clocks[clock.0 as usize];
    res.latency
        .iter()
        .rev()
        .find(|l| {
            l.source
                && l.rf == edge
                && l.el == el
                && l.clock.is_none_or(|k| k == clock)
                && match l.target {
                    Target::Clock(k) => k == clock,
                    Target::Pin(v) => c.sources.contains(&v),
                }
        })
        .map_or(0.0, |l| l.value)
}

/// The network latency of `clock` in ps for edge `edge` at `pin` (or, with no pin, at the clock
/// itself) and analysis kind `el`. A latency set on the pin wins over one set on the clock;
/// later commands win over earlier ones. Without any the latency is 0, the value of an ideal
/// clock.
#[must_use]
pub fn network_latency(
    res: &Resolved,
    pin: Option<VertexId>,
    clock: ClockId,
    edge: Rf,
    el: El,
) -> f64 {
    let hit = |want: Target| {
        res.latency
            .iter()
            .rev()
            .find(|l| {
                !l.source
                    && l.rf == edge
                    && l.el == el
                    && l.clock.is_none_or(|k| k == clock)
                    && l.target == want
            })
            .map(|l| l.value)
    };
    pin.and_then(|p| hit(Target::Pin(p)))
        .or_else(|| hit(Target::Clock(clock)))
        .unwrap_or(0.0)
}

fn edge_matches(sel: RiseFall, edge: Rf) -> bool {
    match sel {
        RiseFall::Both => true,
        RiseFall::Rise => edge == Rf::Rise,
        RiseFall::Fall => edge == Rf::Fall,
    }
}

fn kind_matches(sel: SetupHold, want: SetupHold) -> bool {
    sel == SetupHold::Both || sel == want
}

/// The ideal arrival in ps of `clock` at `pin`, for the edge `pin_edge` at the pin and analysis
/// kind `el`, when the polarity of the clock at the pin is `pol`. The first value is the edge
/// at the clock source: the same edge for polarity `Rise`, the opposite for `Fall`. The time is
/// the nominal edge time plus source and network latency.
#[must_use]
pub fn clock_arrival(
    res: &Resolved,
    pin: VertexId,
    clock: ClockId,
    pol: Rf,
    pin_edge: Rf,
    el: El,
) -> (Rf, f64) {
    let edge = if pol == Rf::Rise {
        pin_edge
    } else {
        pin_edge.flip()
    };
    let t = first_edge(&res.clocks[clock.0 as usize], edge)
        + source_latency(res, clock, edge, el)
        + network_latency(res, Some(pin), clock, pin_edge, el);
    (edge, t)
}

/// The clock uncertainty in ps for a check of kind `sh` (setup or hold) from `launch` edge
/// `l_edge` to `capture` edge `c_edge` at capture pin `pin`.
///
/// An inter-clock uncertainty (`-from`, `-to`) that matches overrides every simple one. Of
/// simple ones, one set on the pin wins over one on the capture clock. The last matching
/// command wins. Without any the value is 0.
#[must_use]
pub fn uncertainty(
    res: &Resolved,
    launch: (ClockId, Rf),
    capture: (ClockId, Rf),
    pin: Option<VertexId>,
    sh: SetupHold,
) -> f64 {
    let u = &res.uncertainty;
    if let Some(p) = u.pairs.iter().rev().find(|p| {
        p.from == launch.0
            && p.to == capture.0
            && edge_matches(p.from_edge, launch.1)
            && edge_matches(p.to_edge, capture.1)
            && kind_matches(p.sh, sh)
    }) {
        return p.value;
    }
    let simple = |want: Target| {
        u.simple
            .iter()
            .rev()
            .find(|s| s.target == want && kind_matches(s.sh, sh))
            .map(|s| s.value)
    };
    pin.and_then(|p| simple(Target::Pin(p)))
        .or_else(|| simple(Target::Clock(capture.0)))
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests;
