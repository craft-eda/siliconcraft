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
//!
//! The timing exceptions apply here, per check, capture clock and data edge: the one that
//! applies (`cons::paths::ExcIndex::winner`) drops a false path, sets the setup edge of a
//! maximum delay to the launch edge plus its value, and moves the edge of a multicycle by
//! periods of its reference clock (BC09 section 8.3): a setup multicycle `N` by `N - 1`
//! periods later, the hold edge with it (the default hold edge is the new setup edge less one
//! capture period, BC09 p. 264) and a hold multicycle `M` by `M` periods earlier than that.

use sc_db::constraints::{SetupHold, StartEnd};
use sc_db::library::ArcKind as LibArcKind;

use super::{EndKind, Endpoint, Relation, Relations, exact, first_edge, to_ps, uncertainty};
use crate::cons::clocks::ClockNet;
use crate::cons::paths::Entry;
use crate::cons::{ExcKind, Resolved, UNCLOCKED};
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
    /// The propagated clock values; empty when every clock is ideal.
    pub ct: &'a crate::prop::clock::ClockTimes,
    /// The relations between clock edges.
    pub rel: &'a Relations,
    /// The tags.
    pub tags: &'a TagTable,
    /// The values after the forward pass.
    pub vals: &'a Values,
    /// The output delays of each port: the range in `res.io_delays`, by port vertex.
    pub out_delays: &'a std::collections::BTreeMap<VertexId, std::ops::Range<usize>>,
    /// The timer has a buffered-net model: no hold row is timed ([`required_at`]).
    pub hold_off: bool,
    /// The seeded endpoints of a block boundary ([`crate::boundary`]).
    pub boundary: &'a crate::boundary::BoundarySeeds,
}

impl CheckEnv<'_> {
    /// The clock side: constraints, network and propagated values.
    #[must_use]
    pub fn clocks(&self) -> crate::prop::clock::ClockView<'_> {
        crate::prop::clock::ClockView {
            res: self.res,
            clk: self.clk,
            ct: self.ct,
        }
    }
}

/// Which side a library check arc is on, the clock edge at the pin it is taken on and whether
/// it is a recovery or removal check (the setup-like and hold-like checks of an asynchronous
/// clear or preset pin, which read the same way).
fn check_kind(k: LibArcKind) -> Option<(bool, Rf, bool)> {
    match k {
        LibArcKind::SetupRising => Some((true, Rf::Rise, false)),
        LibArcKind::SetupFalling => Some((true, Rf::Fall, false)),
        LibArcKind::HoldRising => Some((false, Rf::Rise, false)),
        LibArcKind::HoldFalling => Some((false, Rf::Fall, false)),
        LibArcKind::RecoveryRising => Some((true, Rf::Rise, true)),
        LibArcKind::RecoveryFalling => Some((true, Rf::Fall, true)),
        LibArcKind::RemovalRising => Some((false, Rf::Rise, true)),
        LibArcKind::RemovalFalling => Some((false, Rf::Fall, true)),
        _ => None,
    }
}

/// Whether the library check arc `arc` is a recovery or removal check.
#[must_use]
pub fn is_async_check(graph: &Graph, lib: &PackedLib, arc: crate::types::ArcId) -> bool {
    let ArcKind::Check(model) = graph.arcs.kind[arc.0 as usize] else {
        return false;
    };
    let ArcModel::Lib(a) = graph.models[model as usize] else {
        return false;
    };
    check_kind(lib.arcs[a as usize].kind).is_some_and(|k| k.2)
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
        // Timed against the required times of the other side of a block boundary.
        EndKind::Boundary => true,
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
    /// The recovery time of an asynchronous clear or preset pin: its deassertion against the
    /// capturing clock, setup-like.
    LibRecovery,
    /// The removal time of an asynchronous clear or preset pin: its deassertion against the
    /// capturing clock, hold-like.
    LibRemoval,
    /// The output delay of a port.
    OutputDelay,
    /// The time a latch borrowed after its opening edge: the setup check of a latch is
    /// reported against the opening edge plus that time (BC09).
    TimeBorrowed,
    /// A maximum delay at an output port without an output delay: the check has no capture
    /// clock and adds nothing to the launch edge plus the delay.
    MaxDelay,
    /// The required time of the other side of a block boundary, copied as it is.
    Boundary,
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
/// The timing exceptions apply: a false path gives no capture, a maximum delay or a multicycle
/// moves the capture edge (see the module comment).
#[must_use]
pub fn captures(
    env: &CheckEnv<'_>,
    ep: &Endpoint,
    tag: &Tag,
    slot: usize,
) -> Vec<(El, Rf, Capture)> {
    collect(env, ep, tag, slot, false)
}

/// Whether the tag in slot `slot` of endpoint `ep` would have captures for analysis kind `el`
/// without the false paths, and the false paths drop all of them: only false paths reach the
/// endpoint there.
#[must_use]
pub fn false_only(env: &CheckEnv<'_>, ep: &Endpoint, tag: &Tag, slot: usize, el: El) -> bool {
    collect(env, ep, tag, slot, true).iter().any(|c| c.0 == el)
        && !collect(env, ep, tag, slot, false).iter().any(|c| c.0 == el)
}

/// The captures of [`captures`]; with `skip_false` every exception but the false paths
/// applies.
fn collect(
    env: &CheckEnv<'_>,
    ep: &Endpoint,
    tag: &Tag,
    slot: usize,
    skip_false: bool,
) -> Vec<(El, Rf, Capture)> {
    let unclocked = tag.clock == UNCLOCKED;
    let launch = Launch {
        clock: tag.clock,
        edge: tag.edge,
        // A path with no launch clock starts at 0.
        t0: if unclocked {
            0.0
        } else {
            first_edge(&env.res.clocks[tag.clock.0 as usize], tag.edge)
        },
        state: (!env.res.exceptions.is_empty())
            .then(|| env.tags.states().get(tag.exc).unwrap_or(&[])),
        unclocked,
        skip_false,
    };
    let mut out = Vec::new();
    if ep.kind == EndKind::Boundary {
        boundary_required(env, ep, tag, &mut out);
    } else if ep.kind == EndKind::Output {
        output_required(env, ep, &launch, &mut out);
    } else {
        register_required(env, ep, &launch, ep.vertex.0 as usize, slot, &mut out);
    }
    out
}

/// The required times at `ep`, per slot of its vertex: `(slot, [el][rf])`. Late holds the
/// setup side and takes the minimum over the checks, early the hold side and takes the
/// maximum. With a buffered-net model no hold row is given. The filter is here and not in
/// [`captures`]: the time borrowing of latches seeds its pulse ends from the hold captures, so
/// a filter there would change the latch departures and with them setup.
#[must_use]
pub fn required_at(env: &CheckEnv<'_>, ep: &Endpoint) -> Vec<(usize, Arr)> {
    let vertex = ep.vertex.0 as usize;
    let (lo, hi) = (
        env.vals.tag_lo[vertex] as usize,
        env.vals.tag_hi[vertex] as usize,
    );
    let mut out = Vec::with_capacity(hi - lo);
    for slot in lo..hi {
        let tag = env.tags.get(env.vals.tag_slots[slot]);
        let Some(tag) = tag else { continue };
        let mut req = [[f64::NAN; 2]; 2];
        for (el, rf, c) in captures(env, ep, &tag, slot) {
            if env.hold_off && el == El::Early {
                continue;
            }
            merge_req(el, &mut req[el.idx()][rf.idx()], c.required);
        }
        if req.iter().flatten().any(|x| !x.is_nan()) {
            out.push((slot, req));
        }
    }
    out
}

/// Whether endpoint `ep` has a hold check for a tag that reaches it, whatever
/// [`CheckEnv::hold_off`] says.
#[must_use]
pub fn has_hold_check(env: &CheckEnv<'_>, ep: &Endpoint) -> bool {
    let vertex = ep.vertex.0 as usize;
    let (lo, hi) = (
        env.vals.tag_lo[vertex] as usize,
        env.vals.tag_hi[vertex] as usize,
    );
    (lo..hi).any(|slot| {
        env.tags.get(env.vals.tag_slots[slot]).is_some_and(|tag| {
            captures(env, ep, &tag, slot)
                .iter()
                .any(|(el, _, _)| *el == El::Early)
        })
    })
}

/// The capture of a seeded endpoint: the required times of the other side of a block boundary
/// for the tag, copied as they are.
fn boundary_required(
    env: &CheckEnv<'_>,
    ep: &Endpoint,
    tag: &Tag,
    out: &mut Vec<(El, Rf, Capture)>,
) {
    let Some(req) = env
        .boundary
        .end
        .get(&ep.vertex)
        .and_then(|seed| crate::boundary::seeded_for(seed, tag))
    else {
        return;
    };
    for el in El::ALL {
        for rf in Rf::ALL {
            let required = req[el.idx()][rf.idx()];
            if required.is_nan() {
                continue;
            }
            out.push((
                el,
                rf,
                Capture {
                    clock: tag.clock,
                    edge: tag.edge,
                    pin_edge: rf,
                    ck: None,
                    edge_time: 0.0,
                    latency: 0.0,
                    check_delta: 0.0,
                    unc_delta: 0.0,
                    label: CheckLabel::Boundary,
                    required,
                    window_end: None,
                },
            ));
        }
    }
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
        no_delay_output(env, ep, launch, out);
        return;
    };
    for d in &env.res.io_delays[range.clone()] {
        // Clocks in different clock groups have no paths between them.
        if env.rel.exclusive(launch.clock, d.clock) {
            continue;
        }
        let cap_edge = if d.clock_fall { Rf::Fall } else { Rf::Rise };
        let rel = relation_of(env, launch, d.clock, cap_edge);
        let lat = |el| env.clocks().io_latency(d, cap_edge, el);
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
        let (edge_time, unc_delta) = match effect(env, launch, ep.vertex, d.clock, d.rf, kind) {
            Effect::Drop => continue,
            Effect::Max(t) => (t, unc_delta),
            Effect::Shift(_) if launch.unclocked => continue,
            Effect::Shift(s) => (plus(edge_time, s), unc_delta),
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

/// The launch a required time is for: the clock, its source edge, the nominal edge time, the
/// exception state of the path (`None` when the design has no exception), whether the path has
/// no launch clock ([`UNCLOCKED`]) and whether the false paths are left out.
struct Launch<'a> {
    clock: ClockId,
    edge: Rf,
    t0: f64,
    state: Option<&'a [Entry]>,
    unclocked: bool,
    skip_false: bool,
}

/// The setup and hold relation of `launch` to edge `edge` of `capture`; NaN for a path with no
/// launch clock, which only a maximum delay checks.
fn relation_of(env: &CheckEnv<'_>, launch: &Launch<'_>, capture: ClockId, edge: Rf) -> Relation {
    if launch.unclocked {
        Relation {
            setup: f64::NAN,
            hold: f64::NAN,
        }
    } else {
        env.rel.get(launch.clock, launch.edge, capture, edge)
    }
}

/// The setup check of an output port without an output delay, which has no capture clock: a
/// maximum delay `d` that applies to the path requires it at the launch edge plus `d` (BC09
/// p. 222: the delay constrains the path from the `-from` to the `-to` pin), with no latency,
/// output delay or uncertainty. The capture is of no clock (`UNCLOCKED`). Nothing else is
/// checked there.
fn no_delay_output(
    env: &CheckEnv<'_>,
    ep: &Endpoint,
    launch: &Launch<'_>,
    out: &mut Vec<(El, Rf, Capture)>,
) {
    for rf in Rf::ALL {
        let Effect::Max(t) = effect(env, launch, ep.vertex, UNCLOCKED, rf, SetupHold::Setup) else {
            continue;
        };
        out.push((
            El::Late,
            rf,
            Capture {
                clock: UNCLOCKED,
                edge: launch.edge,
                pin_edge: launch.edge,
                ck: None,
                edge_time: t,
                latency: 0.0,
                check_delta: 0.0,
                unc_delta: 0.0,
                label: CheckLabel::MaxDelay,
                required: t,
                window_end: None,
            },
        ));
    }
}

/// What the exceptions do to one check.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Effect {
    /// No check: a false path.
    Drop,
    /// The check edge is at this time: the launch edge plus a maximum delay.
    Max(f64),
    /// The check edge moves by this time: a multicycle, or 0.
    Shift(f64),
}

/// `x + s`, and `x` itself when `s` is 0, so that a check no exception moves keeps its bits.
fn plus(x: f64, s: f64) -> f64 {
    if s == 0.0 { x } else { x + s }
}

/// `k` periods in ps of the reference clock of a multicycle: the launch clock for `Start`, the
/// capture clock for `End`. The product is exact on the fraction of a femtosecond the clock is
/// held in.
fn periods(env: &CheckEnv<'_>, launch: &Launch<'_>, capture: ClockId, r: StartEnd, k: i64) -> f64 {
    let c = match r {
        StartEnd::Start => launch.clock,
        StartEnd::End => capture,
    };
    let x = exact(&env.res.clocks[c.0 as usize]);
    let den = i128::from(x.den);
    #[allow(
        clippy::cast_precision_loss,
        reason = "only a product past 128 bits takes the float path"
    )]
    x.period
        .checked_mul(i128::from(k))
        .map_or_else(|| to_ps(x.period, den) * k as f64, |p| to_ps(p, den))
}

/// What the exceptions do to check `check` of `launch` at endpoint `ep` for the data edge `rf`
/// and the capture clock `capture`. A hold check follows the setup multicycle that applies to
/// the same path; a maximum delay only sets the setup check.
fn effect(
    env: &CheckEnv<'_>,
    launch: &Launch<'_>,
    ep: VertexId,
    capture: ClockId,
    rf: Rf,
    check: SetupHold,
) -> Effect {
    let Some(state) = launch.state else {
        return Effect::Shift(0.0);
    };
    let (x, list) = (&env.res.exc_index, &env.res.exceptions);
    let kind = |c| {
        x.winner(list, state, ep, capture, rf, c, launch.skip_false)
            .map(|e| e.kind)
    };
    if launch.unclocked || capture == UNCLOCKED {
        // No clock at one end: only a maximum delay (or a false path) acts; there are no
        // periods to count.
        return match (check, kind(check)) {
            (_, Some(ExcKind::False)) => Effect::Drop,
            (SetupHold::Setup, Some(ExcKind::MaxDelay(v))) => Effect::Max(launch.t0 + v),
            _ => Effect::Shift(0.0),
        };
    }
    let setup_shift = |k: Option<ExcKind>| match k {
        Some(ExcKind::Multicycle { mult, reference }) => {
            periods(env, launch, capture, reference, i64::from(mult) - 1)
        }
        _ => 0.0,
    };
    match (check, kind(check)) {
        (_, Some(ExcKind::False)) => Effect::Drop,
        (SetupHold::Setup, Some(ExcKind::MaxDelay(v))) => Effect::Max(launch.t0 + v),
        (SetupHold::Setup, k) => Effect::Shift(setup_shift(k)),
        (_, Some(ExcKind::Multicycle { mult, reference })) => {
            let s = setup_shift(kind(SetupHold::Setup));
            Effect::Shift(s - periods(env, launch, capture, reference, i64::from(mult)))
        }
        (_, _) => Effect::Shift(setup_shift(kind(SetupHold::Setup))),
    }
}

/// The setup check `c` of a latch as BC09 reports it (J. Bhasker, R. Chadha, "Static Timing
/// Analysis for Nanometer Designs", Springer 2009, chapter 10, section 10.2, pp. 377 to 384):
/// against the opening edge (`open_time` plus its late latency at the enable pin) plus the
/// time borrowed, which is the arrival after the opening edge, at least 0 and at most the end
/// of the window (`c.required`, the closing edge less setup and uncertainty). So the slack is
/// the time to the opening edge when the data is early, 0 while it borrows, and the time past
/// the end of the window when it is late: it passes and fails where the check at the end of
/// the window does. A window that ends before the latch opens (a large setup time or
/// uncertainty, or a maximum delay) has no time to borrow: the check stays the setup check `c`
/// at the end of the window, so its slack keeps the setup time and the uncertainty.
fn borrowed(env: &CheckEnv<'_>, c: Capture, open_time: f64, arrival: f64) -> Capture {
    let (open_edge, open_pin) = (c.edge.flip(), c.pin_edge.flip());
    let ck = c.ck;
    let pol = if c.pin_edge == c.edge {
        Rf::Rise
    } else {
        Rf::Fall
    };
    let latency = env.clocks().source_latency(c.clock, open_edge, El::Late)
        + env.clocks().network(ck, c.clock, pol, open_pin, El::Late);
    let opens = open_time + latency;
    if c.required < opens {
        return c;
    }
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
#[allow(
    clippy::too_many_lines,
    reason = "one capture per check arc, clock and edge"
)]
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
        let Some((is_setup, pin_edge, is_async)) = check_kind(rec.kind) else {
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
            let (rel, width) = if launch.unclocked {
                (relation_of(env, launch, clock, cap_edge), 0.0)
            } else if ep.kind == EndKind::LatchD {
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
                env.clocks().source_latency(clock, cap_edge, el)
                    + env.clocks().network(Some(ck), clock, pol, pin_edge, el)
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
                // The clock slew of the side at the pin: propagated, or the transition of an ideal
                // clock.
                let (clk_slew, _) = env.clocks().clock_slew(ck, el, pin_edge);
                let Some(value) = env.calc.check(env.lib, rec, slew, clk_slew, rf) else {
                    continue;
                };
                let (shift, max) = match effect(env, launch, ep.vertex, clock, rf, kind) {
                    Effect::Drop => continue,
                    // At a latch the window of a maximum delay never ends before the opening
                    // edge.
                    Effect::Max(t) if ep.kind == EndKind::LatchD && !launch.unclocked => {
                        (0.0, Some(t.max(launch.t0 + rel.setup)))
                    }
                    Effect::Max(t) => (0.0, Some(t)),
                    Effect::Shift(_) if launch.unclocked => continue,
                    Effect::Shift(s) => (s, None),
                };
                let (edge_time, check_delta, unc_delta, label, lat_el) = if is_setup {
                    (
                        max.unwrap_or_else(|| plus(launch.t0 + rel.setup, shift) + width),
                        -value,
                        -unc,
                        if is_async {
                            CheckLabel::LibRecovery
                        } else {
                            CheckLabel::LibSetup
                        },
                        El::Early,
                    )
                } else {
                    (
                        plus(launch.t0 - rel.hold, shift) + width,
                        value,
                        unc,
                        if is_async {
                            CheckLabel::LibRemoval
                        } else {
                            CheckLabel::LibHold
                        },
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
                // A path with no launch clock is checked at a latch like at a flop: it has no
                // pulse to borrow in, and does not pass the latch.
                let c = if ep.kind == EndKind::LatchD && is_setup && !launch.unclocked {
                    let arrival = env.vals.arrival[Values::time_ix(slot, El::Late, rf)];
                    borrowed(env, c, plus(launch.t0 + rel.setup, shift), arrival)
                } else {
                    c
                };
                out.push((el, rf, c));
            }
        }
    }
}
