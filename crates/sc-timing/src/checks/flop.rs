//! Required times at the endpoints: the data pins of registers, latches and clock gates, and
//! the output ports.
//!
//! For a launch tag `t` (clock `L`, source edge `e`) and a capture clock `C` with source edge
//! `f`, the arrivals carry the nominal launch time `t0 = first_edge(L, e)` and the relation
//! `R = relation(L, e, C, f)` carries the tightest distance to the capture edges; so, with the
//! latency of the capture clock `lat` at the capture pin:
//!
//! - setup, late: `required = t0 + R.setup + lat_early - setup - uncertainty`;
//! - hold, early: `required = t0 - R.hold + lat_late + hold + uncertainty`.
//!
//! The setup and hold values come from the constraint table of the check arc at the slew of the
//! data and a clock slew of 0 (the clock is ideal). An output port with output delay `d` is
//! checked against its capture clock the same way, with the setup value `d` (late) and the hold
//! value `-d` (early); see the design page `timing-engine`.
//!
//! The data pin of a latch is checked against the pulse whose opening edge is the next one
//! strictly after the launch (SS92, Figure 2, p. 125): `R` is the relation to the opening
//! edge, and the width `w` of the pulse moves it to the closing edge, where the setup and hold
//! arcs of a latch are. So setup is at `t0 + R.setup + w` and hold at `t0 - R.hold + w`, the
//! setup closing edge less one period. Data that arrives after the latch opens borrows time
//! (`latch`).

use sc_db::constraints::SetupHold;
use sc_db::library::ArcKind as LibArcKind;

use super::{
    EndKind, Endpoint, Relations, first_edge, network_latency, source_latency, uncertainty,
};
use crate::cons::Resolved;
use crate::cons::clocks::ClockNet;
use crate::delay::{ArcModel, DelayCalc, PackedLib};
use crate::graph::{ArcKind, Graph, Values};
use crate::prop::Arr;
use crate::prop::bwd::merge_req;
use crate::prop::tags::{Tag, TagTable};
use crate::types::{ClockId, El, Rf, VertexId};

/// What the checks read.
pub struct CheckEnv<'a> {
    /// The graph.
    pub graph: &'a Graph,
    /// The packed library.
    pub lib: &'a PackedLib,
    /// The delay calculator, for constraint tables.
    pub calc: &'a dyn DelayCalc,
    /// The resolved constraints.
    pub res: &'a Resolved,
    /// The clock network.
    pub clk: &'a ClockNet,
    /// The relations between clock edges.
    pub rel: &'a Relations,
    /// The tags.
    pub tags: &'a TagTable,
    /// The values after the forward pass.
    pub vals: &'a Values,
    /// The output delays of each port: the range in `res.io_delays`, by port vertex.
    pub out_delays: &'a std::collections::BTreeMap<VertexId, std::ops::Range<usize>>,
}

/// Which side a library check arc is on, and the clock edge at the pin it is taken on.
fn check_kind(k: LibArcKind) -> Option<(bool, Rf)> {
    match k {
        LibArcKind::SetupRising => Some((true, Rf::Rise)),
        LibArcKind::SetupFalling => Some((true, Rf::Fall)),
        LibArcKind::HoldRising => Some((false, Rf::Rise)),
        LibArcKind::HoldFalling => Some((false, Rf::Fall)),
        _ => None,
    }
}

/// True when some clock reaches the capture side of endpoint `ep`: a clock at the clock pin of
/// one of its check arcs, or an output delay on the port.
#[must_use]
pub fn has_capture_clock(
    graph: &Graph,
    clk: &ClockNet,
    out_delays: &std::collections::BTreeMap<VertexId, std::ops::Range<usize>>,
    ep: &Endpoint,
) -> bool {
    match ep.kind {
        EndKind::Output => out_delays.contains_key(&ep.vertex),
        _ => ep.check.iter().any(|a| {
            !clk.pins_at(VertexId(graph.arcs.from[a.0 as usize]))
                .is_empty()
        }),
    }
}

/// What a check is made of, for the rows of a report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CheckLabel {
    /// The setup time of a register, latch or clock gate.
    LibSetup,
    /// The hold time of a register, latch or clock gate.
    LibHold,
    /// The output delay of a port.
    OutputDelay,
    /// The time a latch borrowed after its opening edge: the setup check of a latch is
    /// reported against the opening edge plus that time (BC09).
    TimeBorrowed,
}

/// One way the data at an endpoint is captured: the capture clock, its edge and the parts of the
/// required time. `required = edge_time + latency + check_delta + unc_delta`, added in this
/// order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Capture {
    /// The capture clock.
    pub clock: ClockId,
    /// The capture edge at the clock source.
    pub edge: Rf,
    /// The edge at the clock pin of the check that captures: the active edge of the register.
    /// For an output port, the capture edge at the clock source.
    pub pin_edge: Rf,
    /// The clock pin of the check arc; `None` for an output port.
    pub ck: Option<VertexId>,
    /// The time of the capture edge, without latency, in ps.
    pub edge_time: f64,
    /// The latency of the capture clock at the capture pin, in ps.
    pub latency: f64,
    /// What the check adds to the required time, in ps: the setup time and the output delay
    /// subtract, the hold time adds.
    pub check_delta: f64,
    /// What the clock uncertainty adds to the required time, in ps: negative for setup.
    pub unc_delta: f64,
    /// What the check delta is.
    pub label: CheckLabel,
    /// The required time, in ps.
    pub required: f64,
    /// For the setup check of a latch, the end of its borrow window: the closing edge plus its
    /// latency less setup and uncertainty, in ps. `None` for any other check.
    pub window_end: Option<f64>,
}

/// The captures of endpoint `ep` for the launch tag `tag` in tag slot `slot` of its vertex,
/// with the analysis kind and the edge at the endpoint each applies to, in the order
/// [`required_at`] merges them. The setup check of a latch reads the late arrival of the slot.
/// A capture clock in another group of a `set_clock_groups` than the launch clock gives none
/// (the timing spec: clocks in different groups have no paths between them).
#[must_use]
pub fn captures(
    env: &CheckEnv<'_>,
    ep: &Endpoint,
    tag: &Tag,
    slot: usize,
) -> Vec<(El, Rf, Capture)> {
    let launch = Launch {
        clock: tag.clock,
        edge: tag.edge,
        t0: first_edge(&env.res.clocks[tag.clock.0 as usize], tag.edge),
    };
    let mut out = Vec::new();
    if ep.kind == EndKind::Output {
        output_required(env, ep, &launch, &mut out);
    } else {
        register_required(env, ep, &launch, ep.vertex.0 as usize, slot, &mut out);
    }
    out
}

/// The required times at `ep`, per slot of its vertex: `(slot, [el][rf])`. Late holds the
/// setup side and takes the minimum over the checks, early the hold side and takes the
/// maximum.
#[must_use]
pub fn required_at(env: &CheckEnv<'_>, ep: &Endpoint) -> Vec<(usize, Arr)> {
    let vertex = ep.vertex.0 as usize;
    let (lo, hi) = (
        env.vals.tag_off[vertex] as usize,
        env.vals.tag_off[vertex + 1] as usize,
    );
    let mut out = Vec::with_capacity(hi - lo);
    for slot in lo..hi {
        let tag = env.tags.get(env.vals.tag_slots[slot]);
        let Some(tag) = tag else { continue };
        let mut req = [[f64::NAN; 2]; 2];
        for (el, rf, c) in captures(env, ep, &tag, slot) {
            merge_req(el, &mut req[el.idx()][rf.idx()], c.required);
        }
        if req.iter().flatten().any(|x| !x.is_nan()) {
            out.push((slot, req));
        }
    }
    out
}

/// The required times of an output port for one launch tag: the capture clock and edge are
/// those of its output delays.
fn output_required(
    env: &CheckEnv<'_>,
    ep: &Endpoint,
    launch: &Launch,
    out: &mut Vec<(El, Rf, Capture)>,
) {
    let Some(range) = env.out_delays.get(&ep.vertex) else {
        return;
    };
    for d in &env.res.io_delays[range.clone()] {
        // Clocks in different clock groups have no paths between them.
        if env.rel.exclusive(launch.clock, d.clock) {
            continue;
        }
        let cap_edge = if d.clock_fall { Rf::Fall } else { Rf::Rise };
        let rel = env.rel.get(launch.clock, launch.edge, d.clock, cap_edge);
        let lat = |el| {
            source_latency(env.res, d.clock, cap_edge, el)
                + network_latency(env.res, None, d.clock, cap_edge, el)
        };
        let kind = match d.el {
            El::Late => SetupHold::Setup,
            El::Early => SetupHold::Hold,
        };
        let unc = uncertainty(
            env.res,
            (launch.clock, launch.edge),
            (d.clock, cap_edge),
            Some(ep.vertex),
            kind,
        );
        let lat_el = match d.el {
            El::Late => El::Early,
            El::Early => El::Late,
        };
        let (edge_time, unc_delta) = match d.el {
            El::Late => (launch.t0 + rel.setup, -unc),
            El::Early => (launch.t0 - rel.hold, unc),
        };
        let latency = lat(lat_el);
        out.push((
            d.el,
            d.rf,
            Capture {
                clock: d.clock,
                edge: cap_edge,
                pin_edge: cap_edge,
                ck: None,
                edge_time,
                latency,
                check_delta: -d.value,
                unc_delta,
                label: CheckLabel::OutputDelay,
                required: edge_time + latency - d.value + unc_delta,
                window_end: None,
            },
        ));
    }
}

/// The launch a required time is for: the clock, its source edge and the nominal edge time.
struct Launch {
    clock: ClockId,
    edge: Rf,
    t0: f64,
}

/// The setup check `c` of a latch as BC09 reports it (J. Bhasker, R. Chadha, "Static Timing
/// Analysis for Nanometer Designs", Springer 2009, chapter 10, section 10.2, pp. 377 to 384):
/// against the opening edge (`open_time` plus its late latency at the enable pin) plus the
/// time borrowed, which is the arrival after the opening edge, at least 0 and at most the end
/// of the window (`c.required`, the closing edge less setup and uncertainty). So the slack is
/// the time to the opening edge when the data is early, 0 while it borrows, and the time past
/// the end of the window when it is late: it passes and fails where the check at the end of
/// the window does.
fn borrowed(env: &CheckEnv<'_>, c: Capture, open_time: f64, arrival: f64) -> Capture {
    let (open_edge, open_pin) = (c.edge.flip(), c.pin_edge.flip());
    let ck = c.ck;
    let latency = source_latency(env.res, c.clock, open_edge, El::Late)
        + network_latency(env.res, ck, c.clock, open_pin, El::Late);
    let opens = open_time + latency;
    let borrow = (arrival - opens).max(0.0).min(c.required - opens);
    Capture {
        edge: open_edge,
        pin_edge: open_pin,
        edge_time: open_time,
        latency,
        check_delta: borrow,
        unc_delta: 0.0,
        label: CheckLabel::TimeBorrowed,
        required: open_time + latency + borrow + 0.0,
        window_end: Some(c.required),
        ..c
    }
}

/// The required times of a register-like endpoint for one launch tag in tag slot `slot`.
fn register_required(
    env: &CheckEnv<'_>,
    ep: &Endpoint,
    launch: &Launch,
    vertex: usize,
    slot: usize,
    out: &mut Vec<(El, Rf, Capture)>,
) {
    for &arc in &ep.check {
        let ArcKind::Check(model) = env.graph.arcs.kind[arc.0 as usize] else {
            continue;
        };
        let ArcModel::Lib(lib_arc) = env.graph.models[model as usize] else {
            continue;
        };
        let rec = &env.lib.arcs[lib_arc as usize];
        let Some((is_setup, pin_edge)) = check_kind(rec.kind) else {
            continue;
        };
        let ck = VertexId(env.graph.arcs.from[arc.0 as usize]);
        for &(_, clock, pol) in env.clk.pins_at(ck) {
            if env.rel.exclusive(launch.clock, clock) {
                continue;
            }
            // The edge of the clock at its source that is the active edge at the pin.
            let cap_edge = if pol == Rf::Rise {
                pin_edge
            } else {
                pin_edge.flip()
            };
            // A latch captures in the pulse whose opening edge is the next one strictly after
            // the launch (SS92, Figure 2, p. 125: `E_ij` is the time to the next start of
            // phase `j`, a full period for the same phase), and checks setup at the closing
            // edge of that pulse, `width` after its opening; hold is one period before. A flop
            // captures at the next capture edge strictly after the launch.
            let (rel, width) = if ep.kind == EndKind::LatchD {
                let c = &env.res.clocks[clock.0 as usize];
                let open = cap_edge.flip();
                (
                    env.rel.get(launch.clock, launch.edge, clock, open),
                    (first_edge(c, cap_edge) - first_edge(c, open)).rem_euclid(c.period),
                )
            } else {
                (env.rel.get(launch.clock, launch.edge, clock, cap_edge), 0.0)
            };
            let lat = |el| {
                source_latency(env.res, clock, cap_edge, el)
                    + network_latency(env.res, Some(ck), clock, pin_edge, el)
            };
            // The data slew of the side: late for setup, early for hold.
            let el = if is_setup { El::Late } else { El::Early };
            let kind = if is_setup {
                SetupHold::Setup
            } else {
                SetupHold::Hold
            };
            let unc = uncertainty(
                env.res,
                (launch.clock, launch.edge),
                (clock, cap_edge),
                Some(ck),
                kind,
            );
            for rf in Rf::ALL {
                let slew = env.vals.slew[Values::slew_ix(vertex, el, rf)];
                if !slew.is_finite() {
                    continue;
                }
                let Some(value) = env.calc.check(env.lib, rec, slew, 0.0, rf) else {
                    continue;
                };
                let (edge_time, check_delta, unc_delta, label, lat_el) = if is_setup {
                    (
                        launch.t0 + rel.setup + width,
                        -value,
                        -unc,
                        CheckLabel::LibSetup,
                        El::Early,
                    )
                } else {
                    (
                        launch.t0 - rel.hold + width,
                        value,
                        unc,
                        CheckLabel::LibHold,
                        El::Late,
                    )
                };
                let latency = lat(lat_el);
                let c = Capture {
                    clock,
                    edge: cap_edge,
                    pin_edge,
                    ck: Some(ck),
                    edge_time,
                    latency,
                    check_delta,
                    unc_delta,
                    label,
                    required: edge_time + latency + check_delta + unc_delta,
                    window_end: None,
                };
                let c = if ep.kind == EndKind::LatchD && is_setup {
                    let arrival = env.vals.arrival[Values::time_ix(slot, El::Late, rf)];
                    borrowed(env, c, launch.t0 + rel.setup, arrival)
                } else {
                    c
                };
                out.push((el, rf, c));
            }
        }
    }
}
