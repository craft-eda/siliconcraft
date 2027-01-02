//! The forward pass: arrival times and slews.
//!
//! One level at a time, the levelised order of Hitchcock (HIT82, "Timing Verification and the
//! Timing Analysis Program", DAC 1982): the blocks are processed in level order, a block being
//! in level k when the longest path back to a primary input has k blocks. The split of a level
//! over threads and its barrier are the timer's own. The vertices of a level are computed in parallel by
//! [`for_chunks_mut`], each into its own [`VOut`], reading only lower levels, in pieces of
//! `LEVEL_PIECE` vertices: the slews, arc delays and counts of a piece are stored at once, and
//! its arrivals by tag wait for the barrier. At the barrier of
//! the level the new tags are interned in sorted order, the per-vertex counts of tag slots are
//! scanned into offsets (`exclusive_scan`) and the values are written in the order the level
//! runs its vertices ([`Graph::level_verts`](crate::graph::Graph::level_verts)), so the arrays
//! do not depend on the thread count.
//!
//! - Startpoints. The clock pin of a register has an ideal arrival (the edge time plus the
//!   source and network latency) and slew 0, or that of a propagated clock (`prop::clock`); a
//!   clock that is data at a pin starts there with the delay from its source and its slew; the clock-to-output arc starts the paths of its
//!   output. The data-to-output arc of a latch starts its output at the time its data leaves
//!   the data pin in the round before (`checks::latch`): late when the latch borrows, early
//!   always. An input port starts a path for each input delay, with the incremental delay of
//!   its driving cell (if any) added (`port_start`). A clock-network pin has no data arrival.
//! - Merge. Arrivals with equal tags merge into one slot (late takes the larger, early the
//!   smaller). The slew of a vertex is one value per analysis kind and edge: the largest over
//!   its fan-in arcs for late, the smallest for early.
//! - Wire. Without a wire model a net arc has delay 0 and passes the slew on. With one, the net
//!   arc has the delay and slew of the sink (`sink_ceff` or `sink_lumped`) and a cell arc sees
//!   the effective capacitance of the pi model of the net (or its total capacitance).

#![allow(
    clippy::many_single_char_names,
    reason = "u and v are the ends of an arc, n is a net and a an arc, as in the graph code"
)]

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_db::library::ArcKind as LibArcKind;
use craft_kernel::{Job, exclusive_scan, for_chunks_mut};

use super::delays::ArcDelays;
use super::exc;
use super::tags::{ExcState, Origin, Tag, TagTable};
use super::wire::NetWire;
use super::{Arr, Env, LevelOut, NAN_ARR, NAN_DELAY, NetHop, VOut, merge_into, out_edges};
use crate::checks::first_edge;
use crate::codes::INVARIANT;
use crate::delay::wave::Extrapolated;
use crate::delay::{ArcModel, ArcOut, ArcRec, PinThr};
use crate::graph::{ArcKind, NONE, Values};
use crate::types::{ArcId, El, Rf, TagId, VertexId};
use crate::wire::Fallback;
use crate::wire::ceff::arc_resistance;
use crate::wire::ceff::ceff;
use crate::wire::pi::Pi;
use crate::wire::shape::Shape;
use crate::wire::shape_cache::{arc_shape, arc_solve};
use crate::wire::sink::{Drive, SinkOut, ramp_shift, sink_ceff, sink_lumped, slew_scale};
use crate::wire::wave::WaveFail;

/// The fallbacks of the wire model that one vertex found: the kind, the net and the residual
/// of a solve.
pub type VFallbacks = Vec<(Fallback, u32, Option<f64>)>;

/// What the forward pass produces besides the arrays.
#[derive(Clone, Debug, Default)]
pub struct FwdOut {
    /// The delays of every arc by `[el][input edge][output edge]`, indexed by arc ID.
    pub arc_delay: ArcDelays,
    /// Whether an input port has an input delay dropped, by vertex.
    pub dropped: Vec<bool>,
    /// The fallbacks of the wire model, by the vertex that found them, in vertex order.
    pub fallbacks: BTreeMap<u32, VFallbacks>,
}

/// The tag slots of vertex `v`.
#[must_use]
pub fn slots(vals: &Values, v: usize) -> std::ops::Range<usize> {
    vals.slots(v)
}

/// The total load of the net that vertex `v` drives, for analysis kind `el` and edge `rf` at
/// the sinks, in fF.
fn total_load(env: &Env<'_>, v: usize, el: El, rf: Rf) -> f64 {
    let n = env.drives[v];
    if n == NONE {
        return 0.0;
    }
    env.net_hop(n as usize).load(&env.loads[n as usize], el, rf)
}

/// One evaluation of a cell arc into vertex `v`, for output edge `out_rf` and input slew
/// `in_slew`. With a wire model and the Ceff driver model the driver sees the effective
/// capacitance of the pi model of its net; a net of the buffered-net model is lumped, and in gain
/// mode has no ideal tree, since the model already counts its buffers.
pub(super) fn eval_cell(
    env: &Env<'_>,
    rec: &ArcRec,
    v: usize,
    in_slew: f64,
    el: El,
    out_rf: Rf,
    out: &mut VOut,
) -> Option<ArcOut> {
    let n = env.drives[v];
    let hop = (n != NONE).then(|| env.net_hop(n as usize));
    if let Some(NetHop::Buffered(b)) = hop {
        return env
            .calc
            .arc_no_tree(env.lib, rec, in_slew, b.load_ff(out_rf), out_rf);
    }
    let pi = match hop {
        Some(NetHop::Wire(Some(nw))) => Some(nw.pi[out_rf.idx()]),
        _ => None,
    };
    let (r, fb) = cell_hop(
        env,
        rec,
        env.thresholds(v),
        pi,
        total_load(env, v, el, out_rf),
        in_slew,
        out_rf,
    );
    // The notes count nets: a driver on no net has none to name.
    if n != NONE {
        for f in fb.into_iter().flatten() {
            out.fallbacks.push((f.0, n, f.1));
        }
    }
    r
}

/// The fallbacks of one cell hop: that of the driver model, with its residual when the solve did
/// not converge, and that of the driver slew.
/// The fourth is the continuation of the slew axis of a waveform solve.
pub(crate) type HopFallbacks = [Option<(Fallback, Option<f64>)>; 4];

/// What the driver and sink rules of a timer read besides the library: the effective capacitance
/// of the net, the waveform of the driver (correlate mode) and `timing.ceff_iterations`. A stage
/// calculation without a design takes them from the timer it models
/// (`StageCalc::with_timer_rules`), so a stage and the timed net use the same rule.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Rules {
    pub ceff: bool,
    /// The driver is read through its waveform where the arc has one (correlate mode).
    pub wave: bool,
    pub iters: u32,
}

impl Rules {
    /// The rules of a stage calculation with no timer: the table at the total load and the
    /// lumped one-pole sink rule.
    pub(crate) const LUMPED: Rules = Rules {
        ceff: false,
        wave: false,
        iters: 8,
    };
}

impl Env<'_> {
    /// The rules of this timer's driver and sink models.
    pub(crate) fn rules(&self) -> Rules {
        Rules {
            ceff: true,
            wave: self.wave,
            iters: self.iters,
        }
    }
}

/// The evaluation of a cell arc `rec` driving a net, for output edge `out_rf` and input slew
/// `in_slew`: with the timer rules, the pi model `pi` of the net and the output
/// thresholds `thr` of the driver pin, the effective capacitance solve; otherwise the table
/// at the total load `load` in fF. The second value holds the fallback of the solve, with its
/// residual when it did not converge, and the fallback of the driver slew.
pub(crate) fn cell_hop(
    env: &Env<'_>,
    rec: &ArcRec,
    thr: Option<&PinThr>,
    pi: Option<Pi>,
    load: f64,
    in_slew: f64,
    out_rf: Rf,
) -> (Option<ArcOut>, HopFallbacks) {
    cell_hop_with(
        env.rules(),
        env.lib,
        env.calc,
        rec,
        thr,
        pi,
        load,
        in_slew,
        out_rf,
    )
}

/// [`cell_hop`] on the rules, library and calculator it reads: the one function of the timer and
/// of a stage calculation.
#[allow(
    clippy::too_many_arguments,
    reason = "the rules, the library, the arc, the driver pin, the load, the slew and the edge"
)]
pub(crate) fn cell_hop_with(
    rules: Rules,
    lib: &crate::delay::PackedLib,
    calc: &dyn crate::delay::DelayCalc,
    rec: &ArcRec,
    thr: Option<&PinThr>,
    pi: Option<Pi>,
    load: f64,
    in_slew: f64,
    out_rf: Rf,
) -> (Option<ArcOut>, HopFallbacks) {
    // The waveform model: the arc with a waveform is solved on the pi (a net with no wire model
    // sees its total load, a capacitor); any other arc is timed as with `ceff`, and the reason
    // is the third fallback.
    let mut wave_fb = None;
    if rules.wave
        && let Some(thr) = thr
    {
        match arc_solve(
            lib,
            rec,
            thr,
            out_rf,
            in_slew,
            pi.unwrap_or(Pi::lumped(load)),
        ) {
            Ok(s) => {
                let o = s.as_ceff();
                // A continuation of the load axis is used and counted.
                let used = s.extrapolated().map(|side| match side {
                    Extrapolated::Below => (Fallback::WaveBelow, None),
                    Extrapolated::Above => (Fallback::WaveAbove, None),
                });
                // So is a continuation of the slew axis.
                let slew_used = s.slew_side.map(|side| match side {
                    Extrapolated::Below => (Fallback::WaveSlewBelow, None),
                    Extrapolated::Above => (Fallback::WaveSlewAbove, None),
                });
                return (
                    Some(ArcOut {
                        delay: o.drv_delay,
                        slew: o.drv_slew,
                    }),
                    [None, None, used, slew_used],
                );
            }
            Err(f) => {
                wave_fb = Some(match f {
                    WaveFail::NoWave => (Fallback::WaveNoWave, None),
                    WaveFail::Thresholds => (Fallback::WaveThresholds, None),
                    WaveFail::Range(_) => (Fallback::WaveRange, None),
                    WaveFail::Extrapolation(_) => (Fallback::WaveExtrapolation, None),
                    WaveFail::SlewExtrapolation(_) => (Fallback::WaveSlewExtrapolation, None),
                    WaveFail::NoConverge { residual } => (Fallback::WaveNoConverge, Some(residual)),
                });
            }
        }
    }
    if rules.ceff
        && let Some(pi) = pi
        && let Some(thr) = thr
    {
        let Some(co) = ceff(lib, rec, thr, out_rf, in_slew, pi, calc, rules.iters) else {
            return (None, [None, None, wave_fb, None]);
        };
        let fb = co.fallback.map(|f| {
            let resid = (f == Fallback::CeffNoConverge).then_some(co.residual);
            (f, resid)
        });
        return (
            Some(ArcOut {
                delay: co.drv_delay,
                slew: co.drv_slew,
            }),
            [fb, co.slew_fallback.map(|f| (f, None)), wave_fb, None],
        );
    }
    (
        calc.arc(lib, rec, in_slew, load, out_rf),
        [None, None, wave_fb, None],
    )
}

/// The delay and slew of the sink arc of net `n` into sink vertex `v` from driver vertex `u`
/// for analysis kind `el` and edge `rf`, when the driver slew is `drv_slew`.
#[allow(
    clippy::too_many_arguments,
    reason = "the net, its two ends, the edge and the slew"
)]
pub(super) fn net_eval(
    env: &Env<'_>,
    n: u32,
    sink: usize,
    u: usize,
    v: usize,
    el: El,
    rf: Rf,
    drv_slew: f64,
    ins: InSlew<'_>,
) -> (f64, f64, Option<Fallback>) {
    let nw = match env.net_hop(n as usize) {
        NetHop::Buffered(b) => {
            let (delay, slew) = b.hop(sink, rf, drv_slew);
            return (delay, slew, None);
        }
        NetHop::Wire(nw) => nw,
        NetHop::Lumped => None,
    };
    sink_hop_with(
        true,
        nw,
        sink,
        (env.thresholds(u), env.thresholds(v)),
        rf,
        drv_slew,
        (
            |c| drive_resistance(env, u, el, rf, drv_slew, c),
            env.wave
                .then_some(|pi: Pi| drive_shape(env, u, el, rf, pi, ins)),
        ),
    )
}

/// What an input pin of a driver arc is, which says where the delay of the arc reads its input
/// slew: a plain arc reads the slew of its pin, the data-to-output arc of a latch the slew held
/// for the round (`borrow`), and the clock-to-output arc of a register the slew of the clock
/// pin (`launch`). The last two are cut from the levels, so the pin may be computed after the
/// sinks of the output, and its stored slew is not the input of the arc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InKind {
    /// The pin of a combinational arc.
    Pin,
    /// The data pin of a latch.
    Data,
    /// The clock pin of a register or latch.
    Clock,
}

/// The slew at vertex `w` for the kind of input `kind`, analysis kind `el` and edge `rf`, as the
/// pass that asks reads it (the timer's values, the clock pre-pass or the slews of the
/// design-rule check): the input slews of the arcs of a driver, for the driving-point waveform of
/// its sinks ([`drive_shape`]), each as the delay of its arc reads it. NaN where there is none.
pub(crate) type InSlew<'a> = &'a dyn Fn(InKind, usize, El, Rf) -> f64;

/// The seed of the latch whose data pin is vertex `w`, if the iteration gave it one.
pub(crate) fn seed_of<'e>(env: &'e Env<'_>, w: usize) -> Option<&'e crate::checks::latch::Seed> {
    env.seeds.get(&u32::try_from(w).unwrap_or(NONE))
}

/// The slew of a seed for analysis kind `el` and edge `in_rf` as the data-to-output arc reads
/// it: NaN where the slew is none or no tag of the seed leaves at that edge (`borrow` times no
/// such pair). Early it is the top of the slew range that the delay is minimised over.
pub(crate) fn seed_slew(seed: &crate::checks::latch::Seed, el: El, in_rf: Rf) -> f64 {
    let s = seed.slew[el.idx()][in_rf.idx()];
    if !s.is_finite()
        || seed
            .tags
            .iter()
            .all(|t| t.at[el.idx()][in_rf.idx()].is_nan())
    {
        f64::NAN
    } else {
        s
    }
}

/// The input slews of the timer: its stored slews, the held slews of the latches and the slews
/// of the clock pins as the clock pre-pass gives them. The one source of the forward pass, the
/// cone of a move and the update of a net behind a buffer.
pub(crate) fn timer_slews<'a>(
    env: &'a Env<'_>,
    vals: &'a Values,
) -> impl Fn(InKind, usize, El, Rf) -> f64 + 'a {
    move |kind, w, el, rf| match kind {
        InKind::Pin => vals.slew[Values::slew_ix(w, el, rf)],
        InKind::Data => seed_of(env, w).map_or(f64::NAN, |s| seed_slew(s, el, rf)),
        InKind::Clock => {
            env.clocks()
                .clock_slew(VertexId(u32::try_from(w).unwrap_or(NONE)), el, rf)
                .0
        }
    }
}

/// The input edges of arc `rec` that it times: a clock-to-output arc only its clock edge, every
/// other arc both (`launch` and `comb`).
pub(crate) fn arc_in_edges(rec: &ArcRec) -> &'static [Rf] {
    match rec.kind {
        LibArcKind::RisingEdge => &[Rf::Rise],
        LibArcKind::FallingEdge => &[Rf::Fall],
        _ => &Rf::ALL,
    }
}

/// The driver resistance in kOhm (eq. 22 of DMP96, `wire::ceff::arc_resistance`) of the driver
/// at vertex `u` for output edge `rf` and analysis kind `el`, at the total load `ctot` of its
/// net: over the enabled library arcs into `u` that give `rf`, the largest for late and the
/// smallest for early, each queried with the driver slew `slew` as its input slew (the sink sees
/// only the merged slew of the pin, so the resistance is a function of that slew, the arcs and
/// the load). An input port takes the arcs of its driving cell at the input slew of the
/// constraint, and is an ideal ramp (0) without one. `Err` when no arc gives a finite positive
/// value.
pub(crate) fn drive_resistance(
    env: &Env<'_>,
    u: usize,
    el: El,
    rf: Rf,
    slew: f64,
    ctot: f64,
) -> Result<f64, Fallback> {
    let mut rd = f64::NAN;
    let driven = each_drive_arc(env, u, el, rf, slew, None, |rec, thr, s| {
        if let Some(x) = arc_resistance(env.lib, rec, thr, rf, s, ctot, env.calc)
            .filter(|x| x.is_finite() && *x > 0.0)
        {
            merge_into(el, &mut rd, x);
        }
    });
    if !driven {
        // A port without a driving cell is an ideal ramp.
        return Ok(0.0);
    }
    if rd.is_nan() {
        Err(Fallback::DriveRes)
    } else {
        Ok(rd)
    }
}

/// Whether arc `rec` gives the output edge `rf` from some input edge.
fn gives(rec: &ArcRec, rf: Rf) -> bool {
    Rf::ALL
        .iter()
        .any(|&i| out_edges(rec.sense, i).contains(&rf))
}

/// Calls `each` for every arc that drives the pin at vertex `u` with output edge `rf`, for
/// analysis kind `el`: its record, the thresholds of its output pin and the input slew to query it
/// with. A driver cell takes its enabled arcs into the pin, each at the merged driver slew
/// `slew`, or with `ins` at the slew of its own input pin for each input edge that gives `rf` (an
/// input with no slew gives no call); an input port takes the arcs of its driving cell at the input
/// slew of the constraint. `false` for an input port with no driving cell (nothing is called), else
/// `true`. The one walk of the driver resistance ([`drive_resistance`]) and of the driving-point
/// waveform ([`drive_shape`]).
fn each_drive_arc(
    env: &Env<'_>,
    u: usize,
    el: El,
    rf: Rf,
    slew: f64,
    ins: Option<InSlew<'_>>,
    mut each: impl FnMut(&ArcRec, &PinThr, f64),
) -> bool {
    if env.info[u].cell.is_none() {
        let key = (VertexId(u32::try_from(u).unwrap_or(NONE)), rf, el);
        let Ok(i) = env
            .res
            .port_drive
            .binary_search_by(|p| (p.port, p.rf, p.el).cmp(&key))
        else {
            return false;
        };
        let pd = &env.res.port_drive[i];
        let thr = &env.lib.pins_of(pd.cell)[usize::from(pd.to_pin)].thresholds;
        for rec in env.lib.arcs_of(pd.cell) {
            if rec.from_pin != pd.from_pin || rec.to_pin != pd.to_pin {
                continue;
            }
            for in_rf in Rf::ALL {
                if out_edges(rec.sense, in_rf).contains(&rf) {
                    each(rec, thr, pd.in_slew[in_rf.idx()]);
                }
            }
        }
    } else if let Some(thr) = env.thresholds(u) {
        let g = env.graph;
        for &a in g.fanin.row(u) {
            let ai = a.0 as usize;
            let ArcKind::Cell(m) = g.arcs.kind[ai] else {
                continue;
            };
            if g.arcs.disabled[ai] {
                continue;
            }
            if let Some(rec) = env.rec(m)
                && gives(rec, rf)
            {
                match ins {
                    None => each(rec, thr, slew),
                    Some(ins) => {
                        let w = g.arcs.from[ai] as usize;
                        // The slew the delay of the arc reads: a cut arc starts a path, so its
                        // input is not the stored slew of its pin.
                        let kind = match (g.arcs.cut[ai], rec.kind) {
                            (false, _) => InKind::Pin,
                            (true, LibArcKind::Combinational) => InKind::Data,
                            (true, _) => InKind::Clock,
                        };
                        for &in_rf in arc_in_edges(rec) {
                            let s = ins(kind, w, el, in_rf);
                            if out_edges(rec.sense, in_rf).contains(&rf) && s.is_finite() {
                                each(rec, thr, s);
                            }
                        }
                    }
                }
            }
        }
    }
    true
}

/// The driving-point waveform of the waveform model for the sinks of the driver at vertex `u`,
/// output edge `rf` and analysis kind `el`, on the pi `pi`: each arc into the pin is solved
/// ([`arc_shape`]) at the slew of its own input pin and edge (`ins`, the slew the driver solve of
/// that arc reads), and the shape of the arc whose solve gives the largest slew is taken for late and
/// that of the smallest for early: the arc that sets the merged slew of the pin. It reads the
/// slews of the input pins of the driver, so a change of one marks the sinks of the net as well
/// (`Timer::place_forward`, `Timer::push_targets`, `untimed`). `Err` when no arc gives a shape (the
/// sinks then take the ramp behind the driver resistance).
pub(crate) fn drive_shape(
    env: &Env<'_>,
    u: usize,
    el: El,
    rf: Rf,
    pi: Pi,
    ins: InSlew<'_>,
) -> Result<Shape, Fallback> {
    let mut best: Option<(f64, Shape)> = None;
    let driven = each_drive_arc(env, u, el, rf, f64::NAN, Some(ins), |rec, thr, s| {
        if let Some((sl, shape)) = arc_shape(env.lib, rec, thr, rf, s, pi) {
            merge_shape(el, &mut best, sl, shape);
        }
    });
    if !driven {
        // A port without a driving cell is an ideal ramp.
        return Ok(Shape::ramp());
    }
    best.map(|(_, s)| s).ok_or(Fallback::WaveShape)
}

/// Keeps the shape of the arc with the largest slew for late and the smallest for early.
fn merge_shape(el: El, best: &mut Option<(f64, Shape)>, sl: f64, shape: Shape) {
    let better = best.is_none_or(|(b, _)| match el {
        El::Late => sl > b,
        El::Early => sl < b,
    });
    if better {
        *best = Some((sl, shape));
    }
}

/// The driving-point waveform over the arcs `arcs` into one output pin with thresholds `thr`, each
/// with the slew of its input pin by edge: for each arc and input edge that give edge `rf`, the
/// solve on the pi `pi` at that input slew; the shape of the largest slew for late, of the
/// smallest for early. The one rule of the timer ([`drive_shape`]) and of a stage calculation.
/// `Err` when no arc gives a shape.
pub(crate) fn shape_over<'r>(
    lib: &crate::delay::PackedLib,
    thr: &PinThr,
    el: El,
    rf: Rf,
    pi: Pi,
    arcs: impl Iterator<Item = (&'r ArcRec, [f64; 2])>,
) -> Result<Shape, Fallback> {
    let mut best: Option<(f64, Shape)> = None;
    for (rec, slews) in arcs {
        for &in_rf in arc_in_edges(rec) {
            let s = slews[in_rf.idx()];
            if !out_edges(rec.sense, in_rf).contains(&rf) || !s.is_finite() {
                continue;
            }
            if let Some((sl, shape)) = arc_shape(lib, rec, thr, rf, s, pi) {
                merge_shape(el, &mut best, sl, shape);
            }
        }
    }
    best.map(|(_, s)| s).ok_or(Fallback::WaveShape)
}

/// The driver resistance of eq. (22) over the arcs `recs` into one output pin with thresholds
/// `thr`: the arcs that give edge `rf` from some input edge, each queried with the driver slew
/// `slew` as input slew at the total load `ctot`; the largest for late, the smallest for early.
/// `None` when no arc gives a finite positive value. The one rule of the timer
/// ([`drive_resistance`]) and of a stage calculation.
#[allow(
    clippy::too_many_arguments,
    reason = "the library, the calculator, the pin, the side, the edge, the slew, the load and the arcs"
)]
pub(crate) fn resistance_over<'r>(
    lib: &crate::delay::PackedLib,
    calc: &dyn crate::delay::DelayCalc,
    thr: &PinThr,
    el: El,
    rf: Rf,
    slew: f64,
    ctot: f64,
    recs: impl Iterator<Item = &'r ArcRec>,
) -> Option<f64> {
    let mut rd = f64::NAN;
    for rec in recs {
        if !gives(rec, rf) {
            continue;
        }
        if let Some(x) = arc_resistance(lib, rec, thr, rf, slew, ctot, calc)
            .filter(|x| x.is_finite() && *x > 0.0)
        {
            merge_into(el, &mut rd, x);
        }
    }
    (!rd.is_nan()).then_some(rd)
}

/// The delay and slew of the sink `sink` (its place in the sink order of the net) of a net
/// with the wire model `nw`, for edge `rf`, when the driver slew is `drv_slew` and the driver
/// and sink pins have the thresholds `dthr` and `sthr`; `rd` gives the driver resistance at the
/// total load of the net, asked for only when the waveform of the sink needs it. Without a wire
/// model the net has no delay and passes the slew on.
#[cfg(test)]
#[allow(
    clippy::too_many_arguments,
    reason = "the net, its ends, the edge, the slew and Rd"
)]
pub(crate) fn sink_hop(
    ceff: bool,
    nw: Option<&NetWire>,
    sink: usize,
    dthr: Option<&PinThr>,
    sthr: Option<&PinThr>,
    rf: Rf,
    drv_slew: f64,
    rd: impl FnOnce(f64) -> Result<f64, Fallback>,
) -> (f64, f64, Option<Fallback>) {
    sink_hop_with(
        ceff,
        nw,
        sink,
        (dthr, sthr),
        rf,
        drv_slew,
        (rd, None::<fn(Pi) -> Result<Shape, Fallback>>),
    )
}

/// `sink_hop` for a driver of the waveform model: `drive` has the driver resistance and, with
/// `shape` (the driving-point waveform on the pi of the net, [`drive_shape`]), the sink waveform is
/// that waveform through the pole of the sink; a shape that is not available gives the ramp behind
/// the driver resistance and [`Fallback::WaveShape`]. `ends` are the thresholds of the driver and
/// of the sink pin. Without `shape` it is `sink_hop`.
pub(crate) fn sink_hop_with<R, S>(
    ceff: bool,
    nw: Option<&NetWire>,
    sink: usize,
    ends: (Option<&PinThr>, Option<&PinThr>),
    rf: Rf,
    drv_slew: f64,
    drive: (R, Option<S>),
) -> (f64, f64, Option<Fallback>)
where
    R: FnOnce(f64) -> Result<f64, Fallback>,
    S: FnOnce(Pi) -> Result<Shape, Fallback>,
{
    let (dthr, sthr) = ends;
    let (rd, shape) = drive;
    let Some(nw) = nw else {
        // No wire: the net has no delay of its own, but a sink measured by other thresholds
        // reads the same waveform in its own convention.
        return match (dthr, sthr) {
            (Some(d), Some(s)) => (
                ramp_shift(d, s, drv_slew, rf),
                drv_slew * slew_scale(d, s, rf),
                None,
            ),
            _ => (0.0, drv_slew, None),
        };
    };
    let t = nw.elmore(rf)[sink];
    let (Some(a), Some(b)) = (sthr.or(dthr), dthr.or(sthr)) else {
        // A net between two ports: no thresholds to take the waveform from.
        return (t, drv_slew, Some(Fallback::Sink));
    };
    let r: SinkOut = if ceff {
        let pi = nw.pi[rf.idx()];
        let drive = || {
            let mut noted = None;
            if let Some(shape) = shape {
                match shape(pi) {
                    Ok(shape) => {
                        return Ok(Drive {
                            rd: 0.0,
                            pi,
                            shape: Some(shape),
                        });
                    }
                    Err(f) => noted = Some(f),
                }
            }
            match (rd(pi.total()), noted) {
                (Ok(rd), None) => Ok(Drive {
                    rd,
                    pi,
                    shape: None,
                }),
                (Ok(rd), Some(f)) => Err((
                    Drive {
                        rd,
                        pi,
                        shape: None,
                    },
                    f,
                )),
                (Err(f), n) => Err((
                    Drive {
                        rd: 0.0,
                        pi,
                        shape: None,
                    },
                    n.unwrap_or(f),
                )),
            }
        };
        sink_ceff(t, drv_slew, drive, b, a, rf)
    } else {
        sink_lumped(t, drv_slew, b, a, rf)
    };
    (r.delay, r.slew, r.fallback)
}

/// The delay and slew an input port gets from its driving cell, or its slew when it has none.
///
/// The delay is the incremental delay of the driving cell due to the load of the port
/// (Bhasker and Chadha, *Static Timing Analysis for Nanometer Designs*, Springer 2009,
/// section 7.7.1, p. 213). Reading it as the cell's delay at the load of the port minus its
/// delay at load 0 is our own. The slew is the slew of the cell at the load.
pub(crate) fn port_start(env: &Env<'_>, v: usize, el: El, rf: Rf) -> Option<(f64, f64)> {
    let n = env.drives[v];
    let buffered = n != NONE && matches!(env.net_hop(n as usize), NetHop::Buffered(_));
    port_start_at(env, v, el, rf, buffered, || total_load(env, v, el, rf))
}

/// [`port_start`] at the load `load` gives (read only for a driving cell): the one rule of the
/// drive of an input port, for the timed port and for a stage estimate of a hypothetical net
/// (`Timer::port_stage_estimate`). `buffered`: the net is a row of the buffered-net model, so in
/// gain mode the driving cell has no ideal tree.
pub(crate) fn port_start_at(
    env: &Env<'_>,
    v: usize,
    el: El,
    rf: Rf,
    buffered: bool,
    load: impl FnOnce() -> f64,
) -> Option<(f64, f64)> {
    let key = (VertexId(u32::try_from(v).unwrap_or(NONE)), rf, el);
    if let Ok(i) = env
        .res
        .port_drive
        .binary_search_by(|p| (p.port, p.rf, p.el).cmp(&key))
    {
        let pd = &env.res.port_drive[i];
        let load = load();
        let (mut delay, mut slew) = (f64::NAN, f64::NAN);
        for rec in env.lib.arcs_of(pd.cell) {
            if rec.from_pin != pd.from_pin || rec.to_pin != pd.to_pin {
                continue;
            }
            for in_rf in Rf::ALL {
                if !out_edges(rec.sense, in_rf).contains(&rf) {
                    continue;
                }
                let s = pd.in_slew[in_rf.idx()];
                let at_load = if buffered {
                    env.calc.arc_no_tree(env.lib, rec, s, load, rf)
                } else {
                    env.calc.arc(env.lib, rec, s, load, rf)
                };
                if let (Some(r), Some(r0)) = (at_load, env.calc.arc(env.lib, rec, s, 0.0, rf)) {
                    merge_into(el, &mut delay, r.delay - r0.delay);
                    merge_into(el, &mut slew, r.slew);
                }
            }
        }
        return (delay.is_finite() && slew.is_finite()).then_some((delay, slew));
    }
    let i = env
        .res
        .port_slew
        .binary_search_by(|p| (p.port, p.rf, p.el).cmp(&key))
        .ok()?;
    Some((0.0, env.res.port_slew[i].value))
}

fn entry(out: &mut VOut, tag: Tag) -> &mut Arr {
    let at = if let Some(at) = out.tags.iter().position(|(t, _)| *t == tag) {
        at
    } else {
        out.tags.push((tag, NAN_ARR));
        out.tags.len() - 1
    };
    &mut out.tags[at].1
}

/// Whether the arc from `u` to `v` is inside an ideal data network: both ends are in it. Such
/// an arc has delay 0 and slew 0.
pub(super) fn ideal_arc(env: &Env<'_>, u: usize, v: usize) -> bool {
    let id = |x: usize| VertexId(u32::try_from(x).unwrap_or(NONE));
    env.clk.in_ideal_net(id(u)) && env.clk.in_ideal_net(id(v))
}

/// Everything the arrival and slew of vertex `v` needs, read from lower levels.
#[allow(clippy::too_many_lines, reason = "one arm per kind of fan-in arc")]
fn compute_vertex(
    env: &Env<'_>,
    vals: &Values,
    tags: &TagTable,
    v: u32,
    stored: Option<&ArcDelays>,
) -> VOut {
    let vi = v as usize;
    let mut out = VOut::new();
    let vid = VertexId(v);
    // The stored delays stand for the computed ones only where the arrivals are all that
    // changed: no input of the delays (fan-in slews, loads, models) changed since they were
    // stored, which the caller knows from its marks. The vertices whose arrivals do not come
    // from the fan-in through net and combinational arcs alone always compute.
    let stored = stored.filter(|_| reusable(env, vi));
    let cv = env.clocks();
    if env.clk.is_member(vid) {
        // No data arrival anywhere in the network. A pin a propagated clock reaches has the
        // slew of the clock pre-pass and what the pre-pass found there; an ideal clock pin has
        // slew 0.
        if let Some(s) = cv.member_slew(vid) {
            out.slew = s;
        } else if !env.clk.pins_at(vid).is_empty() {
            out.slew = [[0.0; 2]; 2];
        }
        if let Some(f) = env.ct.found.get(&v) {
            out.fallbacks.clone_from(&f.fallbacks);
        }
        return out;
    }
    let g = env.graph;
    // A clock that stops being a clock starts as data at its arrival there with its slew, both
    // from the clock pre-pass, as is what the pre-pass found on the way into the pin.
    if !env.clk.starts_at(vid).is_empty()
        && let Some(f) = env.ct.found.get(&v)
    {
        out.fallbacks.clone_from(&f.fallbacks);
    }
    for &(_, c, pol) in env.clk.starts_at(vid) {
        let exc = exc::launch(env, tags, &mut out, c, &[v]);
        for pin_edge in Rf::ALL {
            for el in El::ALL {
                let (edge, at, slew) = cv.start(vid, c, pol, pin_edge, el);
                let tag = Tag {
                    clock: c,
                    edge,
                    from: Origin::Internal,
                    exc,
                    seeded: false,
                };
                merge_into(el, &mut entry(&mut out, tag)[el.idx()][pin_edge.idx()], at);
                merge_into(el, &mut out.slew[el.idx()][pin_edge.idx()], slew);
            }
        }
    }
    // Input ports start a path for each input delay. A seeded port takes the arrivals of the
    // other side of a block boundary instead: the input delays of the constraints of a block
    // timer would start paths the design does not have.
    let seeded = env.boundary.start.contains_key(&vid);
    if let Some(range) = env.in_delays.get(&vid).filter(|_| !seeded) {
        for d in &env.res.io_delays[range.clone()] {
            let edge = if d.clock_fall { Rf::Fall } else { Rf::Rise };
            let Some((drive, slew)) = port_start(env, vi, d.el, d.rf) else {
                out.dropped_input = true;
                continue;
            };
            let (source, network) = cv.io_latency_parts(d, edge, d.el);
            let base = first_edge(&env.res.clocks[d.clock.0 as usize], edge) + source + network;
            let tag = Tag {
                clock: d.clock,
                edge,
                from: Origin::Port,
                exc: exc::launch(env, tags, &mut out, d.clock, &[v]),
                seeded: false,
            };
            merge_into(
                d.el,
                &mut entry(&mut out, tag)[d.el.idx()][d.rf.idx()],
                base + d.value + drive,
            );
            merge_into(d.el, &mut out.slew[d.el.idx()][d.rf.idx()], slew);
        }
    } else if !seeded && env.res.exc_index.is_unclocked_from(vid) {
        let u = crate::cons::UNCLOCKED;
        // A port without an input delay in the `-from` of a maximum delay starts a path at 0,
        // checked only against the maximum delay.
        let exc = exc::launch(env, tags, &mut out, u, &[v]);
        let base = 0.0;
        for el in El::ALL {
            for rf in Rf::ALL {
                let Some((drive, slew)) = port_start(env, vi, el, rf) else {
                    continue;
                };
                let tag = Tag {
                    clock: u,
                    edge: Rf::Rise,
                    from: Origin::Port,
                    exc,
                    seeded: false,
                };
                merge_into(
                    el,
                    &mut entry(&mut out, tag)[el.idx()][rf.idx()],
                    base + drive,
                );
                merge_into(el, &mut out.slew[el.idx()][rf.idx()], slew);
            }
        }
    }
    // The times of the other side of a block boundary start here, tags copied verbatim.
    if let Some(s) = env.boundary.start.get(&vid) {
        for (tag, arr) in &s.tags {
            // The constraints of a timer rooted at a block start their exceptions at its input
            // ports, as for any launch there.
            let mut tag = *tag;
            if tag.seeded {
                tag.exc = exc::launch(env, tags, &mut out, tag.clock, &[v]);
            }
            let e = entry(&mut out, tag);
            for el in El::ALL {
                for rf in Rf::ALL {
                    merge_into(el, &mut e[el.idx()][rf.idx()], arr[el.idx()][rf.idx()]);
                }
            }
        }
        for el in El::ALL {
            for rf in Rf::ALL {
                merge_into(
                    el,
                    &mut out.slew[el.idx()][rf.idx()],
                    s.slew[el.idx()][rf.idx()],
                );
            }
        }
    }
    for &a in g.fanin.row(vi) {
        let ai = a.0 as usize;
        if g.arcs.disabled[ai] {
            continue;
        }
        let u = g.arcs.from[ai] as usize;
        match g.arcs.kind[ai] {
            ArcKind::Check(_) => {}
            ArcKind::Net(n) => {
                let sinks = g.nets.sinks.row(n.0 as usize);
                let Ok(sink) = sinks.binary_search_by_key(&g.key(v), |&s| g.key(s)) else {
                    continue;
                };
                let mut ad = NAN_DELAY;
                for el in El::ALL {
                    if let Some(st) = stored {
                        ad = st.get(ai);
                        break;
                    }
                    for rf in Rf::ALL {
                        let s_in = vals.slew[Values::slew_ix(u, el, rf)];
                        if !s_in.is_finite() {
                            continue;
                        }
                        let (d, s, fb) = if ideal_arc(env, u, vi) {
                            (0.0, 0.0, None)
                        } else {
                            net_eval(env, n.0, sink, u, vi, el, rf, s_in, &timer_slews(env, vals))
                        };
                        ad[el.idx()][rf.idx()][rf.idx()] = d;
                        merge_into(el, &mut out.slew[el.idx()][rf.idx()], s);
                        if let Some(f) = fb {
                            out.fallbacks.push((f, n.0, None));
                        }
                    }
                }
                for slot in slots(vals, u) {
                    let Some(tag) = tags.get(vals.tag_slots[slot]) else {
                        continue;
                    };
                    let e = entry(&mut out, tag);
                    for el in El::ALL {
                        for rf in Rf::ALL {
                            let x = vals.arrival[Values::time_ix(slot, el, rf)];
                            let d = ad[el.idx()][rf.idx()][rf.idx()];
                            if x.is_finite() && d.is_finite() {
                                merge_into(el, &mut e[el.idx()][rf.idx()], x + d);
                            }
                        }
                    }
                }
                out.arcs.push((a.0, ad));
            }
            ArcKind::Cell(m) => {
                if let ArcModel::Through(i) = g.models[m as usize] {
                    if !g.arcs.cut[ai]
                        && !env
                            .clk
                            .is_member(VertexId(u32::try_from(u).unwrap_or(NONE)))
                    {
                        through(
                            env,
                            vals,
                            tags,
                            i,
                            (u, a),
                            stored.map(|st| st.get(ai)),
                            &mut out,
                        );
                    }
                    continue;
                }
                let Some(rec) = env.rec(m) else { continue };
                if g.arcs.cut[ai] && rec.kind == LibArcKind::Combinational {
                    borrow(env, tags, rec, u, vi, a, &mut out);
                } else if g.arcs.cut[ai] {
                    launch(env, tags, rec, u, vi, a, &mut out);
                } else if !env
                    .clk
                    .is_member(VertexId(u32::try_from(u).unwrap_or(NONE)))
                {
                    comb(
                        env,
                        vals,
                        tags,
                        rec,
                        u,
                        vi,
                        a,
                        stored.map(|st| st.get(ai)),
                        &mut out,
                    );
                }
            }
        }
    }
    if stored.is_some() {
        // The slew merges the slews of the arcs, which did not change.
        for el in El::ALL {
            for rf in Rf::ALL {
                out.slew[el.idx()][rf.idx()] = vals.slew[Values::slew_ix(vi, el, rf)];
            }
        }
    }
    // A pin of a `-through` list moves the exception states of its paths on.
    exc::settle(env, tags, &mut out, v);
    out
}

/// Whether vertex `v` takes its arrivals from its fan-in through net and combinational arcs
/// alone, so that with the delays and the slew of the arcs unchanged only the arrivals need
/// computing: no clock member, no start of a clock as data, no input delay, no port start of a
/// maximum delay and no cut arc (clock-to-output, latch).
pub(crate) fn reusable(env: &Env<'_>, v: usize) -> bool {
    let vid = VertexId(u32::try_from(v).unwrap_or(NONE));
    if env.clk.is_member(vid)
        || !env.clk.starts_at(vid).is_empty()
        || env.in_delays.contains_key(&vid)
        || env.boundary.start.contains_key(&vid)
        || env.res.exc_index.is_unclocked_from(vid)
    {
        return false;
    }
    let g = env.graph;
    g.fanin.row(v).iter().all(|a| {
        let ai = a.0 as usize;
        g.arcs.disabled[ai]
            || match g.arcs.kind[ai] {
                ArcKind::Check(_) | ArcKind::Net(_) => true,
                ArcKind::Cell(_) => !g.arcs.cut[ai],
            }
    })
}

/// A clock-to-output arc: the paths of the output start at the ideal arrival of the clock, in
/// the exception state of the startpoint (the clock pin `u` and the output `v`).
fn launch(
    env: &Env<'_>,
    tags: &TagTable,
    rec: &ArcRec,
    u: usize,
    v: usize,
    a: ArcId,
    out: &mut VOut,
) {
    let pin_edge = match rec.kind {
        LibArcKind::RisingEdge => Rf::Rise,
        LibArcKind::FallingEdge => Rf::Fall,
        _ => return,
    };
    let uid = VertexId(u32::try_from(u).unwrap_or(NONE));
    let mut ad = NAN_DELAY;
    let pins = [
        u32::try_from(u).unwrap_or(NONE),
        u32::try_from(v).unwrap_or(NONE),
    ];
    let cv = env.clocks();
    for &(_, c, pol) in env.clk.pins_at(uid) {
        let exc = exc::launch(env, tags, out, c, &pins);
        for el in El::ALL {
            let (edge, at) = cv.arrival(uid, c, pol, pin_edge, el);
            let tag = Tag {
                clock: c,
                edge,
                from: Origin::Internal,
                exc,
                seeded: false,
            };
            // The slew of a propagated clock at the pin, or the transition of the ideal clocks.
            let (s_in, _) = cv.clock_slew(uid, el, pin_edge);
            for &out_rf in out_edges(rec.sense, pin_edge) {
                let Some(r) = eval_cell(env, rec, v, s_in, el, out_rf, out) else {
                    continue;
                };
                ad[el.idx()][pin_edge.idx()][out_rf.idx()] = r.delay;
                merge_into(
                    el,
                    &mut entry(out, tag)[el.idx()][out_rf.idx()],
                    at + r.delay,
                );
                merge_into(el, &mut out.slew[el.idx()][out_rf.idx()], r.slew);
            }
        }
    }
    out.arcs.push((a.0, ad));
}

/// The input slews at which the early delay of arc `rec` for output edge `out_rf` is smallest
/// over the slews `[0, top]`, in ascending order: 0, `top` and the points between them where
/// the delay can turn. The delay table holds values at the points of its `input_net_transition`
/// axis (Liberty Reference Manual R-2020.09, `lu_table_template` group, p. 65, and `cell_rise`
/// group, p. 349), and the lookup is linear between them and beyond them (`delay::nldm`), so at
/// a fixed load the delay is piecewise linear in the slew with its corners at the axis points.
/// The fitted delay of gain mode is `c*s + e*ln(s)` in the slew, clipped to its sampled
/// slew range, so its corners are the ends of that range and the turning point `-e/c`. The
/// smallest delay over the range is at one of these slews.
fn slew_corners(env: &Env<'_>, rec: &ArcRec, out_rf: Rf, top: f64) -> Vec<f64> {
    let mut xs = vec![0.0, top];
    if let Some(t) = &rec.delay[out_rf.idx()] {
        let data = &env.lib.data;
        let slew = craft_db::library::TableVar::InputSlewPs;
        if t.var1 == Some(slew) {
            xs.extend_from_slice(&data[t.i1.start as usize..t.i1.end as usize]);
        } else if t.var2 == Some(slew) {
            xs.extend_from_slice(&data[t.i2.start as usize..t.i2.end as usize]);
        }
    }
    if let Some(f) = env.lib.fit_of(rec) {
        let fit = match out_rf {
            Rf::Rise => f.rise.as_ref(),
            Rf::Fall => f.fall.as_ref(),
        };
        if let Some(fit) = fit {
            xs.extend([fit.slew_lo_ps, fit.slew_hi_ps]);
            if fit.c != 0.0 {
                xs.push(-fit.e_ps / fit.c);
            }
        }
    }
    xs.retain(|x| x.is_finite() && (0.0..=top).contains(x));
    xs.sort_by(f64::total_cmp);
    xs.dedup_by(|a, b| a.to_bits() == b.to_bits());
    xs
}

/// The data-to-output arc of a latch: the data leaves the data pin at the times the seed of
/// the latch gives (its departures in the round before), in the frame of the output tag.
/// Late, only a latch that borrows has a time, and the delay is at the late slew of the data
/// pin. Early, the data leaves at its arrival or the opening edge, the later, and the delay
/// and output slew are the smallest over the slews from 0 to the largest early slew the data
/// pin had (`slew_corners`), so they are never later than at the real slew whatever way the
/// table runs; the result merges with the enable-to-output launch by the minimum
/// (`checks::latch`). A latch without a seed gives no arrival. The output starts paths of the
/// latch clock, in the exception state of the latch as a startpoint (its enable pins and the
/// output `v`), as the enable-to-output launch does.
#[allow(
    clippy::too_many_lines,
    reason = "late and early in one walk over the seed"
)]
fn borrow(
    env: &Env<'_>,
    tags: &TagTable,
    rec: &ArcRec,
    u: usize,
    v: usize,
    a: ArcId,
    out: &mut VOut,
) {
    let mut ad = NAN_DELAY;
    if let Some(seed) = seed_of(env, u) {
        let g = env.graph;
        let mut pins: Vec<u32> = g
            .fanin
            .row(v)
            .iter()
            .filter(|f| g.arcs.cut[f.0 as usize])
            .filter(|f| {
                let ArcKind::Cell(m) = g.arcs.kind[f.0 as usize] else {
                    return false;
                };
                env.rec(m).is_some_and(|r| {
                    matches!(r.kind, LibArcKind::RisingEdge | LibArcKind::FallingEdge)
                })
            })
            .map(|f| g.arcs.from[f.0 as usize])
            .collect();
        pins.push(u32::try_from(v).unwrap_or(NONE));
        pins.sort_unstable();
        let mut excs: Vec<ExcState> = Vec::with_capacity(seed.tags.len());
        for l in &seed.tags {
            excs.push(exc::launch(env, tags, out, l.tag.clock, &pins));
        }
        for el in El::ALL {
            for in_rf in Rf::ALL {
                let s_in = seed_slew(seed, el, in_rf);
                if s_in.is_nan() {
                    continue;
                }
                for &out_rf in out_edges(rec.sense, in_rf) {
                    let r = if el == El::Late {
                        eval_cell(env, rec, v, s_in, el, out_rf, out)
                    } else {
                        let mut best: Option<ArcOut> = None;
                        for x in slew_corners(env, rec, out_rf, s_in) {
                            let Some(r) = eval_cell(env, rec, v, x, el, out_rf, out) else {
                                continue;
                            };
                            best = Some(match best {
                                None => r,
                                Some(b) => ArcOut {
                                    delay: b.delay.min(r.delay),
                                    slew: b.slew.min(r.slew),
                                },
                            });
                        }
                        best
                    };
                    let Some(r) = r else {
                        continue;
                    };
                    ad[el.idx()][in_rf.idx()][out_rf.idx()] = r.delay;
                    merge_into(el, &mut out.slew[el.idx()][out_rf.idx()], r.slew);
                    for (l, &exc) in seed.tags.iter().zip(&excs) {
                        let x = l.at[el.idx()][in_rf.idx()];
                        if x.is_finite() {
                            merge_into(
                                el,
                                &mut entry(out, Tag { exc, ..l.tag })[el.idx()][out_rf.idx()],
                                x + r.delay,
                            );
                        }
                    }
                }
            }
        }
    }
    out.arcs.push((a.0, ad));
}

/// A combinational cell arc.
#[allow(
    clippy::too_many_arguments,
    reason = "the shared state and the arc's ends"
)]
fn comb(
    env: &Env<'_>,
    vals: &Values,
    tags: &TagTable,
    rec: &ArcRec,
    u: usize,
    v: usize,
    a: ArcId,
    stored: Option<crate::prop::ArcDelay>,
    out: &mut VOut,
) {
    let mut ad = NAN_DELAY;
    let ideal = ideal_arc(env, u, v);
    for el in El::ALL {
        if let Some(st) = stored {
            ad = st;
            break;
        }
        for in_rf in Rf::ALL {
            let s_in = vals.slew[Values::slew_ix(u, el, in_rf)];
            if !s_in.is_finite() {
                continue;
            }
            for &out_rf in out_edges(rec.sense, in_rf) {
                let r = if ideal {
                    Some(ArcOut {
                        delay: 0.0,
                        slew: 0.0,
                    })
                } else {
                    eval_cell(env, rec, v, s_in, el, out_rf, out)
                };
                let Some(r) = r else {
                    continue;
                };
                ad[el.idx()][in_rf.idx()][out_rf.idx()] = r.delay;
                merge_into(el, &mut out.slew[el.idx()][out_rf.idx()], r.slew);
            }
        }
    }
    for slot in slots(vals, u) {
        let Some(tag) = tags.get(vals.tag_slots[slot]) else {
            continue;
        };
        let e = entry(out, tag);
        for el in El::ALL {
            for in_rf in Rf::ALL {
                let x = vals.arrival[Values::time_ix(slot, el, in_rf)];
                if !x.is_finite() {
                    continue;
                }
                for &out_rf in out_edges(rec.sense, in_rf) {
                    let d = ad[el.idx()][in_rf.idx()][out_rf.idx()];
                    if d.is_finite() {
                        merge_into(el, &mut e[el.idx()][out_rf.idx()], x + d);
                    }
                }
            }
        }
    }
    out.arcs.push((a.0, ad));
}

/// A through arc of a block kept as a cell ([`crate::boundary::Through`] number `i`): the fixed
/// delays and the output slews of the block, for every edge pair that has a delay.
fn through(
    env: &Env<'_>,
    vals: &Values,
    tags: &TagTable,
    i: u32,
    (u, a): (usize, ArcId),
    stored: Option<crate::prop::ArcDelay>,
    out: &mut VOut,
) {
    let t = &env.boundary.through[i as usize];
    let ad = stored.unwrap_or(t.delay);
    if stored.is_none() {
        for el in El::ALL {
            for out_rf in Rf::ALL {
                if Rf::ALL
                    .iter()
                    .any(|in_rf| ad[el.idx()][in_rf.idx()][out_rf.idx()].is_finite())
                {
                    merge_into(
                        el,
                        &mut out.slew[el.idx()][out_rf.idx()],
                        t.slew[el.idx()][out_rf.idx()],
                    );
                }
            }
        }
    }
    for slot in slots(vals, u) {
        let Some(tag) = tags.get(vals.tag_slots[slot]) else {
            continue;
        };
        let e = entry(out, tag);
        for el in El::ALL {
            for in_rf in Rf::ALL {
                let x = vals.arrival[Values::time_ix(slot, el, in_rf)];
                if !x.is_finite() {
                    continue;
                }
                for out_rf in Rf::ALL {
                    let d = ad[el.idx()][in_rf.idx()][out_rf.idx()];
                    if d.is_finite() {
                        merge_into(el, &mut e[el.idx()][out_rf.idx()], x + d);
                    }
                }
            }
        }
    }
    out.arcs.push((a.0, ad));
}

/// Computes the vertices `verts` (all of one level) in parallel, each into its own [`VOut`],
/// reading only lower levels. The result is in the order of `verts`.
#[must_use]
pub fn eval(
    env: &Env<'_>,
    vals: &Values,
    tags: &TagTable,
    verts: &[u32],
    grain: usize,
) -> Vec<VOut> {
    let mut outs: Vec<VOut> = vec![VOut::new(); verts.len()];
    for_chunks_mut(&mut outs, grain, |start, chunk| {
        for (k, o) in chunk.iter_mut().enumerate() {
            *o = compute_vertex(env, vals, tags, verts[start + k], None);
        }
    });
    outs
}

/// [`eval`] where the vertices with `reuse[i]` set read the delays of their arcs from `stored`
/// and keep their slew: the caller knows that no input of those delays changed since they were
/// stored, only arrivals at the fan-in. The values are bit for bit those of [`eval`].
#[must_use]
pub fn eval_reusing(
    env: &Env<'_>,
    vals: &Values,
    tags: &TagTable,
    verts: &[u32],
    reuse: &[bool],
    stored: &ArcDelays,
    grain: usize,
) -> Vec<VOut> {
    let mut outs = Vec::new();
    // Every call on the pool: the levels of a local update are worth it in the delay modes with
    // wires, where a vertex costs about 20 us (see the design page "Incremental timing").
    let split = Split {
        grain,
        pool_from: 0,
    };
    eval_reusing_into(env, vals, tags, (verts, reuse), stored, split, &mut outs);
    outs
}

/// How [`eval_reusing_into`] splits the vertices of a call over the pool.
#[derive(Clone, Copy, Debug)]
pub struct Split {
    /// The vertices of a piece of the pool (`timing.grain`).
    pub grain: usize,
    /// The number of vertices from which the call goes to the pool; with fewer, the calling
    /// thread computes them all. 0 sends every call to the pool. A constant of the caller,
    /// never a function of the thread count.
    pub pool_from: usize,
}

#[cfg(test)]
thread_local! {
    /// A test probe: the calls of [`eval_reusing_into`] from this thread that went to the pool.
    pub(crate) static POOL_CALLS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// [`eval_reusing`] into `outs`, which is cleared first and keeps its room; `work` is the
/// vertices and the flags of `reuse`.
///
/// Parallel over the vertices (pieces of `split.grain`) from `split.pool_from` vertices on, on
/// the calling thread below. The values do not depend on the split: every vertex is computed
/// by `compute_vertex` from values no vertex of the same call writes.
pub fn eval_reusing_into(
    env: &Env<'_>,
    vals: &Values,
    tags: &TagTable,
    work: (&[u32], &[bool]),
    stored: &ArcDelays,
    split: Split,
    outs: &mut Vec<VOut>,
) {
    let (verts, reuse) = work;
    outs.clear();
    outs.resize_with(verts.len(), VOut::new);
    let piece = |start: usize, chunk: &mut [VOut]| {
        for (k, o) in chunk.iter_mut().enumerate() {
            let i = start + k;
            *o = compute_vertex(env, vals, tags, verts[i], reuse[i].then_some(stored));
        }
    };
    if verts.len() < split.pool_from {
        piece(0, outs);
    } else {
        #[cfg(test)]
        POOL_CALLS.with(|c| c.set(c.get() + 1));
        for_chunks_mut(outs, split.grain, piece);
    }
}

/// The tags of a vertex result with their IDs, sorted by ID; `None` when a tag has no ID.
#[must_use]
pub fn id_row(tags: &TagTable, o: &VOut) -> Option<Vec<(TagId, Arr)>> {
    id_row_of(tags, &o.tags)
}

/// The tags `row` with their IDs, sorted by ID; `None` when a tag has no ID.
fn id_row_of(tags: &TagTable, row_tags: &[(Tag, Arr)]) -> Option<Vec<(TagId, Arr)>> {
    let mut row = Vec::with_capacity(row_tags.len());
    for (t, a) in row_tags {
        row.push((tags.id_of(t)?, *a));
    }
    row.sort_by_key(|r| r.0);
    Some(row)
}

/// The vertices of a level computed at once by [`forward`], summed over the scenarios of
/// [`forward_many`]: a piece has `LEVEL_PIECE / scenarios` vertices, so the records of a
/// piece (their whole [`VOut`]: arc delays, fallbacks) stay as many as for one scenario. Only
/// the arrivals by tag and the pending states of each vertex wait for the barrier of the level.
/// A constant, so the work split never depends on the thread count.
const LEVEL_PIECE: usize = 1 << 16;

/// One scenario of [`forward_many`]: what it reads and the arrays it writes.
pub struct FwdJob<'a, 'e> {
    /// What the pass reads in this scenario (its library, loads, clock values and seeds).
    pub env: Env<'e>,
    /// The value arrays, rebuilt by the pass.
    pub vals: &'a mut Values,
    /// The tag table, filled by the pass.
    pub tags: &'a mut TagTable,
}

/// Runs the forward pass over all levels.
///
/// The arrays of `vals` are rebuilt: slots grow with the tags that reach each vertex. One
/// charge of `job` per level with the number of its vertices.
///
/// # Errors
/// `TIM0001` when the number of tag slots does not fit 32 bits. `KRN0002` or `KRN0003` from
/// the job.
pub fn forward(
    env: &Env<'_>,
    vals: &mut Values,
    tags: &mut TagTable,
    grain: usize,
    job: &Job,
) -> Result<FwdOut, Diagnostic> {
    forward_in_pieces(env, vals, tags, grain, LEVEL_PIECE, job)
}

/// [`forward`] with `piece` vertices of a level computed at once.
pub(crate) fn forward_in_pieces(
    env: &Env<'_>,
    vals: &mut Values,
    tags: &mut TagTable,
    grain: usize,
    piece: usize,
    job: &Job,
) -> Result<FwdOut, Diagnostic> {
    let mut jobs = [FwdJob {
        env: *env,
        vals,
        tags,
    }];
    let mut out = forward_many_in_pieces(&mut jobs, grain, piece, job)?;
    out.pop()
        .ok_or_else(|| Diagnostic::new(INVARIANT, "the forward pass gave no result"))
}

/// The forward pass of several scenarios in one pass over the levels: a level task computes
/// a vertex for every scenario, then each scenario places its results and runs the barrier of
/// the level (the scenarios in parallel, each in vertex order). The result of each scenario is
/// the result of [`forward`] on it alone, bit for bit, at any thread count. The results come in
/// the order of `jobs`, and so do the errors.
///
/// Memory: a piece holds `LEVEL_PIECE` vertex records in all (`LEVEL_PIECE / scenarios`
/// vertices of each scenario), so the peak scratch is that of one scenario, times the threads
/// for the records of the level tasks, plus the flat per-level buffers of each scenario.
///
/// # Errors
/// As [`forward`].
pub fn forward_many(
    jobs: &mut [FwdJob<'_, '_>],
    grain: usize,
    job: &Job,
) -> Result<Vec<FwdOut>, Diagnostic> {
    let piece = LEVEL_PIECE / jobs.len().max(1);
    forward_many_in_pieces(jobs, grain, piece, job)
}

/// The place a scenario keeps for one level: its results of the pieces and the first error.
struct Slot<'a> {
    vals: &'a mut Values,
    tags: &'a mut TagTable,
    res: &'a mut FwdOut,
    level: LevelOut,
    col: Vec<VOut>,
    err: Option<Diagnostic>,
}

/// Clears the arrays of one scenario for a run of the pass and gives its empty result. The
/// vertex arrays keep their allocation: a round of the latch iteration reruns the pass.
fn start_job(j: &mut FwdJob<'_, '_>, g: &crate::graph::Graph, nv: usize) -> FwdOut {
    let vals = &mut *j.vals;
    for a in [&mut vals.tag_lo, &mut vals.tag_hi] {
        a.clear();
        a.resize(nv, 0);
    }
    vals.slew.clear();
    vals.slew.resize(nv * 4, f64::NAN);
    vals.tag_slots.clear();
    vals.arrival.clear();
    vals.required = Vec::new();
    // The tags of all clocks, so that every pin of the clock network can report its arrival.
    let clock_tags: Vec<Tag> = (0..j.env.res.clocks.len())
        .flat_map(|c| {
            Rf::ALL.map(|edge| Tag {
                clock: crate::types::ClockId(u32::try_from(c).unwrap_or(u32::MAX)),
                edge,
                from: Origin::Internal,
                exc: ExcState::NONE,
                seeded: false,
            })
        })
        .collect();
    j.tags.intern_level(clock_tags);
    FwdOut {
        arc_delay: ArcDelays::new(g.arcs.len()),
        dropped: vec![false; nv],
        fallbacks: BTreeMap::new(),
    }
}

fn forward_many_in_pieces(
    jobs: &mut [FwdJob<'_, '_>],
    grain: usize,
    piece: usize,
    job: &Job,
) -> Result<Vec<FwdOut>, Diagnostic> {
    let Some(first) = jobs.first() else {
        return Ok(Vec::new());
    };
    let g = first.env.graph;
    let exc_states = first.env.exc_states;
    let nv = g.vertices();
    let n = jobs.len();
    let mut results: Vec<FwdOut> = Vec::with_capacity(n);
    for j in jobs.iter_mut() {
        results.push(start_job(j, g, nv));
    }
    for l in 0..g.levels() {
        let verts = g.level_verts(l);
        job.charge((verts.len() * n) as u64)?;
        // The results of a level are made in pieces of `piece` vertices: what does not
        // depend on the tag IDs (slews, arc delays, counts, the arrivals of the slots in the
        // order the level runs) is stored at once, and only the tags of the slots wait for the
        // barrier, in one flat buffer for the level. A vertex reads lower levels only, so the
        // values do not depend on the piece size.
        let (envs, mut slots): (Vec<&Env<'_>>, Vec<Slot<'_>>) = jobs
            .iter_mut()
            .zip(results.iter_mut())
            .map(|(j, res)| {
                let FwdJob { env, vals, tags } = j;
                (
                    &*env,
                    Slot {
                        vals,
                        tags,
                        res,
                        level: LevelOut {
                            counts: Vec::with_capacity(verts.len()),
                            ..LevelOut::default()
                        },
                        col: Vec::new(),
                        err: None,
                    },
                )
            })
            .unzip();
        for part in verts.chunks(piece.max(1)) {
            let outs = {
                let reads: Vec<(&Values, &TagTable)> =
                    slots.iter().map(|s| (&*s.vals, &*s.tags)).collect();
                eval_many(&envs, &reads, part, grain)
            };
            // Each scenario takes its column of the results.
            if n == 1 {
                slots[0].col = outs;
            } else {
                for s in &mut slots {
                    s.col = Vec::with_capacity(part.len());
                }
                for (i, o) in outs.into_iter().enumerate() {
                    slots[i % n].col.push(o);
                }
            }
            for_chunks_mut(&mut slots, 1, |_, chunk| {
                for s in chunk {
                    if s.err.is_none() {
                        s.err = place_piece(s, part).err();
                    }
                }
            });
        }
        for_chunks_mut(&mut slots, 1, |_, chunk| {
            for s in chunk {
                if s.err.is_none() {
                    s.err = barrier(s.vals, s.tags, &verts, &mut s.level, exc_states).err();
                }
            }
        });
        // The first error in the order of the scenarios.
        if let Some(e) = slots.iter_mut().find_map(|s| s.err.take()) {
            return Err(e);
        }
    }
    for (j, _) in jobs.iter_mut().zip(&results) {
        j.vals.required = vec![f64::NAN; j.vals.arrival.len()];
    }
    Ok(results)
}

/// Computes the vertices `verts` (all of one level) for every scenario in parallel, each vertex
/// into its own [`VOut`] per scenario, reading only lower levels. The result is in the order of
/// `verts`, the scenarios of a vertex together: the record of scenario `s` of vertex `k` is at
/// `k * scenarios + s`.
fn eval_many(
    envs: &[&Env<'_>],
    reads: &[(&Values, &TagTable)],
    verts: &[u32],
    grain: usize,
) -> Vec<VOut> {
    let n = envs.len();
    let mut outs: Vec<VOut> = vec![VOut::new(); verts.len() * n];
    for_chunks_mut(&mut outs, grain.saturating_mul(n).max(1), |start, chunk| {
        for (k, o) in chunk.iter_mut().enumerate() {
            let (v, s) = ((start + k) / n, (start + k) % n);
            *o = compute_vertex(envs[s], reads[s].0, reads[s].1, verts[v], None);
        }
    });
    outs
}

/// Places the results of the piece `part` of a level in the arrays of one scenario, in vertex
/// order.
fn place_piece(s: &mut Slot<'_>, part: &[u32]) -> Result<(), Diagnostic> {
    let outs = std::mem::take(&mut s.col);
    let new: usize = outs.iter().map(|o| o.tags.len()).sum();
    s.level.tags.reserve_exact(new);
    s.vals.arrival.reserve_exact(new * 4);
    for (k, mut o) in outs.into_iter().enumerate() {
        let v = part[k] as usize;
        for el in El::ALL {
            for rf in Rf::ALL {
                s.vals.slew[Values::slew_ix(v, el, rf)] = o.slew[el.idx()][rf.idx()];
            }
        }
        for &(a, d) in &o.arcs {
            s.res.arc_delay.set(a as usize, d);
        }
        s.res.dropped[v] = o.dropped_input;
        if !o.fallbacks.is_empty() {
            s.res.fallbacks.insert(
                u32::try_from(v).unwrap_or(u32::MAX),
                std::mem::take(&mut o.fallbacks),
            );
        }
        for (_, arr) in &o.tags {
            for e in arr {
                s.vals.arrival.extend_from_slice(e);
            }
        }
        exc::append(&mut s.level, &o.tags, std::mem::take(&mut o.states))?;
    }
    Ok(())
}

/// The barrier of a level of the forward pass: interns the new exception states, then the new
/// tags of `level`, each in sorted order, gives each vertex of `verts` its run of slots in the
/// order the level runs them, and sorts the slots of each vertex by tag ID, the arrivals (stored
/// already) moved with them.
fn barrier(
    vals: &mut Values,
    tags: &mut TagTable,
    verts: &[u32],
    level: &mut LevelOut,
    exc_states: usize,
) -> Result<(), Diagnostic> {
    exc::intern_states(tags, level, exc_states)?;
    tags.intern_level(level.tags.clone());
    let offs = exclusive_scan(&level.counts)
        .ok_or_else(|| Diagnostic::new(INVARIANT, "tag slots do not fit 32 bits"))?;
    let base = u32::try_from(vals.tag_slots.len())
        .map_err(|_| Diagnostic::new(INVARIANT, "tag slots do not fit 32 bits"))?;
    vals.tag_slots.reserve_exact(level.tags.len());
    // The slots of each vertex sorted by tag ID, the arrivals moved with them.
    let mut row: Vec<(TagId, [f64; 4])> = Vec::new();
    for (i, &v) in verts.iter().enumerate() {
        let (lo, hi) = (offs[i] as usize, offs[i + 1] as usize);
        let v = v as usize;
        vals.tag_lo[v] = base + offs[i];
        vals.tag_hi[v] = base + offs[i + 1];
        row.clear();
        for (j, t) in level.tags[lo..hi].iter().enumerate() {
            let id = tags
                .id_of(t)
                .ok_or_else(|| Diagnostic::new(INVARIANT, "a tag of a level has no ID"))?;
            let at = (base as usize + lo + j) * 4;
            let mut x = [0.0; 4];
            x.copy_from_slice(&vals.arrival[at..at + 4]);
            row.push((id, x));
        }
        row.sort_by_key(|r| r.0);
        let at = (base as usize + lo) * 4;
        for (j, (id, x)) in row.iter().enumerate() {
            vals.tag_slots.push(*id);
            vals.arrival[at + j * 4..at + j * 4 + 4].copy_from_slice(x);
        }
    }
    Ok(())
}
