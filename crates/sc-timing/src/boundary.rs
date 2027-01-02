//! Block port times exchanged through the cut points (boundary seeds).
//!
//! A timer of a top with cut blocks ([`Timer::new_cut_blocks`]) has no contents of the blocks;
//! a timer rooted at a block has no top. Each needs what the other knows at the ports:
//!
//! - the times at a block input: what arrives at the input pins of the instances of the block
//!   in the top (the arrival per tag, the slew) and what the block asks of the net (the
//!   required time per tag, the load of the pins behind it);
//! - the times at a block output: what the block makes of them (the arrival per tag, the slew)
//!   and what the top asks of the net (the required time per tag, the load).
//!
//! A [`PortTimes::Start`] (arrival and slew) is read at a sink-type pin (an input pin of a cut
//! cell, an output port of a block) and seeds a start point at the driver-type pin of the other
//! side (an output pin of a cut cell, an input port of a block). A [`PortTimes::End`] (required
//! time and load) is read at a driver-type pin and seeds an endpoint at the sink-type pin of the
//! other side. The tags are copied verbatim: the clock is the index in the clock table, so the
//! two timers must have the same clock table (name, period and edges, in the same order;
//! [`Boundary::clocks`] is checked against the table of the receiving timer, `TIM0830`). A tag
//! with an exception state cannot be copied (each timer numbers its states) and the exchange
//! is refused (`TIM0833`), except the state that the constraints of a block start at one of its
//! seeded input ports: the block timer applies it and it crosses nothing.
//!
//! The paths that cross a block from an input to an output are not exchanged as times. The
//! block gives the top its through delays ([`Through`]: per input bit and output bit with a
//! combinational path, early and late, per edge pair, and the slew at the output) and the top
//! times them per instance with its own arrivals, as arcs of the cut cell
//! ([`ArcModel::Through`]). An arrival seeded at an input port of a block timer is marked
//! ([`Tag::seeded`]): it times the paths that end at registers of the block, and the output
//! ports of the block leave the marked arrivals out. The required times seeded at the output
//! ports of a block timer meet only the arrivals of paths that start at its registers, so no
//! required time of a through path comes back to an input port. No time of a through path is
//! merged over the instances, so the exchange has a fixed point where one instance feeds
//! another instance of the same block.
//!
//! The values of several instances of one block are merged per tag, worst first (late: the
//! largest arrival and slew, the smallest required time, the largest load; early the opposite
//! for the times and the slew). The pin load is one value per edge and takes the largest.
//! [`exchange`] runs the rounds: the top without block times first, then each round reads the
//! block timers seeded with the top and the top seeded with the block timers, until a round
//! leaves the times at the ports as they were, at most [`MAX_ROUNDS`] rounds (`TIM0835` refuses
//! the result and counts the ports that still change).
//!
//! With `timing.wire = none` late is never more optimistic than the flat time in a result (with
//! a wire model see the limits below): an exchange that has not settled
//! at the last round is an error (`TIM0835`), not a result.
//!
//! Limits, each refused or counted: ideal clocks only (`TIM0829`); no buffered-net model and no
//! stored parasitics (`TIM0832`); a wire model (`timing.wire = steiner`) only for the top with
//! cut blocks and only when every cut pin has a location (`PlacementView::block_pin`;
//! `TIM0832` otherwise), where the load of the other side is folded into the capacitance of the
//! cut input pin ([`Resolved::seed_cap`](crate::cons::Resolved::seed_cap)) because a wire model
//! reads pin capacitances and not the loads added to a net; a clock that is data inside a block
//! counts its delay there from the clock port of the block, without the cells of the top in front
//! of the port; a port with no
//! context stays untimed, as in flat timing, and is counted (`TIM0828`). A through delay is
//! the delay of the block timed in the merged context of all its instances (the merged
//! slews), per edge pair at the ports. An arrival that crosses a latch of a block is not
//! marked. The rounds run block after block, each build in parallel inside.
//!
//! The fanout across a cut point travels with the load: [`PortTimes::End::fanout`] is the fanout
//! load of the sinks of the net behind the port on the side that read it (a block input port:
//! the sinks inside the block; the net of an output pin of a cut cell: the sinks in the top),
//! worst over the instances, and a seeded pin counts in the fanout of its net with that weight
//! (`Timer::fanout_load`). A block timer reads the net of an input port without its seeded output
//! ports and names those ports (`SinkFanout::feed`, a feedthrough `assign z = i`); the top adds
//! the fanout of the net that the same instance drives at each of them, so the values of the
//! other side never come back to it and a net that loops back through blocks settles; a block
//! output that feeds another block input needs one more round. The ports of the clock network carry the fanout too. A net is checked for fanout in
//! the unit of its driver with the sum of both sides, as the uniquified design gives it.
//!
//! The design rules of the top at the cut pins are the slew of [`PortTimes::Start`] at a cut
//! input pin and the load of [`PortTimes::End`] at a cut output pin of
//! [`Timer::cut_boundary`], the worst over the instances;
//! [`block_rule_constraints`] gives them to the constraints of a block. A cut input pin that no
//! launch reaches has no timer slew; its `rule_slew` is the slew of the design-rule check there
//! (the larger of the two per edge). It seeds no timer: [`block_slew_constraints`] gives it to the
//! block as `set_input_transition`, so the sinks behind the port are checked against it and no
//! time of the block changes.

mod cons;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use craft_api::diag::Diagnostic;
use craft_db::Snapshot;
use craft_kernel::Job;

use crate::codes::{
    BOUNDARY_CLOCKS, BOUNDARY_EXC_TAGS, BOUNDARY_NO_CONTEXT, BOUNDARY_OPEN, BOUNDARY_PROPAGATED,
    INVARIANT,
};
use crate::cons::Resolved;
use crate::cons::paths::UNCLOCKED;
use crate::delay::ArcModel;
use crate::graph::{ArcKind, Graph};
use crate::knobs::{TimingKnobs, WireKnobs};
use crate::prop::bwd::merge_req;
use crate::prop::clock::ClockModes;
use crate::prop::tags::{ExcState, Tag};
use crate::prop::{ArcDelay, Arr, NAN_ARR, NetLoad, VInfo, merge_into};
use crate::source::netlist::{BlockPinRef, NetlistSource};
use crate::source::{CellModel, GraphInput, PinKind, TimingSource};
use crate::timer::Timer;
use crate::types::{El, Rf, Scenario, VertexId};

pub use cons::{
    BlockConstraints, block_constraints, block_constraints_within, block_rule_constraints,
    block_slew_constraints,
};

/// The most rounds of [`exchange`].
pub const MAX_ROUNDS: usize = 8;

/// A clock of the table, as the two sides compare it.
#[derive(Clone, Debug, PartialEq)]
pub struct ClockSig {
    /// The name.
    pub name: String,
    /// The period in ps.
    pub period: f64,
    /// The edge times in ps.
    pub edges: Vec<f64>,
}

/// The times at one port bit of a block, as one side reads them.
#[derive(Clone, Debug, PartialEq)]
pub enum PortTimes {
    /// What arrives: the arrival per tag (sorted by tag) and the slew `[el][rf]`.
    Start {
        /// The arrivals, one per tag.
        arrival: Vec<(Tag, Arr)>,
        /// The slew.
        slew: Arr,
        /// The late slew of the design-rule check at a pin no launch reaches (the larger of the
        /// timer's slew and the slew of [`crate::prop::untimed`] per edge; NaN where none and
        /// on the early side). It is not a time: no timer is seeded with it, and only
        /// [`block_slew_constraints`] and [`block_rule_constraints`] read it.
        rule_slew: Arr,
    },
    /// What is asked: the required time per tag (sorted by tag) and the load of the net.
    End {
        /// The required times, one per tag.
        required: Vec<(Tag, Arr)>,
        /// The pin and port load of the net.
        load: NetLoad,
        /// The fanout of the sinks of the net on this side: what the other side adds to the
        /// fanout of the net.
        fanout: SinkFanout,
    },
}

/// The check slew of a pin: per edge the larger of the timer's late slew and the untimed one;
/// the early side stays NaN.
fn rule_slew_of(timed: &Arr, untimed: Option<[f64; 2]>) -> Arr {
    let u = untimed.unwrap_or([f64::NAN; 2]);
    let mut out = NAN_ARR;
    for rf in Rf::ALL {
        let slot = &mut out[El::Late.idx()][rf.idx()];
        merge_into(El::Late, slot, timed[El::Late.idx()][rf.idx()]);
        merge_into(El::Late, slot, u[rf.idx()]);
    }
    out
}

/// The fanout of the sinks of a net on one side of a cut point, in the units of the library
/// (`fanout_load` of each sink pin), of the real sinks of the side that read it: a seeded pin of
/// that side is left out.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SinkFanout {
    /// The sum of the fanout loads.
    pub load: f64,
    /// How many sink terminals had no `fanout_load` and counted 1 (`DrcReport::assumed_fanout_loads`).
    pub assumed: u64,
    /// The output ports of the block on the net of the input port, whose net in the top has
    /// sinks that count in the fanout of the net of the input pin (a feedthrough, `assign z = i`).
    pub feed: Vec<String>,
}

impl PortTimes {
    /// Whether the port has no context: no tag carries a time.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        match self {
            PortTimes::Start { arrival, .. } => arrival.is_empty(),
            PortTimes::End { required, .. } => required.is_empty(),
        }
    }

    /// `other` merged in, worst first.
    fn merge(&mut self, other: &PortTimes) {
        match (self, other) {
            (
                PortTimes::Start {
                    arrival,
                    slew,
                    rule_slew,
                },
                PortTimes::Start {
                    arrival: a2,
                    slew: s2,
                    rule_slew: r2,
                },
            ) => {
                merge_rows(arrival, a2, merge_into);
                for el in El::ALL {
                    for rf in Rf::ALL {
                        merge_into(
                            el,
                            &mut rule_slew[el.idx()][rf.idx()],
                            r2[el.idx()][rf.idx()],
                        );
                    }
                }
                for el in El::ALL {
                    for rf in Rf::ALL {
                        merge_into(el, &mut slew[el.idx()][rf.idx()], s2[el.idx()][rf.idx()]);
                    }
                }
            }
            (
                PortTimes::End {
                    required,
                    load,
                    fanout,
                },
                PortTimes::End {
                    required: r2,
                    load: l2,
                    fanout: f2,
                },
            ) => {
                merge_rows(required, r2, merge_req);
                // The pair of the instance with the larger load, not each maximum alone.
                if f2.load > fanout.load {
                    fanout.clone_from(f2);
                }
                for rf in Rf::ALL {
                    load.pin[rf.idx()] = load.pin[rf.idx()].max(l2.pin[rf.idx()]);
                }
                for el in El::ALL {
                    merge_into(el, &mut load.port[el.idx()], l2.port[el.idx()]);
                }
            }
            _ => {}
        }
    }
}

/// `add` merged into `rows` per tag with `merge`; the rows stay sorted by tag.
fn merge_rows(rows: &mut Vec<(Tag, Arr)>, add: &[(Tag, Arr)], merge: impl Fn(El, &mut f64, f64)) {
    for (t, a) in add {
        match rows.binary_search_by_key(t, |r| r.0) {
            Ok(i) => {
                for el in El::ALL {
                    for rf in Rf::ALL {
                        merge(
                            el,
                            &mut rows[i].1[el.idx()][rf.idx()],
                            a[el.idx()][rf.idx()],
                        );
                    }
                }
            }
            Err(i) => rows.insert(i, (*t, *a)),
        }
    }
}

/// The paths that cross a block from one input bit to one output bit: the delay of the
/// worst path for late and of the best for early, per edge pair at the ports, and the slew at the
/// output. A pair of edges with no path has NaN.
#[derive(Clone, Debug, PartialEq)]
pub struct Through {
    /// The module of the block.
    pub module: String,
    /// The input port bit (`a`, or `a[3]` for a bit of a vector port).
    pub from: String,
    /// The output port bit.
    pub to: String,
    /// The delay in ps by `[el][input edge][output edge]`.
    pub delay: ArcDelay,
    /// The slew at the output port by `[el][output edge]`.
    pub slew: Arr,
}

/// The times at the ports of the blocks: by module name, then by port bit name (`a`, or `a[3]`
/// for a bit of a vector port), and the through delays of the blocks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Boundary {
    /// The clock table of the timer that read the times.
    pub clocks: Vec<ClockSig>,
    /// The ports of each block.
    pub blocks: BTreeMap<String, BTreeMap<String, PortTimes>>,
    /// The through delays, sorted by module, input bit and output bit; the position in this list
    /// is the number of [`ArcModel::Through`].
    pub through: Vec<Through>,
    /// For the reads of a timer rooted at a block ([`Seeding::Ports`]) only: the required
    /// times at its output ports are also given to the marked arrivals ([`Tag::seeded`]), so a
    /// path from an input port to an output port has the slack that flat timing gives it. The
    /// times that such a timer reads back at its ports then include the paths across the block,
    /// which the top times with the through arcs, so a [`Boundary`] with this flag is never
    /// exchanged: only [`Exchange::top_seeding`] makes it, and [`Timer::port_boundary`] refuses
    /// a timer seeded with it. [`Boundary::exchanged`] gives the same times without it. It is no
    /// part of [`Boundary::changed`].
    pub(crate) through_required: bool,
}

impl Boundary {
    /// The same times without the read-side flag `through_required`: what the
    /// block timers of an exchange are seeded with.
    #[must_use]
    pub fn exchanged(&self) -> Boundary {
        Boundary {
            through_required: false,
            ..self.clone()
        }
    }

    /// How many ports have other times than in `other` (a port one has and the other lacks
    /// counts). The comparison is on the printed values, so a NaN equals a NaN.
    #[must_use]
    pub fn changed(&self, other: &Boundary) -> usize {
        let mut n = 0;
        let mut seen: BTreeSet<(&str, &str)> = BTreeSet::new();
        for (m, ports) in &self.blocks {
            for (p, t) in ports {
                seen.insert((m, p));
                let o = other.blocks.get(m).and_then(|x| x.get(p));
                if o.is_none_or(|o| format!("{o:?}") != format!("{t:?}")) {
                    n += 1;
                }
            }
        }
        for (m, ports) in &other.blocks {
            n += ports
                .keys()
                .filter(|p| !seen.contains(&(m.as_str(), p.as_str())))
                .count();
        }
        n
    }

    /// For each block, the input port bits whose pin load is larger here than in `before` (the
    /// larger edge): the nets of the top at the cut input pins that carry more after the block
    /// changed. A port `before` lacks counts when it has a load here.
    #[must_use]
    pub fn loads_raised(&self, before: &Boundary) -> BTreeMap<String, usize> {
        let load = |t: &PortTimes| match t {
            PortTimes::End { load, .. } => Some(load.pin[0].max(load.pin[1])),
            PortTimes::Start { .. } => None,
        };
        let mut out = BTreeMap::new();
        for (m, ports) in &self.blocks {
            let n = ports
                .iter()
                .filter(|(p, t)| {
                    let now = load(t).unwrap_or(0.0);
                    let was = before
                        .blocks
                        .get(m)
                        .and_then(|b| b.get(*p))
                        .and_then(load)
                        .unwrap_or(0.0);
                    now > was
                })
                .count();
            if n > 0 {
                out.insert(m.clone(), n);
            }
        }
        out
    }
}

/// What a timer is seeded with.
#[derive(Clone, Debug)]
pub enum Seeding {
    /// A top with cut blocks: the output pins of the cut cells start the arrivals of the blocks,
    /// the input pins of the cut cells end at the required times of the blocks, and the cut
    /// cells have the through arcs of the blocks.
    Blocks(Arc<Boundary>),
    /// A timer rooted at a block: its input ports start the arrivals of the top and its output
    /// ports end at the required times and loads of the top.
    Ports(Arc<Boundary>),
}

impl PartialEq for Seeding {
    /// The same kind and the same boundary value (the `Arc` is the identity): a boundary holds
    /// NaN, so a deep comparison would call two equal values different. A new exchange makes a
    /// new `Arc`.
    fn eq(&self, other: &Seeding) -> bool {
        match (self, other) {
            (Seeding::Blocks(a), Seeding::Blocks(b)) | (Seeding::Ports(a), Seeding::Ports(b)) => {
                Arc::ptr_eq(a, b)
            }
            _ => false,
        }
    }
}

/// What a vertex starts: the tags with their arrivals and the slew.
#[derive(Clone, Debug)]
pub(crate) struct StartSeed {
    pub tags: Vec<(Tag, Arr)>,
    pub slew: Arr,
}

/// The seeds resolved on a graph.
#[derive(Clone, Debug, Default)]
pub struct BoundarySeeds {
    /// The seeded start points.
    pub(crate) start: BTreeMap<VertexId, StartSeed>,
    /// The seeded endpoints with their required times, sorted by tag.
    pub(crate) end: BTreeMap<VertexId, Vec<(Tag, Arr)>>,
    /// The load added to a net by the seeded endpoints on it, in vertex order.
    pub(crate) loads: Vec<(usize, NetLoad)>,
    /// The capacitance by edge that each seeded cut input pin puts on its net (the pin load plus
    /// the late port load), sorted by vertex: what a wire model reads at the pin
    /// ([`Resolved::seed_cap`](crate::cons::Resolved::seed_cap)).
    pub(crate) caps: Vec<(VertexId, [f64; 2])>,
    /// The fanout load that the other side puts behind each seeded endpoint, sorted by vertex
    /// ([`PortTimes::End::fanout`]): the design-rule check counts a seeded pin as a sink of this
    /// weight.
    pub(crate) fanouts: Vec<(VertexId, SinkFanout)>,
    /// For a seeded cut input pin with a feedthrough, the cut output pins of the same instance
    /// that carry its net, sorted by vertex: the sinks of their nets count in the fanout of the
    /// net of the input pin.
    pub(crate) feeds: Vec<(VertexId, Vec<VertexId>)>,
    /// The through arcs of the cut cells, the table of [`ArcModel::Through`].
    pub(crate) through: Vec<Through>,
}

impl BoundarySeeds {
    /// Whether no vertex is seeded.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.start.is_empty() && self.end.is_empty()
    }
}

fn clock_table(res: &Resolved) -> Vec<ClockSig> {
    res.clocks
        .iter()
        .map(|c| ClockSig {
            name: c.name.clone(),
            period: c.period,
            edges: c.edges.clone(),
        })
        .collect()
}

/// The cut output pins of the instance of each seeded pin that names a feedthrough
/// ([`SinkFanout::feed`]), by the cut pins `refs` of the graph.
fn feeds_of(
    fanouts: &[(VertexId, SinkFanout)],
    refs: &[BlockPinRef],
    graph: &Graph,
) -> Vec<(VertexId, Vec<VertexId>)> {
    let mut pins: Vec<(u32, &str, u32)> = refs
        .iter()
        .filter_map(|r| Some((r.inst, r.port.as_str(), graph.vertex(r.pin)?)))
        .collect();
    pins.sort_unstable();
    fanouts
        .iter()
        .filter(|(_, fo)| !fo.feed.is_empty())
        .filter_map(|(vx, fo)| {
            let inst = pins.iter().find(|p| p.2 == vx.0)?.0;
            let outs: Vec<VertexId> = fo
                .feed
                .iter()
                .filter_map(|name| {
                    let at = pins
                        .binary_search_by(|p| (p.0, p.1).cmp(&(inst, name.as_str())))
                        .ok()?;
                    Some(VertexId(pins[at].2))
                })
                .collect();
            Some((*vx, outs))
        })
        .collect()
}

/// The seeds of `seeding` on the graph of a timer.
///
/// # Errors
/// `TIM0829` for a propagated clock, `TIM0830` when the clock tables differ.
pub(crate) fn resolve(
    seeding: &Seeding,
    src: &dyn TimingSource,
    (graph, info, res): (&Graph, &[VInfo], &Resolved),
    modes: &ClockModes,
) -> Result<BoundarySeeds, Diagnostic> {
    if modes.clock.iter().any(|&p| p) || !modes.pins.is_empty() {
        return Err(Diagnostic::new(
            BOUNDARY_PROPAGATED,
            "boundary seeds are given to a timer with a propagated clock",
        ));
    }
    let mut out = BoundarySeeds::default();
    let nl = src
        .as_netlist()
        .ok_or_else(|| Diagnostic::new(INVARIANT, "boundary seeds need the netlist source"))?;
    let sink_net = |v: u32| {
        graph
            .fanin
            .row(v as usize)
            .iter()
            .find_map(|a| match graph.arcs.kind[a.0 as usize] {
                ArcKind::Net(n) => Some(n.0 as usize),
                _ => None,
            })
    };
    // An arrival seeded at the input port of a block timer is marked.
    let mark = matches!(seeding, Seeding::Ports(_));
    let through = matches!(seeding, Seeding::Ports(b) if b.through_required);
    let mut add = |v: u32, kind: PinKind, t: &PortTimes| match (kind, t) {
        (PinKind::CellOut | PinKind::InPort, PortTimes::Start { arrival, slew, .. }) => {
            let tags = arrival
                .iter()
                .map(|(t, a)| (Tag { seeded: mark, ..*t }, *a))
                .collect();
            out.start
                .insert(VertexId(v), StartSeed { tags, slew: *slew });
        }
        (
            PinKind::CellIn | PinKind::OutPort,
            PortTimes::End {
                required,
                load,
                fanout,
            },
        ) => {
            let mut rows = required.clone();
            if through && kind == PinKind::OutPort {
                // The marked arrivals of the paths across the block end here too (reads only).
                rows.extend(
                    required
                        .iter()
                        .filter(|(t, _)| !t.seeded)
                        .map(|(t, a)| (Tag { seeded: true, ..*t }, *a)),
                );
                rows.sort_by_key(|r| r.0);
            }
            out.end.insert(VertexId(v), rows);
            out.fanouts.push((VertexId(v), fanout.clone()));
            if let Some(n) = sink_net(v) {
                out.loads.push((n, *load));
            }
            if kind == PinKind::CellIn {
                let late = load.port[El::Late.idx()];
                out.caps
                    .push((VertexId(v), Rf::ALL.map(|rf| load.pin[rf.idx()] + late)));
            }
        }
        _ => {}
    };
    match seeding {
        Seeding::Blocks(b) => {
            same_clocks(b, res)?;
            let cut_pins = nl.block_pin_refs();
            for r in &cut_pins {
                let Some(v) = graph.vertex(r.pin) else {
                    continue;
                };
                if let Some(t) = b.blocks.get(&r.module).and_then(|m| m.get(&r.port)) {
                    add(v, info[v as usize].kind, t);
                }
            }
            out.through.clone_from(&b.through);
            out.feeds = feeds_of(&out.fanouts, &cut_pins, graph);
        }
        Seeding::Ports(b) => {
            same_clocks(b, res)?;
            let Some(ports) = nl.top_module_name().and_then(|m| b.blocks.get(&m)) else {
                return Ok(out);
            };
            for (v, rec) in info.iter().enumerate().take(graph.vertices()) {
                let vi = u32::try_from(v).unwrap_or(u32::MAX);
                let kind = rec.kind;
                if !graph.is_live(vi) || !matches!(kind, PinKind::InPort | PinKind::OutPort) {
                    continue;
                }
                let name = src.names().pin(graph.vertex_src[v]);
                if let Some(t) = ports.get(&name) {
                    add(vi, kind, t);
                }
            }
        }
    }
    out.loads.sort_by_key(|l| l.0);
    out.caps.sort_by_key(|c| c.0);
    out.fanouts.sort_by_key(|c| c.0);
    out.feeds.sort_by_key(|c| c.0);
    Ok(out)
}

/// The first cut pin of the blocks of `src` that has no location in `at`, by name: `None` when
/// every cut pin has one (a wire model can then read the seeds of a top with cut blocks). Only a
/// pin with a vertex on a live net counts: a block port that nothing connects puts no load on
/// a net and needs no place.
pub(crate) fn unlocated_cut_pin(
    src: &dyn TimingSource,
    graph: &Graph,
    at: &crate::para::Placed<'_>,
) -> Option<String> {
    let nl = src.as_netlist()?;
    let on_net = |v: u32| {
        graph
            .fanin
            .row(v as usize)
            .iter()
            .chain(graph.fanout.row(v as usize))
            .any(|a| matches!(graph.arcs.kind[a.0 as usize], ArcKind::Net(_)))
    };
    nl.block_pin_refs()
        .into_iter()
        .filter(|r| graph.vertex(r.pin).is_some_and(on_net))
        .find(|r| src.location(r.pin, at).is_none())
        .map(|r| src.names().pin(r.pin))
}

/// Gives the cells of the blocks of the graph input their through arcs: for each pair of port
/// bits of a [`Through`] of the module of the cell, an arc [`ArcModel::Through`] from the pin of
/// the input bit to the pin of the output bit.
pub(crate) fn inject_through(input: &mut GraphInput, nl: &NetlistSource, through: &[Through]) {
    if through.is_empty() {
        return;
    }
    let mut cells: BTreeMap<u32, (String, BTreeMap<String, u16>)> = BTreeMap::new();
    for r in nl.block_pin_refs() {
        let Ok(i) = input.pins.binary_search_by_key(&r.pin.0, |p| p.id.0) else {
            continue;
        };
        let (Some(cell), Some(lib_pin)) = (input.pins[i].cell, input.pins[i].lib_pin) else {
            continue;
        };
        cells
            .entry(cell)
            .or_insert_with(|| (r.module.clone(), BTreeMap::new()))
            .1
            .insert(r.port, lib_pin);
    }
    let mut by_module: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (k, t) in through.iter().enumerate() {
        by_module.entry(&t.module).or_default().push(k);
    }
    for (cell, (module, pins)) in cells {
        let Some(rows) = by_module.get(module.as_str()) else {
            continue;
        };
        let arcs: Vec<(u16, u16, ArcModel)> = rows
            .iter()
            .filter_map(|&k| {
                let t = &through[k];
                Some((
                    *pins.get(&t.from)?,
                    *pins.get(&t.to)?,
                    ArcModel::Through(u32::try_from(k).ok()?),
                ))
            })
            .collect();
        input.cells[cell as usize].model = CellModel::Arcs(arcs);
    }
}

fn same_clocks(b: &Boundary, res: &Resolved) -> Result<(), Diagnostic> {
    let mine = clock_table(res);
    if b.clocks == mine {
        return Ok(());
    }
    let at = (0..b.clocks.len().max(mine.len()))
        .find(|&i| b.clocks.get(i) != mine.get(i))
        .unwrap_or(0);
    let name = |t: &[ClockSig]| {
        t.get(at)
            .map_or_else(|| "none".to_owned(), |c| c.name.clone())
    };
    Err(Diagnostic::new(
        BOUNDARY_CLOCKS,
        format!(
            "the clock tables differ at index {at}: the times are of the clock `{}`, the timer has `{}`",
            name(&b.clocks),
            name(&mine)
        ),
    ))
}

/// The required times of the seeded endpoint `v` for `tag`, if the seeds have it.
pub(crate) fn seeded_for(seeds: &[(Tag, Arr)], tag: &Tag) -> Option<Arr> {
    seeds
        .binary_search_by_key(tag, |r| r.0)
        .ok()
        .map(|i| seeds[i].1)
}

/// The arrival a seeded start `seed` gives `tag` at its vertex, if it does: the tag matches
/// without its exception state, which a launch of the constraints of the timer sets.
pub(crate) fn seeded_arrival(seed: &StartSeed, tag: &Tag) -> Option<Arr> {
    seed.tags
        .iter()
        .find(|(t, _)| {
            (t.clock, t.edge, t.from, t.seeded) == (tag.clock, tag.edge, tag.from, tag.seeded)
        })
        .map(|r| r.1)
}

/// What the rounds of [`exchange`] leave: the timers of the last round.
pub struct Exchange {
    /// The top, seeded with the times of the blocks.
    pub top: Timer,
    /// The block timers, in the order of the snapshots given, seeded with the times of the top.
    pub blocks: Vec<Timer>,
    /// The times of the blocks that seeded `top` in the last round: what a timer of the top
    /// with cut blocks is built with later ([`Exchange::block_seeding`]), so the timers above
    /// can be dropped.
    pub seeds_blocks: Arc<Boundary>,
    /// The times of the top at the cut points that the block timers had in the last round, with
    /// the read-side flag of `through_required` set: for timers rooted at the
    /// blocks that are built later for reads ([`Exchange::top_seeding`]).
    pub seeds_top: Arc<Boundary>,
    /// The number of rounds that ran.
    pub rounds: usize,
    /// The notes of the last round (`TIM0828`).
    pub notes: Vec<Diagnostic>,
}

impl Exchange {
    /// The seeding of a timer of the top with cut blocks ([`Timer::new_seeded`] with
    /// `cut_blocks`), built again after the exchange.
    #[must_use]
    pub fn block_seeding(&self) -> Seeding {
        Seeding::Blocks(Arc::clone(&self.seeds_blocks))
    }

    /// The seeding of a timer rooted at a block that is built for reads: a pin on a path across
    /// the block reads the flat slack. Such a timer is never exchanged back
    /// ([`Timer::port_boundary`] refuses it).
    #[must_use]
    pub fn top_seeding(&self) -> Seeding {
        Seeding::Ports(Arc::clone(&self.seeds_top))
    }

    /// The seeding of a block timer of the exchange itself, without the read-side flag.
    #[must_use]
    pub fn exchange_seeding(&self) -> Seeding {
        Seeding::Ports(Arc::new(self.seeds_top.exchanged()))
    }
}

/// Times a top with cut blocks and the blocks, each as a design of its own, with the times at
/// the ports exchanged until they no longer change ([`MAX_ROUNDS`] rounds at most). `blocks`
/// are the snapshots of the blocks, each a design whose top module is the module of the block.
///
/// # Errors
/// The errors of the timers and of the readers of the ports (`TIM0829` .. `TIM0833`).
pub fn exchange(
    top: &Snapshot,
    blocks: &[&Snapshot],
    knobs: (&TimingKnobs, &WireKnobs),
    sc: Scenario,
    job: &Job,
) -> Result<Exchange, Diagnostic> {
    exchange_rounds(top, blocks, knobs, (sc, MAX_ROUNDS), job)
}

/// [`exchange`] with the most rounds given.
///
/// # Errors
/// As [`exchange`].
pub fn exchange_rounds(
    top: &Snapshot,
    blocks: &[&Snapshot],
    (knobs, wire): (&TimingKnobs, &WireKnobs),
    (sc, max_rounds): (Scenario, usize),
    job: &Job,
) -> Result<Exchange, Diagnostic> {
    // The first top has no block times: its drivers see no load of the block inputs.
    let (mut t, _) = Timer::new_cut_blocks(top, knobs, wire, job)?;
    t.update(job)?;
    let (mut cur, mut notes) = t.cut_boundary(sc)?;
    let mut last: Vec<Timer> = Vec::new();
    let mut last_merged = Arc::new(Boundary::default());
    let mut rounds = 0;
    let mut open = 0;
    while rounds < max_rounds {
        rounds += 1;
        let seeds = Arc::new(cur.clone());
        let mut merged = Boundary {
            clocks: cur.clocks.clone(),
            ..Boundary::default()
        };
        last.clear();
        for snap in blocks {
            let (mut b, _) = Timer::new_seeded(
                snap,
                knobs,
                wire,
                &craft_db::DesignPlacement::new(snap),
                (false, Seeding::Ports(Arc::clone(&seeds))),
                job,
            )?;
            b.update(job)?;
            let (from, _) = b.port_boundary(sc)?;
            merged.blocks.extend(from.blocks);
            merged.through.extend(from.through);
            last.push(b);
        }
        merged
            .through
            .sort_by(|a, b| (&a.module, &a.from, &a.to).cmp(&(&b.module, &b.from, &b.to)));
        last_merged = Arc::new(merged);
        (t, _) = Timer::new_seeded(
            top,
            knobs,
            wire,
            &craft_db::DesignPlacement::new(top),
            (true, Seeding::Blocks(Arc::clone(&last_merged))),
            job,
        )?;
        t.update(job)?;
        let (next, n) = t.cut_boundary(sc)?;
        notes = n;
        open = next.changed(&cur);
        cur = next;
        if open == 0 {
            break;
        }
    }
    if open > 0 {
        return Err(Diagnostic::new(
            BOUNDARY_OPEN,
            format!("{open} block ports still change after {max_rounds} rounds of the exchange"),
        ));
    }
    // `cur` is what the block timers of the last round were seeded with (the loop ended on a
    // round that left it as it was).
    cur.through_required = true;
    Ok(Exchange {
        top: t,
        blocks: last,
        seeds_blocks: last_merged,
        seeds_top: Arc::new(cur),
        rounds,
        notes,
    })
}

impl Timer {
    /// The times at the ports of the blocks that a top with cut blocks has: for each block, the
    /// worst over its instances ([`Timer::new_cut_blocks`]). The notes count the ports with no
    /// context (`TIM0828`).
    ///
    /// # Errors
    /// The errors of the readers of the timer; `TIM0833` for a tag with an exception state.
    pub fn cut_boundary(
        &mut self,
        sc: Scenario,
    ) -> Result<(Boundary, Vec<Diagnostic>), Diagnostic> {
        let Some(nl) = self.src.as_netlist() else {
            return Err(Diagnostic::new(
                INVARIANT,
                "the boundary needs the netlist source",
            ));
        };
        let ports: Vec<(String, String, VertexId)> = nl
            .block_pin_refs()
            .into_iter()
            .filter_map(|r| Some((r.module, r.port, VertexId(self.graph.vertex(r.pin)?))))
            .collect();
        self.read_boundary(sc, ports, None)
    }

    /// [`Timer::cut_boundary`] that also reads the slews of the design-rule check at the cut
    /// input pins (`PortTimes::Start::rule_slew`: the larger of the timer's late slew and the
    /// untimed slew, which costs a sweep over the pins no launch reaches), on a forward pass
    /// that `job` brings up to date. The other readers leave `rule_slew` at the timer's slew.
    ///
    /// # Errors
    /// As [`Timer::cut_boundary`], and the errors of the forward pass and the sweep.
    pub fn cut_boundary_with_rules(
        &mut self,
        sc: Scenario,
        job: &Job,
    ) -> Result<(Boundary, Vec<Diagnostic>), Diagnostic> {
        let Some(nl) = self.src.as_netlist() else {
            return Err(Diagnostic::new(
                INVARIANT,
                "the boundary needs the netlist source",
            ));
        };
        let ports: Vec<(String, String, VertexId)> = nl
            .block_pin_refs()
            .into_iter()
            .filter_map(|r| Some((r.module, r.port, VertexId(self.graph.vertex(r.pin)?))))
            .collect();
        self.read_boundary(sc, ports, Some(job))
    }

    /// The times at the ports of a timer rooted at a block, under the name of its top module,
    /// and the through delays of the block.
    ///
    /// # Errors
    /// The errors of the readers of the timer; `TIM0833` for a tag with an exception state.
    pub fn port_boundary(
        &mut self,
        sc: Scenario,
    ) -> Result<(Boundary, Vec<Diagnostic>), Diagnostic> {
        if matches!(&self.seeding, Some(Seeding::Ports(b)) if b.through_required) {
            return Err(Diagnostic::new(
                INVARIANT,
                "a timer seeded for reads is never exchanged back (`Boundary::through_required`)",
            ));
        }
        let Some(top) = self
            .src
            .as_netlist()
            .and_then(NetlistSource::top_module_name)
        else {
            return Err(Diagnostic::new(
                INVARIANT,
                "the boundary needs a top module",
            ));
        };
        let names = self.src.names();
        let ports: Vec<(String, String, VertexId)> = (0..self.graph.vertices())
            .filter(|&v| {
                self.graph.is_live(u32::try_from(v).unwrap_or(u32::MAX))
                    && matches!(self.info[v].kind, PinKind::InPort | PinKind::OutPort)
            })
            .map(|v| {
                (
                    top.clone(),
                    names.pin(self.graph.vertex_src[v]),
                    VertexId(u32::try_from(v).unwrap_or(u32::MAX)),
                )
            })
            .collect();
        let through = self.through_of(sc, &top, &ports)?;
        let (mut out, notes) = self.read_boundary(sc, ports, None)?;
        out.through = through;
        Ok((out, notes))
    }

    /// Whether `v` is a pin of the clock network, which is no data port.
    fn is_clock_port(&self, v: VertexId) -> bool {
        self.clk.is_member(v)
            || !self.clk.reach_at(v).is_empty()
            || !self.clk.pins_at(v).is_empty()
            || !self.clk.starts_at(v).is_empty()
    }

    fn read_boundary(
        &mut self,
        sc: Scenario,
        ports: Vec<(String, String, VertexId)>,
        rules: Option<&Job>,
    ) -> Result<(Boundary, Vec<Diagnostic>), Diagnostic> {
        let mut out = Boundary {
            clocks: clock_table(&self.res),
            ..Boundary::default()
        };
        let mut exc: Option<(String, usize)> = None;
        // The slews of the design-rule check, read once and only for the readers of the design
        // rules, on a forward pass that is up to date.
        let untimed = match rules {
            Some(job) => {
                self.forward_ready(job)?;
                Some(self.untimed_slews_ready(sc)?)
            }
            None => None,
        };
        // The clock ports that carry only a fanout.
        let mut clock_only: BTreeSet<(String, String)> = BTreeSet::new();
        for (module, port, v) in ports {
            let t = if self.is_clock_port(v) {
                // A clock net has no times to exchange, but its sinks count in the fanout of the
                // net across the block.
                if !matches!(
                    self.info[v.0 as usize].kind,
                    PinKind::CellOut | PinKind::InPort
                ) {
                    continue;
                }
                clock_only.insert((module.clone(), port.clone()));
                Some(PortTimes::End {
                    required: Vec::new(),
                    load: NetLoad::default(),
                    fanout: self.read_fanout(v),
                })
            } else {
                let mut dropped = 0_usize;
                let t = self.read_port(sc, v, untimed.as_ref(), &mut dropped)?;
                if dropped > 0 {
                    let e = exc.get_or_insert_with(|| (format!("{module}.{port}"), 0));
                    e.1 += dropped;
                }
                t
            };
            let Some(t) = t else {
                continue;
            };
            let slot = out.blocks.entry(module).or_default();
            match slot.get_mut(&port) {
                Some(have) => have.merge(&t),
                None => {
                    slot.insert(port, t);
                }
            }
        }
        if let Some((first, n)) = exc {
            return Err(Diagnostic::new(
                BOUNDARY_EXC_TAGS,
                format!(
                    "{n} tags with an exception state cross the boundary, the first at `{first}`"
                ),
            ));
        }
        let empty = out
            .blocks
            .iter()
            .flat_map(|(m, ps)| ps.iter().map(move |(p, t)| (m, p, t)))
            .filter(|(m, p, t)| t.is_empty() && !clock_only.contains(&((*m).clone(), (*p).clone())))
            .count();
        let mut notes = Vec::new();
        if empty > 0 {
            notes.push(Diagnostic::new(
                BOUNDARY_NO_CONTEXT,
                format!("{empty} block ports have no context and stay untimed"),
            ));
        }
        Ok((out, notes))
    }

    /// The fanout of the sinks of the net that `v` drives, for the other side: the seeded pins of
    /// this timer are left out (what the other side gave never goes back to it).
    fn read_fanout(&self, v: VertexId) -> SinkFanout {
        match self.drives[v.0 as usize] {
            crate::graph::NONE => SinkFanout::default(),
            n => {
                let (load, assumed) = self.fanout_load(n as usize, false);
                // The output ports on the net of an input port of a block timer.
                let feed = if self.info[v.0 as usize].kind == PinKind::InPort {
                    self.graph
                        .nets
                        .sinks
                        .row(n as usize)
                        .iter()
                        .filter(|&&s| self.info[s as usize].kind == PinKind::OutPort)
                        .map(|&s| self.src.names().pin(self.graph.vertex_src[s as usize]))
                        .collect()
                } else {
                    Vec::new()
                };
                SinkFanout {
                    load,
                    assumed,
                    feed,
                }
            }
        }
    }

    /// The times at port pin `v`: arrival and slew at a sink-type pin, required time and load at a
    /// driver-type pin. `None` for another kind of pin. `dropped` counts the tags with an
    /// exception state.
    fn read_port(
        &mut self,
        sc: Scenario,
        v: VertexId,
        untimed: Option<&crate::prop::untimed::Untimed>,
        dropped: &mut usize,
    ) -> Result<Option<PortTimes>, Diagnostic> {
        let kind = self.info[v.0 as usize].kind;
        let sink = match kind {
            PinKind::CellIn | PinKind::OutPort => true,
            PinKind::CellOut | PinKind::InPort => false,
            _ => return Ok(None),
        };
        let rows = if sink {
            self.arrival(v, sc)?
        } else {
            self.required(v, sc)?
        };
        let slew = if sink { self.slew(v, sc)? } else { NAN_ARR };
        let rule_slew = if sink {
            rule_slew_of(
                &slew,
                untimed.and_then(|u| u.slew.get(v.0 as usize)).copied(),
            )
        } else {
            NAN_ARR
        };
        let sn = usize::from(self.one_scenario(sc)?);
        let fanout = self.read_fanout(v);
        let load = match self.drives[v.0 as usize] {
            crate::graph::NONE => NetLoad::default(),
            n => {
                let l = self.load_without_seeds(sn, n as usize);
                // Behind a wire model the net costs its wire as well: the pin load holds the
                // pi model of the net, less the port load that the pi counts too.
                if let crate::prop::NetHop::Wire(Some(nw)) = self.net_hop(n as usize) {
                    NetLoad {
                        pin: Rf::ALL
                            .map(|rf| (nw.pi[rf.idx()].total() - l.port[El::Late.idx()]).max(0.0)),
                        ..l
                    }
                } else {
                    l
                }
            }
        };
        let table = self.tags(sc)?;
        let mut kept: Vec<(Tag, Arr)> = Vec::new();
        let mut excepted = Vec::new();
        for (id, a) in rows {
            let Some(mut tag) = table.get(id) else {
                continue;
            };
            if a.iter().flatten().all(|x| x.is_nan()) {
                continue;
            }
            // An arrival that a top gave to an input port of the block is a through path of the
            // block: the top times it with the through arcs. The required time of such an
            // arrival at the input port is that of the top's own tag.
            let was_seeded = tag.seeded;
            if tag.seeded {
                if sink {
                    continue;
                }
                tag.seeded = false;
            }
            if tag.exc != ExcState::NONE {
                // Its state, read while the table is borrowed; judged after the loop.
                let state = table.states().get(tag.exc).map(<[_]>::to_vec);
                excepted.push((tag, was_seeded && !sink, state));
                continue;
            }
            kept.push((tag, a));
        }
        // The state that the constraints of the block start at the seeded port itself crosses
        // nothing: the block timer applies it and no other timer can have it.
        for (tag, at_port, state) in excepted {
            let here = at_port
                && state.as_deref() == Some(self.res.exc_index.start(tag.clock, &[v.0]).as_slice());
            if !here {
                *dropped += 1;
            }
        }
        kept.sort_by_key(|r| r.0);
        // No tag of the clock of a path that has none (`UNCLOCKED`) leaves the table.
        debug_assert!(
            kept.iter()
                .all(|r| r.0.clock == UNCLOCKED || (r.0.clock.0 as usize) < self.res.clocks.len())
        );
        Ok(Some(if sink {
            PortTimes::Start {
                arrival: kept,
                slew,
                rule_slew,
            }
        } else {
            PortTimes::End {
                required: kept,
                load,
                fanout,
            }
        }))
    }

    /// The through delays of the block this timer is rooted at, from each data input port to each
    /// output port a combinational path reaches: the arc delays of the timer summed along the
    /// paths, the largest for late and the smallest for early, per edge pair, and the slew at
    /// the output port. One cone per input port, in parallel; the rows are in port order.
    fn through_of(
        &mut self,
        sc: Scenario,
        module: &str,
        ports: &[(String, String, VertexId)],
    ) -> Result<Vec<Through>, Diagnostic> {
        let kind = |v: VertexId| self.info[v.0 as usize].kind;
        let ins: Vec<&(String, String, VertexId)> = ports
            .iter()
            .filter(|p| kind(p.2) == PinKind::InPort && !self.is_clock_port(p.2))
            .collect();
        let outs: Vec<&(String, String, VertexId)> = ports
            .iter()
            .filter(|p| kind(p.2) == PinKind::OutPort && !self.is_clock_port(p.2))
            .collect();
        let out_ix: BTreeMap<u32, usize> =
            outs.iter().enumerate().map(|(k, p)| (p.2.0, k)).collect();
        let mut slews = Vec::with_capacity(outs.len());
        for p in &outs {
            slews.push(self.slew(p.2, sc)?);
        }
        let sn = self.one_scenario(sc)?;
        let cones: Vec<Vec<(usize, ArcDelay)>> = self.with_scenario(sn, |t| {
            for p in &outs {
                t.forward_to(p.2)?;
            }
            let t: &Timer = t;
            Ok(craft_kernel::map_range(ins.len(), |k| {
                t.cone_delays(ins[k].2.0, &out_ix)
            }))
        })?;
        let mut rows = Vec::new();
        for (k, cone) in cones.into_iter().enumerate() {
            for (o, delay) in cone {
                rows.push(Through {
                    module: module.to_owned(),
                    from: ins[k].1.clone(),
                    to: outs[o].1.clone(),
                    delay,
                    slew: slews[o],
                });
            }
        }
        rows.sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
        Ok(rows)
    }

    /// The delays by `[el][edge at s][edge at o]` from vertex `s` to each output port in `outs`
    /// (vertex to position) that a path of net and combinational arcs reaches, in the order of
    /// `outs`. Levels order the walk, so a vertex is final when it is taken.
    fn cone_delays(&self, s: u32, outs: &BTreeMap<u32, usize>) -> Vec<(usize, ArcDelay)> {
        let g = &self.graph;
        let delays = &self.sv[self.cur].arc_delay;
        let mut state: BTreeMap<u32, ArcDelay> = BTreeMap::new();
        let mut start = crate::prop::NAN_DELAY;
        for el in El::ALL {
            for rf in Rf::ALL {
                start[el.idx()][rf.idx()][rf.idx()] = 0.0;
            }
        }
        state.insert(s, start);
        let mut queue: BTreeSet<(u32, u32)> = BTreeSet::new();
        queue.insert((g.vlevel[s as usize], s));
        let mut found = Vec::new();
        while let Some((_, v)) = queue.pop_first() {
            let st = state[&v];
            if let Some(&o) = outs.get(&v) {
                found.push((o, st));
            }
            let from = VertexId(v);
            for &a in g.fanout.row(v as usize) {
                let ai = a.0 as usize;
                if !crate::prop::bwd::carries_required(g, ai) {
                    continue;
                }
                if matches!(g.arcs.kind[ai], ArcKind::Cell(_)) && self.clk.is_member(from) {
                    continue;
                }
                let to = g.arcs.to[ai];
                let ad = delays.get(ai);
                let cell = matches!(g.arcs.kind[ai], ArcKind::Cell(_));
                let into = state.entry(to).or_insert(crate::prop::NAN_DELAY);
                for el in El::ALL {
                    for r0 in Rf::ALL {
                        for a_rf in Rf::ALL {
                            let x = st[el.idx()][r0.idx()][a_rf.idx()];
                            if !x.is_finite() {
                                continue;
                            }
                            for b_rf in Rf::ALL {
                                let d = if cell || a_rf == b_rf {
                                    ad[el.idx()][a_rf.idx()][b_rf.idx()]
                                } else {
                                    f64::NAN
                                };
                                if d.is_finite() {
                                    merge_into(
                                        el,
                                        &mut into[el.idx()][r0.idx()][b_rf.idx()],
                                        x + d,
                                    );
                                }
                            }
                        }
                    }
                }
                queue.insert((g.vlevel[to as usize], to));
            }
        }
        found.sort_by_key(|f| f.0);
        found
    }
}
