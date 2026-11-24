//! The trees of `cts.build` balanced across clock gates, and placed where their buffers land.
//!
//! A gate input that the tree above leaves early by less than a delay stage cannot be padded
//! there; the tree below the gate takes the difference as a floor for all its sinks
//! (`sc_cts::tune_to`, the slow-down slack of each point \[@contango11, Section III-B\]). The
//! trees are taken from the root trees down, the trees of one depth in parallel, one task per
//! tree; the result is the same at any thread count.
//!
//! After the commit each buffer of a tree is moved to the point where it landed (`snap`), so
//! the model figures of the build are those of the legal places.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_ctree::{Adopted, Obj, Role};
use sc_cts::{BuildLimits, NodeKind, evaluate, node_times, tune_to};
use sc_kernel::Job;

use super::build::Cells;
use super::commit::Made;

/// Per tree of `made`: the tree above it and the index of its gate input there.
fn parents(a: &Adopted, made: &[Made]) -> Vec<Option<(usize, usize)>> {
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
fn latencies(x: &Made, cells: &Cells) -> Vec<f64> {
    let t = node_times(&x.built, &x.sinks, &cells.model);
    let mut lat = vec![f64::NAN; x.sinks.len()];
    for (i, v) in x.built.nodes.iter().enumerate() {
        if let NodeKind::Sink(s) = v.kind {
            let s = s as usize;
            lat[s] = t.arrival[i] + x.sinks[s].offset_ps;
        }
    }
    lat
}

/// The largest finite value of `v`.
fn latest(v: &[f64]) -> f64 {
    v.iter()
        .filter(|x| x.is_finite())
        .fold(f64::NEG_INFINITY, |a, &b| a.max(b))
}

/// The trees of `made` balanced across gates on the model, from the root trees down: a tree
/// below a gate input that is early in the tree above (after that tree is tuned) is padded by
/// the difference, so a gate input that cannot take a part of a delay stage is made up below
/// its gate. The trees of one depth are tuned in parallel, one task per tree.
///
/// # Errors
/// `KRN0002` and `KRN0003` from the job.
pub(super) fn balance(
    a: &Adopted,
    made: &[Made],
    cells: &Cells,
    lim: &BuildLimits,
    job: &Job,
) -> Result<Vec<Made>, Diagnostic> {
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
    let mut next: Vec<Option<Made>> = (0..n).map(|_| None).collect();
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
                let lp = latencies(p, cells);
                let early = latest(&lp) - lp[s];
                if early.is_finite() && early > 0.0 {
                    latest(&latencies(&made[k], cells)) + early
                } else {
                    f64::NEG_INFINITY
                }
            })
            .collect();
        let tuned = sc_kernel::try_map(&ids, |j, &k| {
            let x = &made[k];
            let mut b = x.built.clone();
            tune_to(
                &mut b,
                &x.sinks,
                &[],
                floors[j],
                &cells.model,
                lim,
                sc_cts::tune::MODEL_ROUNDS,
                job,
            )?;
            let ev = evaluate(&b, &x.sinks, &cells.model, lim.max_slew_ps);
            Ok(Made {
                tree: x.tree,
                built: b,
                ev,
                sinks: x.sinks.clone(),
                objs: x.objs.clone(),
            })
        })?;
        for (&k, t) in ids.iter().zip(tuned) {
            next[k] = Some(t);
        }
    }
    Ok(next.into_iter().flatten().collect())
}

/// The trees of `made` with each buffer at the place where the commit `landed` it, so the
/// figures of the build are those of the legal places. The wire of a moved node and of its
/// children is the rectilinear distance plus the planned detour.
pub(super) fn snap(
    made: &mut [Made],
    landed: &super::cmd::Landed,
    cells: &Cells,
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
        x.ev = evaluate(&x.built, &x.sinks, &cells.model, lim.max_slew_ps);
    }
}
