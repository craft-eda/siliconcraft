//! The prototyping macro placer, of the Re2MaP family: recursive mixed-size prototyping,
//! angle-based placement on an ellipse and packing tree based relocation to the corners
//! (Shi et al., Re2MaP, arXiv 2511.08054; its conference version ReMaP, DAC 2025).
//!
//! 1. Macro groups and cell clusters, once: one level of clusters from the logical hierarchy
//!    and the macros of one master in one cluster as a group, the clustering of the placer
//!    `hier` ([`crate::hier::cluster`]); Re2MaP groups the macros by the hierarchy and the
//!    footprint the same way (section II-A1) and clusters the cells with its own method. With the
//!    knob `split_groups` (on by default, measured) a group above the maximum macro count of a
//!    cluster is split into equal parts in name order (`split_group`), after the bipartition
//!    of a large cluster in Hier-RTLMP.
//! 2. The connection matrix, once ([`conn`]): the direct connections of each macro to every
//!    macro and cell cluster.
//! 3. Rounds, until every macro is placed (Re2MaP Algorithm 1 and section II-B):
//!    - the mixed-size prototype ([`sc_place::mixed::prototype`], our mGP) of the cells and
//!      the macros left, with the macros placed in earlier rounds fixed, at a target density
//!      that falls from `density_init` to `density_finish` over `rounds` rounds; the first
//!      round starts from the centre, or with `start = current` from the positions of the
//!      design (a mixed-size placement made before), a later one from the positions of the
//!      prototype before (ours: the paper runs a new placement each round and does not say
//!      from where);
//!    - the centroid of each cell cluster from the prototype;
//!    - ABPlace ([`abplace`]) of the macros left on an ellipse whose semi-axes fall from
//!      `beta_init` to `beta_finish` of the half core sides over `rounds` rounds;
//!    - relocation ([`relocate`]) of groups into the four corner trees until at least the
//!      ceiling of the macros over `rounds` are placed in this round.
//!
//! The same result at any thread count: the prototype is the solver's, the connection matrix
//! is integer counts summed per chunk, the cluster centroids are summed in fixed chunks in
//! chunk order, ABPlace is serial, and every search task has its own random stream
//! ([`relocate::key`]) with results taken in slot or child order. Work is charged before
//! every batch of the search; the prototype charges its own iterations.

#![allow(
    clippy::doc_markdown,
    reason = "the names of the papers and their steps (Re2MaP, ReMaP, ABPlace) are prose"
)]

pub mod abplace;
pub mod btree;
pub mod conn;
pub mod knobs;
pub mod relocate;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use craft_kernel::Env;
use sc_place::ObjSrc;
use sc_place::gp::Init;

use crate::codes;
use crate::hier::cluster;
use crate::problem::{NONE, Outcome, Placement, Placer, Problem};

pub use knobs::{MacroRe2mapKnobs, Settings};

/// Objects per task of the centroid pass.
const CHUNK: usize = 8192;

/// The prototyping placer with its settings.
#[derive(Clone, Copy, Debug, Default)]
pub struct Re2mapPlacer {
    /// The settings.
    pub settings: Settings,
}

#[allow(clippy::cast_precision_loss, reason = "a length for a message")]
fn um(p: &Problem, v: i64) -> f64 {
    v as f64 / f64::from(p.dbu_per_um)
}

/// `from` scaled towards `to` by the share `k / rounds` on a log scale: `from (to /
/// from)^(min(k, rounds) / rounds)`.
#[allow(clippy::cast_precision_loss, reason = "round counts")]
fn schedule(from: f64, to: f64, k: usize, rounds: usize) -> f64 {
    let t = k.min(rounds) as f64 / rounds.max(1) as f64;
    from * libm::pow(to / from, t)
}

/// The share of the I/O pins in each quarter of the core: bottom left, bottom right, top
/// left, top right; all 0 without a pin.
#[allow(clippy::cast_precision_loss, reason = "counts as shares")]
fn io_shares(p: &Problem) -> [f64; 4] {
    let o = p.outline;
    let cx2 = i64::from(o.lo.x) + i64::from(o.hi.x);
    let cy2 = i64::from(o.lo.y) + i64::from(o.hi.y);
    let objs = &p.model.objs;
    let mut n = [0_u64; 4];
    for k in 0..objs.len() {
        if !matches!(objs.src[k], ObjSrc::Port(_)) {
            continue;
        }
        let Some(&s) = p.model.obj_pins.row(k).first() else {
            continue;
        };
        let c2 = p.model.pin_off2(k, s as usize, objs.orient[k]);
        let x2 = i64::from(objs.at[k].x) * 2 + c2[0];
        let y2 = i64::from(objs.at[k].y) * 2 + c2[1];
        let q = usize::from(x2 >= cx2) + 2 * usize::from(y2 >= cy2);
        n[q] += 1;
    }
    let all: u64 = n.iter().sum();
    if all == 0 {
        return [0.0; 4];
    }
    n.map(|v| v as f64 / all as f64)
}

/// The centroid of each of `k` clusters from the positions `x`, `y` (lower-left) of the
/// objects, in DBU; a cluster without an object takes the core centre.
#[allow(clippy::cast_precision_loss, reason = "counts and positions as floats")]
fn centroids(
    p: &Problem,
    obj_cluster: &[u32],
    k: usize,
    x: &[f64],
    y: &[f64],
) -> Result<Vec<[f64; 2]>, Diagnostic> {
    let objs = &p.model.objs;
    let chunks: Vec<usize> = (0..objs.len().div_ceil(CHUNK)).collect();
    let parts = craft_kernel::try_map(&chunks, |_, &c| {
        let mut s = vec![[0.0_f64, 0.0, 0.0]; k];
        for o in c * CHUNK..((c + 1) * CHUNK).min(objs.len()) {
            let cl = obj_cluster[o];
            if cl == NONE {
                continue;
            }
            let (w, h) = objs.size(o, objs.orient[o]);
            let e = &mut s[cl as usize];
            e[0] += x[o] + f64::from(w) / 2.0;
            e[1] += y[o] + f64::from(h) / 2.0;
            e[2] += 1.0;
        }
        Ok(s)
    })?;
    let o = p.outline;
    let centre = [
        f64::from(o.lo.x) / 2.0 + f64::from(o.hi.x) / 2.0,
        f64::from(o.lo.y) / 2.0 + f64::from(o.hi.y) / 2.0,
    ];
    let mut sum = vec![[0.0_f64, 0.0, 0.0]; k];
    for part in parts {
        for (a, b) in sum.iter_mut().zip(part) {
            a[0] += b[0];
            a[1] += b[1];
            a[2] += b[2];
        }
    }
    Ok(sum
        .into_iter()
        .map(|s| {
            if s[2] == 0.0 {
                centre
            } else {
                [s[0] / s[2], s[1] / s[2]]
            }
        })
        .collect())
}

/// The group `g` as consecutive parts of at most `max` macros, as equal in size as they can
/// be, in the problem order of the macros (the order of their names). Ours: Hier-RTLMP
/// bipartitions a leaf cluster above the cell threshold with a min-cut partitioner and does
/// not split by the macro count, because its macros are grouped apart (Algorithm 3, lines 4
/// and 5).
fn split_group(g: &[u32], max: usize) -> Vec<Vec<u32>> {
    let parts = g.len().div_ceil(max.max(1)).max(1);
    let (base, extra) = (g.len() / parts, g.len() % parts);
    let mut out = Vec::with_capacity(parts);
    let mut at = 0;
    for k in 0..parts {
        let n = base + usize::from(k < extra);
        out.push(g[at..at + n].to_vec());
        at += n;
    }
    out
}

/// One group waiting in a round: its macros, its preference for each corner and the corners
/// that took none of its packings.
struct Waiting {
    group: Vec<u32>,
    pref: [f64; 4],
    masked: [bool; 4],
}

impl Placer for Re2mapPlacer {
    fn name(&self) -> &'static str {
        "re2map"
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the steps of the placer in order, each in its own module"
    )]
    #[allow(clippy::cast_precision_loss, reason = "lengths in microns and metrics")]
    fn place(&self, p: &Problem, env: &Env) -> Result<Outcome, Diagnostic> {
        let s = &self.settings;
        let mut out = Outcome::default();
        let n = p.macros.len();
        if n == 0 {
            return Ok(out);
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the ratio is in the range of its knob"
        )]
        let cl = cluster::clusters(&p.scopes, &p.macros, s.coarsening_ratio.round() as u64);
        let conn = conn::build(p, &cl, s.large_net, &env.job)?;
        let a = conn.norm();
        let (core, frame, block) = relocate::blocks(p);
        let io = io_shares(p);
        let dbu = f64::from(p.dbu_per_um.max(1));
        let cc = [
            (core[0] + core[2]) as f64 / 2.0,
            (core[1] + core[3]) as f64 / 2.0,
        ];
        let (cw, ch) = ((core[2] - core[0]) as f64, (core[3] - core[1]) as f64);
        let n_min = n.div_ceil(s.rounds);

        let mut lay = relocate::Layout::new(n);
        let mut model = p.model.clone();
        let max_macros = if s.split_groups {
            usize::try_from(cl.thresholds[3]).unwrap_or(usize::MAX)
        } else {
            usize::MAX
        };
        let mut groups: Vec<Vec<u32>> = cl
            .groups
            .iter()
            .flat_map(|(g, _)| split_group(g, max_macros))
            .collect();
        let parts = groups.len();
        let mut prev: Option<(Vec<f64>, Vec<f64>)> = None;
        let mut round = 0_usize;
        let mut attempt_total = 0_usize;
        let mut proto_iters = 0_usize;
        let mut round_iters: Vec<usize> = Vec::new();
        let mut splits = 0_usize;
        let mut cost = 0.0_f64;
        while (0..n).any(|m| !lay.placed(m)) {
            // The prototype, with the macros placed so far fixed.
            for (m, mac) in p.macros.iter().enumerate() {
                if lay.placed(m) {
                    let o = mac.obj as usize;
                    let c = usize::from(lay.corner[m]);
                    let b = lay.body[m];
                    model.objs.movable[o] = false;
                    model.objs.at[o] = Point {
                        x: i32::try_from(b[0]).unwrap_or(i32::MAX),
                        y: i32::try_from(b[1]).unwrap_or(i32::MAX),
                    };
                    model.objs.orient[o] = block[m][c].orient;
                }
            }
            model.rows.segments = model.segments_with(&[]);
            let init = if let Some((x, y)) = &prev {
                for o in 0..model.objs.len() {
                    if model.objs.movable[o] {
                        model.objs.at[o] = Point {
                            x: craft_kernel::round_dbu(x[o]).unwrap_or(model.objs.at[o].x),
                            y: craft_kernel::round_dbu(y[o]).unwrap_or(model.objs.at[o].y),
                        };
                    }
                }
                Init::Current
            } else if s.start_current {
                Init::Current
            } else {
                Init::Center
            };
            let mut knobs = s.global;
            knobs.overflow_stop = s.overflow_stop;
            knobs.target_density = schedule(s.density[0], s.density[1], round, s.rounds);
            let mut child = Env {
                job: env.job.clone(),
                knobs: env.knobs.clone(),
                step: env.step.clone(),
                stream: env.stream.clone(),
                seed: env.seed,
                hermetic: env.hermetic,
                live: env.live.clone(),
                ..Env::default()
            };
            let r = sc_place::mixed::prototype(&model, init, &knobs, &mut child)?;
            let (diags, _) = child.events.take_sorted();
            out.notes.extend(diags.into_iter().map(|(_, _, d)| d));
            proto_iters += r.iters;
            round_iters.push(r.iters);
            let clusters = centroids(p, &conn.obj_cluster, cl.names.len(), &r.x, &r.y)?;

            // ABPlace of the macros left, in microns from the core centre.
            let left: Vec<usize> = (0..n).filter(|&m| !lay.placed(m)).collect();
            let centre_um: Vec<[f64; 2]> = (0..n)
                .map(|m| {
                    let (x, y) = if lay.placed(m) {
                        let b = lay.body[m];
                        ((b[0] + b[2]) as f64 / 2.0, (b[1] + b[3]) as f64 / 2.0)
                    } else {
                        let o = p.macros[m].obj as usize;
                        let (w, h) = model.objs.size(o, model.objs.orient[o]);
                        (r.x[o] + f64::from(w) / 2.0, r.y[o] + f64::from(h) / 2.0)
                    };
                    [(x - cc[0]) / dbu, (y - cc[1]) / dbu]
                })
                .collect();
            let size_um: Vec<[f64; 2]> = block
                .iter()
                .map(|b| {
                    let o = b[0].outer();
                    [o[0] as f64 / dbu, o[1] as f64 / dbu]
                })
                .collect();
            let clusters_um: Vec<[f64; 2]> = clusters
                .iter()
                .map(|c| [(c[0] - cc[0]) / dbu, (c[1] - cc[1]) / dbu])
                .collect();
            let beta = schedule(s.beta[0], s.beta[1], round, s.rounds);
            let ab = abplace::Problem {
                left: &left,
                centre: &centre_um,
                size: &size_um,
                clusters: &clusters_um,
                conn: &a,
                axes: [beta * cw / 2.0 / dbu, beta * ch / 2.0 / dbu],
                lambda: s.lambda,
                steps: s.angle_steps,
                step: s.angle_step,
            };
            let theta = ab.solve();
            let mut ellipse: Vec<[f64; 2]> = centre_um
                .iter()
                .map(|c| [c[0] * dbu + cc[0], c[1] * dbu + cc[1]])
                .collect();
            for (k, &m) in left.iter().enumerate() {
                let q = ab.point(theta[k]);
                ellipse[m] = [q[0] * dbu + cc[0], q[1] * dbu + cc[1]];
            }

            // Relocation of groups until at least `n_min` macros are placed in this round.
            let ctx = relocate::Ctx {
                p,
                core,
                frame,
                block: block.clone(),
                conn: &a,
                clusters: &clusters,
                ellipse: &ellipse,
                io,
                k: relocate::Knobs {
                    mutation_p: s.mutation_p,
                    evals_slot: s.evals_slot,
                    evals_total: s.evals_total,
                    population: s.population,
                    pref: s.pref,
                    cost: s.cost,
                },
            };
            let mut wait: Vec<Waiting> = groups
                .iter()
                .filter(|g| !lay.placed(g[0] as usize))
                .map(|g| Waiting {
                    group: g.clone(),
                    pref: ctx.preference(&lay, g),
                    masked: [false; 4],
                })
                .collect();
            let mut placed_round = 0;
            let mut attempt = 0;
            while placed_round < n_min && !wait.is_empty() {
                let mut pick: Option<(usize, usize)> = None;
                for (i, w) in wait.iter().enumerate() {
                    for j in 0..4 {
                        if w.masked[j] {
                            continue;
                        }
                        if pick.is_none_or(|(bi, bj)| w.pref[j] > wait[bi].pref[bj]) {
                            pick = Some((i, j));
                        }
                    }
                }
                let Some((i, j)) = pick else { break };
                let at = (round, attempt);
                let cands = ctx.try_assignment(&lay, &wait[i].group, j, at, env)?;
                attempt += 1;
                if cands.is_empty() {
                    wait[i].masked[j] = true;
                    if wait[i].masked.iter().all(|&m| m) {
                        let w = wait.remove(i);
                        if w.group.len() == 1 {
                            let m = w.group[0] as usize;
                            let o = block[m][0].outer();
                            let placed = (0..n).filter(|&q| lay.placed(q)).count();
                            return Err(Diagnostic::new(
                                codes::RE2MAP_NO_PLACE,
                                format!(
                                    "macro `{}` ({} by {} um with its keep-outs) finds no place in any corner of the core of {} by {} um next to the {placed} macros placed; levers: a lower utilisation or another aspect ratio in `floorplan.init`, a smaller `channel_um` or `halo_um`",
                                    p.macros[m].name,
                                    um(p, o[0]),
                                    um(p, o[1]),
                                    um(p, core[2] - core[0]),
                                    um(p, core[3] - core[1]),
                                ),
                            ));
                        }
                        splits += 1;
                        let singles: Vec<Vec<u32>> = w.group.iter().map(|&m| vec![m]).collect();
                        if let Some(at) = groups.iter().position(|g| *g == w.group) {
                            groups.splice(at..=at, singles.clone());
                        }
                        for g in singles {
                            wait.push(Waiting {
                                pref: ctx.preference(&lay, &g),
                                group: g,
                                masked: [false; 4],
                            });
                        }
                    }
                    continue;
                }
                let best = ctx.search(&lay, &wait[i].group, j, cands, at, env)?;
                ctx.apply(&mut lay, j, &best);
                cost += best.cost;
                let w = wait.remove(i);
                placed_round += w.group.len();
            }
            attempt_total += attempt;
            prev = Some((r.x, r.y));
            round += 1;
        }

        let placements: Vec<Placement> = (0..n)
            .map(|m| {
                let b = lay.body[m];
                let c = usize::from(lay.corner[m]);
                Placement {
                    at: Point {
                        x: i32::try_from(b[0]).unwrap_or(i32::MAX),
                        y: i32::try_from(b[1]).unwrap_or(i32::MAX),
                    },
                    orient: block[m].get(c).map_or(Orient::N, |b| b.orient),
                }
            })
            .collect();
        let per_corner: [usize; 4] =
            std::array::from_fn(|c| lay.corner.iter().filter(|&&k| usize::from(k) == c).count());
        out.notes.push(Diagnostic::new(
            codes::RE2MAP_RUN,
            format!(
                "{} macro groups ({parts} after the split of large groups) and {} cell clusters; {round} rounds, {proto_iters} prototype iterations ({round_iters:?} by round), {attempt_total} assignments tried, {splits} groups split into their macros; macros per corner (bottom left, bottom right, top left, top right) {per_corner:?}",
                cl.groups.len(),
                cl.names.len()
            ),
        ));
        out.stats.push(("groups", cl.groups.len() as f64));
        out.stats.push(("clusters", cl.names.len() as f64));
        out.stats.push(("rounds", round as f64));
        out.stats.push(("prototype_iters", proto_iters as f64));
        out.stats.push(("splits", splits as f64));
        out.stats.push(("cost", cost));
        out.placements = placements;
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 32 macros at a maximum of 15 are three parts of 11, 11 and 10 in order; a group at the
    /// maximum stays whole.
    #[test]
    fn a_group_above_the_maximum_splits_into_equal_parts_in_order() {
        let g: Vec<u32> = (0..32).collect();
        let parts = split_group(&g, 15);
        assert_eq!(parts.iter().map(Vec::len).collect::<Vec<_>>(), [11, 11, 10]);
        assert_eq!(parts.concat(), g);
        assert_eq!(split_group(&g[..15], 15), [g[..15].to_vec()]);
    }
}
