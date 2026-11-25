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
//! level builder (`level::plan_pad`), read at the slew the model gives at the point.
//!
//! A round plans the paddings of all points in parallel (one task per point, results in node
//! order) and applies them in node order (serial, a copy per new node); the tree is then
//! numbered again, parents before children. A round pads only the points with no point to pad
//! above them, so the rounds go top down. Rounds stop at `rounds`, at a skew within
//! [`TUNE_TOL_PS`], when no point is left to pad, or at a round that makes the skew grow, which
//! is taken back. The result is the same at any thread count.

use sc_api::diag::Diagnostic;
use sc_kernel::Job;

use crate::build::{Built, BuiltNode, NodeKind, Sink, Stage};
use crate::dme::{NO_CELL, NONE, Node};
use crate::eval::{NodeTimes, node_times};
use crate::geom::{Trr, manhattan};
use crate::level::{pad_chain, plan_pad, stage_reach};
use crate::merge::Side;
use crate::model::{BuildLimits, DelayModel};

/// The skew in ps below which a tree is balanced: no point is padded by less.
pub const TUNE_TOL_PS: f64 = 2.0;
/// The rounds of a tuning on the model alone; the bound of a loop, not a choice of the build.
pub const MODEL_ROUNDS: u32 = 24;
/// The rounds in a row without a better skew after which a tuning stops; the bound of a loop.
const WORSE_ROUNDS: u32 = 3;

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
}

/// The latency of each sink (model plus `corr`), the earliest and the latest. A gate input
/// that arrives early is made up below its gate (the tree there takes the difference as its
/// floor), so the earliest is that of the other sinks; it is that of the gate inputs only in a
/// tree of gate inputs alone.
fn latencies(b: &Built, sinks: &[Sink], corr: &[f64], t: &NodeTimes) -> (Vec<f64>, f64, f64) {
    let mut lat = vec![f64::NAN; sinks.len()];
    for (i, v) in b.nodes.iter().enumerate() {
        if let NodeKind::Sink(s) = v.kind {
            let s = s as usize;
            lat[s] = t.arrival[i] + sinks[s].offset_ps + corr.get(s).copied().unwrap_or(0.0);
        }
    }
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
    corr: &[f64],
    m: &dyn DelayModel,
    lim: &BuildLimits,
    rounds: u32,
    job: &Job,
) -> Result<TuneOut, Diagnostic> {
    tune_to(b, sinks, corr, f64::NEG_INFINITY, m, lim, rounds, job)
}

/// [`tune`] with every sink padded to at least `floor` (ps, its latency with the correction):
/// the tree below a gate input that arrives early in the tree above takes the difference.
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
    corr: &[f64],
    floor: f64,
    m: &dyn DelayModel,
    lim: &BuildLimits,
    rounds: u32,
    job: &Job,
) -> Result<TuneOut, Diagnostic> {
    let reach = stage_reach(m, lim);
    let mut t = node_times(b, sinks, m);
    let (_, lo, hi) = latencies(b, sinks, corr, &t);
    let out = TuneOut {
        skew_before_ps: spread(lo, hi, floor),
        skew_after_ps: spread(lo, hi, floor),
        ..TuneOut::default()
    };
    // The points whose padding gained nothing: their slack goes to the points below them.
    let mut stuck = vec![false; b.nodes.len()];
    let mut cur = out;
    let mut best = (b.clone(), out);
    let mut worse = 0u32;
    for _ in 0..rounds {
        job.check()?;
        if cur.skew_after_ps <= TUNE_TOL_PS || b.nodes.len() < 2 {
            break;
        }
        let (lat, _, hi) = latencies(b, sinks, corr, &t);
        let hi = hi.max(floor);
        let n = b.nodes.len();
        // Slow-down slack of every node: the least of the sinks below it.
        let mut slack = vec![f64::INFINITY; n];
        for i in (0..n).rev() {
            if let NodeKind::Sink(s) = b.nodes[i].kind
                && lat[s as usize].is_finite()
            {
                slack[i] = slack[i].min(hi - lat[s as usize]);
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
            above[i] = above[p] || (!stuck[p] && delta[p] > TUNE_TOL_PS);
        }
        let todo: Vec<(usize, f64)> = (1..n)
            .filter(|&i| !above[i] && !stuck[i] && delta[i].is_finite() && delta[i] > TUNE_TOL_PS)
            .map(|i| (i, delta[i]))
            .collect();
        if todo.is_empty() {
            break;
        }
        let nodes = &b.nodes;
        let plans = sc_kernel::try_map(&todo, |_, &(i, d)| {
            let v = point_node(&nodes[i], sinks, &t.load, &t.slew, i);
            let target = v.above(m).0.tmax + d;
            // The stem runs up the wire toward the node above. Under the root there is none: the
            // root's wire keeps its length (a stem away from the root pin, which loads the
            // gate there, measured worse; see the design page), and a delay stage there stands
            // at the point it pads. Under a buffer it may run on past it, and the buffer's stage
            // takes the longer wire.
            let (toward, budget) = match toward_of(nodes, i) {
                _ if drv[i] == 0 => (nodes[i].at, 0),
                Some(q) => (q, manhattan(nodes[i].at, q).min(reach)),
                None => (beyond(nodes[i].at, reach), reach),
            };
            let (pad, _) = plan_pad(&v, target, budget, t.slew[i], m, lim);
            let gain = pad.arrival - v.above(m).0.tmax;
            Ok(if gain > TUNE_TOL_PS / 2.0 {
                let (base, chain) = pad_chain(&v, nodes[i].at, toward, pad, t.slew[i], m);
                Ok((i, base.cell, chain))
            } else {
                Err(i)
            })
        })?;
        let mut added = TuneOut::default();
        let mut any = false;
        for plan in plans {
            match plan {
                Ok((i, own, chain)) => {
                    apply(b, i, own, &chain, &mut added);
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
        if skew < best.1.skew_after_ps {
            best = (b.clone(), cur);
            worse = 0;
        } else {
            worse += 1;
            if worse >= WORSE_ROUNDS {
                break;
            }
        }
    }
    let (bb, o) = best;
    *b = bb;
    Ok(o)
}

/// Where the stem of point `i` points: the first node above it at another place; `None` when
/// every node above is at its place (no wire to take the stem from).
fn toward_of(nodes: &[BuiltNode], i: usize) -> Option<sc_core::geom::Point> {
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
fn beyond(at: sc_core::geom::Point, reach: i64) -> sc_core::geom::Point {
    sc_core::geom::Point {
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
