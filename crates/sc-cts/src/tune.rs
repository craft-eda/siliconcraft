//! Balance of a built tree against latencies: the slow-down slack of every point of the tree.
//!
//! The latency of each sink is the model's ([`crate::node_times`]) plus a correction per sink
//! (0 for the model alone; the timer's latency less the model's when the caller measured the
//! tree). The slow-down slack of a sink is the latest latency less its own; that of a node is
//! the least of the sinks below it, and slowing each edge by its slack less that of its parent
//! makes the skew zero \[@contango11, Proposition 1\]. Here the edges are those into the points
//! that can take a delay: a buffer (a smaller cell, its buffer moved up the wire toward its
//! driver, or delay stages in front of it with a stem) and a gate input (delay stages with a
//! stem); the sinks of one stage keep the skew of their stage. The paddings are those of the
//! level builder (`level::plan_pad`), read at the slew the model gives at the point. The buffer
//! a clock gate drives alone is padded by its stem on the gate's own net instead (the gate
//! drives that wire, the continuous knob of a gated tree), each length on a free site of the
//! placement and timed there ([`Sites`]); delay that a stem cannot give passes to the points
//! below it.
//!
//! A round plans the paddings of all points in parallel (one task per point, results in node
//! order) and applies them in node order (serial, a copy per new node); the tree is then
//! numbered again, parents before children. A round pads only the points with no point to pad
//! above them, so the rounds go top down. A pad never passes the slack of its point (it rounds
//! down: the latest sink, which sets the target, never moves up), and a point is padded only
//! by more than the resolution of its knob: the delay that one site pitch of wire adds on the
//! net of its driver (`resolutions`). Rounds stop at `rounds`, when no point has slack above
//! its resolution, or at three rounds in a row that make the skew grow; the best round is
//! kept. What is left is reported in [`TuneOut`]. The result is the same at any thread count.

use craft_api::diag::Diagnostic;
use craft_kernel::Job;

use craft_core::geom::Point;

use crate::build::{Built, BuiltNode, NodeKind, Sink, Stage};
use crate::dme::{NO_CELL, NONE, Node};
use crate::eval::{NodeTimes, node_times};
use crate::geom::Trr;
use crate::level::{PadAim, pad_chain, plan_pad, stage_reach};
use crate::merge::Side;
use crate::model::{BuildLimits, DelayModel, Drive, pick_cell};
use craft_core::geom::manhattan;

/// The skew in ps that the leveling of a build keeps: no point is padded by less. The builders
/// plan the gate inputs of the tree above from the latest of the trees below, and a latest that
/// the leveling lowers by a few picoseconds more makes the level builder join a gate input
/// behind a stage of its own and the tree 45 to 70 ps later (measured on ibex.minimal), so the
/// leveling keeps its tolerance and the balance across gates takes the resolution.
pub const LEVEL_TOL_PS: f64 = 2.0;

/// What a tuning is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rule {
    /// The leveling of a build: a tree stops within [`LEVEL_TOL_PS`] of zero skew, aims at the
    /// latest of the current round and its pads reach their target within [`crate::level::PAD_TOL_PS`] on either
    /// side.
    Level,
    /// The balance across gates: a point is padded while its slack is above the resolution of
    /// its knob, the target is the latest of the tree at the start (or the floor), and a pad
    /// rounds down, so the latest never moves up.
    Resolution,
}

/// The rounds of a tuning on the model alone; the bound of a loop, not a choice of the build.
pub const MODEL_ROUNDS: u32 = 24;
/// The rounds in a row without a better skew after which a tuning stops; the bound of a loop.
const WORSE_ROUNDS: u32 = 3;

/// The free sites of the placement, for the buffer that a clock gate drives alone (the root
/// buffer of a tree below a gate): its delay and the gate's are computed from the place it
/// will have, so that place must be a site that legalisation leaves it on.
pub trait Sites: Sync {
    /// The point of the input pin of cell `cell` (an index of the model) on the free site
    /// nearest the input pin point `at`; `None` when there is none.
    fn site(&self, cell: u16, at: Point) -> Option<Point>;

    /// The finest step a place moves by, in database units (the site width).
    fn pitch_dbu(&self) -> i64;
}

/// The input slews in ps at which the latency below a gate input is read: the offset is taken
/// at one of them, the balance across gates reads the slew the input gets.
pub const SLEWS: [f64; 9] = [0.0, 50.0, 100.0, 150.0, 200.0, 300.0, 400.0, 600.0, 800.0];

/// The change of the latency below a gate input of `curve` (the latency at each of [`SLEWS`]
/// less the offset) at input slew `slew` (linear between the points, the end points held
/// beyond them); 0 for a sink with no curve.
#[must_use]
pub fn below_change(curve: &[f64], slew: f64) -> f64 {
    if curve.len() != SLEWS.len() || !slew.is_finite() {
        return 0.0;
    }
    if slew <= SLEWS[0] {
        return curve[0];
    }
    for k in 1..SLEWS.len() {
        if slew <= SLEWS[k] {
            let f = (slew - SLEWS[k - 1]) / (SLEWS[k] - SLEWS[k - 1]);
            return curve[k - 1] + f * (curve[k] - curve[k - 1]);
        }
    }
    curve[SLEWS.len() - 1]
}

/// What is added to the latency of each sink of a tree on top of its model time and offset: a
/// fixed time per sink (the part of the tree below a gate input that is later than its offset
/// says), and for a gate input the change that the Liberty tables give for the gate and the
/// tree below it at the slew the input has in the tree as it is, so a pad that changes the
/// slew at a gate input moves the latency below it too.
#[derive(Clone, Copy, Debug, Default)]
pub struct Corr<'a> {
    /// Per sink, a time in ps; none or short for 0.
    pub fixed: &'a [f64],
    /// Per sink, the curve of [`below_change`] of a gate input (empty for any other sink);
    /// none or short for no curves.
    pub curves: &'a [Vec<f64>],
}

impl Corr<'_> {
    /// No correction.
    pub const NONE: Corr<'static> = Corr {
        fixed: &[],
        curves: &[],
    };

    /// The correction of sink `s` whose input has slew `slew`.
    #[must_use]
    pub fn of(&self, s: usize, slew: f64) -> f64 {
        self.fixed.get(s).copied().unwrap_or(0.0)
            + self.curves.get(s).map_or(0.0, |c| below_change(c, slew))
    }
}

/// The latency of each sink under the model times `t`, with its offset and `corr` at its slew
/// (NaN for a sink the tree does not reach).
#[must_use]
pub fn sink_latencies(b: &Built, sinks: &[Sink], corr: &Corr, t: &NodeTimes) -> Vec<f64> {
    let mut lat = vec![f64::NAN; sinks.len()];
    for (i, v) in b.nodes.iter().enumerate() {
        if let NodeKind::Sink(s) = v.kind {
            let s = s as usize;
            lat[s] = t.arrival[i] + sinks[s].offset_ps + corr.of(s, t.slew[i]);
        }
    }
    lat
}

/// The buffer that the root of a tree below a gate drives alone: the only leaf of the root's
/// stage, when it is a buffer and the root has a driver of its own (`Built::root_drive`).
#[must_use]
pub fn gate_root_buffer(b: &Built) -> Option<usize> {
    b.root_drive?;
    let mut on = vec![false; b.nodes.len()];
    let mut leaf = None;
    if let Some(r) = on.first_mut() {
        *r = true;
    }
    for i in 1..b.nodes.len() {
        let p = b.nodes[i].parent as usize;
        if p >= i || !on[p] {
            continue;
        }
        match b.nodes[i].kind {
            NodeKind::Steiner => on[i] = true,
            NodeKind::Buffer(_) if leaf.is_none() => leaf = Some(i),
            NodeKind::Buffer(_) | NodeKind::Sink(_) | NodeKind::Root => return None,
        }
    }
    leaf
}

/// Puts node `i` (a buffer) at `at`, its wire from its parent and to its children the
/// rectilinear distance plus their planned detour.
pub fn move_node(b: &mut Built, i: usize, at: Point) {
    if b.nodes[i].at == at {
        return;
    }
    b.nodes[i].at = at;
    for j in 1..b.nodes.len() {
        let p = b.nodes[j].parent as usize;
        if j == i || p == i {
            let pa = b.nodes[p].at;
            let v = &mut b.nodes[j];
            v.wire_dbu = manhattan(pa, v.at) + v.detour_dbu;
        }
    }
}

/// Whether the gate at the root of `b` keeps the share of the slew limit in its stage with the
/// buffer it drives alone, node `i`, at `at`: the stage as the commit judges it (the worst slew
/// of the stage, at the driver and at the buffer), with the gate's input at the largest slew a
/// stage of the tree above leaves, since the input the gate gets there is not this tree's. A
/// stage over the share makes the commit take a stronger gate cell, which the tree is not
/// timed with. True for a model that does not time stages.
#[must_use]
pub fn gate_stage_fits(
    b: &Built,
    i: usize,
    at: Point,
    m: &dyn DelayModel,
    lim: &BuildLimits,
) -> bool {
    let NodeKind::Buffer(c) = b.nodes[i].kind else {
        return true;
    };
    let limit = lim.max_slew_ps * lim.share;
    let cm = &m.cells()[usize::from(c)];
    let leaf = [sc_buffer::StageSink {
        at,
        cap_ff: cm.in_cap_ff,
        pin: cm.in_pin,
    }];
    m.stage(Drive::Root(b.root_drive), b.nodes[0].at, &leaf, [limit; 2])
        .is_none_or(|st| st.est().worst_slew_ps <= limit)
}

/// Puts the buffer that the gate of `b` drives alone ([`gate_root_buffer`]) on the free site
/// of `sites` nearest its point; false when there is no such buffer or no site.
pub fn root_on_site(b: &mut Built, sites: &dyn Sites) -> bool {
    let Some(i) = gate_root_buffer(b) else {
        return false;
    };
    let NodeKind::Buffer(c) = b.nodes[i].kind else {
        return false;
    };
    let Some(q) = sites.site(c, b.nodes[i].at) else {
        return false;
    };
    move_node(b, i, q);
    true
}

/// What a tuning did.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TuneOut {
    /// The rounds that padded something and were kept.
    pub rounds: u32,
    /// The points padded, over the rounds.
    pub pads: u32,
    /// The delay stages added.
    pub stages: u32,
    /// The wire of the stems added, in database units.
    pub stem_dbu: i64,
    /// The skew of the latencies before and after, in ps.
    pub skew_before_ps: f64,
    /// See `skew_before_ps`.
    pub skew_after_ps: f64,
    /// The slack left at the sink furthest below its target, among the sinks that are not gate
    /// inputs (all of them in a tree of gate inputs alone), in ps.
    pub residual_ps: f64,
    /// The finest resolution of a knob of the tree, in ps: the least over its points of the
    /// delay that one site pitch of wire adds on the net of the point's driver.
    pub resolution_ps: f64,
}

/// The latency of each sink (model plus `corr`), the earliest and the latest. A gate input
/// that arrives early is made up below its gate (the tree there takes the difference as its
/// floor), so the earliest is that of the other sinks; it is that of the gate inputs only in a
/// tree of gate inputs alone.
fn latencies(b: &Built, sinks: &[Sink], corr: &Corr, t: &NodeTimes) -> (Vec<f64>, f64, f64) {
    let lat = sink_latencies(b, sinks, corr, t);
    let range = |gates: bool| {
        lat.iter()
            .zip(sinks)
            .filter(|(x, k)| x.is_finite() && (gates || !k.direct))
            .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), (&x, _)| {
                (a.min(x), b.max(x))
            })
    };
    let (_, hi) = range(true);
    let (lo, _) = match range(false) {
        (lo, _) if lo.is_finite() => (lo, 0.0),
        _ => range(true),
    };
    (lat, lo, hi)
}

/// Whether node `i` can take a delay: a buffer, or a sink that is a gate input.
fn is_point(b: &Built, sinks: &[Sink], i: usize) -> bool {
    match b.nodes[i].kind {
        NodeKind::Buffer(_) => true,
        NodeKind::Sink(s) => sinks.get(s as usize).is_some_and(|k| k.direct),
        NodeKind::Root | NodeKind::Steiner => false,
    }
}

/// Balances `b` against the latencies of its `sinks` under `m` plus `corr` (per sink, may be
/// empty), for at most `rounds` rounds.
///
/// # Errors
/// `KRN0002` and `KRN0003` from `job`.
pub fn tune(
    b: &mut Built,
    sinks: &[Sink],
    corr: &Corr,
    m: &dyn DelayModel,
    lim: &BuildLimits,
    rounds: u32,
    job: &Job,
) -> Result<TuneOut, Diagnostic> {
    tune_to(b, sinks, corr, &[], m, lim, Rule::Level, rounds, None, job)
}

/// [`tune`] with each sink padded to at least its target in `targets` (ps, its latency with the
/// correction; one per sink, or none): the tree below a gate input that arrives early in the
/// tree above takes the difference. The slack of a sink is the larger of its target and the
/// latest latency less its own latency, so a pad aims at the target itself; the judge of a
/// round reads the latest target as the floor of the tree (the targets of a tree below a gate
/// are one value today; useful skew gives each sink its own).
///
/// With `sites`, the buffer that a gate drives alone ([`gate_root_buffer`]) is padded by its
/// stem: it moves away from the gate on free sites, which loads the gate's own output net
/// (the gate's delay grows with that wire) within the slew limit share; the delay is that of
/// the site it lands on.
///
/// # Errors
/// `KRN0002` and `KRN0003` from `job`.
#[allow(
    clippy::too_many_arguments,
    reason = "the tree, its target and the model"
)]
#[allow(clippy::too_many_lines, reason = "the steps of a round in order")]
pub fn tune_to(
    b: &mut Built,
    sinks: &[Sink],
    corr: &Corr,
    targets: &[f64],
    m: &dyn DelayModel,
    lim: &BuildLimits,
    rule: Rule,
    rounds: u32,
    sites: Option<&dyn Sites>,
    job: &Job,
) -> Result<TuneOut, Diagnostic> {
    let reach = stage_reach(m, lim);
    let pitch = sites.map_or(1, |s| s.pitch_dbu().max(1));
    let level = rule == Rule::Level;
    let floor = targets
        .iter()
        .copied()
        .filter(|x| x.is_finite())
        .fold(f64::NEG_INFINITY, f64::max);
    let target = |s: usize| targets.get(s).copied().unwrap_or(f64::NEG_INFINITY);
    let mut t = node_times(b, sinks, m);
    let (_, lo, hi) = latencies(b, sinks, corr, &t);
    let hi0 = hi;
    let out = TuneOut {
        skew_before_ps: spread(lo, hi, floor),
        skew_after_ps: spread(lo, hi, floor),
        ..TuneOut::default()
    };
    // The points whose padding gained nothing: their slack goes to the points below them.
    let mut stuck = vec![false; b.nodes.len()];
    let mut cur = out;
    let mut best = (b.clone(), out);
    let mut best_cost = out.skew_after_ps;
    let mut worse = 0u32;
    for _ in 0..rounds {
        job.check()?;
        if b.nodes.len() < 2 || (level && cur.skew_after_ps <= LEVEL_TOL_PS) {
            break;
        }
        let (lat, _, hi) = latencies(b, sinks, corr, &t);
        let n = b.nodes.len();
        // Slow-down slack of every node: the least of the sinks below it; a sink's is its
        // target (the latest latency, or a floor above it) less its latency.
        let mut slack = vec![f64::INFINITY; n];
        for i in (0..n).rev() {
            if let NodeKind::Sink(s) = b.nodes[i].kind
                && lat[s as usize].is_finite()
            {
                let goal = (if level { hi } else { hi0 }).max(target(s as usize));
                slack[i] = slack[i].min(goal - lat[s as usize]);
            }
            let p = b.nodes[i].parent;
            if p != NONE {
                slack[p as usize] = slack[p as usize].min(slack[i]);
            }
        }
        // The driver of each node's stage (the nearest buffer above, else the root), and the
        // point above it that takes a delay (the same, passing the stuck points).
        let mut drv = vec![0usize; n];
        let mut anc = vec![0usize; n];
        for i in 1..n {
            let p = b.nodes[i].parent as usize;
            let buf = p != 0 && matches!(b.nodes[p].kind, NodeKind::Buffer(_));
            drv[i] = if p == 0 || buf { p } else { drv[p] };
            anc[i] = if p == 0 || (buf && !stuck[p]) {
                p
            } else {
                anc[p]
            };
        }
        let gated = sites.and_then(|s| gate_root_buffer(b).map(|g| (g, s)));
        // The resolution of the knob of every point with slack: below it, a point is done.
        let mut res = resolutions(
            b,
            sinks,
            m,
            lim,
            &t,
            &drv,
            &slack,
            gated.map(|g| g.0),
            pitch,
        );
        if level {
            for r in res.iter_mut().filter(|r| r.is_finite()) {
                *r = LEVEL_TOL_PS;
            }
        }
        // Top down: a round pads the points with no padded point above them, so the stage
        // above a point is settled before the point is read \[@contango11, Section III-B\].
        let delta: Vec<f64> = (0..n)
            .map(|i| {
                if i > 0 && is_point(b, sinks, i) {
                    // The root cannot be slowed: its slack (above zero only under a floor)
                    // goes to the points below it.
                    slack[i] - if anc[i] == 0 { 0.0 } else { slack[anc[i]] }
                } else {
                    0.0
                }
            })
            .collect();
        let mut above = vec![false; n];
        for i in 1..n {
            let p = b.nodes[i].parent as usize;
            above[i] = above[p] || (!stuck[p] && delta[p] > res[p]);
        }
        let todo: Vec<(usize, f64)> = (1..n)
            .filter(|&i| !above[i] && !stuck[i] && delta[i].is_finite() && delta[i] > res[i])
            .map(|i| (i, delta[i]))
            .collect();
        if todo.is_empty() {
            break;
        }
        let nodes = &b.nodes;
        let bb = &*b;
        let plans = craft_kernel::try_map(&todo, |_, &(i, d)| {
            // The buffer a gate drives alone takes its delay from its stem on the gate's net.
            if let Some((g, s)) = gated
                && g == i
            {
                return Ok(
                    match stem_plan(bb, sinks, corr, m, lim, s, i, d, res[i] / 2.0, reach, &t) {
                        Some(q) => Ok(Plan::Stem(i, q)),
                        None => Err(i),
                    },
                );
            }
            let v = point_node(&nodes[i], sinks, &t.load, &t.slew, i);
            let target = v.above(m).0.tmax + d;
            // The stem runs up the wire toward the node above. Under a root that drives several
            // points there is none: the root's net is shared by its points, so a stem of one
            // moves the others, and a delay stage there stands at the point it pads (the one
            // point under a gate takes its stem above). Under a buffer it may run on past it,
            // and the buffer's stage takes the longer wire.
            let (toward, budget) = match toward_of(nodes, i) {
                _ if drv[i] == 0 => (nodes[i].at, 0),
                Some(q) => (q, manhattan(nodes[i].at, q).min(reach)),
                None => (beyond(nodes[i].at, reach), reach),
            };
            let aim = if level {
                PadAim::NEAR
            } else {
                PadAim {
                    tol: res[i],
                    down: true,
                }
            };
            let (pad, _) = plan_pad(&v, target, budget, t.slew[i], m, lim, aim);
            let gain = pad.arrival - v.above(m).0.tmax;
            Ok(if gain > res[i] / 2.0 {
                let (base, chain) = pad_chain(&v, nodes[i].at, toward, pad, t.slew[i], m);
                Ok(Plan::Pad(i, base.cell, chain))
            } else {
                Err(i)
            })
        })?;
        let mut added = TuneOut::default();
        let mut any = false;
        for plan in plans {
            match plan {
                Ok(Plan::Pad(i, own, chain)) => {
                    apply(b, i, own, &chain, &mut added);
                    any = true;
                }
                Ok(Plan::Stem(i, q)) => {
                    added.stem_dbu += manhattan(b.nodes[i].at, q);
                    added.pads += 1;
                    move_node(b, i, q);
                    any = true;
                }
                Err(i) => stuck[i] = true,
            }
        }
        if !any {
            continue;
        }
        stuck.resize(b.nodes.len(), false);
        let new_of = renumber(b);
        let mut moved = vec![false; b.nodes.len()];
        for (o, &k) in new_of.iter().enumerate() {
            if k != NONE {
                moved[k as usize] = stuck[o];
            }
        }
        stuck = moved;
        t = node_times(b, sinks, m);
        let (_, lo, hi) = latencies(b, sinks, corr, &t);
        let skew = spread(lo, hi, floor);
        cur.skew_after_ps = skew;
        cur.rounds += 1;
        cur.pads += added.pads;
        cur.stages += added.stages;
        cur.stem_dbu += added.stem_dbu;
        b.stem_dbu += added.stem_dbu;
        // The pads of one stage change the load of its driver and so the arrival of every
        // sink below it, the latest too; the next round reads them again. A round may make
        // the skew grow on the way; the best tree is kept.
        // The balance counts what the latest moved up by as skew, since its target is the
        // latest at the start: pads that raise the latest by their load on a shared driver gain
        // nothing when they raise it as much as they lower the skew.
        let cost = if level {
            skew
        } else {
            skew + (hi - hi0.max(floor)).max(0.0)
        };
        if cost < best_cost {
            best_cost = cost;
            best = (b.clone(), cur);
            worse = 0;
        } else {
            worse += 1;
            if worse >= WORSE_ROUNDS {
                break;
            }
        }
    }
    let (bb, mut o) = best;
    *b = bb;
    // What is left: the slack of the sink furthest below its target, and the finest knob.
    let t = node_times(b, sinks, m);
    let (lat, _, hi) = latencies(b, sinks, corr, &t);
    let own = sinks.iter().any(|k| !k.direct);
    o.residual_ps = sinks
        .iter()
        .enumerate()
        .filter(|(s, k)| lat[*s].is_finite() && (!own || !k.direct))
        .map(|(s, _)| hi.max(target(s)) - lat[s])
        .fold(0.0, f64::max);
    let n = b.nodes.len();
    let mut drv = vec![0usize; n];
    for i in 1..n {
        let p = b.nodes[i].parent as usize;
        let buf = p != 0 && matches!(b.nodes[p].kind, NodeKind::Buffer(_));
        drv[i] = if p == 0 || buf { p } else { drv[p] };
    }
    let gated = sites.and_then(|_| gate_root_buffer(b));
    let all = vec![1.0; n];
    let res = resolutions(b, sinks, m, lim, &t, &drv, &all, gated, pitch);
    o.resolution_ps = res.iter().copied().fold(f64::INFINITY, f64::min);
    if !o.resolution_ps.is_finite() {
        o.resolution_ps = 0.0;
    }
    Ok(o)
}

/// The resolution of the knob of each point of `b` with slack above 0, in ps (infinite for any
/// other node): the delay that one site pitch of wire adds on the net of the point's driver,
/// read from the stage model of `m` (the Elmore delay of the wire for a model with no stage).
/// A point under a root that drives several points has no wire to give, so its knob is a delay
/// stage ([`stage_ps`]). `drv` is the driver of the stage of each node, `gate_root` the buffer
/// a gate drives alone (its knob is the gate's net).
#[allow(
    clippy::too_many_arguments,
    reason = "the tree, its times and the model"
)]
fn resolutions(
    b: &Built,
    sinks: &[Sink],
    m: &dyn DelayModel,
    lim: &BuildLimits,
    t: &NodeTimes,
    drv: &[usize],
    slack: &[f64],
    gate_root: Option<usize>,
    pitch: i64,
) -> Vec<f64> {
    craft_kernel::map_range(b.nodes.len(), |i| {
        if i == 0 || slack[i].is_nan() || slack[i] <= 0.0 || !is_point(b, sinks, i) {
            return f64::INFINITY;
        }
        knob_ps(b, sinks, m, lim, t, i, drv[i], gate_root == Some(i), pitch)
    })
}

/// The delay of the weakest delay stage, in ps: the knob of a point that has no wire to give.
fn stage_ps(m: &dyn DelayModel, lim: &BuildLimits) -> f64 {
    let Some(last) = m.cells().last() else {
        return f64::INFINITY;
    };
    let load = last.in_cap_ff;
    let (dc, _) = pick_cell(m, lim, load, 0.0);
    m.delay(dc, load)
}

/// The resolution of point `i` whose stage is driven by node `d` (see [`resolutions`]).
#[allow(
    clippy::too_many_arguments,
    reason = "the tree, its times and the model"
)]
fn knob_ps(
    b: &Built,
    sinks: &[Sink],
    m: &dyn DelayModel,
    lim: &BuildLimits,
    t: &NodeTimes,
    i: usize,
    d: usize,
    gate_root: bool,
    pitch: i64,
) -> f64 {
    let at_i = b.nodes[i].at;
    let leaf = match b.nodes[i].kind {
        NodeKind::Buffer(c) => {
            let cm = &m.cells()[usize::from(c)];
            sc_buffer::StageSink {
                at: at_i,
                cap_ff: cm.in_cap_ff,
                pin: cm.in_pin,
            }
        }
        NodeKind::Sink(s) => {
            let k = &sinks[s as usize];
            sc_buffer::StageSink {
                at: at_i,
                cap_ff: k.cap_ff,
                pin: k.pin,
            }
        }
        NodeKind::Root | NodeKind::Steiner => return f64::INFINITY,
    };
    let (drive, at, slew) = if gate_root {
        (
            Drive::Root(b.root_drive),
            b.nodes[0].at,
            [b.root_slew_ps, b.root_fall_slew_ps],
        )
    } else if let (true, NodeKind::Buffer(c)) = (d != 0, b.nodes[d].kind) {
        (
            Drive::Cell(usize::from(c)),
            b.nodes[d].at,
            [t.slew[d], t.fall_slew[d]],
        )
    } else {
        return stage_ps(m, lim);
    };
    let time = |len: i64| -> Option<f64> {
        let to = Point {
            x: at.x.saturating_add(i32::try_from(len).unwrap_or(i32::MAX)),
            y: at.y,
        };
        let st = m.stage(drive, at, &[sc_buffer::StageSink { at: to, ..leaf }], slew)?;
        Some(st.delay_ps[0] + st.sink[0].first()?.delay_ps)
    };
    match (time(pitch), time(0)) {
        (Some(a), Some(z)) if a.is_finite() && z.is_finite() => (a - z).max(0.0),
        _ => m.wire().elmore(pitch, leaf.cap_ff),
    }
}

/// The padding of one point.
enum Plan {
    /// Its own cell and a chain of delay stages (see [`apply`]).
    Pad(usize, u16, Vec<Node>),
    /// The buffer a gate drives alone, moved to a new place on a free site.
    Stem(usize, Point),
}

/// Bisection steps of the stem search: the stem length is found to the reach over 2^12.
const STEM_STEPS: u32 = 12;

/// The place of the buffer `i` that a gate drives alone that slows the latest sink below it by
/// at most `d` ps and by as much as can be, with a stem of at most `reach` from the gate's
/// output pin toward the buffer's children (the direction its stage leaves lie in), each
/// length put on the free site nearest it (`sites`) and timed there by the model. A place
/// whose slew at the buffer input is above the share of the slew limit is not taken, nor one
/// whose gate stage breaks that share with the gate's input at the share. `None`
/// when no place gains more than half the tolerance.
///
/// The delay grows with the stem: the gate drives the wire, and the buffer's own net gets
/// shorter by as much, which costs less (a buffer drives a wire with a few times less delay
/// per length than a gate). The search is a bisection on the length.
#[allow(
    clippy::too_many_arguments,
    reason = "the tree, its target and the model"
)]
fn stem_plan(
    b: &Built,
    sinks: &[Sink],
    corr: &Corr,
    m: &dyn DelayModel,
    lim: &BuildLimits,
    sites: &dyn Sites,
    i: usize,
    d: f64,
    min_gain: f64,
    reach: i64,
    t: &NodeTimes,
) -> Option<Point> {
    let NodeKind::Buffer(c) = b.nodes[i].kind else {
        return None;
    };
    let n = b.nodes.len();
    // The sinks below `i`, and the latest of them (least slack).
    let mut under = vec![false; n];
    under[i] = true;
    for j in i + 1..n {
        let p = b.nodes[j].parent as usize;
        if p < j {
            under[j] = under[p];
        }
    }
    let (lat, _, _) = latencies(b, sinks, corr, t);
    let mut worst: Option<(f64, usize)> = None;
    for (j, v) in b.nodes.iter().enumerate() {
        if let NodeKind::Sink(s) = v.kind
            && under[j]
            && lat[s as usize].is_finite()
            && worst.is_none_or(|w| lat[s as usize] > w.0)
        {
            worst = Some((lat[s as usize], s as usize));
        }
    }
    let (l0, ws) = worst?;
    let root = b.nodes[0].at;
    // The direction of the stem: toward the children of the buffer, else to the right.
    let kids: Vec<Point> = b
        .nodes
        .iter()
        .filter(|v| v.parent as usize == i)
        .map(|v| v.at)
        .collect();
    let (mut dx, mut dy) = (0i64, 0i64);
    for k in &kids {
        dx += i64::from(k.x) - i64::from(root.x);
        dy += i64::from(k.y) - i64::from(root.y);
    }
    if dx == 0 && dy == 0 {
        dx = 1;
    }
    let len = dx.abs() + dy.abs();
    let along = |l: i64| -> Point {
        let x = i64::from(root.x)
            + i64::try_from(i128::from(dx) * i128::from(l) / i128::from(len)).unwrap_or(0);
        let y = i64::from(root.y)
            + i64::try_from(i128::from(dy) * i128::from(l) / i128::from(len)).unwrap_or(0);
        Point {
            x: i32::try_from(x).unwrap_or(root.x),
            y: i32::try_from(y).unwrap_or(root.y),
        }
    };
    let slew_max = lim.max_slew_ps * lim.share;
    // The gain of the buffer at the site nearest the stem of length `l`, if that place keeps
    // the slew limit.
    let gain_at = |l: i64| -> Option<(Point, f64)> {
        let q = sites.site(c, along(l))?;
        let mut x = b.clone();
        move_node(&mut x, i, q);
        let tx = node_times(&x, sinks, m);
        if tx.slew[i] > slew_max || tx.fall_slew[i] > slew_max {
            return None;
        }
        if !gate_stage_fits(b, i, q, m, lim) {
            return None;
        }
        let (lx, _, _) = latencies(&x, sinks, corr, &tx);
        Some((q, lx[ws] - l0))
    };
    let (mut lo, mut hi) = (0i64, reach.max(0));
    let mut best: Option<(Point, f64)> = None;
    for _ in 0..STEM_STEPS {
        if hi < lo {
            break;
        }
        let mid = lo + (hi - lo) / 2;
        match gain_at(mid) {
            Some((q, g)) if g <= d => {
                if best.is_none_or(|bq| g > bq.1) {
                    best = Some((q, g));
                }
                lo = mid + 1;
            }
            _ => hi = mid - 1,
        }
    }
    best.filter(|&(q, g)| g > min_gain && q != b.nodes[i].at)
        .map(|(q, _)| q)
}

/// Where the stem of point `i` points: the first node above it at another place; `None` when
/// every node above is at its place (no wire to take the stem from).
fn toward_of(nodes: &[BuiltNode], i: usize) -> Option<craft_core::geom::Point> {
    let at = nodes[i].at;
    let mut p = nodes[i].parent;
    while p != NONE {
        if nodes[p as usize].at != at {
            return Some(nodes[p as usize].at);
        }
        p = nodes[p as usize].parent;
    }
    None
}

/// The point `reach` to the right of `at`: where a stem points when every node above is at
/// the same place and the stage above is a buffer's.
fn beyond(at: craft_core::geom::Point, reach: i64) -> craft_core::geom::Point {
    craft_core::geom::Point {
        x: at
            .x
            .saturating_add(i32::try_from(reach).unwrap_or(i32::MAX)),
        y: at.y,
    }
}

/// The arena view of point `i` for the padding: its cell, the load of its stage and the slew
/// at its input; a gate input is a leaf of its pin load.
fn point_node(v: &BuiltNode, sinks: &[Sink], load: &[f64], slew: &[f64], i: usize) -> Node {
    let (cell, cap) = match v.kind {
        NodeKind::Buffer(c) => (c, load[i]),
        NodeKind::Sink(s) => (NO_CELL, sinks.get(s as usize).map_or(0.0, |k| k.cap_ff)),
        NodeKind::Root | NodeKind::Steiner => (NO_CELL, 0.0),
    };
    Node {
        arc: Trr::point(v.at),
        below: Side {
            tmax: 0.0,
            tmin: 0.0,
            cap,
        },
        w: 0.0,
        kids: [NONE, NONE],
        e: [0, 0],
        sink: NONE,
        cell,
        in_slew: slew[i],
        stage: v.stage,
    }
}

/// Applies the padding of point `i`: its own cell `own`, and `chain` (lowest first) from the
/// level builder. A chain node without a kid of its own is a delay stage above the point; a
/// chain of one node that carries the point's own cell is the point's buffer moved up its
/// stem, the point left as a merge point. New nodes are appended; [`renumber`] orders them.
fn apply(b: &mut Built, i: usize, own: u16, chain: &[Node], out: &mut TuneOut) {
    let p = b.nodes[i].parent;
    let w0 = b.nodes[i].wire_dbu;
    let at = b.nodes[i].at;
    if let NodeKind::Buffer(c) = b.nodes[i].kind
        && own == NO_CELL
        && chain.len() == 1
    {
        // The buffer moves up the stem; the point stays as the merge point of its children.
        let q = chain[0].arc.nearest(at);
        let stem = manhattan(at, q);
        let s = id(b.nodes.len());
        for v in &mut b.nodes {
            if v.parent as usize == i {
                v.parent = s;
            }
        }
        b.nodes.push(BuiltNode {
            kind: NodeKind::Steiner,
            parent: u32::try_from(i).unwrap_or(NONE),
            at,
            wire_dbu: stem,
            detour_dbu: 0,
            stage: Stage::Tune,
        });
        let pa = b.nodes[p as usize].at;
        let v = &mut b.nodes[i];
        let _ = c;
        v.kind = NodeKind::Buffer(chain[0].cell);
        v.at = q;
        v.wire_dbu = (w0 - stem).max(manhattan(pa, q));
        v.detour_dbu = v.wire_dbu - manhattan(pa, q);
        out.pads += 1;
        out.stem_dbu += stem;
        return;
    }
    if let NodeKind::Buffer(_) = b.nodes[i].kind
        && own != NO_CELL
    {
        b.nodes[i].kind = NodeKind::Buffer(own);
    }
    if chain.is_empty() {
        out.pads += 1;
        return;
    }
    let q = chain[0].arc.nearest(at);
    let stem = manhattan(at, q);
    let pa = b.nodes[p as usize].at;
    let mut below = u32::try_from(i).unwrap_or(NONE);
    let first = b.nodes.len();
    for (j, c) in chain.iter().enumerate() {
        let k = id(b.nodes.len());
        b.nodes.push(BuiltNode {
            kind: NodeKind::Buffer(c.cell),
            parent: NONE,
            at: q,
            wire_dbu: 0,
            detour_dbu: 0,
            stage: Stage::Tune,
        });
        if j == 0 {
            b.nodes[below as usize].parent = k;
            b.nodes[below as usize].wire_dbu = stem;
            b.nodes[below as usize].detour_dbu = 0;
        } else {
            b.nodes[below as usize].parent = k;
        }
        below = k;
    }
    let top = &mut b.nodes[below as usize];
    top.parent = p;
    top.wire_dbu = (w0 - stem).max(manhattan(pa, q));
    top.detour_dbu = top.wire_dbu - manhattan(pa, q);
    out.pads += 1;
    out.stages += u32::try_from(b.nodes.len() - first).unwrap_or(u32::MAX);
    out.stem_dbu += stem;
}

fn id(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(NONE)
}

/// Numbers the nodes again, parents before children: breadth first from the root, the
/// children of a node in the order of their old numbers. Gives the new number of each old
/// node.
fn renumber(b: &mut Built) -> Vec<u32> {
    let n = b.nodes.len();
    let mut kids: Vec<Vec<u32>> = vec![Vec::new(); n];
    for (i, v) in b.nodes.iter().enumerate().skip(1) {
        if v.parent != NONE {
            kids[v.parent as usize].push(id(i));
        }
    }
    let mut order = Vec::with_capacity(n);
    order.push(0u32);
    let mut head = 0;
    while head < order.len() {
        let v = order[head] as usize;
        head += 1;
        order.extend_from_slice(&kids[v]);
    }
    let mut new_of = vec![NONE; n];
    for (k, &o) in order.iter().enumerate() {
        new_of[o as usize] = id(k);
    }
    let old = std::mem::take(&mut b.nodes);
    b.nodes = order
        .iter()
        .map(|&o| {
            let mut v = old[o as usize];
            if v.parent != NONE {
                v.parent = new_of[v.parent as usize];
            }
            v
        })
        .collect();
    new_of
}

/// The spread of latencies from `lo` to `hi` against a `floor`: every latency should be at the
/// floor when it is above them, so a latency past it counts as much as one below it.
fn spread(lo: f64, hi: f64, floor: f64) -> f64 {
    if floor.is_finite() {
        (hi.max(floor) - lo.min(floor)).max(0.0)
    } else {
        (hi - lo).max(0.0)
    }
}
