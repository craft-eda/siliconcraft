//! Paths, endpoint summaries and cones.
//!
//! A path is data first: [`Path`] holds one record per point, and the text report and the
//! command output are views of it.
//!
//! # What a path is
//!
//! The arrival at a vertex is the maximum (late) or minimum (early) over the arcs that end
//! there, kept per tag and edge. So the worst path of one tag and edge at an endpoint is found
//! by walking back from the endpoint: at each vertex take the first fan-in arc, in arc ID
//! order, whose predecessor arrival plus the stored arc delay is bit for bit the arrival of the
//! vertex. Both sides come from the arrays the passes wrote, so the walk needs no new delay
//! calculation. A walk that finds no such arc is `TIM0001`.
//!
//! [`Timer::critical_paths`] returns at most `timing.paths_per_endpoint` paths per endpoint,
//! each the worst path of a different `(tag, edge)` pair at the endpoint. It does not list the
//! second worst path of one tag and edge. With a through pin it returns, for each tag and edge
//! at the pin, the worst path through it: the walk back from the pin, then on along the arcs
//! whose required time at the far end minus the delay is bit for bit the required time here,
//! to the endpoint that sets it.
//!
//! # Order
//!
//! Paths are ordered by slack, then the source ID of the endpoint pin, then the edge at the
//! endpoint (rise first), then the tag ID. The four are a total order, because an endpoint
//! has one path per tag and edge, so no further key is needed.
//!
//! # Summary classes
//!
//! A tag says whether its path started at an input port or inside the design, so each launch
//! tag and edge at an endpoint is a candidate with its own class (the start is an input port or
//! not, the endpoint is an output port or not) and capture clock. An endpoint counts once in
//! each row it has a candidate in, with its worst slack there. A register path and an input
//! path on the same clock edge are two candidates.

#![allow(
    clippy::many_single_char_names,
    reason = "u and v are the ends of an arc, a an arc, d a delay, x an arrival"
)]

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_db::library::ArcKind as LibArcKind;
use craft_kernel::FixedScale;

use crate::checks::flop::{Capture, CheckEnv, captures};
use crate::checks::{EndKind, first_edge};
use crate::codes::{FEWER_PATHS, NO_OWN_CHECK};
use crate::delay::{ArcModel, DelayCalc, calc};
use crate::graph::{ArcKind, NONE, Values};
use crate::prop::bwd::{SlotIndex, find_slot};
use crate::prop::fwd::port_start;
use crate::prop::out_edges;
use crate::prop::tags::{Origin, Tag};
use crate::timer::PathPoints;
use crate::timer::{LISTED, Timer, invariant};
use crate::types::{ArcId, ClockId, El, Rf, Scenario, TagId, VertexId};

/// The scale of the fixed-point sums of slacks: 20 fractional bits of a picosecond (about
/// 1e-6 ps). An `i64` then holds 8.7e12 ps: one slack must fit it, and the sums are held in 128
/// bits, so no number of endpoints overflows; the test `tns_scale_cannot_overflow` asserts it.
pub const TNS_SCALE: FixedScale = match FixedScale::new(20) {
    Some(s) => s,
    None => panic!("20 fractional bits are a valid scale"),
};

/// Whether a point is a pin or the net after a pin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PointKind {
    /// A pin or a port.
    Pin,
    /// The net a pin drives.
    Net,
}

/// One point of a path.
#[derive(Clone, Debug, PartialEq)]
pub struct PathPoint {
    /// The pin; for a net, the pin that drives it.
    pub vertex: VertexId,
    /// Pin or net.
    pub kind: PointKind,
    /// The flat name of the pin, or the name of the net.
    pub name: String,
    /// The library cell of a cell pin.
    pub cell: Option<String>,
    /// The number of sinks of the net a pin drives; `None` at other points.
    pub fanout: Option<u32>,
    /// The load on the net a pin drives, in fF, for the edge at the pin; `None` at other
    /// points.
    pub cap: Option<f64>,
    /// The slew at the pin, in ps; a net point repeats that of its driver.
    pub slew: f64,
    /// The delay added at this point, in ps.
    pub incr: f64,
    /// The arrival time, in ps.
    pub at: f64,
    /// The edge at the pin.
    pub rf: Rf,
}

/// What starts a path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartKind {
    /// An input port with an input delay.
    InputPort,
    /// A register, launched by the given edge at its clock pin.
    Register(Rf),
    /// A pin where a clock stops being a clock and starts as data.
    ClockData,
    /// The data pin of a latch that borrowed time: the data arrived after the latch opened and
    /// left at its arrival.
    LatchBorrow,
    /// A pin where the other side of a block boundary starts the paths ([`crate::boundary`]).
    Boundary,
}

/// The launch side of a path.
#[derive(Clone, Debug, PartialEq)]
pub struct LaunchInfo {
    /// The launch clock.
    pub clock: ClockId,
    /// Its name.
    pub clock_name: String,
    /// The launch edge at the clock source.
    pub edge: Rf,
    /// The first pin of the path: the input port, the clock pin of the register or the pin
    /// where the clock starts as data.
    pub start: VertexId,
    /// What starts the path.
    pub kind: StartKind,
    /// The name of the instance of a register, or of the port.
    pub name: String,
    /// The library cell of a register.
    pub cell: Option<String>,
    /// The time of the launch edge, in ps.
    pub clock_time: f64,
    /// The clock network delay up to the start, source and network latency, in ps.
    pub latency: f64,
    /// The input delay, for an input port.
    pub ext_delay: Option<f64>,
    /// The time borrowed after the opening edge, for the data pin of a latch, in ps.
    pub borrow: Option<f64>,
    /// Whether the clock is propagated at the start, so the network latency is the
    /// propagated delay of the clock pre-pass.
    pub propagated: bool,
}

/// The capture side of a path.
#[derive(Clone, Debug, PartialEq)]
pub struct CaptureInfo {
    /// The capture clock and the parts of the required time.
    pub capture: Capture,
    /// The name of the capture clock.
    pub clock_name: String,
    /// What the endpoint is.
    pub kind: EndKind,
    /// The name of the instance of a register, or of the port.
    pub name: String,
    /// The library cell of a register.
    pub cell: Option<String>,
    /// Whether the capture clock is propagated at the capture pin.
    pub propagated: bool,
}

/// A path from a startpoint to an endpoint.
#[derive(Clone, Debug, PartialEq)]
pub struct Path {
    /// The endpoint pin.
    pub endpoint: VertexId,
    /// The flat name of the endpoint pin.
    pub endpoint_name: String,
    /// Late for a setup path, early for a hold path.
    pub el: El,
    /// The edge of the data at the endpoint.
    pub rf: Rf,
    /// The launch tag.
    pub tag: TagId,
    /// The points, from the startpoint to the endpoint.
    pub points: Vec<PathPoint>,
    /// The launch side.
    pub launch: LaunchInfo,
    /// The capture side. `None` when the endpoint has no check of its own for the required
    /// time of the path: the logic behind it sets that time (`TIM0705`).
    pub capture: Option<CaptureInfo>,
    /// The arrival time at the endpoint, in ps.
    pub arrival: f64,
    /// The required time at the endpoint, in ps.
    pub required: f64,
    /// The slack in ps: required minus arrival for setup, arrival minus required for hold.
    pub slack: f64,
    /// The abstract estimated cell views (`Master::estimated`) the path passes through, sorted
    /// and without repeats. The path timing through them is a model estimate.
    pub estimated: Vec<String>,
    /// The name of the scenario the path is of, with more than one scenario;  with one.
    pub scenario: Option<String>,
}

/// Which paths to return.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PathFilter {
    /// Only paths captured by this clock.
    pub clock: Option<ClockId>,
    /// Only paths to this endpoint.
    pub endpoint: Option<VertexId>,
    /// Only paths through this pin.
    pub through: Option<VertexId>,
    /// Only paths of this launch tag.
    pub tag: Option<TagId>,
    /// Late for setup paths, early for hold paths.
    pub el: El,
}

/// Setup or hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Check {
    /// The late side.
    Setup,
    /// The early side.
    Hold,
}

impl Check {
    /// The name used in reports and metrics: `setup` or `hold`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Check::Setup => "setup",
            Check::Hold => "hold",
        }
    }

    /// The analysis kind of the check.
    #[must_use]
    pub fn el(self) -> El {
        match self {
            Check::Setup => El::Late,
            Check::Hold => El::Early,
        }
    }
}

/// Where a path starts and ends, as a class of the summary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PathClass {
    /// From a register to a register.
    RegToReg,
    /// From an input port to a register.
    InToReg,
    /// From a register to an output port.
    RegToOut,
    /// From an input port to an output port.
    InToOut,
    /// To a pin that ends at the required times of the other side of a block boundary.
    Boundary,
    /// The classes together.
    All,
}

impl PathClass {
    /// The name used in reports: `reg_to_reg`, `in_to_reg`, `reg_to_out`, `in_to_out` or `all`.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            PathClass::RegToReg => "reg_to_reg",
            PathClass::InToReg => "in_to_reg",
            PathClass::RegToOut => "reg_to_out",
            PathClass::InToOut => "in_to_out",
            PathClass::Boundary => "boundary",
            PathClass::All => "all",
        }
    }
}

/// The group of a summary row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum PathGroup {
    /// The paths captured by this clock.
    Clock(ClockId),
    /// The checks with no capture clock: maximum delays at output ports without an output
    /// delay.
    Unclocked,
    /// The whole design: every endpoint once, with its worst slack across the capture clocks.
    /// Only the row of all classes exists for it.
    Total,
}

/// One row of the summary.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SummaryRow {
    /// The capture clock.
    pub group: PathGroup,
    /// Setup or hold.
    pub check: Check,
    /// The class of the endpoints of the row.
    pub class: PathClass,
    /// The worst slack in ps.
    pub wns: f64,
    /// The sum of the negative slacks in ps, summed in fixed point at [`TNS_SCALE`].
    pub tns: f64,
    /// The same sum as the integer of the fixed point (units of `2^-20` ps), so a caller can add
    /// the sums of several timers with no rounding.
    pub tns_fixed: i128,
    /// The number of endpoints with a negative slack.
    pub violators: u32,
}

/// A path before it is walked: the worst of one tag and edge at one endpoint.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Cand {
    /// The slack in ps.
    pub slack: f64,
    /// The source ID of the endpoint pin.
    pub src: u32,
    /// The edge at the endpoint.
    pub rf: Rf,
    /// The launch tag.
    pub tag: TagId,
    /// The index of the endpoint in `Timer::endpoints`.
    pub ei: usize,
    /// The tag slot at the endpoint.
    pub slot: usize,
}

/// The total order of paths: slack, endpoint source ID, edge, tag. A `-0.0` slack equals `0.0`.
pub(crate) fn cmp_cand(a: &Cand, b: &Cand) -> std::cmp::Ordering {
    (a.slack + 0.0)
        .total_cmp(&(b.slack + 0.0))
        .then(a.src.cmp(&b.src))
        .then(a.rf.cmp(&b.rf))
        .then(a.tag.cmp(&b.tag))
}

/// `a` and `b` are the same bits.
fn same(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits()
}

/// The name in reports of the clock of a path with no launch clock or of a check with no
/// capture clock (`cons::UNCLOCKED`). Only a report shows it: the path group and the metrics
/// of such checks are of their own ([`PathGroup::Unclocked`]), so a clock of the constraints
/// with this name is never mixed up with it.
pub const UNCLOCKED_NAME: &str = "(unclocked)";

/// Where a walk back ends.
#[derive(Clone, Copy, Debug)]
enum Start {
    /// An input port: the index of the input delay in the resolved constraints and the delay
    /// of its driving cell.
    Port { index: usize, drive: f64 },
    /// An input port without an input delay that a maximum delay starts a path at, at 0: the
    /// delay of its driving cell.
    Unclocked { drive: f64 },
    /// The clock-to-output arc of a register.
    Launch {
        arc: ArcId,
        ck: VertexId,
        pin_edge: Rf,
        at: f64,
    },
    /// A clock that starts as data.
    ClockData { at: f64 },
    /// A pin seeded with the arrivals of the other side of a block boundary.
    Boundary { at: f64 },
    /// The data-to-output arc of a latch that borrowed: the data pin, its edge, the time the
    /// data left it and the time the latch opened.
    Borrow {
        arc: ArcId,
        d: VertexId,
        rf: Rf,
        at: f64,
        opens: f64,
    },
}

/// One vertex of a walk.
#[derive(Clone, Copy, Debug)]
struct Hop {
    v: VertexId,
    slot: usize,
    rf: Rf,
    /// The arc from the previous vertex of the path to this one; for a register, the
    /// clock-to-output arc.
    via: Option<ArcId>,
    /// The arrival at the vertex on this path.
    at: f64,
}

/// The vertices of a path from the endpoint back to the start, and what starts it.
pub(crate) struct Walk {
    hops: Vec<Hop>,
    start: Start,
}

/// One step back from a vertex.
enum Step {
    Pred {
        u: VertexId,
        slot: usize,
        rf: Rf,
        arc: ArcId,
    },
    Start(Start),
}

/// The vertices between a pin and an endpoint, and the position of each in the list.
struct Cone {
    members: Vec<usize>,
    pos: Vec<u32>,
}

/// The best arrival at a vertex for one edge, with the arc and the edge before it.
type Best = Option<(f64, ArcId, Rf)>;

/// The name of the instance of a pin name, or the name itself for a port.
fn instance_of(pin: &str) -> String {
    craft_core::hier_name::split_pin(pin)
        .map_or(pin, |(i, _)| i)
        .to_owned()
}

impl Timer {
    fn check_env(&self) -> CheckEnv<'_> {
        CheckEnv {
            graph: &self.graph,
            lib: &self.sv[self.cur].lib,
            calc: calc(self.mode) as &dyn DelayCalc,
            res: &self.res,
            clk: &self.clk,
            ct: &self.sv[self.cur].ct,
            rel: &self.rel,
            tags: &self.sv[self.cur].tags,
            vals: &self.sv[self.cur].vals,
            out_delays: &self.out_delays,
            hold_off: self.buffered.is_some(),
            boundary: &self.bseeds,
        }
    }

    /// The slack of tag slot `slot` for edge `rf`, if it has an arrival and a required time.
    fn slot_slack(&self, slot: usize, el: El, rf: Rf) -> Option<f64> {
        let a = self.sv[self.cur].vals.arrival[Values::time_ix(slot, el, rf)];
        let r = self.sv[self.cur].vals.required[Values::time_ix(slot, el, rf)];
        if !(a.is_finite() && r.is_finite()) {
            return None;
        }
        Some(match el {
            El::Late => r - a,
            El::Early => a - r,
        })
    }

    /// The candidates of endpoint `ei` for `el`: one per tag slot and edge with a slack.
    fn candidates(&self, ei: usize, el: El) -> Vec<Cand> {
        let v = self.endpoints[ei].vertex;
        let src = self.graph.vertex_src[v.0 as usize].0;
        let mut out = Vec::new();
        for slot in self.slots(v) {
            for rf in Rf::ALL {
                if let Some(slack) = self.slot_slack(slot, el, rf) {
                    out.push(Cand {
                        slack,
                        src,
                        rf,
                        tag: self.sv[self.cur].vals.tag_slots[slot],
                        ei,
                        slot,
                    });
                }
            }
        }
        out
    }

    /// The worst candidate of endpoint `ei` for `el`.
    pub(crate) fn worst(&self, ei: usize, el: El) -> Option<Cand> {
        self.candidates(ei, el).into_iter().min_by(cmp_cand)
    }

    /// The worst slack in ps of every timed endpoint for `el`, in endpoint order, with the index
    /// of the endpoint in [`Timer::endpoints`]. Endpoints with no capture clock or no launch
    /// have no slack and are not listed.
    ///
    /// # Errors
    /// As [`Timer::slack`].
    pub fn endpoint_slacks(
        &mut self,
        sc: Scenario,
        el: El,
    ) -> Result<Vec<(usize, f64)>, Diagnostic> {
        let mut best: BTreeMap<usize, f64> = BTreeMap::new();
        let list = self.scenario_list(sc, Some(el))?;
        let many = list.len() > 1;
        let mut one = Vec::new();
        for s in list {
            let got: Vec<(usize, f64)> = self.with_scenario(s, |t| {
                t.ensure()?;
                Ok((0..t.endpoints.len())
                    .filter(|&i| t.constrained[i])
                    .filter_map(|i| t.worst(i, el).map(|c| (i, c.slack + 0.0)))
                    .collect())
            })?;
            if many {
                for (i, x) in got {
                    let e = best.entry(i).or_insert(x);
                    *e = e.min(x);
                }
            } else {
                one = got;
            }
        }
        if many {
            return Ok(best.into_iter().collect());
        }
        Ok(one)
    }

    /// The slack of every vertex for `el`, indexed by vertex ID: the minimum over its tags and
    /// edges. A vertex with no constrained path has `f64::INFINITY`, which means no
    /// constraint. It is never NaN. Callers that weight by slack must treat infinity as such.
    /// The vector has an entry for every vertex ID, spare slots included (`f64::INFINITY`), so
    /// its length is [`Graph::vertices`](crate::graph::Graph::vertices) and changes when a
    /// topology edit or a renumbering changes the layout; index it only with IDs read from
    /// the timer since.
    ///
    /// # Errors
    /// As [`Timer::slack`].
    pub fn pin_slack_all(&mut self, sc: Scenario, el: El) -> Result<Vec<f64>, Diagnostic> {
        let mut out: Vec<f64> = Vec::new();
        for s in self.scenario_list(sc, Some(el))? {
            let got: Vec<f64> = self.with_scenario(s, |t| {
                t.ensure()?;
                Ok((0..t.graph.vertices())
                    .map(|v| {
                        let mut best = f64::INFINITY;
                        for slot in t.slots(VertexId(u32::try_from(v).unwrap_or(u32::MAX))) {
                            for rf in Rf::ALL {
                                if let Some(s) = t.slot_slack(slot, el, rf) {
                                    best = best.min(s + 0.0);
                                }
                            }
                        }
                        best
                    })
                    .collect())
            })?;
            if out.is_empty() {
                out = got;
            } else {
                for (o, x) in out.iter_mut().zip(got) {
                    *o = o.min(x);
                }
            }
        }
        if out.is_empty() {
            out = vec![f64::INFINITY; self.graph.vertices()];
        }
        Ok(out)
    }

    /// The vertices reached from `v` along the fan-in arcs (`backward`) or the fan-out arcs,
    /// `v` included, in the order of `Graph::key` (level, then source pin), which is a
    /// topological order and the vertex order of a graph as built. A clock-to-output arc (a
    /// cut arc) is crossed only with `cross_cut`: the public cones cross it, the search of
    /// `walks_to` never does.
    fn cone(&self, v: VertexId, backward: bool, cross_cut: bool) -> Vec<VertexId> {
        let g = &self.graph;
        let mut seen = vec![false; g.vertices()];
        let mut stack = vec![v.0];
        seen[v.0 as usize] = true;
        while let Some(x) = stack.pop() {
            let rows = if backward { &g.fanin } else { &g.fanout };
            for &a in rows.row(x as usize) {
                let ai = a.0 as usize;
                if g.arcs.disabled[ai]
                    || matches!(g.arcs.kind[ai], ArcKind::Check(_))
                    || (!cross_cut && g.arcs.cut[ai])
                {
                    continue;
                }
                let y = if backward {
                    g.arcs.from[ai]
                } else {
                    g.arcs.to[ai]
                };
                if !seen[y as usize] {
                    seen[y as usize] = true;
                    stack.push(y);
                }
            }
        }
        let mut out: Vec<VertexId> = seen
            .iter()
            .enumerate()
            .filter(|(_, s)| **s)
            .map(|(i, _)| VertexId(u32::try_from(i).unwrap_or(u32::MAX)))
            .collect();
        if g.edited {
            out.sort_by_key(|v| g.key(v.0));
        }
        out
    }

    /// The vertices from which a path of timed arcs leads to `v`, `v` included, in the order
    /// of `Graph::key` (ascending vertex order in a graph as built). Check arcs are not
    /// followed.
    #[must_use]
    pub fn fanin_cone(&self, v: VertexId) -> Vec<VertexId> {
        self.cone(v, true, true)
    }

    /// The vertices that a path of timed arcs from `v` leads to, `v` included, in the order of
    /// `Graph::key` (ascending vertex order in a graph as built). Check arcs are not followed.
    #[must_use]
    pub fn fanout_cone(&self, v: VertexId) -> Vec<VertexId> {
        self.cone(v, false, true)
    }

    /// The load in fF on the net that pin `v` drives in scenario `sc`, the larger edge, late;
    /// `None` for a pin that drives no net.
    ///
    /// # Errors
    /// `TIM0001` for [`Scenario::WORST`] or a scenario the timer does not have.
    pub fn driven_load(&self, sc: Scenario, v: VertexId) -> Result<Option<f64>, Diagnostic> {
        let s = usize::from(self.one_scenario(sc)?);
        let Some(&n) = self.drives.get(v.0 as usize) else {
            return Ok(None);
        };
        Ok((n != NONE).then(|| {
            Rf::ALL
                .iter()
                .map(|&rf| self.net_cap_in(s, n as usize, El::Late, rf))
                .fold(0.0, f64::max)
        }))
    }

    /// The load on the net `n` for analysis kind `el` and edge `rf` at the driver, in fF.
    fn net_cap(&self, n: usize, el: El, rf: Rf) -> f64 {
        self.net_cap_in(self.cur, n, el, rf)
    }

    /// As [`Timer::net_cap`] for the scenario `s` (an index of `sv`).
    fn net_cap_in(&self, s: usize, n: usize, el: El, rf: Rf) -> f64 {
        self.net_hop(n).load(&self.sv[s].loads[n], el, rf)
    }

    /// The name of clock `c` for reports: [`UNCLOCKED_NAME`] for a path or check with no clock.
    #[must_use]
    pub fn clock_name(&self, c: ClockId) -> String {
        if c == crate::cons::UNCLOCKED {
            UNCLOCKED_NAME.to_owned()
        } else {
            self.res.clocks[c.0 as usize].name.clone()
        }
    }

    /// The slots of vertex `u` whose tag the path has as `tag` at vertex `v`, the end of an arc
    /// from `u`: the slot of `tag` itself unless `v` is in a `-through` list, which moves the
    /// exception state on. In slot order.
    fn pred_slots(&self, u: usize, v: usize, tag: TagId, rf: Rf) -> Vec<usize> {
        let through = u32::try_from(v).is_ok_and(|x| self.res.exc_index.is_through(x));
        if !through {
            return find_slot(SlotIndex::of(&self.sv[self.cur].vals), u, tag)
                .into_iter()
                .collect();
        }
        let step = self.stepper();
        self.slots(VertexId(u32::try_from(u).unwrap_or(NONE)))
            .filter(|&s| step.at(self.sv[self.cur].vals.tag_slots[s], v, rf) == Some(tag))
            .collect()
    }

    /// The arc that gives vertex `v` the arrival `x` of `tag` for `el` and `rf`.
    #[allow(clippy::too_many_lines, reason = "one arm per kind of fan-in arc")]
    fn step_back(&self, v: VertexId, tag_id: TagId, el: El, rf: Rf, x: f64) -> Option<Step> {
        let g = &self.graph;
        let tag = self.sv[self.cur].tags.get(tag_id)?;
        let vals = &self.sv[self.cur].vals;
        for &a in g.fanin.row(v.0 as usize) {
            let ai = a.0 as usize;
            if g.arcs.disabled[ai] {
                continue;
            }
            let u = g.arcs.from[ai] as usize;
            let uid = VertexId(g.arcs.from[ai]);
            match g.arcs.kind[ai] {
                ArcKind::Check(_) => {}
                ArcKind::Net(_) => {
                    for su in self.pred_slots(u, v.0 as usize, tag_id, rf) {
                        let xu = vals.arrival[Values::time_ix(su, el, rf)];
                        let d = self.sv[self.cur].arc_delay.get(ai)[el.idx()][rf.idx()][rf.idx()];
                        if same(xu + d, x) {
                            return Some(Step::Pred {
                                u: uid,
                                slot: su,
                                rf,
                                arc: a,
                            });
                        }
                    }
                }
                ArcKind::Cell(m) => {
                    if matches!(g.models[m as usize], ArcModel::Through(_)) {
                        if let Some(step) = self.through_step(a, v, tag_id, el, rf, x) {
                            return Some(step);
                        }
                        continue;
                    }
                    let ArcModel::Lib(la) = g.models[m as usize] else {
                        continue;
                    };
                    let rec = &self.sv[self.cur].lib.arcs[la as usize];
                    if g.arcs.cut[ai] {
                        if tag.from != Origin::Internal {
                            continue;
                        }
                        if rec.kind == LibArcKind::Combinational {
                            if let Some(s) = self.borrow_start(a, uid, tag, el, rf, x) {
                                return Some(Step::Start(s));
                            }
                            continue;
                        }
                        let pin_edge = match rec.kind {
                            LibArcKind::RisingEdge => Rf::Rise,
                            LibArcKind::FallingEdge => Rf::Fall,
                            _ => continue,
                        };
                        for &(_, c, pol) in self.clk.pins_at(uid) {
                            let (edge, at) = self.clocks().arrival(uid, c, pol, pin_edge, el);
                            if tag.clock != c || tag.edge != edge {
                                continue;
                            }
                            let d = self.sv[self.cur].arc_delay.get(ai)[el.idx()][pin_edge.idx()]
                                [rf.idx()];
                            if same(at + d, x) {
                                return Some(Step::Start(Start::Launch {
                                    arc: a,
                                    ck: uid,
                                    pin_edge,
                                    at,
                                }));
                            }
                        }
                    } else if !self.clk.is_member(uid) {
                        let preds = self.pred_slots(u, v.0 as usize, tag_id, rf);
                        for in_rf in Rf::ALL {
                            if !out_edges(rec.sense, in_rf).contains(&rf) {
                                continue;
                            }
                            for &su in &preds {
                                let xu = vals.arrival[Values::time_ix(su, el, in_rf)];
                                let d = self.sv[self.cur].arc_delay.get(ai)[el.idx()][in_rf.idx()]
                                    [rf.idx()];
                                if same(xu + d, x) {
                                    return Some(Step::Pred {
                                        u: uid,
                                        slot: su,
                                        rf: in_rf,
                                        arc: a,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        if let Some(seed) = self.bseeds.start.get(&v)
            && let Some(arr) = crate::boundary::seeded_arrival(seed, &tag)
            && same(arr[el.idx()][rf.idx()], x)
        {
            return Some(Step::Start(Start::Boundary { at: x }));
        }
        if tag.from == Origin::Port
            && let Some((index, drive)) = self.port_start_of(v, tag, el, rf, x)
        {
            return Some(Step::Start(Start::Port { index, drive }));
        }
        if tag.from == Origin::Port
            && tag.clock == crate::cons::UNCLOCKED
            && !self.in_delays.contains_key(&v)
            && let Some((drive, _)) = port_start(&self.env(), v.0 as usize, el, rf)
            && same(0.0 + drive, x)
        {
            return Some(Step::Start(Start::Unclocked { drive }));
        }
        for &(_, c, pol) in self.clk.starts_at(v) {
            if tag.from != Origin::Internal {
                break;
            }
            let (edge, at, _) = self.clocks().start(v, c, pol, rf, el);
            if tag.clock == c && tag.edge == edge && same(at, x) {
                return Some(Step::Start(Start::ClockData { at }));
            }
        }
        None
    }

    /// The step back over the through arc `a` of a block cell into `v`: the predecessor slot
    /// and edge whose arrival plus the delay of the arc is the arrival `x`.
    fn through_step(
        &self,
        a: ArcId,
        v: VertexId,
        tag_id: TagId,
        el: El,
        rf: Rf,
        x: f64,
    ) -> Option<Step> {
        let ai = a.0 as usize;
        let u = self.graph.arcs.from[ai] as usize;
        let vals = &self.sv[self.cur].vals;
        for in_rf in Rf::ALL {
            let d = self.sv[self.cur].arc_delay.get(ai)[el.idx()][in_rf.idx()][rf.idx()];
            if !d.is_finite() {
                continue;
            }
            for su in self.pred_slots(u, v.0 as usize, tag_id, rf) {
                let xu = vals.arrival[Values::time_ix(su, el, in_rf)];
                if same(xu + d, x) {
                    return Some(Step::Pred {
                        u: VertexId(self.graph.arcs.from[ai]),
                        slot: su,
                        rf: in_rf,
                        arc: a,
                    });
                }
            }
        }
        None
    }

    /// The start of a path at the data pin `d` of a latch whose data-to-output arc `a` gives
    /// the arrival `x` of `tag` for `el` and edge `rf` at the output: the latch borrowed.
    fn borrow_start(
        &self,
        a: ArcId,
        d: VertexId,
        tag: Tag,
        el: El,
        rf: Rf,
        x: f64,
    ) -> Option<Start> {
        let ai = a.0 as usize;
        let ArcKind::Cell(m) = self.graph.arcs.kind[ai] else {
            return None;
        };
        let ArcModel::Lib(la) = self.graph.models[m as usize] else {
            return None;
        };
        let sense = self.sv[self.cur].lib.arcs[la as usize].sense;
        // The seed tags carry no exception state; the output tag has the state of the latch
        // as a startpoint.
        let l =
            self.sv[self.cur].seeds.get(&d.0)?.tags.iter().find(|l| {
                (l.tag.clock, l.tag.edge, l.tag.from) == (tag.clock, tag.edge, tag.from)
            })?;
        for in_rf in Rf::ALL {
            if !out_edges(sense, in_rf).contains(&rf) {
                continue;
            }
            let (at, delay) = (
                l.at[el.idx()][in_rf.idx()],
                self.sv[self.cur].arc_delay.get(ai)[el.idx()][in_rf.idx()][rf.idx()],
            );
            if at.is_finite() && delay.is_finite() && same(at + delay, x) {
                return Some(Start::Borrow {
                    arc: a,
                    d,
                    rf: in_rf,
                    at,
                    opens: l.opens[el.idx()],
                });
            }
        }
        None
    }

    /// Walks back from slot `slot` of endpoint vertex `end` for edge `rf`.
    pub(crate) fn walk(
        &self,
        end: VertexId,
        slot: usize,
        el: El,
        rf: Rf,
    ) -> Result<Walk, Diagnostic> {
        self.walked
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut hops = Vec::new();
        let (mut v, mut slot, mut rf) = (end, slot, rf);
        for _ in 0..=self.graph.vertices() {
            let x = self.sv[self.cur].vals.arrival[Values::time_ix(slot, el, rf)];
            let tag = self.sv[self.cur].vals.tag_slots[slot];
            match self.step_back(v, tag, el, rf, x) {
                Some(Step::Pred {
                    u,
                    slot: s,
                    rf: r,
                    arc,
                }) => {
                    hops.push(Hop {
                        v,
                        slot,
                        rf,
                        via: Some(arc),
                        at: x,
                    });
                    (v, slot, rf) = (u, s, r);
                }
                Some(Step::Start(start)) => {
                    let via = match start {
                        Start::Launch { arc, .. } | Start::Borrow { arc, .. } => Some(arc),
                        _ => None,
                    };
                    hops.push(Hop {
                        v,
                        slot,
                        rf,
                        via,
                        at: x,
                    });
                    return Ok(Walk { hops, start });
                }
                None => {
                    return Err(invariant(format!(
                        "no arc gives pin `{}` its {} arrival for tag {}; the walk back from `{}` stops",
                        self.name(v),
                        if el == El::Late { "late" } else { "early" },
                        tag.0,
                        self.name(end),
                    )));
                }
            }
        }
        Err(invariant(format!(
            "the walk back from `{}` does not end",
            self.name(end)
        )))
    }

    /// The input delay of port `v` that gives it the arrival `x` for `tag`, `el` and `rf`, and
    /// the delay of its driving cell. The sum is built in the order of the forward pass, so
    /// the comparison is on bits.
    fn port_start_of(&self, v: VertexId, tag: Tag, el: El, rf: Rf, x: f64) -> Option<(usize, f64)> {
        let range = self.in_delays.get(&v)?;
        let (drive, _) = port_start(&self.env(), v.0 as usize, el, rf)?;
        for i in range.clone() {
            let d = &self.res.io_delays[i];
            if d.el == el && d.rf == rf && d.clock == tag.clock && io_edge(d) == tag.edge {
                let (source, network) = self.clocks().io_latency_parts(d, tag.edge, d.el);
                let base =
                    first_edge(&self.res.clocks[d.clock.0 as usize], tag.edge) + source + network;
                if same(base + d.value + drive, x) {
                    return Some((i, drive));
                }
            }
        }
        None
    }

    /// The capture of endpoint `ei` that sets the required time of slot `slot`; `None` when no
    /// check gives that value, which is the case when the logic behind the endpoint sets it.
    fn capture_of(
        &self,
        ei: usize,
        slot: usize,
        el: El,
        rf: Rf,
    ) -> Result<Option<Capture>, Diagnostic> {
        let ep = &self.endpoints[ei];
        let tag = self.sv[self.cur]
            .tags
            .get(self.sv[self.cur].vals.tag_slots[slot])
            .ok_or_else(|| invariant("a tag slot has no tag"))?;
        let req = self.sv[self.cur].vals.required[Values::time_ix(slot, el, rf)];
        Ok(captures(&self.check_env(), ep, &tag, slot)
            .into_iter()
            .find(|(e, r, c)| *e == el && *r == rf && same(c.required, req))
            .map(|c| c.2))
    }

    /// The capture clock of a candidate for the groups of the summary: that of its capture, or,
    /// when logic behind the endpoint sets the required time, that of the check that comes
    /// nearest to it (the lowest required time for setup, the highest for hold).
    fn capture_clock(&self, ei: usize, slot: usize, el: El, rf: Rf) -> Result<ClockId, Diagnostic> {
        if let Some(c) = self.capture_of(ei, slot, el, rf)? {
            return Ok(c.clock);
        }
        let ep = &self.endpoints[ei];
        let tag = self.sv[self.cur]
            .tags
            .get(self.sv[self.cur].vals.tag_slots[slot])
            .ok_or_else(|| invariant("a tag slot has no tag"))?;
        let mut best: Option<Capture> = None;
        for (e, r, c) in captures(&self.check_env(), ep, &tag, slot) {
            if e == el && r == rf {
                let better = best.is_none_or(|b| match el {
                    El::Late => c.required < b.required,
                    El::Early => c.required > b.required,
                });
                if better {
                    best = Some(c);
                }
            }
        }
        best.map(|c| c.clock).ok_or_else(|| {
            invariant(format!(
                "endpoint `{}` has a slack and no check",
                self.name(ep.vertex)
            ))
        })
    }

    fn pin_point(&self, v: VertexId, el: El, rf: Rf, incr: f64, at: f64) -> PathPoint {
        self.points_built
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        PathPoint {
            vertex: v,
            kind: PointKind::Pin,
            name: self.name(v),
            cell: self.cell_name(v),
            fanout: None,
            cap: None,
            slew: self.sv[self.cur].vals.slew[Values::slew_ix(v.0 as usize, el, rf)],
            incr,
            at,
            rf,
        }
    }

    /// The library cell name of the cell of vertex `v`; `None` for a port.
    #[must_use]
    pub fn cell_name(&self, v: VertexId) -> Option<String> {
        self.info[v.0 as usize]
            .cell
            .map(|c| self.sv[self.cur].lib.cell(c).name.clone())
    }

    /// The index of the endpoint at vertex `v`, if it is one.
    fn endpoint_at(&self, v: VertexId) -> Option<usize> {
        self.endpoints.binary_search_by_key(&v, |e| e.vertex).ok()
    }

    /// Extends a walk back to a pin forward to the endpoint that sets its required time. The
    /// arcs are those the backward pass used: the first fan-out arc whose required time at its
    /// end minus its delay is bit for bit the required time here. The walk ends at an
    /// endpoint whose own check gives the required time, or at an endpoint that has none of
    /// its own (the logic behind it sets the time). The arrival of each new hop is the arrival
    /// before it plus the delay of the arc, as in the forward pass.
    fn extend_forward(&self, back: Walk, el: El) -> Result<(Walk, usize), Diagnostic> {
        let g = &self.graph;
        let first = back.hops[0];
        let mut tag_id = self.sv[self.cur].vals.tag_slots[first.slot];
        let step = self.stepper();
        let mut fwd: Vec<Hop> = Vec::new();
        let mut cur = first;
        for _ in 0..=g.vertices() {
            let r = self.sv[self.cur].vals.required[Values::time_ix(cur.slot, el, cur.rf)];
            let own = self.endpoint_at(cur.v);
            if let Some(ei) = own
                && self.constrained[ei]
                && self.capture_of(ei, cur.slot, el, cur.rf)?.is_some()
            {
                return Ok((join(fwd, back), ei));
            }
            let one = [cur.rf];
            let mut next = None;
            'arcs: for &a in g.fanout.row(cur.v.0 as usize) {
                let ai = a.0 as usize;
                if g.arcs.disabled[ai] || g.arcs.cut[ai] {
                    continue;
                }
                let outs: &[Rf] = match g.arcs.kind[ai] {
                    ArcKind::Check(_) => continue,
                    ArcKind::Net(_) => &one,
                    ArcKind::Cell(m) => {
                        let ArcModel::Lib(la) = g.models[m as usize] else {
                            continue;
                        };
                        out_edges(self.sv[self.cur].lib.arcs[la as usize].sense, cur.rf)
                    }
                };
                let to = VertexId(g.arcs.to[ai]);
                for &out_rf in outs {
                    // The tag of the path at the end of the arc depends on the edge there.
                    let Some(tv) = step.at(tag_id, to.0 as usize, out_rf) else {
                        continue;
                    };
                    let Some(sv) =
                        find_slot(SlotIndex::of(&self.sv[self.cur].vals), to.0 as usize, tv)
                    else {
                        continue;
                    };
                    let d =
                        self.sv[self.cur].arc_delay.get(ai)[el.idx()][cur.rf.idx()][out_rf.idx()];
                    let rv = self.sv[self.cur].vals.required[Values::time_ix(sv, el, out_rf)];
                    if d.is_finite() && rv.is_finite() && same(rv - d, r) {
                        next = Some((
                            Hop {
                                v: to,
                                slot: sv,
                                rf: out_rf,
                                via: Some(a),
                                at: cur.at + d,
                            },
                            tv,
                        ));
                        break 'arcs;
                    }
                }
            }
            match next {
                Some((h, tv)) => {
                    fwd.push(h);
                    cur = h;
                    tag_id = tv;
                }
                None => {
                    // Only an endpoint can end a path without a check of its own.
                    return match own {
                        Some(ei) => Ok((join(fwd, back), ei)),
                        None => Err(invariant(format!(
                            "no arc carries the required time of pin `{}` on to an endpoint",
                            self.name(cur.v)
                        ))),
                    };
                }
            }
        }
        Err(invariant("the walk forward does not end"))
    }

    /// The path of `walk`, which ends at endpoint `ei`.
    #[allow(
        clippy::too_many_lines,
        reason = "one arm per kind of start and per kind of arc"
    )]
    pub(crate) fn build_path(&self, ei: usize, walk: &Walk, el: El) -> Result<Path, Diagnostic> {
        let ep = &self.endpoints[ei];
        let last = walk.hops[0];
        let (slot, rf) = (last.slot, last.rf);
        let g = &self.graph;
        let tag_id = self.sv[self.cur].vals.tag_slots[slot];
        let tag = self.sv[self.cur]
            .tags
            .get(tag_id)
            .ok_or_else(|| invariant("a tag slot has no tag"))?;
        let arrival = last.at;
        let required = self.sv[self.cur].vals.required[Values::time_ix(slot, el, rf)];
        let launch_clock = self.clock_name(tag.clock);
        let clock_time = if tag.clock == crate::cons::UNCLOCKED {
            0.0
        } else {
            first_edge(&self.res.clocks[tag.clock.0 as usize], tag.edge)
        };

        let keep = self.path_points == PathPoints::Keep;
        let mut points: Vec<PathPoint> = Vec::new();
        let mut launch = None;
        for (k, hop) in walk.hops.iter().rev().enumerate() {
            let x = hop.at;
            if k == 0 {
                match walk.start {
                    Start::Port { index, drive } => {
                        let d = &self.res.io_delays[index];
                        let latency = self.clocks().io_latency(d, tag.edge, d.el);
                        if keep {
                            points.push(self.pin_point(hop.v, el, hop.rf, drive, x));
                        }
                        launch = Some(LaunchInfo {
                            clock: tag.clock,
                            clock_name: launch_clock.clone(),
                            edge: tag.edge,
                            start: hop.v,
                            kind: StartKind::InputPort,
                            name: self.name(hop.v),
                            cell: None,
                            clock_time,
                            latency,
                            ext_delay: Some(d.value),
                            borrow: None,
                            propagated: self.sv[self.cur].ct.prop_clock.get(d.clock.0 as usize)
                                == Some(&true),
                        });
                    }
                    Start::Unclocked { drive } => {
                        if keep {
                            points.push(self.pin_point(hop.v, el, hop.rf, drive, x));
                        }
                        launch = Some(LaunchInfo {
                            clock: tag.clock,
                            clock_name: launch_clock.clone(),
                            edge: tag.edge,
                            start: hop.v,
                            kind: StartKind::InputPort,
                            name: self.name(hop.v),
                            cell: None,
                            clock_time,
                            latency: 0.0,
                            ext_delay: None,
                            borrow: None,
                            propagated: false,
                        });
                    }
                    Start::Launch {
                        arc,
                        ck,
                        pin_edge,
                        at,
                    } => {
                        if keep {
                            points.push(self.pin_point(ck, el, pin_edge, 0.0, at));
                        }
                        let d = self.sv[self.cur].arc_delay.get(arc.0 as usize)[el.idx()]
                            [pin_edge.idx()][hop.rf.idx()];
                        if keep {
                            points.push(self.pin_point(hop.v, el, hop.rf, d, x));
                        }
                        launch = Some(LaunchInfo {
                            clock: tag.clock,
                            clock_name: launch_clock.clone(),
                            edge: tag.edge,
                            start: ck,
                            kind: StartKind::Register(pin_edge),
                            name: instance_of(&self.name(ck)),
                            cell: self.cell_name(ck),
                            clock_time,
                            latency: at - clock_time,
                            ext_delay: None,
                            borrow: None,
                            propagated: self.clocks().propagated_any(ck, tag.clock),
                        });
                    }
                    Start::Borrow {
                        arc,
                        d,
                        rf: d_rf,
                        at,
                        opens,
                    } => {
                        if keep {
                            points.push(self.pin_point(d, el, d_rf, 0.0, at));
                        }
                        let delay = self.sv[self.cur].arc_delay.get(arc.0 as usize)[el.idx()]
                            [d_rf.idx()][hop.rf.idx()];
                        if keep {
                            points.push(self.pin_point(hop.v, el, hop.rf, delay, x));
                        }
                        launch = Some(LaunchInfo {
                            clock: tag.clock,
                            clock_name: launch_clock.clone(),
                            edge: tag.edge,
                            start: d,
                            kind: StartKind::LatchBorrow,
                            name: instance_of(&self.name(d)),
                            cell: self.cell_name(d),
                            clock_time,
                            latency: opens - clock_time,
                            ext_delay: None,
                            borrow: Some(at - opens),
                            propagated: self.sv[self.cur].ct.prop_clock.get(tag.clock.0 as usize)
                                == Some(&true),
                        });
                    }
                    Start::Boundary { at } => {
                        if keep {
                            points.push(self.pin_point(hop.v, el, hop.rf, 0.0, x));
                        }
                        launch = Some(LaunchInfo {
                            clock: tag.clock,
                            clock_name: launch_clock.clone(),
                            edge: tag.edge,
                            start: hop.v,
                            kind: StartKind::Boundary,
                            name: self.name(hop.v),
                            cell: None,
                            clock_time,
                            latency: at - clock_time,
                            ext_delay: None,
                            borrow: None,
                            propagated: false,
                        });
                    }
                    Start::ClockData { at } => {
                        if keep {
                            points.push(self.pin_point(hop.v, el, hop.rf, 0.0, x));
                        }
                        launch = Some(LaunchInfo {
                            clock: tag.clock,
                            clock_name: launch_clock.clone(),
                            edge: tag.edge,
                            start: hop.v,
                            kind: StartKind::ClockData,
                            name: self.name(hop.v),
                            cell: None,
                            clock_time,
                            latency: at - clock_time,
                            ext_delay: None,
                            borrow: None,
                            propagated: self.clocks().start_propagated(hop.v, tag.clock),
                        });
                    }
                }
                continue;
            }
            let prev = walk.hops[walk.hops.len() - k];
            let Some(arc) = hop.via else {
                return Err(invariant("a hop of a path has no arc"));
            };
            let ai = arc.0 as usize;
            if let ArcKind::Net(n) = g.arcs.kind[ai] {
                let d = self.sv[self.cur].arc_delay.get(ai)[el.idx()][hop.rf.idx()][hop.rf.idx()];
                let ni = n.0 as usize;
                if keep {
                    let Some(driver) = points.last_mut() else {
                        return Err(invariant("a net arc has no driver point"));
                    };
                    driver.fanout =
                        Some(u32::try_from(g.nets.sinks.row(ni).len()).unwrap_or(u32::MAX));
                    driver.cap = Some(self.net_cap(ni, el, prev.rf));
                    let (slew, at) = (driver.slew, driver.at);
                    self.points_built
                        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    points.push(PathPoint {
                        vertex: prev.v,
                        kind: PointKind::Net,
                        name: self.src.names().net(g.nets.name_id[ni]),
                        cell: None,
                        fanout: None,
                        cap: None,
                        slew,
                        incr: 0.0,
                        at,
                        rf: prev.rf,
                    });
                }
                if keep {
                    points.push(self.pin_point(hop.v, el, hop.rf, d, x));
                }
            } else {
                let d = self.sv[self.cur].arc_delay.get(ai)[el.idx()][prev.rf.idx()][hop.rf.idx()];
                if keep {
                    points.push(self.pin_point(hop.v, el, hop.rf, d, x));
                }
            }
        }
        let launch = launch.ok_or_else(|| invariant("a path has no points"))?;
        let end_name = self.name(ep.vertex);
        let capture = self.capture_of(ei, slot, el, rf)?.map(|cap| CaptureInfo {
            capture: cap,
            clock_name: self.clock_name(cap.clock),
            kind: ep.kind,
            name: if ep.kind == EndKind::Output {
                end_name.clone()
            } else {
                instance_of(&end_name)
            },
            cell: self.cell_name(ep.vertex),
            propagated: match cap.ck {
                Some(ck) => self.clocks().propagated_any(ck, cap.clock),
                None => self.sv[self.cur].ct.prop_clock.get(cap.clock.0 as usize) == Some(&true),
            },
        });
        let slack = match el {
            El::Late => required - arrival,
            El::Early => arrival - required,
        };
        // The pins of the path: its points, or without them the hops and the start pin.
        let pins: Vec<VertexId> = if keep {
            points
                .iter()
                .filter(|pt| pt.kind == PointKind::Pin)
                .map(|pt| pt.vertex)
                .collect()
        } else {
            let start = match walk.start {
                Start::Launch { ck, .. } => Some(ck),
                Start::Borrow { d, .. } => Some(d),
                _ => None,
            };
            walk.hops.iter().map(|h| h.v).chain(start).collect()
        };
        let mut estimated: Vec<String> = pins
            .iter()
            .filter_map(|v| self.info[v.0 as usize].cell)
            .map(|c| self.sv[self.cur].lib.cell(c))
            .filter(|c| c.estimated)
            .map(|c| c.name.clone())
            .collect();
        estimated.sort();
        estimated.dedup();
        Ok(Path {
            endpoint: ep.vertex,
            endpoint_name: end_name,
            el,
            rf,
            tag: tag_id,
            points,
            launch,
            capture,
            arrival,
            required,
            slack: slack + 0.0,
            estimated,
            scenario: (self.scenarios.len() > 1).then(|| self.scenarios[self.cur].name.clone()),
        })
    }

    /// The worst path through pin `t` for each tag and edge at the pin, built, with the
    /// endpoint filter of `f` applied. Without an endpoint filter the walk goes on to the
    /// endpoint that sets the required time at the pin. With one, it goes to that endpoint:
    /// the worst path from the pin to it.
    fn through_paths(&self, t: VertexId, f: &PathFilter) -> Result<Vec<Path>, Diagnostic> {
        let el = f.el;
        let mut paths = Vec::new();
        // The cone between the pin and the endpoint, once for all tags and edges.
        let search = match f.endpoint {
            Some(y) => match self.endpoint_at(y).filter(|&e| self.constrained[e]) {
                Some(ei) => Some((ei, self.search_cone(t, y))),
                None => return Ok(paths),
            },
            None => None,
        };
        for slot in self.slots(t) {
            let tag = self.sv[self.cur].vals.tag_slots[slot];
            if f.tag.is_some_and(|x| x != tag) {
                continue;
            }
            for rf in Rf::ALL {
                if self.slot_slack(slot, el, rf).is_none() {
                    continue;
                }
                let back = self.walk(t, slot, el, rf)?;
                match &search {
                    None => {
                        let (walk, ei) = self.extend_forward(back, el)?;
                        paths.push(self.build_path(ei, &walk, el)?);
                    }
                    Some((ei, cone)) => {
                        for walk in self.walks_to(&back, el, *ei, cone)? {
                            paths.push(self.build_path(*ei, &walk, el)?);
                        }
                    }
                }
            }
        }
        Ok(paths)
    }

    /// The vertices that lie on a path of arcs from pin `t` to pin `y`, in the order of
    /// `Graph::key`.
    /// The search of [`Timer::walks_to`] never crosses a clock-to-output arc, since a path
    /// from a data pin to an endpoint does not (those arcs start paths), so the cones stop
    /// there.
    fn search_cone(&self, t: VertexId, y: VertexId) -> Cone {
        let mut in_fanin = vec![false; self.graph.vertices()];
        for v in self.cone(y, true, false) {
            in_fanin[v.0 as usize] = true;
        }
        // The order of `Graph::key` is a topological order.
        let members: Vec<usize> = self
            .cone(t, false, false)
            .into_iter()
            .map(|v| v.0 as usize)
            .filter(|&v| in_fanin[v])
            .collect();
        let mut pos = vec![NONE; self.graph.vertices()];
        for (i, &v) in members.iter().enumerate() {
            pos[v] = u32::try_from(i).unwrap_or(NONE);
        }
        Cone { members, pos }
    }

    /// The worst walks, one for each edge at endpoint `ei`, from the pin at the end of `back`
    /// on to the endpoint: a longest (late) or shortest (early) path over the arcs of `cone`,
    /// with the arc delays of the forward pass.
    ///
    /// # Errors
    /// `TIM0001` when a vertex of a path has no slot of the tag.
    #[allow(
        clippy::too_many_lines,
        reason = "the longest path over the cone, then one walk back for each edge"
    )]
    fn walks_to(
        &self,
        back: &Walk,
        el: El,
        ei: usize,
        cone: &Cone,
    ) -> Result<Vec<Walk>, Diagnostic> {
        let g = &self.graph;
        let t = back.hops[0];
        let y = self.endpoints[ei].vertex;
        let tag_id = self.sv[self.cur].vals.tag_slots[t.slot];
        if cone.pos[y.0 as usize] == NONE {
            return Ok(Vec::new());
        }
        let mut best: Vec<[Best; 2]> = vec![[None, None]; cone.members.len()];
        let at_pos = |v: usize| cone.pos[v] as usize;
        let mut start = [None, None];
        start[t.rf.idx()] = Some(t.at);
        let better = |new: f64, old: f64| match el {
            El::Late => new > old,
            El::Early => new < old,
        };
        for &v in &cone.members {
            for &a in g.fanin.row(v) {
                let ai = a.0 as usize;
                if g.arcs.disabled[ai] || g.arcs.cut[ai] {
                    continue;
                }
                let u = g.arcs.from[ai] as usize;
                if cone.pos[u] == NONE {
                    continue;
                }
                let ats = Rf::ALL.map(|rf| {
                    if u == t.v.0 as usize {
                        start[rf.idx()]
                    } else {
                        best[at_pos(u)][rf.idx()].map(|b| b.0)
                    }
                });
                let outs = |in_rf: Rf| -> Vec<Rf> {
                    match g.arcs.kind[ai] {
                        ArcKind::Check(_) => Vec::new(),
                        ArcKind::Net(_) => vec![in_rf],
                        ArcKind::Cell(m) => match g.models[m as usize] {
                            ArcModel::Lib(la) => {
                                out_edges(self.sv[self.cur].lib.arcs[la as usize].sense, in_rf)
                                    .to_vec()
                            }
                            ArcModel::Line { .. } => Vec::new(),
                            ArcModel::Through(_) => Rf::ALL.to_vec(),
                        },
                    }
                };
                for in_rf in Rf::ALL {
                    let Some(x) = ats[in_rf.idx()] else {
                        continue;
                    };
                    for out_rf in outs(in_rf) {
                        let d = self.sv[self.cur].arc_delay.get(ai)[el.idx()][in_rf.idx()]
                            [out_rf.idx()];
                        if !d.is_finite() {
                            continue;
                        }
                        let new = x + d;
                        let slot = &mut best[at_pos(v)][out_rf.idx()];
                        if slot.is_none_or(|old| better(new, old.0)) {
                            *slot = Some((new, a, in_rf));
                        }
                    }
                }
            }
        }
        let step = self.stepper();
        let mut out = Vec::new();
        for rf_y in Rf::ALL {
            let (mut v, mut rf) = (y.0 as usize, rf_y);
            let reached = if v == t.v.0 as usize {
                rf == t.rf
            } else {
                best[at_pos(v)][rf.idx()].is_some()
            };
            if !reached {
                continue;
            }
            // The arcs from `y` back to `t`, then the tag of the path at each pin from `t` on:
            // a pin of a `-through` list moves its exception state on.
            let mut chain = Vec::new();
            while v != t.v.0 as usize {
                let Some((at, arc, in_rf)) = best[at_pos(v)][rf.idx()] else {
                    break;
                };
                chain.push((v, rf, arc, at));
                v = g.arcs.from[arc.0 as usize] as usize;
                rf = in_rf;
            }
            let mut tag = tag_id;
            let mut slots = vec![0; chain.len()];
            for (k, &(v, rf_at, ..)) in chain.iter().enumerate().rev() {
                let vid = VertexId(u32::try_from(v).unwrap_or(u32::MAX));
                slots[k] = step
                    .at(tag, v, rf_at)
                    .inspect(|&x| tag = x)
                    .and_then(|x| find_slot(SlotIndex::of(&self.sv[self.cur].vals), v, x))
                    .ok_or_else(|| {
                        invariant(format!(
                            "pin `{}` on a path has no slot of its tag",
                            self.name(vid)
                        ))
                    })?;
            }
            let slot_y = slots.first().copied().unwrap_or(t.slot);
            if !self.sv[self.cur].vals.required[Values::time_ix(slot_y, el, rf_y)].is_finite() {
                continue;
            }
            let mut hops: Vec<Hop> = chain
                .iter()
                .zip(&slots)
                .map(|(&(v, rf, arc, at), &slot)| Hop {
                    v: VertexId(u32::try_from(v).unwrap_or(u32::MAX)),
                    slot,
                    rf,
                    via: Some(arc),
                    at,
                })
                .collect();
            hops.extend(back.hops.iter().copied());
            out.push(Walk {
                hops,
                start: back.start,
            });
        }
        Ok(out)
    }

    /// The worst paths: at most `n`, ordered as the module comment says.
    ///
    /// Candidates are sorted first and walked in that order until `n` paths pass the filters
    /// and the limit per endpoint, so the work follows `n` and not the size of the design.
    ///
    /// With `through`, a path is the worst path through the pin for one tag and edge at the pin:
    /// the walk back from the pin, then on along the arcs of the required time to the endpoint
    /// that sets it. With `endpoint` as well, it is the worst path through the pin that ends at
    /// that endpoint.
    ///
    /// `TIM0705` is raised for paths whose endpoint has no check of its own for the required
    /// time, and `TIM0706` when fewer than `n` paths are found; see
    /// [`Timer::path_notes`].
    ///
    /// The paths are those of scenario `sc`; [`Scenario::WORST`] is refused (a path is made of
    /// the times of one scenario; ask each scenario for its own).
    ///
    /// # Errors
    /// As [`Timer::slack`]; `TIM0001` for [`Scenario::WORST`] or when a walk finds no arc.
    pub fn critical_paths(
        &mut self,
        sc: Scenario,
        n: usize,
        f: &PathFilter,
    ) -> Result<Vec<Path>, Diagnostic> {
        let mut out = Vec::new();
        self.critical_paths_each(sc, n, f, &mut |_, p| {
            out.push(p);
            Ok(())
        })?;
        Ok(out)
    }

    /// [`Timer::critical_paths`] that hands each path to `sink`, in the same order, and keeps
    /// none of them. Returns the number of paths given.
    ///
    /// Memory, without `through`: one walked path at a time (the sink decides what it keeps),
    /// plus the candidate list (one small record per tag slot and edge at a constrained
    /// endpoint), the count per endpoint and the names of the endpoints without a capture,
    /// all of which follow the endpoints and not `n` or the length of the paths. With
    /// `through`: every path through the pin is built and sorted before the first is given
    /// (`through_paths`), so the bound is those paths (one per tag and edge at the pin and
    /// per endpoint reached), plus the same counts. The walk is serial, so there is no
    /// per-thread term.
    ///
    /// # Errors
    /// As [`Timer::critical_paths`]; the first error of `sink` stops the walk. The notes of
    /// [`Timer::path_notes`] are then empty.
    pub fn critical_paths_each(
        &mut self,
        sc: Scenario,
        n: usize,
        f: &PathFilter,
        sink: &mut dyn FnMut(&Timer, Path) -> Result<(), Diagnostic>,
    ) -> Result<usize, Diagnostic> {
        let s = self.one_scenario(sc)?;
        self.with_scenario(s, |t| t.critical_paths_in(n, f, sink))
    }

    /// [`Timer::critical_paths_each`] for the scenario in place (`cur`).
    fn critical_paths_in(
        &mut self,
        n: usize,
        f: &PathFilter,
        sink: &mut dyn FnMut(&Timer, Path) -> Result<(), Diagnostic>,
    ) -> Result<usize, Diagnostic> {
        self.ensure()?;
        let el = f.el;
        // The notes are those of this query: no scenario keeps those of an earlier one.
        for st in &mut self.sv {
            st.path_notes.clear();
        }
        self.path_notes_merged.clear();
        let mut found = Found::new(sink);
        let walked = (|| -> Result<(), Diagnostic> {
            if let Some(t) = f.through {
                let mut paths = self.through_paths(t, f)?;
                let key = |p: &Path| Cand {
                    slack: p.slack,
                    src: self.graph.vertex_src[p.endpoint.0 as usize].0,
                    rf: p.rf,
                    tag: p.tag,
                    ei: 0,
                    slot: 0,
                };
                paths.sort_by(|a, b| cmp_cand(&key(a), &key(b)));
                for p in paths {
                    if found.taken >= n {
                        break;
                    }
                    found.take(self, f, p)?;
                }
            } else {
                let mut cands: Vec<Cand> = Vec::new();
                for ei in 0..self.endpoints.len() {
                    let v = self.endpoints[ei].vertex;
                    if !self.constrained[ei] || f.endpoint.is_some_and(|e| e != v) {
                        continue;
                    }
                    cands.extend(
                        self.candidates(ei, el)
                            .into_iter()
                            .filter(|c| f.tag.is_none_or(|t| t == c.tag)),
                    );
                }
                cands.sort_by(cmp_cand);
                for c in cands {
                    if found.taken >= n {
                        break;
                    }
                    let v = self.endpoints[c.ei].vertex;
                    if found.count(v) >= self.paths_per_endpoint {
                        continue;
                    }
                    if let Some(clock) = f.clock
                        && self
                            .capture_of(c.ei, c.slot, el, c.rf)?
                            .is_none_or(|x| x.clock != clock)
                    {
                        continue;
                    }
                    let walk = self.walk(v, c.slot, el, c.rf)?;
                    let p = self.build_path(c.ei, &walk, el)?;
                    found.take(self, f, p)?;
                }
            }
            Ok(())
        })();
        // A failed query leaves no notes of an earlier one: they were cleared above.
        walked?;
        let taken = found.taken;
        self.sv[self.cur].path_notes = found.notes(n, self.paths_per_endpoint);
        self.path_notes_merged = self.merged(|st| &st.path_notes);
        Ok(taken)
    }

    /// The number of walks back from an endpoint or a pin that the timer has made. A work
    /// counter for tests.
    #[must_use]
    pub fn walks(&self) -> u64 {
        self.walked.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The number of points (pins and nets, each with its name strings) made for paths. A work
    /// counter for tests.
    #[must_use]
    pub fn points_built(&self) -> u64 {
        self.points_built.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Whether the paths carry their points (default: yes). Without them no point, name or
    /// cell string is made; a path keeps its launch, capture, times, slack and the estimated
    /// cell views, and `points` is empty.
    pub fn set_path_points(&mut self, on: bool) {
        self.path_points = if on {
            PathPoints::Keep
        } else {
            PathPoints::Skip
        };
    }

    /// The number of paths one endpoint gives (at least 1), in place of the knob
    /// `timing.paths_per_endpoint` that the timer was built with.
    pub fn set_paths_per_endpoint(&mut self, n: usize) {
        self.paths_per_endpoint = n.max(1);
    }

    /// The notes of the last [`Timer::critical_paths`].
    #[must_use]
    pub fn path_notes(&self) -> &[Diagnostic] {
        &self.path_notes_merged
    }

    /// The summary of the timed endpoints: per capture clock and check, a row for each class
    /// that has an endpoint and a row for [`PathClass::All`], ordered by clock, check, class;
    /// then, per check, the row of the whole design ([`PathGroup::Total`]).
    ///
    /// Each launch tag and edge at an endpoint is a candidate. Its tag says whether its path
    /// started at an input port, so its class is known without a walk. An endpoint counts once
    /// in a row, with its worst slack among the candidates of that row.
    ///
    /// # Errors
    /// `TIM0001` for a slack that the fixed-point sum cannot hold or an endpoint with a slack
    /// and no check.
    pub fn summary(&mut self, sc: Scenario) -> Result<Vec<SummaryRow>, Diagnostic> {
        self.summary_with(sc, true)
    }

    /// [`Timer::summary`] with the endpoints that end at the required times of the other side
    /// of a block boundary ([`crate::checks::EndKind::Boundary`]) left out when `boundary` is
    /// false: a path that crosses a block then counts at the endpoint where it really ends, in
    /// the timer of the top or in the timer of the block, and no row has the class
    /// [`PathClass::Boundary`].
    ///
    /// # Errors
    /// As [`Timer::summary`].
    pub fn summary_with(
        &mut self,
        sc: Scenario,
        boundary: bool,
    ) -> Result<Vec<SummaryRow>, Diagnostic> {
        let all = self.scenario_list(sc, None)?;
        let mut acc: BTreeMap<(PathGroup, Check, PathClass), Acc> = BTreeMap::new();
        for check in [Check::Setup, Check::Hold] {
            let el = check.el();
            // The scenarios of this side: for one scenario that one, for the worst the ones
            // whose checks include the side.
            let list = if sc == Scenario::WORST {
                self.scenario_list(sc, Some(el))?
            } else {
                all.clone()
            };
            self.ensure_scenarios(&list)?;
            for ei in 0..self.endpoints.len() {
                if !self.constrained[ei]
                    || (!boundary && self.endpoints[ei].kind == EndKind::Boundary)
                {
                    continue;
                }
                // The worst slack of this endpoint in each row it belongs to, over the
                // scenarios.
                let mut rows: BTreeMap<(PathGroup, PathClass), f64> = BTreeMap::new();
                for &s in &list {
                    let one = self.with_scenario(s, |t| t.endpoint_rows(ei, check))?;
                    for (k, x) in one {
                        let e = rows.entry(k).or_insert(x);
                        *e = e.min(x);
                    }
                }
                for ((group, class), slack) in rows {
                    acc.entry((group, check, class))
                        .or_insert_with(|| Acc::new(TNS_SCALE))
                        .add(slack)?;
                }
            }
        }
        Ok(acc
            .into_iter()
            .map(|((group, check, class), a)| SummaryRow {
                group,
                check,
                class,
                wns: a.wns,
                tns: a.tns_ps(),
                tns_fixed: a.tns,
                violators: a.violators,
            })
            .collect())
    }

    /// The worst slack of endpoint `ei` for `check` in each row of the summary it belongs to,
    /// in the scenario in place.
    fn endpoint_rows(
        &self,
        ei: usize,
        check: Check,
    ) -> Result<BTreeMap<(PathGroup, PathClass), f64>, Diagnostic> {
        let el = check.el();
        let ep = &self.endpoints[ei];
        let mut rows: BTreeMap<(PathGroup, PathClass), f64> = BTreeMap::new();
        let mut worst = f64::INFINITY;
        for c in self.candidates(ei, el) {
            let tag = self.sv[self.cur]
                .tags
                .get(c.tag)
                .ok_or_else(|| invariant("a tag slot has no tag"))?;
            let class = match (tag.from == Origin::Port, ep.kind) {
                (_, EndKind::Boundary) => PathClass::Boundary,
                (false, EndKind::Output) => PathClass::RegToOut,
                (true, EndKind::Output) => PathClass::InToOut,
                (false, _) => PathClass::RegToReg,
                (true, _) => PathClass::InToReg,
            };
            let group = match self.capture_clock(ei, c.slot, el, c.rf)? {
                crate::cons::UNCLOCKED => PathGroup::Unclocked,
                clock => PathGroup::Clock(clock),
            };
            worst = worst.min(c.slack + 0.0);
            for class in [class, PathClass::All] {
                let s = rows.entry((group, class)).or_insert(f64::INFINITY);
                *s = s.min(c.slack + 0.0);
            }
        }
        if worst.is_finite() {
            rows.insert((PathGroup::Total, PathClass::All), worst);
        }
        Ok(rows)
    }
}

/// The paths a query keeps, the paths per endpoint and the endpoints without a capture.
struct Found<'a> {
    sink: &'a mut dyn FnMut(&Timer, Path) -> Result<(), Diagnostic>,
    taken: usize,
    per_endpoint: BTreeMap<VertexId, usize>,
    no_capture_paths: usize,
    no_capture: std::collections::BTreeSet<String>,
}

impl<'a> Found<'a> {
    fn new(sink: &'a mut dyn FnMut(&Timer, Path) -> Result<(), Diagnostic>) -> Self {
        Found {
            sink,
            taken: 0,
            per_endpoint: BTreeMap::new(),
            no_capture_paths: 0,
            no_capture: std::collections::BTreeSet::new(),
        }
    }

    /// The notes of a finished query for `n` paths: `TIM0705` and `TIM0706`.
    fn notes(&self, n: usize, paths_per_endpoint: usize) -> Vec<Diagnostic> {
        let mut notes = Vec::new();
        if self.no_capture_paths > 0 {
            let names: Vec<String> = self
                .no_capture
                .iter()
                .take(LISTED)
                .map(|n| format!("`{n}`"))
                .collect();
            let (np, nq) = (self.no_capture_paths, self.no_capture.len());
            let (paths, end) = if np == 1 {
                ("path", "ends")
            } else {
                ("paths", "end")
            };
            let pins = if nq == 1 { "pin" } else { "pins" };
            notes.push(Diagnostic::new(
                NO_OWN_CHECK,
                format!(
                    "{np} {paths} {end} at {nq} {pins} where the required time is set by the \
                     logic behind the {pins}, not by a check of {} own; the {paths} {} no \
                     capture; first: {}",
                    if nq == 1 { "its" } else { "their" },
                    if np == 1 { "has" } else { "have" },
                    names.join(", ")
                ),
            ));
        }
        if self.taken < n {
            notes.push(Diagnostic::new(
                FEWER_PATHS,
                format!(
                    "{n} {} asked for and {} found; the filters and the limit of \
                     {paths_per_endpoint} per endpoint leave no more",
                    if n == 1 { "path was" } else { "paths were" },
                    self.taken,
                ),
            ));
        }
        notes
    }

    fn count(&self, endpoint: VertexId) -> usize {
        self.per_endpoint.get(&endpoint).copied().unwrap_or(0)
    }

    /// Keeps `p` when it passes the limit per endpoint and the clock filter.
    fn take(&mut self, t: &Timer, f: &PathFilter, p: Path) -> Result<(), Diagnostic> {
        if self.count(p.endpoint) >= t.paths_per_endpoint {
            return Ok(());
        }
        if let Some(clock) = f.clock
            && p.capture.as_ref().is_none_or(|c| c.capture.clock != clock)
        {
            return Ok(());
        }
        if p.capture.is_none() {
            self.no_capture_paths += 1;
            self.no_capture.insert(p.endpoint_name.clone());
        }
        *self.per_endpoint.entry(p.endpoint).or_insert(0) += 1;
        self.taken += 1;
        (self.sink)(t, p)
    }
}

/// `fwd` (hops after the pin, nearest the pin first) put in front of `back` (endpoint side
/// first): the hops of a whole path, endpoint first.
fn join(mut fwd: Vec<Hop>, back: Walk) -> Walk {
    fwd.reverse();
    fwd.extend(back.hops);
    Walk {
        hops: fwd,
        start: back.start,
    }
}

/// The edge of the clock an I/O delay is relative to.
fn io_edge(d: &crate::cons::IoDelay) -> Rf {
    if d.clock_fall { Rf::Fall } else { Rf::Rise }
}

/// The running figures of one row of the summary, and of `Timer::wns_tns`.
pub(crate) struct Acc {
    scale: FixedScale,
    /// The worst slack in ps.
    pub(crate) wns: f64,
    /// The sum in 128 bits: one slack fits 64 bits, the sum over endpoints does not have to.
    tns: i128,
    /// The number of negative slacks.
    pub(crate) violators: u32,
}

impl Acc {
    pub(crate) fn new(scale: FixedScale) -> Acc {
        Acc {
            scale,
            wns: f64::INFINITY,
            tns: 0,
            violators: 0,
        }
    }

    /// The total negative slack in ps.
    pub(crate) fn tns_ps(&self) -> f64 {
        self.scale.to_f64_wide(self.tns)
    }

    /// Adds one endpoint slack.
    ///
    /// # Errors
    /// `TIM0001` when the slack does not fit the fixed-point scale.
    pub(crate) fn add(&mut self, slack: f64) -> Result<(), Diagnostic> {
        self.wns = self.wns.min(slack);
        if slack < 0.0 {
            let q = self
                .scale
                .to_fixed(slack)
                .ok_or_else(|| invariant(format!("a slack of {slack} ps does not fit the sum")))?;
            self.tns += i128::from(q);
            self.violators += 1;
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "path_tests.rs"]
mod tests;
