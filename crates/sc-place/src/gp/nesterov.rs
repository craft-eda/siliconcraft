//! The global placement solver: Nesterov's method with Lipschitz steplength prediction and
//! backtracking on the objective `f = W + lambda N` (ePlace15 Eq. 15).
//!
//! # The method
//!
//! ePlaceMS15 Algorithm 1 (section V-B, p. 7) is Nesterov's method (NES83 Eqs. 3 to 5, p. 372)
//! with the steplength of Algorithm 2 (section V-D, p. 8). The variables are the lower-left
//! corners of the movable objects and the fillers (the set `V'_m`); fixed objects never move.
//! With the major solution `u`, the reference solution `v` and `a_0 = 1`:
//!
//! 1. `alpha = |v_k - v_k-1| / |g(v_k) - g(v_k-1)|`, the inverse of the Lipschitz prediction
//!    (ePlace15 Eq. 29, ePlaceMS15 Eq. 21), with `g` the preconditioned gradient;
//! 2. `u_k+1 = v_k - alpha g(v_k)`, `a_k+1 = (1 + sqrt(4 a_k^2 + 1)) / 2`,
//!    `v_k+1 = u_k+1 + (a_k - 1)(u_k+1 - u_k) / a_k+1`;
//! 3. backtracking (Algorithm 2, lines 4 to 8): while
//!    `eps alpha > |v_k+1 - v_k| / |g(v_k+1) - g(v_k)|`, set `alpha` to that ratio and redo
//!    step 2. At most `max_backtracks` times; the last try is taken when the limit is hit, and the count of such
//!    iterations is the warning `PLC0402` at the end. The gradient at the accepted `v_k+1` is
//!    reused in the next iteration (ePlaceMS15 p. 8), so an iteration without backtracking
//!    evaluates the gradient once.
//!
//! Algorithm 2, line 4, prints the test as `alpha > eps |v_k+1 - v_k| / |g(v_k+1) - g(v_k)|`.
//! Line 5 sets `alpha` to that ratio, so once the ratio settles the printed test with
//! `eps = 0.95` holds for ever and the loop never ends (we measured it: almost every iteration
//! ran into the limit). The text beside it calls `eps` the factor "to encourage earlier return
//! of function `BkTrk` thus prevent over-backtracking", which is the test `eps alpha > ratio`:
//! backtrack only when the ratio fell below 95 percent of `alpha`. That is the form we use, and
//! the one of `OpenROAD` `gpl` (`NesterovBase::nesterovUpdateStepLength`).
//!
//! NES83 (Eq. 3) starts from an arbitrary `z` for the first steplength. We take
//! `z = v_0 - z_step g(v_0)` with the knob `z_step`, the form of `OpenROAD` `gpl`
//! (`NesterovBase::updateInitialPrevSLPCoordi`, `initialPrevCoordiUpdateCoef` = 100, BSD-3).
//! The default 10 is ours (proposed), from a measurement on adaptec1 at 10, 100 and 1000
//! (design page `global-placement`).
//!
//! Every step is clamped so that each object stays inside the region (ours; [`super::init`]).
//!
//! # The preconditioner
//!
//! ePlace15 Eq. 33 (section 5.3, p. A:20): the gradient of object `i` is divided by
//! `|E_i| + lambda q_i`, with `|E_i|` the number of nets of the object (Eq. 31) and `q_i` its
//! area (Eq. 32). A filler has no net, and its divisor can be far below 1 while `lambda` is
//! small; the divisor is therefore `max(1, |E_i| + lambda q_i)` (ours; `OpenROAD` `gpl` uses the
//! same floor, `minPreconditioner`).
//!
//! # The schedules and the stop
//!
//! `lambda_0` by ePlace15 Eq. 35, `lambda *= mu` per iteration by DP21 Eq. 18 with the HPWL
//! change of the reference solution, `gamma(tau)` by ePlace15 Eq. 38 ([`super::schedule`]). The
//! solver stops when the overflow `tau` of the reference solution is at most `overflow_stop`
//! and returns that solution (ePlace15 Algorithm 3, lines 12 and 13, p. A:24), or after
//! `max_iters` iterations with the warning `PLC0401`.
//!
//! # Bits
//!
//! The wirelength and density terms do not depend on the thread count. Vector updates write
//! each element from its own inputs (`for_chunks_mut`), and every norm is a `tree_reduce` with
//! `GRAIN`, so the whole run is bit-identical at any thread count.

use sc_api::diag::Diagnostic;
use sc_kernel::{Env, GRAIN, Job, TaskKey, for_chunks_mut, tree_reduce};

use crate::codes::{BAD_WEIGHTS, MAX_BACKTRACKS, MAX_ITERS, MIXED_SIZE, NON_FINITE_STATE};
use crate::gp::density::Density;
use crate::gp::init::{Init, bounds, start};
use crate::gp::schedule::{gamma, lambda0, mu, scaled_change};
use crate::gp::{GpState, filler, wa};
use crate::hpwl::hpwl_f64;
use crate::knobs::GlobalKnobs;
use crate::model::PlaceModel;
use crate::weights::NetWeigher;

/// The result of global placement.
#[derive(Clone, Debug, PartialEq)]
pub struct GpResult {
    /// The lower-left `x` of every object of the model; fixed objects keep their snapshot
    /// positions.
    pub x: Vec<f64>,
    /// The lower-left `y` of every object of the model.
    pub y: Vec<f64>,
    /// The number of iterations run.
    pub iters: usize,
    /// The density overflow of the result (ePlace15 Eq. 37).
    pub tau: f64,
    /// The number of backtracks of each iteration.
    pub backtracks: Vec<u32>,
}

/// The work units of one iteration: pins, objects and fillers, and bins.
#[must_use]
pub fn work_per_iter(m: &PlaceModel, objects: usize, bins: usize) -> u64 {
    let n = m.nets.items.len() + objects + bins * bins;
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Global placement of the movable objects of `m` from `init`. See the module docs.
///
/// The fillers start at uniform random points from `env.rng(TaskKey(0))`, the centre start
/// draws from `env.rng(TaskKey(1))`. `weigher`, when given, is asked for net weights once before
/// the first gradient and at the start of every iteration. Metrics per iteration (with the
/// iteration number, from 1): `place.global.hpwl` (DBU, of the reference solution),
/// `place.global.overflow`, `place.global.lambda` and `place.global.backtracks`. Work: `env.job` gets the total
/// `max_iters` times [`work_per_iter`] and one charge of [`work_per_iter`] per iteration.
///
/// A model with no movable object returns the snapshot positions after 0 iterations.
///
/// # Errors
///
/// - `PLC0406` and `PLC0312` for knobs out of range.
/// - `PLC0404` for a movable object taller than a row.
/// - `PLC0311`, `PLC0314` and `PLC0315` from the fillers and the density model.
/// - `PLC0403` when a position, a gradient, the steplength or the penalty factor is not finite.
/// - `PLC0405` for weights that are not one finite value of at least 1 per net, and any error
///   of the weigher.
/// - `KRN0002` and `KRN0003` from the job.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one loop that follows Algorithms 1 and 2 line by line, with their symbols"
)]
pub fn global(
    m: &PlaceModel,
    init: Init,
    knobs: &GlobalKnobs,
    mut weigher: Option<&mut dyn NetWeigher>,
    env: &mut Env,
) -> Result<GpResult, Diagnostic> {
    knobs.check_solver()?;
    knobs.check_density()?;
    let n = m.objs.len();
    if let Some(i) = (0..n).find(|&i| m.objs.movable[i] && m.objs.multi_row[i]) {
        let (_, h) = m.objs.size(i, m.objs.orient[i]);
        return Err(Diagnostic::new(
            MIXED_SIZE,
            format!(
                "movable object {} is {h} DBU tall, taller than the rows ({} DBU); mixed-size global placement is not supported",
                m.objs.name[i], m.rows.height
            ),
        ));
    }
    let job = env.job.clone();
    job.check()?;
    let snapshot = GpState::new(m, 0);
    if snapshot.movable.is_empty() {
        return Ok(GpResult {
            x: snapshot.x,
            y: snapshot.y,
            iters: 0,
            tau: 0.0,
            backtracks: Vec::new(),
        });
    }
    let plan = filler::plan(m, knobs)?;
    let density = Density::new(m, &plan, knobs)?;
    let mut st = GpState::new(m, plan.count);
    filler::scatter(&plan, &m.region, &mut st, &mut env.rng(TaskKey(0)));
    start(m, init, knobs, &mut st, &mut env.rng(TaskKey(1)));

    let mut s = Solver::new(m, st, density, &plan);
    let per_iter = work_per_iter(m, s.st.x.len(), s.density.bins());
    job.set_total(per_iter.saturating_mul(u64::try_from(knobs.max_iters).unwrap_or(u64::MAX)));
    let (bw, bh) = s.density.bin_size();
    let w_b = bw.max(bh);

    // Iteration 0: the start, its gradient, lambda_0 and the first reference point z.
    let mut v = s.positions();
    let mut weights = s.weights(&mut weigher, &v, &job)?;
    let mut tau = s.charge(&v)?;
    let mut gam = gamma(tau, w_b);
    s.wire(gam, weights.as_deref())?;
    let mut lambda = lambda0(&s.gw, &s.gn);
    finite(lambda, 0, "the penalty factor")?;
    let mut g_v = s.precondition(lambda);
    s.check_gradient(&g_v, 0)?;
    let mut hpwl_prev = s.hpwl();
    if tau <= knobs.overflow_stop || knobs.max_iters == 0 {
        if tau > knobs.overflow_stop {
            env.emit(max_iters_warning(0, tau, knobs));
        }
        return Ok(s.result(&v, 0, tau, Vec::new()));
    }
    let mut v_prev = s.step(&v, &g_v, knobs.z_step);
    s.check_positions(&v_prev, 0)?;
    s.charge(&v_prev)?;
    s.wire(gam, weights.as_deref())?;
    let mut g_prev = s.precondition(lambda);
    s.check_gradient(&g_prev, 0)?;

    let mut u = v.clone();
    let mut a = 1.0_f64;
    let mut backtracks = Vec::new();
    let (mut hits, mut first_hit) = (0_usize, 0_usize);
    let mut iters = 0;
    while iters < knobs.max_iters {
        let k = iters;
        iters += 1;
        if weigher.is_some() {
            s.put(&v);
            weights = s.weights(&mut weigher, &v, &job)?;
        }
        job.charge(per_iter)?;
        let a_next = f64::midpoint(1.0, libm::sqrt(4.0 * a * a + 1.0));
        let coef = (a - 1.0) / a_next;
        let mut alpha = s.dist(&v, &v_prev) / s.dist(&g_v, &g_prev);
        finite(alpha, iters, "the steplength")?;
        let mut tries = 0_u32;
        let (u_hat, v_hat, g_hat) = loop {
            let u_hat = s.step(&v, &g_v, alpha);
            let v_hat = s.momentum(&u_hat, &u, coef);
            s.check_positions(&v_hat, iters)?;
            tau = s.charge(&v_hat)?;
            s.wire(gam, weights.as_deref())?;
            let g_hat = s.precondition(lambda);
            s.check_gradient(&g_hat, iters)?;
            let reference = s.dist(&v_hat, &v) / s.dist(&g_hat, &g_v);
            // A NaN ratio (no change of the gradient) accepts the try.
            let shrink = knobs.backtrack_eps * alpha > reference;
            if !shrink {
                break (u_hat, v_hat, g_hat);
            }
            if tries as usize >= knobs.max_backtracks {
                if hits == 0 {
                    first_hit = iters;
                }
                hits += 1;
                break (u_hat, v_hat, g_hat);
            }
            alpha = reference;
            finite(alpha, iters, "the steplength")?;
            tries += 1;
        };
        backtracks.push(tries);
        u = u_hat;
        v_prev = std::mem::replace(&mut v, v_hat);
        g_prev = std::mem::replace(&mut g_v, g_hat);
        a = a_next;

        let hpwl = s.hpwl();
        let p = scaled_change(hpwl - hpwl_prev, knobs);
        hpwl_prev = hpwl;
        lambda *= mu(p, k, knobs);
        finite(lambda, iters, "the penalty factor")?;
        gam = gamma(tau, w_b);
        let it = u32::try_from(iters).unwrap_or(u32::MAX);
        env.events.metric(Some(it), "place.global.hpwl", hpwl);
        env.events.metric(Some(it), "place.global.overflow", tau);
        env.events.metric(Some(it), "place.global.lambda", lambda);
        env.events
            .metric(Some(it), "place.global.backtracks", f64::from(tries));
        if tau <= knobs.overflow_stop {
            break;
        }
    }
    if hits > 0 {
        env.emit(Diagnostic::new(
            MAX_BACKTRACKS,
            format!(
                "steplength backtracking reached its limit of {} in {hits} of {iters} iterations, first at iteration {first_hit}",
                knobs.max_backtracks
            ),
        ));
    }
    if tau > knobs.overflow_stop {
        env.emit(max_iters_warning(iters, tau, knobs));
    }
    Ok(s.result(&v, iters, tau, backtracks))
}

/// The warning `PLC0401`.
fn max_iters_warning(iters: usize, tau: f64, knobs: &GlobalKnobs) -> Diagnostic {
    Diagnostic::new(
        MAX_ITERS,
        format!(
            "global placement stopped after {iters} iterations (max_iters) at overflow {tau}, above overflow_stop {}",
            knobs.overflow_stop
        ),
    )
}

/// `PLC0403` unless `v` is finite.
fn finite(v: f64, iter: usize, what: &str) -> Result<(), Diagnostic> {
    if v.is_finite() {
        Ok(())
    } else {
        Err(Diagnostic::new(
            NON_FINITE_STATE,
            format!("{what} is not finite ({v}) at iteration {iter}"),
        ))
    }
}

/// The solver state that does not change between iterations, with the gradient buffers.
struct Solver<'a> {
    m: &'a PlaceModel,
    st: GpState,
    density: Density,
    /// The movable objects and then the fillers: the variables.
    live: Vec<usize>,
    /// `0..live.len()`, the items of every reduction.
    idx: Vec<u32>,
    /// The lowest and highest lower-left corner of each variable.
    lo: Vec<[f64; 2]>,
    hi: Vec<[f64; 2]>,
    /// `|E_i|` and `q_i` of each variable (ePlace15 Eqs. 31 and 32).
    deg: Vec<f64>,
    q: Vec<f64>,
    /// The wirelength and density gradients of the last evaluation, per variable.
    gw: Vec<[f64; 2]>,
    gn: Vec<[f64; 2]>,
    /// The gradient buffers over all objects and fillers.
    full_w: Vec<[f64; 2]>,
    full_n: Vec<[f64; 2]>,
}

impl<'a> Solver<'a> {
    #[allow(
        clippy::many_single_char_names,
        reason = "the symbols of ePlace15 Eq. 33"
    )]
    fn new(m: &'a PlaceModel, st: GpState, density: Density, plan: &filler::FillerPlan) -> Self {
        let live: Vec<usize> = st
            .movable
            .iter()
            .copied()
            .chain(st.fillers.clone())
            .collect();
        let first_filler = st.fillers.start;
        let size = |i: usize| -> (f64, f64) {
            if i >= first_filler {
                (plan.w, plan.h)
            } else {
                let (w, h) = m.objs.size(i, m.objs.orient[i]);
                (f64::from(w), f64::from(h))
            }
        };
        // Nets per object: each net counts once, however many pins the object has on it.
        let mut nets = vec![0_u32; m.objs.len()];
        let mut last = vec![usize::MAX; m.objs.len()];
        for net in 0..m.net_count() {
            let pins = m.nets.row(net);
            if pins.len() < 2 {
                continue;
            }
            for p in pins {
                let o = p.obj as usize;
                if last[o] != net {
                    last[o] = net;
                    nets[o] += 1;
                }
            }
        }
        let mut lo = Vec::with_capacity(live.len());
        let mut hi = Vec::with_capacity(live.len());
        let mut deg = Vec::with_capacity(live.len());
        let mut q = Vec::with_capacity(live.len());
        for &i in &live {
            let (w, h) = size(i);
            let [l, u] = bounds(&m.region, w, h);
            lo.push(l);
            hi.push(u);
            deg.push(if i < first_filler {
                f64::from(nets[i])
            } else {
                0.0
            });
            q.push(w * h);
        }
        let total = st.x.len();
        let count = u32::try_from(live.len()).unwrap_or(u32::MAX);
        Self {
            m,
            st,
            density,
            idx: (0..count).collect(),
            lo,
            hi,
            deg,
            q,
            gw: vec![[0.0; 2]; live.len()],
            gn: vec![[0.0; 2]; live.len()],
            full_w: vec![[0.0; 2]; total],
            full_n: vec![[0.0; 2]; total],
            live,
        }
    }

    /// The variables as the state holds them.
    fn positions(&self) -> Vec<[f64; 2]> {
        self.live
            .iter()
            .map(|&i| [self.st.x[i], self.st.y[i]])
            .collect()
    }

    /// Writes the variables into the state.
    fn put(&mut self, v: &[[f64; 2]]) {
        for (k, &i) in self.live.iter().enumerate() {
            self.st.x[i] = v[k][0];
            self.st.y[i] = v[k][1];
        }
    }

    /// The weights of the weigher for the positions `v`, checked.
    fn weights(
        &mut self,
        weigher: &mut Option<&mut dyn NetWeigher>,
        v: &[[f64; 2]],
        job: &Job,
    ) -> Result<Option<Vec<f64>>, Diagnostic> {
        let Some(w) = weigher.as_deref_mut() else {
            return Ok(None);
        };
        self.put(v);
        let weights = w.weights(&self.st.x, &self.st.y, self.m, job)?;
        let nets = self.m.net_count();
        if weights.len() != nets {
            return Err(Diagnostic::new(
                BAD_WEIGHTS,
                format!("{} net weights for {nets} nets", weights.len()),
            ));
        }
        if let Some((net, wt)) = weights
            .iter()
            .enumerate()
            .find(|(_, w)| !(w.is_finite() && **w >= 1.0))
        {
            return Err(Diagnostic::new(
                BAD_WEIGHTS,
                format!("net {net} has the weight {wt}, not finite and at least 1"),
            ));
        }
        Ok(Some(weights))
    }

    /// Charges the density model with the positions `v`, solves the field and keeps the
    /// density gradient. Returns the overflow.
    fn charge(&mut self, v: &[[f64; 2]]) -> Result<f64, Diagnostic> {
        self.put(v);
        self.density.charge(self.m, &self.st)?;
        self.density.field();
        self.density.gradient(&self.st, &mut self.full_n);
        let (live, full) = (&self.live, &self.full_n);
        for_chunks_mut(&mut self.gn, GRAIN, |start, chunk| {
            for (k, g) in chunk.iter_mut().enumerate() {
                *g = full[live[start + k]];
            }
        });
        Ok(self.density.overflow())
    }

    /// The wirelength gradient at the positions of the last [`Solver::charge`].
    fn wire(&mut self, gam: f64, weights: Option<&[f64]>) -> Result<(), Diagnostic> {
        wa(
            self.m,
            &self.st.x,
            &self.st.y,
            gam,
            weights,
            &mut self.full_w,
            GRAIN,
        )?;
        let (live, full) = (&self.live, &self.full_w);
        for_chunks_mut(&mut self.gw, GRAIN, |start, chunk| {
            for (k, g) in chunk.iter_mut().enumerate() {
                *g = full[live[start + k]];
            }
        });
        Ok(())
    }

    /// The preconditioned gradient of the last evaluation (ePlace15 Eq. 33, floored at 1).
    fn precondition(&self, lambda: f64) -> Vec<[f64; 2]> {
        let mut g = vec![[0.0; 2]; self.live.len()];
        let (gw, gn, deg, q) = (&self.gw, &self.gn, &self.deg, &self.q);
        for_chunks_mut(&mut g, GRAIN, |start, chunk| {
            for (k, out) in chunk.iter_mut().enumerate() {
                let i = start + k;
                let d = (deg[i] + lambda * q[i]).max(1.0);
                *out = [
                    (gw[i][0] + lambda * gn[i][0]) / d,
                    (gw[i][1] + lambda * gn[i][1]) / d,
                ];
            }
        });
        g
    }

    /// `|a - b|`, by a fixed tree.
    fn dist(&self, a: &[[f64; 2]], b: &[[f64; 2]]) -> f64 {
        let sq = tree_reduce(
            &self.idx,
            GRAIN,
            |c| {
                c.iter()
                    .map(|&k| {
                        let k = k as usize;
                        let (dx, dy) = (a[k][0] - b[k][0], a[k][1] - b[k][1]);
                        dx * dx + dy * dy
                    })
                    .sum::<f64>()
            },
            |x, y| x + y,
        )
        .unwrap_or(0.0);
        libm::sqrt(sq)
    }

    /// `base - alpha dir`, clamped into the region.
    fn step(&self, base: &[[f64; 2]], dir: &[[f64; 2]], alpha: f64) -> Vec<[f64; 2]> {
        let mut out = vec![[0.0; 2]; base.len()];
        let (lo, hi) = (&self.lo, &self.hi);
        for_chunks_mut(&mut out, GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                let i = start + k;
                for d in 0..2 {
                    o[d] = clamp(base[i][d] - alpha * dir[i][d], lo[i][d], hi[i][d]);
                }
            }
        });
        out
    }

    /// `u_hat + coef (u_hat - u)`, clamped into the region.
    fn momentum(&self, u_hat: &[[f64; 2]], u: &[[f64; 2]], coef: f64) -> Vec<[f64; 2]> {
        let mut out = vec![[0.0; 2]; u.len()];
        let (lo, hi) = (&self.lo, &self.hi);
        for_chunks_mut(&mut out, GRAIN, |start, chunk| {
            for (k, o) in chunk.iter_mut().enumerate() {
                let i = start + k;
                for d in 0..2 {
                    o[d] = clamp(
                        u_hat[i][d] + coef * (u_hat[i][d] - u[i][d]),
                        lo[i][d],
                        hi[i][d],
                    );
                }
            }
        });
        out
    }

    /// `PLC0403` naming the first variable whose position is not finite.
    fn check_positions(&self, v: &[[f64; 2]], iter: usize) -> Result<(), Diagnostic> {
        match v
            .iter()
            .position(|p| !(p[0].is_finite() && p[1].is_finite()))
        {
            None => Ok(()),
            Some(k) => Err(Diagnostic::new(
                NON_FINITE_STATE,
                format!(
                    "the position of {} is not finite ({}, {}) at iteration {iter}",
                    self.name(k),
                    v[k][0],
                    v[k][1]
                ),
            )),
        }
    }

    /// `PLC0403` naming the first variable whose gradient is not finite.
    fn check_gradient(&self, g: &[[f64; 2]], iter: usize) -> Result<(), Diagnostic> {
        match g
            .iter()
            .position(|p| !(p[0].is_finite() && p[1].is_finite()))
        {
            None => Ok(()),
            Some(k) => Err(Diagnostic::new(
                NON_FINITE_STATE,
                format!(
                    "the gradient of {} is not finite ({}, {}) at iteration {iter}",
                    self.name(k),
                    g[k][0],
                    g[k][1]
                ),
            )),
        }
    }

    /// The name of variable `k`: the object, or the filler number.
    fn name(&self, k: usize) -> String {
        let i = self.live[k];
        if i < self.st.fillers.start {
            format!("object {}", self.m.objs.name[i])
        } else {
            format!("filler {}", i - self.st.fillers.start)
        }
    }

    /// The HPWL of the positions of the last [`Solver::charge`], in DBU.
    fn hpwl(&self) -> f64 {
        hpwl_f64(self.m, &self.st.x, &self.st.y, &self.m.objs.orient)
    }

    /// The result for the variables `v`: the objects of the model, fillers dropped.
    fn result(mut self, v: &[[f64; 2]], iters: usize, tau: f64, backtracks: Vec<u32>) -> GpResult {
        self.put(v);
        let n = self.m.objs.len();
        self.st.x.truncate(n);
        self.st.y.truncate(n);
        GpResult {
            x: self.st.x,
            y: self.st.y,
            iters,
            tau,
            backtracks,
        }
    }
}

/// `v` clamped to `[lo, hi]`; NaN stays NaN (`lo <= hi` always holds, see [`bounds`]).
fn clamp(v: f64, lo: f64, hi: f64) -> f64 {
    if v < lo {
        lo
    } else if v > hi {
        hi
    } else {
        v
    }
}
