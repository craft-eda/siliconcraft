//! The trees of `cts.build` balanced across clock gates, and placed where their buffers land.
//!
//! A gate input is planned at one input slew (that of a delay stage); one that a cluster drives
//! sees the cluster's slew, and the gate and the tree below it are later by the change that
//! the Liberty tables give for it (`Made::curves`). Two passes over the trees: from the
//! deepest up, each tree is tuned against those changes and the trees below its gate inputs
//! as tuned, and tells the tree above how much later it is; then from the root trees down, a
//! gate input that the tree above leaves early (by less than a delay stage, which it cannot be
//! padded by there) makes the tree below take the difference as a floor for all its sinks
//! (`sc_cts::tune_to`, the slow-down slack of each point \[@contango11, Section III-B\]).
//! The trees of one depth are tuned in parallel, one task per tree; the result is the same at
//! any thread count.
//!
//! After the commit each buffer of a tree, and each sink the placement moved, is put at the
//! point where it landed (`snap`), so the model figures of the build are those of the legal
//! places.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_ctree::{Adopted, Obj, Role};
use sc_cts::{BuildLimits, DelayModel, NodeKind, evaluate, node_times, tune_to};
use sc_kernel::Job;

use super::commit::{Made, below_change};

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

/// The latency of each sink of `x` under the model (with its offset), NaN for a sink not
/// reached.
fn latencies(x: &Made, model: &dyn DelayModel) -> Vec<f64> {
    let t = node_times(&x.built, &x.sinks, model);
    let mut lat = vec![f64::NAN; x.sinks.len()];
    for (i, v) in x.built.nodes.iter().enumerate() {
        if let NodeKind::Sink(s) = v.kind {
            let s = s as usize;
            lat[s] = t.arrival[i] + x.sinks[s].offset_ps;
        }
    }
    lat
}

/// Per sink of `x`, the change of the latency below a gate input at the slew the input gets
/// under the model, against its offset ([`below_change`]); 0 for any other sink.
fn corrections(x: &Made, model: &dyn DelayModel) -> Vec<f64> {
    let mut corr = vec![0.0; x.sinks.len()];
    if x.curves.iter().all(Vec::is_empty) {
        return corr;
    }
    let t = node_times(&x.built, &x.sinks, model);
    for (i, v) in x.built.nodes.iter().enumerate() {
        if let NodeKind::Sink(s) = v.kind
            && let Some(c) = x.curves.get(s as usize)
        {
            corr[s as usize] = below_change(c, t.slew[i]);
        }
    }
    corr
}

/// The latency of each sink of `x` with the corrections of its gate inputs and `extra`.
fn corrected(x: &Made, extra: &[f64], model: &dyn DelayModel) -> Vec<f64> {
    let corr = corrections(x, model);
    latencies(x, model)
        .into_iter()
        .zip(corr)
        .zip(extra)
        .map(|((l, c), e)| l + c + e)
        .collect()
}

/// The largest finite value of `v`.
fn latest(v: &[f64]) -> f64 {
    v.iter()
        .filter(|x| x.is_finite())
        .fold(f64::NEG_INFINITY, |a, &b| a.max(b))
}

/// The trees of `made` balanced across gates on the model in the two passes of the module: up,
/// each tree tuned against the slews of its gate inputs and the trees below them; down, a tree
/// below a gate input that is early in the tree above is padded by the difference, so a gate
/// input that cannot take a part of a delay stage is made up below its gate. The trees of one
/// depth are tuned in parallel, one task per tree.
///
/// # Errors
/// `KRN0002` and `KRN0003` from the job.
#[allow(clippy::too_many_lines, reason = "the two passes of one balance")]
pub(super) fn balance(
    a: &Adopted,
    made: &[Made],
    model: &dyn DelayModel,
    lim: &BuildLimits,
    sites: Option<&dyn sc_cts::tune::Sites>,
    job: &Job,
) -> Result<(Vec<Made>, Vec<Floor>), Diagnostic> {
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
    // Per tree and sink, how much later the tree below a gate input is than its offset says
    // after that tree was tuned against its own gate inputs (pass 1); 0 for any other sink.
    let mut later: Vec<Vec<f64>> = made.iter().map(|x| vec![0.0; x.sinks.len()]).collect();
    let tune_one = |x: &Made, extra: &[f64], floor: f64| -> Result<Made, Diagnostic> {
        let mut b = x.built.clone();
        let corr: Vec<f64> = corrections(x, model)
            .into_iter()
            .zip(extra)
            .map(|(c, e)| c + e)
            .collect();
        // The target of every sink is the floor of the tree (zero skew below the gate input).
        let targets = if floor.is_finite() {
            vec![floor; x.sinks.len()]
        } else {
            Vec::new()
        };
        tune_to(
            &mut b,
            &x.sinks,
            &corr,
            &targets,
            model,
            lim,
            sc_cts::tune::MODEL_ROUNDS,
            sites,
            job,
        )?;
        let ev = evaluate(&b, &x.sinks, model, lim.max_slew_ps);
        Ok(Made {
            tree: x.tree,
            built: b,
            ev,
            sinks: x.sinks.clone(),
            objs: x.objs.clone(),
            curves: x.curves.clone(),
            gate_cell: x.gate_cell,
            site: None,
        })
    };
    // Pass 1, the deepest trees first: each tree is tuned against the slews its gate inputs
    // get and the trees below them as tuned, and tells the tree above how much later it is.
    let mut first: Vec<Option<Made>> = (0..n).map(|_| None).collect();
    for d in (0..=deepest).rev() {
        let ids: Vec<usize> = (0..n).filter(|&k| depth[k] == d).collect();
        let tuned = sc_kernel::try_map(&ids, |_, &k| {
            tune_one(&made[k], &later[k], f64::NEG_INFINITY)
        })?;
        for (&k, t) in ids.iter().zip(tuned) {
            if let Some((pk, s)) = parent[k] {
                let after = latest(&corrected(&t, &later[k], model));
                let before = made[k].ev.max_ps;
                if after.is_finite() && after > before {
                    later[pk][s] = after - before;
                }
            }
            first[k] = Some(t);
        }
    }
    let first: Vec<Made> = first.into_iter().flatten().collect();
    // Pass 2, from the root trees down: a tree below a gate input that is early in the tree
    // above takes the difference as its floor.
    let mut next: Vec<Option<Made>> = (0..n).map(|_| None).collect();
    let mut floor = vec![Floor::default(); n];
    for d in 0..=deepest {
        let ids: Vec<usize> = (0..n).filter(|&k| depth[k] == d).collect();
        // The floor of each tree: its latest latency plus how early its gate input is in the
        // tree above, as tuned.
        let floors: Vec<f64> = ids
            .iter()
            .map(|&k| {
                let Some((pk, s)) = parent[k] else {
                    return f64::NEG_INFINITY;
                };
                let Some(p) = next[pk].as_ref() else {
                    return f64::NEG_INFINITY;
                };
                let lp = corrected(p, &later[pk], model);
                let early = latest(&lp) - lp[s];
                if early.is_finite() && early > 0.0 {
                    latest(&corrected(&first[k], &later[k], model)) + early
                } else {
                    f64::NEG_INFINITY
                }
            })
            .collect();
        let tuned = sc_kernel::try_map(&ids, |j, &k| {
            let t = if floors[j].is_finite() {
                tune_one(&first[k], &later[k], floors[j])?
            } else {
                first[k].clone()
            };
            Ok(t)
        })?;
        for ((&k, t), &f) in ids.iter().zip(tuned).zip(&floors) {
            if f.is_finite() {
                let was = latest(&corrected(&first[k], &later[k], model));
                floor[k] = Floor {
                    need_ps: f - was,
                    achieved_ps: latest(&corrected(&t, &later[k], model)) - was,
                };
            }
            next[k] = Some(t);
        }
    }
    Ok((next.into_iter().flatten().collect(), floor))
}

/// The floor of one tree in the balance: how much later than its latest after the first pass
/// its gate input asks it to be (`need_ps`, 0 for a tree with no floor), and how much later
/// the tune made it (`achieved_ps`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Floor {
    pub need_ps: f64,
    pub achieved_ps: f64,
}

impl Floor {
    /// The achieved part less the need: below 0 the tree stays early, above 0 it is late.
    pub(super) fn miss_ps(self) -> f64 {
        self.achieved_ps - self.need_ps
    }
}

/// The latency of each sink of each tree from its root pin under the model, with its offset
/// and the change its gate input slew gives the tree below it; one task per tree.
pub(super) fn local(made: &[Made], model: &dyn DelayModel) -> Vec<Vec<f64>> {
    sc_kernel::map_range(made.len(), |k| {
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
fn toward(from: sc_core::geom::Point, to: sc_core::geom::Point, k: i64) -> sc_core::geom::Point {
    let f = |a: i32, b: i32| -> i32 {
        let d = i64::from(b) - i64::from(a);
        i32::try_from(i64::from(a) + d * k / BACK_STEPS).unwrap_or(a)
    };
    sc_core::geom::Point {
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
                v.wire_dbu = sc_cts::geom::manhattan(pa, v.at) + v.detour_dbu;
            }
        }
        x.ev = evaluate(&x.built, &x.sinks, model, lim.max_slew_ps);
    }
}
