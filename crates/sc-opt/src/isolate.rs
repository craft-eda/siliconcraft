//! Critical-sink isolation for the root of a net with more leaves than `opt.buffer.dp_sinks`.
//!
//! The dynamic program of the net cannot take such a net whole (its work grows with the
//! terminals). The sinks with the least required time stay terminals of their own; the others
//! are cut into clusters, each behind one buffer at its centroid, and each cluster is one
//! terminal of the dynamic program: the input of its buffer, with the required time that the
//! stage model gives it. This is the isolation of the critical sinks of \[@alpert07\]: the
//! non-critical load leaves the driver and the critical branch behind one short buffer tree. The
//! clusters are those of the stage `buffer` ([`Cx::order`], [`Cx::cut`], [`pick`]), so a cluster
//! respects the limits of its buffer. A solution of the reduced problem is expanded to the real
//! leaves ([`expand`]) and judged like any other tree by [`sc_buffer::tree::evaluate`].
//!
//! The number of critical sinks is the number of leaves whose required time is within one
//! cluster-buffer delay of the least one (a sink behind a cluster buffer loses about that
//! delay), at most half of the limit, and is halved until the terminals and the clusters fit the
//! limit. A net whose clusters alone exceed the limit has no reduced problem (`None`) and keeps
//! what the caller does for it. Work: one order and cut of the non-critical sinks and one stage
//! estimate per cluster, on one thread, in proportion to the leaves of the net.

use sc_api::diag::Diagnostic;
use sc_buffer::choose::{Stage, by_area, largest, pick};
use sc_buffer::cluster::{Cx, centroid};
use sc_buffer::vg::{Node, Solution};
use sc_buffer::{Src, StageSink, Term};
use sc_core::geom::Point;
use sc_steiner::Lut;

use crate::rebuffer::Case;

/// One terminal of the reduced problem.
#[derive(Clone, Debug)]
pub(crate) enum Reduced {
    /// The leaf `Case::leaves[k]`.
    Leaf(u32),
    /// A cluster of leaves behind a buffer.
    Group(Group),
}

/// A cluster of leaves behind one buffer.
#[derive(Clone, Debug)]
pub(crate) struct Group {
    /// The place of the buffer.
    pub at: Point,
    /// The buffer, an index into `Case::buffers`.
    pub buf: u32,
    /// The required time at its input in ps.
    pub q: f64,
    /// The leaves, indices into `Case::leaves`.
    pub members: Vec<u32>,
}

/// The reduced problem of a net with more leaves than `dp_sinks`.
#[derive(Clone, Debug)]
pub(crate) struct Isolation {
    /// The terminals of the reduced problem.
    pub terms: Vec<Term>,
    /// What each terminal stands for.
    pub map: Vec<Reduced>,
}

fn idx(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// The reduced problem of `case`, `None` when the net has at most `dp_sinks` leaves or its
/// clusters do not fit the limit.
///
/// # Errors
/// What the stage model reports; `STN0001` for the FLUTE tables.
pub(crate) fn isolate(case: &Case<'_>) -> Result<Option<Isolation>, Diagnostic> {
    let limit = case.knobs.dp_sinks;
    let count = case.leaves.len();
    if count <= limit || limit < 2 || case.buffers.is_empty() {
        return Ok(None);
    }
    let bmax = largest(case.buffers);
    let cx = Cx {
        model: case.model,
        bmax: &case.buffers[bmax],
        knobs: &case.knobs,
        lut: Lut::load()?,
    };
    let by_size = by_area(case.buffers);
    let req = |i: usize| case.leaves[i].q_ps;
    let mut rank: Vec<usize> = (0..count).collect();
    rank.sort_by(|&a, &b| req(a).total_cmp(&req(b)).then(a.cmp(&b)));
    // A sink behind a cluster buffer loses about the delay of that buffer at half its load.
    let at0 = case.entry;
    let big = &case.buffers[bmax];
    let probe = [StageSink {
        at: big.out_at(at0),
        cap_ff: cx.cap_limit() / 2.0,
        pin: None,
    }];
    let band = case
        .model
        .estimate(big.cell, big.out_at(at0), &probe, cx.in_slew(big))?
        .delay_ps;
    let q_min = req(rank[0]);
    let near = rank.iter().take_while(|&&i| req(i) <= q_min + band).count();
    let mut crit_n = near.min(limit / 2).max(1);
    loop {
        let rest = &rank[crit_n..];
        let rest_terms: Vec<Term> = rest.iter().map(|&i| case.leaves[i].clone()).collect();
        let order = cx.order(case.entry, &rest_terms);
        let clusters = cx.cut(&rest_terms, &order)?;
        if crit_n + clusters.len() <= limit {
            let mut crit: Vec<usize> = rank[..crit_n].to_vec();
            crit.sort_unstable();
            let mut terms: Vec<Term> = Vec::with_capacity(crit_n + clusters.len());
            let mut map: Vec<Reduced> = Vec::with_capacity(crit_n + clusters.len());
            for &i in &crit {
                terms.push(case.leaves[i].clone());
                map.push(Reduced::Leaf(idx(i)));
            }
            for cl in &clusters {
                let mut members: Vec<usize> = cl.iter().map(|&j| rest[j]).collect();
                members.sort_unstable();
                let sinks: Vec<StageSink> = members
                    .iter()
                    .map(|&i| StageSink {
                        at: case.leaves[i].at,
                        cap_ff: case.leaves[i].cap_ff,
                        pin: None,
                    })
                    .collect();
                let at = centroid(members.iter().map(|&i| case.leaves[i].at));
                let st = Stage {
                    at,
                    sinks: &sinks,
                    fanout: members.iter().map(|&i| case.leaves[i].fanout).sum(),
                    min_trans: members
                        .iter()
                        .map(|&i| case.leaves[i].max_trans)
                        .fold(f64::INFINITY, f64::min),
                };
                let bi = pick(&cx, case.buffers, &by_size, bmax, &st)?;
                let bc = &case.buffers[bi];
                // The input slew of the dynamic program, so the cluster terminal has the
                // required time the program would give the same buffer.
                let slew = case.in_slew_ps.unwrap_or_else(|| cx.in_slew(bc));
                let det = case
                    .model
                    .stage_detail(bc.cell, bc.out_at(at), &sinks, slew)?;
                let mut wires = Vec::new();
                det.worst_sinks(&mut wires);
                let mut qg = f64::INFINITY;
                for (k, &i) in members.iter().enumerate() {
                    let w = wires.get(k).map_or(0.0, |w| w.delay_ps);
                    qg = qg.min(case.leaves[i].q_ps - w);
                }
                qg -= det.est().delay_ps;
                terms.push(bc.input_term(Src::Outer, at, qg));
                map.push(Reduced::Group(Group {
                    at,
                    buf: idx(bi),
                    q: qg,
                    members: members.iter().map(|&i| idx(i)).collect(),
                }));
            }
            return Ok(Some(Isolation { terms, map }));
        }
        if crit_n == 1 {
            return Ok(None);
        }
        crit_n /= 2;
    }
}

/// `sol`, a solution over the reduced terminals of `iso`, as a solution over the leaves of the
/// case: a critical leaf is itself, a cluster is its buffer over a join of its leaves.
pub(crate) fn expand(sol: &Solution, iso: &Isolation) -> Solution {
    let mut arena = sol.arena.clone();
    for (at, node) in sol.arena.iter().enumerate() {
        let Node::Leaf(r) = *node else { continue };
        match &iso.map[r as usize] {
            Reduced::Leaf(o) => arena[at] = Node::Leaf(*o),
            Reduced::Group(g) => {
                let mut it = g.members.iter();
                let mut child = idx(arena.len());
                arena.push(Node::Leaf(*it.next().unwrap_or(&0)));
                for &m in it {
                    let l = idx(arena.len());
                    arena.push(Node::Leaf(m));
                    let j = idx(arena.len());
                    arena.push(Node::Join(child, l));
                    child = j;
                }
                arena[at] = Node::Buf {
                    at: g.at,
                    buf: g.buf,
                    child,
                    q: g.q,
                };
            }
        }
    }
    Solution {
        arena,
        ..sol.clone()
    }
}

#[cfg(test)]
mod tests;
