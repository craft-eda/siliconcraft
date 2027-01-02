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
//! A level reads only higher levels, whose slots lie after the slots of the level (the forward
//! pass lays them out level by level), so the slots of the level are a disjoint mutable slice
//! and `for_chunks_mut` computes them in parallel.

use craft_api::diag::Diagnostic;
use craft_kernel::{Job, for_chunks_mut};

use super::delays::ArcDelays;
use super::exc::Stepper;
use super::merge_into;
use crate::checks::Endpoint;
use crate::checks::flop::{CheckEnv, required_at};
use crate::graph::{ArcKind, Graph, Values};
use crate::types::{El, Rf};

/// For each tag slot, the vertex that owns it.
pub(crate) fn slot_vertex(vals: &Values, vertices: usize) -> Vec<u32> {
    let mut out = vec![0_u32; vals.tag_slots.len()];
    for v in 0..vertices {
        out[vals.slots(v)].fill(u32::try_from(v).unwrap_or(u32::MAX));
    }
    out
}

/// Where the tag slots of each vertex are: `lo[v]..hi[v]`, with the tag of each slot.
#[derive(Clone, Copy)]
pub(crate) struct SlotIndex<'a> {
    /// The first slot of each vertex.
    pub lo: &'a [u32],
    /// The end of the slots of each vertex.
    pub hi: &'a [u32],
    /// The tag of each slot.
    pub tags: &'a [crate::types::TagId],
}

impl<'a> SlotIndex<'a> {
    /// The slot index of `vals`.
    pub(crate) fn of(vals: &'a Values) -> Self {
        SlotIndex {
            lo: &vals.tag_lo,
            hi: &vals.tag_hi,
            tags: &vals.tag_slots,
        }
    }
}

/// The slot of `tag` at vertex `v`, if it has one. The slots of a vertex are sorted by tag ID.
pub(crate) fn find_slot(ix: SlotIndex<'_>, v: usize, tag: crate::types::TagId) -> Option<usize> {
    let (lo, hi) = (ix.lo[v] as usize, ix.hi[v] as usize);
    ix.tags[lo..hi].binary_search(&tag).ok().map(|i| lo + i)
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

/// One scenario of [`backward_many`].
pub struct BwdJob<'a> {
    step: Stepper<'a>,
    init: &'a [Vec<(usize, super::Arr)>],
    vals: &'a mut Values,
    arc_delay: &'a ArcDelays,
    owner: Vec<u32>,
}

impl<'a> BwdJob<'a> {
    /// The backward pass of one scenario: its exception stepper, its endpoint requirements, its
    /// arrays (`vals.required` sized for the slots and NaN) and its arc delays.
    pub fn new(
        step: Stepper<'a>,
        init: &'a [Vec<(usize, super::Arr)>],
        vals: &'a mut Values,
        arc_delay: &'a ArcDelays,
    ) -> Self {
        BwdJob {
            step,
            init,
            vals,
            arc_delay,
            owner: Vec::new(),
        }
    }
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
    arc_delay: &ArcDelays,
    grain: usize,
    job: &Job,
) -> Result<(), Diagnostic> {
    backward_many(
        graph,
        &mut [BwdJob::new(step, init, vals, arc_delay)],
        grain,
        job,
    )
}

/// The backward pass of several scenarios in one pass over the levels: per level, the
/// scenarios run in parallel, and inside each the slots of the level run in parallel. Each
/// scenario gives what [`backward`] gives on it alone, at any thread count: a scenario writes
/// only its own `required` array. Scratch: one owner array per scenario (4 bytes per slot).
///
/// # Errors
/// `KRN0002` or `KRN0003` from the job.
pub fn backward_many(
    graph: &Graph,
    jobs: &mut [BwdJob<'_>],
    grain: usize,
    job: &Job,
) -> Result<(), Diagnostic> {
    for j in jobs.iter_mut() {
        for row in j.init {
            for (slot, arr) in row {
                for el in El::ALL {
                    for rf in Rf::ALL {
                        merge_req(
                            el,
                            &mut j.vals.required[Values::time_ix(*slot, el, rf)],
                            arr[el.idx()][rf.idx()],
                        );
                    }
                }
            }
        }
        j.owner = slot_vertex(j.vals, graph.vertices());
    }
    for l in (0..graph.levels()).rev() {
        let verts = graph.level_verts(l);
        job.charge((verts.len() * jobs.len()) as u64)?;
        // The forward pass laid out the slots of a level in the order it ran them, after
        // those of the levels below.
        let (Some(&first), Some(&last)) = (verts.first(), verts.last()) else {
            continue;
        };
        for_chunks_mut(jobs, 1, |_, chunk| {
            for j in chunk {
                level_required(graph, j, first as usize, last as usize, grain);
            }
        });
    }
    Ok(())
}

/// The required times of the slots of the level whose first and last vertices are `first` and
/// `last`, for one scenario.
fn level_required(graph: &Graph, j: &mut BwdJob<'_>, first: usize, last: usize, grain: usize) {
    let vals = &mut *j.vals;
    let lo = vals.tag_lo[first] as usize;
    let hi = vals.tag_hi[last] as usize;
    if lo == hi {
        return;
    }
    let (head, tail) = vals.required.split_at_mut(hi * 4);
    let level = &mut head[lo * 4..];
    let ix = SlotIndex {
        lo: &vals.tag_lo,
        hi: &vals.tag_hi,
        tags: &vals.tag_slots,
    };
    let slot_tags = ix.tags;
    let tail: &[f64] = tail;
    let (step, arc_delay, owner) = (j.step, j.arc_delay, &j.owner);
    for_chunks_mut(level, grain.saturating_mul(4), |start, chunk| {
        for (k, cell) in chunk.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let slot = lo + start / 4 + k;
            let u = owner[slot] as usize;
            fanout_required(
                graph,
                step,
                ix,
                arc_delay,
                u,
                slot_tags[slot],
                |i| tail[i - hi * 4],
                cell,
            );
        }
    });
}

/// Merges into `cell` (`[el * 2 + rf]`) the required times that the fan-out of vertex `u` gives
/// tag `tag`: the required time of the tag the path has at the end of each fan-out arc minus
/// the delay of the arc, in fan-out order. `req(i)` reads the required array at index `i`, which lies in a
/// higher level than `u`.
#[allow(clippy::too_many_arguments, reason = "the arrays of one scenario")]
pub(crate) fn fanout_required(
    graph: &Graph,
    step: Stepper<'_>,
    ix: SlotIndex<'_>,
    arc_delay: &ArcDelays,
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
        // The tag of the path at the sink depends on the edge there (`-rise_through`).
        let sv_of = |rf: Rf| step.at(tag, v, rf).and_then(|t| find_slot(ix, v, t));
        let svs = Rf::ALL.map(sv_of);
        if svs.iter().all(Option::is_none) {
            continue;
        }
        let d = &arc_delay.get(ai);
        for el in El::ALL {
            for in_rf in Rf::ALL {
                for out_rf in Rf::ALL {
                    let Some(sv) = svs[out_rf.idx()] else {
                        continue;
                    };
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
