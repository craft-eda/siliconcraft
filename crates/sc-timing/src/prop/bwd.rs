//! The backward pass: required times.
//!
//! The required time at an endpoint comes from its check (`checks::flop::required_at`). Then,
//! one level at a time from the last, the required time of a slot is the required time of the
//! same tag at the end of each fan-out arc minus the delay of the arc: the minimum over the
//! fan-out for late (setup) and the maximum for early (hold). The same tag is the one the path
//! has at the end of the arc, whose exception state a pin of a `-through` list moves on
//! ([`Stepper`]). The arc delays are those the forward pass found, so the two passes cannot
//! disagree.
//!
//! A level reads only higher levels, whose slots lie after the slots of the level, so the slots
//! of the level are a disjoint mutable slice and `for_chunks_mut` computes them in parallel.

use sc_api::diag::Diagnostic;
use sc_kernel::{Job, for_chunks_mut};

use super::exc::Stepper;
use super::{ArcDelay, merge_into};
use crate::checks::Endpoint;
use crate::checks::flop::{CheckEnv, required_at};
use crate::graph::{ArcKind, Graph, Values};
use crate::types::{El, Rf};

/// For each tag slot, the vertex that owns it.
pub(crate) fn slot_vertex(vals: &Values, vertices: usize) -> Vec<u32> {
    let mut out = vec![0_u32; vals.tag_slots.len()];
    for v in 0..vertices {
        let range = vals.tag_off[v] as usize..vals.tag_off[v + 1] as usize;
        out[range].fill(u32::try_from(v).unwrap_or(u32::MAX));
    }
    out
}

/// The slot of `tag` at vertex `v`, if it has one. The slots of a vertex are sorted by tag ID.
pub(crate) fn find_slot(
    tag_off: &[u32],
    tag_slots: &[crate::types::TagId],
    v: usize,
    tag: crate::types::TagId,
) -> Option<usize> {
    let (lo, hi) = (tag_off[v] as usize, tag_off[v + 1] as usize);
    tag_slots[lo..hi].binary_search(&tag).ok().map(|i| lo + i)
}

/// The required times the checks give at each endpoint, per slot: one row per endpoint.
#[must_use]
pub fn endpoint_requirements(
    check: &CheckEnv<'_>,
    endpoints: &[Endpoint],
    grain: usize,
) -> Vec<Vec<(usize, super::Arr)>> {
    let mut init: Vec<Vec<(usize, super::Arr)>> = vec![Vec::new(); endpoints.len()];
    for_chunks_mut(&mut init, grain, |start, chunk| {
        for (k, o) in chunk.iter_mut().enumerate() {
            *o = required_at(check, &endpoints[start + k]);
        }
    });
    init
}

/// Runs the backward pass from the endpoint requirements `init`.
///
/// `vals.required` must be sized for the slots and hold NaN. One charge of `job` per level.
///
/// # Errors
/// `KRN0002` or `KRN0003` from the job.
pub fn backward(
    graph: &Graph,
    step: Stepper<'_>,
    init: &[Vec<(usize, super::Arr)>],
    vals: &mut Values,
    arc_delay: &[ArcDelay],
    grain: usize,
    job: &Job,
) -> Result<(), Diagnostic> {
    for row in init {
        for (slot, arr) in row {
            for el in El::ALL {
                for rf in Rf::ALL {
                    merge_req(
                        el,
                        &mut vals.required[Values::time_ix(*slot, el, rf)],
                        arr[el.idx()][rf.idx()],
                    );
                }
            }
        }
    }
    let owner = slot_vertex(vals, graph.vertices());
    for l in (0..graph.levels()).rev() {
        let range = graph.level_range(l);
        job.charge(range.len() as u64)?;
        let lo = vals.tag_off[range.start as usize] as usize;
        let hi = vals.tag_off[range.end as usize] as usize;
        if lo == hi {
            continue;
        }
        let (head, tail) = vals.required.split_at_mut(hi * 4);
        let level = &mut head[lo * 4..];
        let (offs, slot_tags): (&[u32], &[crate::types::TagId]) = (&vals.tag_off, &vals.tag_slots);
        let tail: &[f64] = tail;
        for_chunks_mut(level, grain.saturating_mul(4), |start, chunk| {
            for (k, cell) in chunk.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                let slot = lo + start / 4 + k;
                let u = owner[slot] as usize;
                fanout_required(
                    graph,
                    step,
                    offs,
                    slot_tags,
                    arc_delay,
                    u,
                    slot_tags[slot],
                    |i| tail[i - hi * 4],
                    cell,
                );
            }
        });
    }
    Ok(())
}

/// Merges into `cell` (`[el * 2 + rf]`) the required times that the fan-out of vertex `u` gives
/// tag `tag`: the required time of the tag the path has at the end of each fan-out arc minus
/// the delay of the arc, in fan-out order. `req(i)` reads the required array at index `i`, which lies in a
/// higher level than `u`.
#[allow(clippy::too_many_arguments, reason = "the arrays of one scenario")]
pub(crate) fn fanout_required(
    graph: &Graph,
    step: Stepper<'_>,
    offs: &[u32],
    slot_tags: &[crate::types::TagId],
    arc_delay: &[ArcDelay],
    u: usize,
    tag: crate::types::TagId,
    req: impl Fn(usize) -> f64,
    cell: &mut [f64; 4],
) {
    for &a in graph.fanout.row(u) {
        let ai = a.0 as usize;
        if graph.arcs.disabled[ai]
            || graph.arcs.cut[ai]
            || matches!(graph.arcs.kind[ai], ArcKind::Check(_))
        {
            continue;
        }
        let v = graph.arcs.to[ai] as usize;
        let Some(sv) = step
            .at(tag, v)
            .and_then(|t| find_slot(offs, slot_tags, v, t))
        else {
            continue;
        };
        let d = &arc_delay[ai];
        for el in El::ALL {
            for in_rf in Rf::ALL {
                for out_rf in Rf::ALL {
                    let dl = d[el.idx()][in_rf.idx()][out_rf.idx()];
                    let r = req(sv * 4 + el.idx() * 2 + out_rf.idx());
                    if dl.is_finite() && r.is_finite() {
                        merge_req(el, &mut cell[el.idx() * 2 + in_rf.idx()], r - dl);
                    }
                }
            }
        }
    }
}

/// Whether arc `a` carries required times back: it is enabled, not cut and not a check.
#[must_use]
pub(crate) fn carries_required(graph: &Graph, a: usize) -> bool {
    !graph.arcs.disabled[a]
        && !graph.arcs.cut[a]
        && !matches!(graph.arcs.kind[a], ArcKind::Check(_))
}

/// A required time merged into `cur`: the minimum for late, the maximum for early.
pub(crate) fn merge_req(el: El, cur: &mut f64, x: f64) {
    // Required times combine in the opposite sense of arrivals.
    merge_into(
        match el {
            El::Late => El::Early,
            El::Early => El::Late,
        },
        cur,
        x,
    );
}
