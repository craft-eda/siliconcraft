//! The trees of `cts.build` balanced across clock gates, and placed where their buffers land.
//!
//! A gate input is planned at one input slew (that of a delay stage); one that a cluster drives
//! sees the cluster's slew, and the gate and the tree below it are later by the change that
//! the Liberty tables give for it (`Made::curves`, read at the slew the input has as the tree
//! is, in every round of the tuning). The clock is one hierarchy of ranges. A built tree below
//! a gate input is one sink of the tree above, ending where the gate input says (its offset)
//! plus how much later the tree below, as tuned, ends than that (`later`). Every tree has its
//! target: the latest arrival of its own sinks, and below an early gate input, the latest
//! arrival of the tree above less the arrival of that input, as a floor for all of its sinks
//! (`sc_cts::tune_to`, the slow-down slack of each point \[@contango11, Section III-B\]; the
//! range of a gate input is `[need, allow]`, `need` the delay the tree above leaves to it and
//! `allow` its slack there, and a pad never passes it, so the latest arrival never moves up
//! \[@chen96, pp. 231-232\]).
//!
//! Up, the deepest trees first, each tree is tuned to its own zero skew: the probe of its range.
//! The tree above reads where it ends (`later`). Down, from the root trees, each tree is tuned
//! once from its built state to its probed latest plus what the tree above leaves it (`need`).
//! The trees of one depth are tuned in parallel, one task per tree; the result is the same at
//! any thread count. Each tree reports what is left ([`Residual`]).
//!
//! After the commit each buffer of a tree, and each sink the placement moved, is put at the
//! point where it landed (`snap`), so the model figures of the build are those of the legal
//! places.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use sc_ctree::{Adopted, Obj, Role};
use sc_cts::{
    BuildLimits, Corr, DelayModel, NodeKind, evaluate, node_times, sink_latencies, tune_to,
};

use super::commit::Made;

/// Per tree of `made`: the tree above it and the index of its gate input there.
pub(super) fn parents(a: &Adopted, made: &[Made]) -> Vec<Option<(usize, usize)>> {
    let trees = a.record.trees();
    let below: BTreeMap<u32, usize> = made
        .iter()
        .enumerate()
        .filter_map(|(k, m)| trees[m.tree].meta().parent_gate.map(|g| (g, k)))
        .collect();
    let mut parent = vec![None; made.len()];
    for (pk, m) in made.iter().enumerate() {
        for (s, (o, r)) in m.objs.iter().enumerate() {
            if let (Role::Gate, Obj::Pin(p)) = (r, o)
                && let Some(&c) = below.get(&p.raw())
            {
                parent[c] = Some((pk, s));
            }
        }
    }
    parent
}

/// The latency of each sink of `x` with the change its gate input slews give the trees below
/// them and `extra` (per sink, may be empty): the model's, with the offset, NaN for a sink
/// not reached.
fn corrected(x: &Made, extra: &[f64], model: &dyn DelayModel) -> Vec<f64> {
    let t = node_times(&x.built, &x.sinks, model);
    sink_latencies(
        &x.built,
        &x.sinks,
        &Corr {
            fixed: extra,
            curves: &x.curves,
        },
        &t,
    )
}

/// The largest finite value of `v`.
fn latest(v: &[f64]) -> f64 {
    v.iter()
        .filter(|x| x.is_finite())
        .fold(f64::NEG_INFINITY, |a, &b| a.max(b))
}

/// A tree as tuned, with its latencies (its `later` included) and the
/// goal its tuning aimed at: its latest latency, or the floor if that is above.
struct Settled {
    tree: Made,
    lat: Vec<f64>,
    goal: f64,
    out: sc_cts::TuneOut,
}

/// What the balance left of one tree. `need_ps` is the delay the tree above leaves to its gate
/// input (0 for a tree with no tree above or none left), `achieved_ps` how much later than the
/// tree above assumed the tree ended. `residual_ps` is the slack that the tuning left at the
/// sink furthest below its target and `resolution_ps` the finest knob of the tree: a residual
/// within the resolution is below it, a larger one is in a gap where no knob below reaches.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[allow(
    clippy::struct_field_names,
    reason = "the fields are the names of the output columns, with their unit"
)]
pub(super) struct Residual {
    pub need_ps: f64,
    pub achieved_ps: f64,
    pub residual_ps: f64,
    pub resolution_ps: f64,
}

impl Residual {
    /// The achieved part less the need: below 0 the tree stays early, above 0 it is late.
    pub(super) fn miss_ps(self) -> f64 {
        self.achieved_ps - self.need_ps
    }

    /// Whether the residual is more than the resolution: there is a gap that no knob below the
    /// tree's points reaches.
    pub(super) fn in_gap(self) -> bool {
        self.residual_ps > self.resolution_ps
    }
}

/// The tree `x` tuned from `start` against the corrections of its gate inputs (`later` and the
/// curves) and the floor `floor` (none: its own latest), with its latencies and goal.
#[allow(
    clippy::too_many_arguments,
    reason = "the tree, its start and the model"
)]
fn tune_one(
    x: &Made,
    start: &sc_cts::Built,
    later: &[f64],
    floor: f64,
    model: &dyn DelayModel,
    lim: &BuildLimits,
    sites: Option<&dyn sc_cts::tune::Sites>,
    job: &Job,
) -> Result<Settled, Diagnostic> {
    let corr = Corr {
        fixed: later,
        curves: &x.curves,
    };
    let targets = if floor.is_finite() {
        vec![floor; x.sinks.len()]
    } else {
        Vec::new()
    };
    let mut b = start.clone();
    let out = tune_to(
        &mut b,
        &x.sinks,
        &corr,
        &targets,
        model,
        lim,
        sc_cts::tune::Rule::Resolution,
        sc_cts::tune::MODEL_ROUNDS,
        sites,
        job,
    )?;
    let ev = evaluate(&b, &x.sinks, model, lim.max_slew_ps);
    let t = node_times(&b, &x.sinks, model);
    let lat = sink_latencies(&b, &x.sinks, &corr, &t);
    let goal = latest(&lat).max(floor);
    let tree = Made {
        tree: x.tree,
        built: b,
        ev,
        sinks: x.sinks.clone(),
        objs: x.objs.clone(),
        curves: x.curves.clone(),
        gate_cell: x.gate_cell,
        site: None,
    };
    Ok(Settled {
        tree,
        lat,
        goal,
        out,
    })
}

/// The trees of `made` balanced across gates on the model (see the module). Gives the trees as
/// tuned and what each left.
///
/// Up, the deepest trees first: each tree is tuned to its own zero skew, the probe of its
/// range. The latest of the tuned tree, less the offset of its gate input, is how much later
/// than the offset the tree below ends (`later`, read by the tree above). Down, from the root
/// trees: the tree above is final, its gate input has `need`, the part of its latest that the
/// tree above could not pad (below the resolution of its knobs, or with no knob), and the tree
/// below is tuned again from its built state, once, to its probed latest plus `need`.
///
/// # Errors
/// `KRN0002` and `KRN0003` from the job.
pub(super) fn balance(
    a: &Adopted,
    made: &[Made],
    model: &dyn DelayModel,
    lim: &BuildLimits,
    sites: Option<&dyn sc_cts::tune::Sites>,
    job: &Job,
) -> Result<(Vec<Made>, Vec<Residual>), Diagnostic> {
    let parent = parents(a, made);
    let n = made.len();
    let mut depth = vec![0usize; n];
    for k in 0..n {
        let mut p = parent[k];
        let mut d = 0;
        while let Some((pk, _)) = p {
            d += 1;
            if d > n {
                break;
            }
            p = parent[pk];
        }
        depth[k] = d;
    }
    let deepest = depth.iter().copied().max().unwrap_or(0);
    let at_depth =
        |d: usize| -> Vec<usize> { (0..n).filter(|&k| depth[k] == d).collect::<Vec<usize>>() };
    // Per tree and gate input, how much later than its offset says the tree below ends.
    let mut later: Vec<Vec<f64>> = made.iter().map(|x| vec![0.0; x.sinks.len()]).collect();
    let mut probe: Vec<Option<Settled>> = (0..n).map(|_| None).collect();
    for d in (0..=deepest).rev() {
        let ids = at_depth(d);
        let tuned = craft_kernel::try_map(&ids, |_, &k| {
            tune_one(
                &made[k],
                &made[k].built,
                &later[k],
                f64::NEG_INFINITY,
                model,
                lim,
                sites,
                job,
            )
        })?;
        for (&k, s) in ids.iter().zip(tuned) {
            if let Some((pk, g)) = parent[k] {
                let ended = latest(&s.lat) - made[pk].sinks[g].offset_ps;
                if ended.is_finite() {
                    later[pk][g] = ended;
                }
            }
            probe[k] = Some(s);
        }
    }
    let probe: Vec<Settled> = probe.into_iter().flatten().collect();
    let mut fin: Vec<Option<Settled>> = (0..n).map(|_| None).collect();
    let mut left = vec![Residual::default(); n];
    for d in 0..=deepest {
        let ids = at_depth(d);
        // What the tree above leaves to each tree of this depth.
        let need: Vec<f64> = ids
            .iter()
            .map(|&k| {
                let Some((pk, s)) = parent[k] else {
                    return 0.0;
                };
                let Some(p) = fin[pk].as_ref() else {
                    return 0.0;
                };
                (p.goal - p.lat[s]).max(0.0)
            })
            .collect();
        let tuned = craft_kernel::try_map(&ids, |j, &k| {
            let own = latest(&probe[k].lat);
            let floor = if need[j] > 0.0 {
                own + need[j]
            } else {
                f64::NEG_INFINITY
            };
            tune_one(
                &made[k],
                &made[k].built,
                &later[k],
                floor,
                model,
                lim,
                sites,
                job,
            )
        })?;
        for ((&k, s), &e) in ids.iter().zip(tuned).zip(&need) {
            left[k] = Residual {
                need_ps: e,
                achieved_ps: if e > 0.0 {
                    latest(&s.lat) - latest(&probe[k].lat)
                } else {
                    0.0
                },
                residual_ps: s.out.residual_ps,
                resolution_ps: s.out.resolution_ps,
            };
            fin[k] = Some(s);
        }
    }
    let trees = fin.into_iter().flatten().map(|s| s.tree).collect();
    Ok((trees, left))
}

/// The latency of each sink of each tree from its root pin under the model, with its offset
/// and the change its gate input slew gives the tree below it; one task per tree.
pub(super) fn local(made: &[Made], model: &dyn DelayModel) -> Vec<Vec<f64>> {
    craft_kernel::map_range(made.len(), |k| {
        let x = &made[k];
        corrected(x, &vec![0.0; x.sinks.len()], model)
    })
}

/// The latency of every sink that is not a gate input from the clock source of its tree,
/// through the gates above it, from the latencies of [`local`]: a tree below a gate input
/// starts where the tree above reaches that input, less the offset of the input. `shift`
/// adds a time per tree to its sinks and to every tree below it. Serial over the trees in
/// depth order (each needs the start of the tree above); linear in the sinks.
pub(super) fn global(
    made: &[Made],
    parent: &[Option<(usize, usize)>],
    lat: &[Vec<f64>],
    shift: &[f64],
) -> Vec<f64> {
    let start = starts(made, parent, lat, shift);
    let mut out = Vec::new();
    for (k, &s0) in start.iter().enumerate() {
        for (l, s) in lat[k].iter().zip(&made[k].sinks) {
            if !s.direct && (s0 + l).is_finite() {
                out.push(s0 + l);
            }
        }
    }
    out
}

/// The time from the clock source of each tree's top tree to its root pin's driver input, as
/// [`global`] counts it.
pub(super) fn starts(
    made: &[Made],
    parent: &[Option<(usize, usize)>],
    lat: &[Vec<f64>],
    shift: &[f64],
) -> Vec<f64> {
    let n = made.len();
    let mut start: Vec<Option<f64>> = vec![None; n];
    (0..n)
        .map(|k| start_of(k, made, parent, lat, shift, &mut start, n))
        .collect()
}

/// The start of tree `k` for [`global`]: the start of the tree above plus the latency of the
/// gate input there less its offset, plus the shift of `k`; each tree resolved once. `guard`
/// bounds the walk up (a record has no cycle).
fn start_of(
    k: usize,
    made: &[Made],
    parent: &[Option<(usize, usize)>],
    lat: &[Vec<f64>],
    shift: &[f64],
    start: &mut [Option<f64>],
    guard: usize,
) -> f64 {
    if let Some(v) = start[k] {
        return v;
    }
    let up = match parent[k] {
        Some((p, s)) if guard > 0 => {
            start_of(p, made, parent, lat, shift, start, guard - 1) + lat[p][s]
                - made[p].sinks[s].offset_ps
        }
        _ => 0.0,
    };
    let v = up + shift[k];
    start[k] = Some(v);
    v
}

/// The largest less the smallest of `v`; 0 for none.
pub(super) fn spread(v: &[f64]) -> f64 {
    let lo = v.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if lo.is_finite() && hi.is_finite() {
        hi - lo
    } else {
        0.0
    }
}

/// The stage of the root pin of `x` (for a tree below a gate: the gate and the net it drives,
/// the stem to the first buffers): its planned wire in database units and the latest arrival
/// at its leaves under the model, in ps from the root pin's driver input.
#[allow(clippy::many_single_char_names, reason = "a tree walk")]
pub(super) fn root_stage(x: &Made, model: &dyn DelayModel) -> (i64, f64) {
    let b = &x.built;
    let n = b.nodes.len();
    if n == 0 {
        return (0, 0.0);
    }
    let t = node_times(b, &x.sinks, model);
    // Whether each node is in the stage the root drives (no buffer between it and the root).
    let mut on = vec![false; n];
    on[0] = true;
    let (mut wire, mut at) = (0i64, 0.0f64);
    for i in 1..n {
        let v = &b.nodes[i];
        let p = v.parent as usize;
        if p < n && on[p] {
            wire += v.wire_dbu;
            match v.kind {
                NodeKind::Buffer(_) | NodeKind::Sink(_) => at = at.max(t.arrival[i]),
                NodeKind::Root | NodeKind::Steiner => on[i] = true,
            }
        }
    }
    (wire, at)
}

/// Takes a site for the buffer each gate drives alone, tree by tree in record order: the free
/// site nearest the point the balance left it at (the site it was timed on, unless the buffer
/// of another tree took it first), so no two of them share a site. A site whose stem breaks the
/// share of the slew limit in the gate's stage (`sc_cts::tune::gate_stage_fits`) is passed by
/// for the nearest free site on the way back toward the gate that keeps it. A buffer that moves
/// is timed again. Serial: a few searches of the free sites per gate, edit-sized next to the
/// build.
pub(super) fn take_sites(
    made: &mut [Made],
    sites: &mut super::sites::Sites<'_>,
    model: &dyn DelayModel,
    lim: &BuildLimits,
) {
    for x in made.iter_mut() {
        let Some(i) = sc_cts::tune::gate_root_buffer(&x.built) else {
            continue;
        };
        let NodeKind::Buffer(c) = x.built.nodes[i].kind else {
            continue;
        };
        let root = x.built.nodes[0].at;
        let want = x.built.nodes[i].at;
        // The planned point, then points back toward the gate, until a free site keeps the
        // gate's stage within the limit.
        let found = (0..=BACK_STEPS).find_map(|k| {
            let at = toward(want, root, k);
            let s = sites.place(c, at)?;
            sc_cts::tune::gate_stage_fits(&x.built, i, s.pin, model, lim).then_some(s)
        });
        let Some(s) = found else {
            continue;
        };
        if !sites.take(c, s) {
            continue;
        }
        if s.pin != x.built.nodes[i].at {
            sc_cts::tune::move_node(&mut x.built, i, s.pin);
            x.ev = evaluate(&x.built, &x.sinks, model, lim.max_slew_ps);
        }
        x.site = Some((i, s));
    }
}

/// The steps from a planned point back to the gate in which [`take_sites`] looks for a site
/// that keeps the gate's stage within the limit; the bound of a loop.
const BACK_STEPS: i64 = 32;

/// The point `k` steps of [`BACK_STEPS`] from `from` toward `to`, rounded toward `from`.
fn toward(
    from: craft_core::geom::Point,
    to: craft_core::geom::Point,
    k: i64,
) -> craft_core::geom::Point {
    let f = |a: i32, b: i32| -> i32 {
        let d = i64::from(b) - i64::from(a);
        i32::try_from(i64::from(a) + d * k / BACK_STEPS).unwrap_or(a)
    };
    craft_core::geom::Point {
        x: f(from.x, to.x),
        y: f(from.y, to.y),
    }
}

/// The trees of `made` with each buffer and sink at the place where the commit `landed` it, so
/// the figures of the build are those of the legal places. The wire of a moved node and of its
/// children is the rectilinear distance plus the planned detour.
pub(super) fn snap(
    made: &mut [Made],
    landed: &super::cmd::Landed,
    model: &dyn DelayModel,
    lim: &BuildLimits,
) {
    for (x, l) in made.iter_mut().zip(landed) {
        let n = x.built.nodes.len();
        let mut moved = vec![false; n];
        for &(i, at) in l {
            if i < n && x.built.nodes[i].at != at {
                x.built.nodes[i].at = at;
                moved[i] = true;
            }
        }
        if !moved.iter().any(|&m| m) {
            continue;
        }
        for i in 1..n {
            let p = x.built.nodes[i].parent as usize;
            if moved[i] || moved[p] {
                let pa = x.built.nodes[p].at;
                let v = &mut x.built.nodes[i];
                v.wire_dbu = craft_core::geom::manhattan(pa, v.at) + v.detour_dbu;
            }
        }
        x.ev = evaluate(&x.built, &x.sinks, model, lim.max_slew_ps);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The residual of a tree is below the resolution of its knobs or in a gap with no knob
    /// below; a miss is what the tree achieved less what the tree above left to it.
    #[test]
    fn a_residual_is_below_the_resolution_or_in_a_gap() {
        let r = |residual_ps, resolution_ps| Residual {
            need_ps: 60.0,
            achieved_ps: 57.5,
            residual_ps,
            resolution_ps,
        };
        assert!(!r(0.3, 0.37).in_gap());
        assert!(!r(0.37, 0.37).in_gap());
        assert!(r(0.38, 0.37).in_gap());
        assert!(r(80.0, 0.04).in_gap());
        assert!((r(0.0, 0.0).miss_ps() + 2.5).abs() < 1e-12);
        assert!(!Residual::default().in_gap());
    }

    /// The latest of a list leaves out NaN (a sink the tree does not reach) and is the lowest
    /// number for none.
    #[test]
    fn the_latest_leaves_out_a_sink_not_reached() {
        assert_eq!(latest(&[1.0, f64::NAN, 3.0, 2.0]), 3.0);
        assert_eq!(latest(&[f64::NAN]), f64::NEG_INFINITY);
        assert_eq!(latest(&[]), f64::NEG_INFINITY);
    }
}
