//! The hierarchical macro placer, of the Hier-RTLMP family (Kahng, Varadarajan and Wang,
//! TCAD 2024), one level.
//!
//! 1. Clusters from the logical hierarchy ([`cluster`]): one soft block per cluster with
//!    standard cells, one hard block per master of the macros of a cluster ([`tile`]).
//! 2. Sequence pair annealing of all blocks inside the core ([`anneal`]): the moves and their
//!    probabilities of Hier-RTLMP section V, the cost of its Eq. 2 without the terms for
//!    guidance, blockages and notches (area, wirelength, outline, macro boundary). The soft
//!    blocks share the free area of the core less a dead space; the dead space is swept up
//!    from its step until a run fits (Hier-RTLMP section V and VII). Each value of the sweep
//!    runs `starts` annealing runs in parallel, each on its own random stream; the run kept is
//!    the one of least cost among those that fit, the lowest start on a tie, so the result is
//!    the same at any thread count.
//! 3. The macros of each tile are placed in its block, each tile is pushed to the nearest core
//!    edge when nothing stands between ([`finish`]), and each tile is mirrored as a whole
//!    where that lowers the wirelength of its nets with the real pins of the macros, one tile
//!    after the other.

pub mod anneal;
pub mod cluster;
pub mod finish;
pub mod knobs;
pub mod nets;
pub mod tile;

use craft_api::diag::Diagnostic;
use craft_kernel::{Env, TaskKey};

use crate::codes;
use crate::problem::{NONE, Outcome, Placer, Problem};

pub use knobs::{MacroHierKnobs, Settings};

/// The hierarchical placer with its settings.
#[derive(Clone, Copy, Debug, Default)]
pub struct HierPlacer {
    /// The settings.
    pub settings: Settings,
}

/// The task keys of the annealing runs start here; run `k` of sweep value `t` is
/// `RUN_KEY + t * starts + k`.
const RUN_KEY: u64 = 1 << 20;

#[allow(clippy::cast_precision_loss, reason = "a length for a message")]
fn um(p: &Problem, v: i64) -> f64 {
    v as f64 / f64::from(p.dbu_per_um)
}

#[allow(clippy::cast_precision_loss, reason = "an area for a message")]
fn um2(p: &Problem, v: i64) -> f64 {
    let d = f64::from(p.dbu_per_um);
    v as f64 / d / d
}

impl Placer for HierPlacer {
    fn name(&self) -> &'static str {
        "hier"
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the steps of the placer in order, each in its own module"
    )]
    fn place(&self, p: &Problem, env: &Env) -> Result<Outcome, Diagnostic> {
        let s = &self.settings;
        let mut out = Outcome::default();
        if p.macros.is_empty() {
            return Ok(out);
        }
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "the ratio is in the range of its knob"
        )]
        let cl = cluster::clusters(&p.scopes, &p.macros, s.coarsening_ratio.round() as u64);
        let o = p.outline;
        let limit = [
            i64::from(o.hi.x) - i64::from(o.lo.x),
            i64::from(o.hi.y) - i64::from(o.lo.y),
        ];

        // Hard blocks: the tilings of each group.
        let mut hard = Vec::with_capacity(cl.groups.len());
        let mut hard_area: i64 = 0;
        for (macros, _) in &cl.groups {
            let m = p.macros[macros[0] as usize].master;
            let count = u32::try_from(macros.len()).unwrap_or(u32::MAX);
            let shapes = tile::shapes(p, m, count, limit);
            if shapes.is_empty() {
                let ms = &p.masters[m as usize];
                return Err(Diagnostic::new(
                    codes::NO_FIT,
                    format!(
                        "the {count} macros of `{}` ({} by {} um) in one cluster have no tiling that fits the core of {} by {} um with their keep-outs (halo {} um, channel {} by {} um); levers: a lower utilisation or another aspect ratio in `floorplan.init`, a smaller `channel_um` or `halo_um`",
                        ms.name,
                        um(p, i64::from(ms.size.x)),
                        um(p, i64::from(ms.size.y)),
                        um(p, limit[0]),
                        um(p, limit[1]),
                        um(p, i64::from(p.halo)),
                        um(p, i64::from(p.channel[0])),
                        um(p, i64::from(p.channel[1]))
                    ),
                ));
            }
            hard_area += shapes.iter().map(|sh| sh.w * sh.h).min().unwrap_or(0);
            hard.push(shapes);
        }
        let blocked: i64 = p
            .obstacles
            .iter()
            .map(|b| {
                let w = (i64::from(b.hi.x.min(o.hi.x)) - i64::from(b.lo.x.max(o.lo.x))).max(0);
                let h = (i64::from(b.hi.y.min(o.hi.y)) - i64::from(b.lo.y.max(o.lo.y))).max(0);
                w * h
            })
            .sum();
        let avail = limit[0] * limit[1] - blocked - hard_area;
        if avail < 0 {
            return Err(Diagnostic::new(
                codes::NO_FIT,
                format!(
                    "the macro tiles with their keep-outs take {:.0} um2 and the obstacles {:.0} um2 of a core of {:.0} um2; levers: a lower utilisation or another aspect ratio in `floorplan.init`, a smaller `channel_um` or `halo_um`",
                    um2(p, hard_area),
                    um2(p, blocked),
                    um2(p, limit[0] * limit[1])
                ),
            ));
        }

        // Soft blocks: the clusters with standard cells.
        let mut soft_of = vec![NONE; cl.names.len()];
        let mut soft_cells: Vec<u64> = Vec::new();
        for (c, &(n, area)) in cl.cells.iter().enumerate() {
            if n > 0 {
                soft_of[c] = u32::try_from(soft_cells.len()).unwrap_or(NONE);
                soft_cells.push(area.max(1));
            }
        }
        let net = nets::bundle(p, &cl, &soft_of, s.large_net)?;

        // The sweep of the dead space.
        let steps = {
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "the step is at least 0.001, so at most 1000 values"
            )]
            let k = (1.0 / s.dead_space_step).ceil() as usize;
            k.max(1)
        };
        let total_cells: u64 = soft_cells.iter().sum();
        let mut best_fail: Option<(i64, i64)> = None;
        let work = (s.steps as u64) * (s.moves as u64 + 1);
        for t in 1..=steps {
            #[allow(clippy::cast_precision_loss, reason = "a share")]
            let dead = (t as f64 * s.dead_space_step).min(1.0);
            #[allow(clippy::cast_precision_loss, reason = "areas as floats for the shapes")]
            let soft_area: Vec<f64> = soft_cells
                .iter()
                .map(|&a| a as f64 / total_cells.max(1) as f64 * avail as f64 * (1.0 - dead))
                .collect();
            let model = anneal::Model::new(p, &cl, &hard, &soft_area, &net, s, limit);
            env.job.charge(work * s.starts as u64)?;
            let starts: Vec<usize> = (0..s.starts).collect();
            let runs = craft_kernel::try_map(&starts, |_, &k| {
                env.job.check()?;
                let key = RUN_KEY + ((t - 1) * s.starts + k) as u64;
                let mut rng = env.rng(TaskKey(key));
                Ok(model.run(&mut rng))
            })?;
            let mut chosen: Option<usize> = None;
            for (k, r) in runs.iter().enumerate() {
                if r.fits {
                    if chosen.is_none_or(|c| r.cost.total_cmp(&runs[c].cost).is_lt()) {
                        chosen = Some(k);
                    }
                } else {
                    let ex = r.excess;
                    if best_fail.is_none_or(|b| ex.0 + ex.1 < b.0 + b.1) {
                        best_fail = Some(ex);
                    }
                }
            }
            if let Some(k) = chosen {
                let run = &runs[k];
                let placements = finish::finish(p, &cl, &hard, &model, &net, run)?;
                out.notes.push(Diagnostic::new(
                    codes::HIER_RUN,
                    format!(
                        "{} clusters ({} with standard cells), {} macro tiles; thresholds {} to {} cells and {} to {} macros; dead space {dead:.2}, run {k} of {}, cost {:.4}",
                        cl.names.len(),
                        soft_cells.len(),
                        hard.len(),
                        cl.thresholds[0],
                        cl.thresholds[1],
                        cl.thresholds[2],
                        cl.thresholds[3],
                        s.starts,
                        run.cost
                    ),
                ));
                #[allow(clippy::cast_precision_loss, reason = "metrics")]
                {
                    out.stats.push(("clusters", cl.names.len() as f64));
                    out.stats.push(("tiles", hard.len() as f64));
                    out.stats.push(("dead_space", dead));
                    out.stats.push(("sweep_steps", t as f64));
                    out.stats.push(("cost", run.cost));
                }
                out.placements = placements;
                return Ok(out);
            }
        }
        let (ex, ey) = best_fail.unwrap_or((0, 0));
        Err(Diagnostic::new(
            codes::NO_FIT,
            format!(
                "no annealing run packed the {} macros in {} tiles with their keep-outs inside the core of {} by {} um; the best run left {} um of width and {} um of height outside; levers: a lower utilisation or another aspect ratio in `floorplan.init`, a smaller `channel_um` or `halo_um`",
                p.macros.len(),
                hard.len(),
                um(p, limit[0]),
                um(p, limit[1]),
                um(p, ex),
                um(p, ey)
            ),
        ))
    }
}
