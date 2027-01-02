//! Net weights for global placement.
//!
//! [`NetWeigher`] gives one weight per net to [`crate::gp::global`], which multiplies the
//! wirelength term of each net by it ([`crate::gp::wa()`]). The solver asks for weights once
//! before its first gradient, then at the iterations the weigher says are [`NetWeigher::due`],
//! with the positions of the reference solution; between those it keeps the last weights.
//!
//! [`MomentumWeights`] is the momentum-based net weighting of `DREAMPlace` 4.0 (DP4-22 = Liao,
//! Liu, Chen, Lv, Lin, Yu, DATE 2022, pp. 939-944; DP4-23 = Liao, Guo, Guo, Liu, Lin, Yu, IEEE
//! TCAD 42(10), 2023, pp. 3374-3387). It turns the slack of each net into a weight; the slack
//! comes from a timer, which is the caller's. See the design page `timing-driven-placement`.

use craft_api::diag::Diagnostic;
use craft_kernel::Job;

use crate::model::PlaceModel;

/// A source of net weights.
pub trait NetWeigher {
    /// Whether `weights` is called at iteration `iter` of the solver (iterations count from 1
    /// in each phase; the call before the first gradient is `weights(0, ..)` and is always
    /// made). The solver asks once per iteration, in order, before the work of the iteration,
    /// with `overflow`, the density overflow (ePlace15 Eq. 37) of the positions the weights
    /// would be taken for: that of the start at iteration 1, then the one the iteration before
    /// ended with. At an iteration that is not due the solver keeps the weights of the last
    /// call. The default is every iteration.
    fn due(&mut self, _iter: usize, _overflow: f64) -> bool {
        true
    }

    /// Called when a phase of the solver starts, before its call `weights(0, ..)`, with the
    /// prefix of the metric names of the phase: `place.global` (the only phase of a plain run,
    /// and mGP of a mixed-size run) or `place.global.cgp`. Iterations count from 1 in each
    /// phase. The filler-only phase of a mixed-size run has no weigher. The default does nothing.
    fn phase(&mut self, _prefix: &str) {}

    /// Called right after [`NetWeigher::phase`] with the iterations of the same phase that ran
    /// before this descent (0 except in the descents of inflation rounds): the metrics of the
    /// solver are numbered `base + iter`, and a weigher that records metrics numbers them the
    /// same way. The default ignores it.
    fn iter_base(&mut self, _base: usize) {}

    /// The state that decides later calls (schedule, velocities, last weights), for a pause of
    /// the solver: [`NetWeigher::restore`] puts it back, so a run that resumes after other
    /// descents (inflation rounds) goes on as the run that never paused. The default has no
    /// state.
    fn save(&self) -> Option<Box<dyn std::any::Any>> {
        None
    }

    /// Called, after [`NetWeigher::restore`], when the descent that goes on is a pass of
    /// routability inflation: the cells changed size and the solver started again, so the run
    /// has far fewer iterations than a run without passes and the weights of the schedule by
    /// iterations would go stale. The default does nothing.
    fn pass(&mut self) {}

    /// Puts back a state of [`NetWeigher::save`] of the same weigher.
    fn restore(&mut self, _state: &dyn std::any::Any) {}

    /// One weight per net of `m` (dead nets included), each finite and at least 1, for the
    /// lower-left corners `x` and `y` of the objects (fillers follow the objects and have no
    /// nets). `iter` is the iteration of the solver (0 before the first gradient). `job` is the
    /// job of the solver, for charges and cancellation.
    ///
    /// # Errors
    ///
    /// Any diagnostic stops global placement with that diagnostic.
    fn weights(
        &mut self,
        iter: usize,
        x: &[f64],
        y: &[f64],
        m: &PlaceModel,
        job: &Job,
    ) -> Result<Vec<f64>, Diagnostic>;
}

/// For each object of `m`, the sum of the weights of the nets it is on, each net once however
/// many pins the object has on it; a net of fewer than two pins is left out. With `None` every
/// weight is 1 and the sum is the number of nets `|E_i|` of ePlace15 Eq. 31; with weights it is
/// the diagonal entry of the wirelength Hessian that DP4-22 Eqs. 13 to 15 (p. 942) put in the
/// preconditioner. Summed in net order, so the bits do not depend on threads.
///
/// # Panics
///
/// When `weights` has fewer entries than `m` has nets.
#[must_use]
pub fn incident_weight(m: &PlaceModel, weights: Option<&[f64]>) -> Vec<f64> {
    let objs = m.objs.len();
    let mut sum = vec![0.0_f64; objs];
    let mut last = vec![usize::MAX; objs];
    for net in 0..m.net_count() {
        let pins = m.nets.row(net);
        if pins.len() < 2 {
            continue;
        }
        let w = weights.map_or(1.0, |ws| ws[net]);
        for p in pins {
            let o = p.obj as usize;
            if last[o] != net {
                last[o] = net;
                sum[o] += w;
            }
        }
    }
    sum
}

/// The velocity update of the momentum net weighting: `alpha prev + (1 - alpha) new`
/// (DP4-22 Eq. 11, p. 942, with `eta = 1 - alpha` as DP4-23 sets it, section III-C, p. 3379).
/// `prev` is the velocity of the log weights `delta w~` of the last timing iteration and `new`
/// the transformed criticality momentum `c~_mom`, one entry per net.
///
/// # Panics
///
/// When the two slices differ in length.
#[must_use]
pub fn momentum(prev: &[f64], new: &[f64], alpha: f64) -> Vec<f64> {
    assert_eq!(prev.len(), new.len(), "one entry per net");
    prev.iter()
        .zip(new)
        .map(|(&p, &n)| alpha * p + (1.0 - alpha) * n)
        .collect()
}

/// The criticality momentum `c_mom` of each net (DP4-22 Eq. 8, p. 941; DP4-23 Eq. 8, p. 3378),
/// measured from the slack `t` (at most 0; see [`slack_threshold`]) instead of from 0: 0 for
/// every net when the worst slack `wns` is not negative, otherwise
/// `max(0, (t - s_e) / (t - wns))`. With `t = 0` this is Eq. 8, `max(0, s_e / wns)`, bit for
/// bit (`0 - s` and `0 - wns` are exact). A net with no constrained path has the slack
/// `INFINITY` (or NaN) and gets 0, as does a net with a slack of `t` or more. A threshold at or
/// below the worst slack leaves no net critical.
#[must_use]
pub fn criticality(net_slack: &[f64], wns: f64, t: f64) -> Vec<f64> {
    net_slack
        .iter()
        .map(|&s| {
            if wns >= 0.0 || !s.is_finite() || s >= t || t <= wns {
                0.0
            } else {
                ((t - s) / (t - wns)).max(0.0)
            }
        })
        .collect()
}

/// The slack from which [`criticality`] measures, for the worst `share` of the constrained
/// nets (those with a finite slack; `share` from 0 to 1): with `n` such nets and
/// `k = ceil(share n)`, it is `min(0, s_(k+1))`, the slack of the best net outside the worst `k`
/// (ranked by slack), so at most `k` nets have a slack below it. When that slack is the worst
/// slack itself (more than `k` nets tie at the worst, as the nets of one critical path do on a
/// small design), it is the next slack above the worst instead (0 when there is none), so the
/// tied worst nets are critical and no other: a share above 0 never leaves a violating design
/// without a critical net. A share of 0 gives the worst slack, so no net is critical. With `k >= n` it is
/// 0, Eq. 8 of DP4-22 (every net with a negative slack). The scale of the criticality is then the span from
/// this slack to the worst one, as in the weight ramp of `OpenROAD` `gpl` (worst 10 percent of
/// the constrained nets by default, design page `timing-driven-placement`), so a design whose
/// target is out of reach weights its worst nets and not every net with a negative slack.
/// The value is an order statistic, so ties and the order of the nets do not change it; it is
/// found by selection on a copy (linear in the nets, small next to the timer update).
#[must_use]
pub fn slack_threshold(net_slack: &[f64], share: f64) -> f64 {
    let mut finite: Vec<f64> = net_slack
        .iter()
        .copied()
        .filter(|s| s.is_finite())
        .collect();
    let n = finite.len();
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a net count far below 2^53, and a share from 0 to 1"
    )]
    let k = {
        // `ceil` of the product, where a product within rounding of a whole number is that
        // number (0.07 * 100 is 7.000000000000001 in binary and is 7 nets, not 8).
        let x = share.clamp(0.0, 1.0) * n as f64;
        let whole = x.round();
        if (x - whole).abs() <= 1e-9 * whole.max(1.0) {
            whole as usize
        } else {
            x.ceil() as usize
        }
    };
    if k >= n {
        return 0.0;
    }
    let worst = finite.iter().copied().fold(f64::INFINITY, f64::min);
    if k == 0 {
        return worst.min(0.0);
    }
    let (_, kth, _) = finite.select_nth_unstable_by(k, f64::total_cmp);
    if *kth > worst {
        return kth.min(0.0);
    }
    let next = finite
        .iter()
        .copied()
        .filter(|&s| s > worst)
        .fold(f64::INFINITY, f64::min);
    if next.is_finite() { next.min(0.0) } else { 0.0 }
}

/// The log-weight state of the momentum net weighting, one entry per net.
///
/// With `w~ = ln w` the log weight and `v` its velocity, a timing iteration with the
/// transformed criticality momentum `c~_mom = ln(1 + c_mom)` does `v = c~_mom` the first time
/// and `v = momentum(v, c~_mom, alpha)` after (DP4-22 Eqs. 9 to 11, p. 942), then
/// `w~ += v` (Eq. 9) and the weight is `exp(w~)`. The first update takes `v = c~_mom` because
/// Eq. 10 starts the velocity at the first criticality (`w~(0) = c~(0)`); the printed
/// equations apply the criticality of a timing iteration one update late, and this applies it
/// in the same update (design page). Weights never fall below 1: `v` is a convex mix of
/// non-negative numbers.
#[derive(Clone, Debug, PartialEq)]
pub struct MomentumWeights {
    alpha: f64,
    log_max: f64,
    velocity: Vec<f64>,
    log_w: Vec<f64>,
    started: bool,
}

impl MomentumWeights {
    /// The state for `nets` nets, all with weight 1, and no weight above `max` (at least 1).
    #[must_use]
    pub fn new(nets: usize, alpha: f64, max: f64) -> Self {
        Self {
            alpha,
            log_max: libm::log(max),
            velocity: vec![0.0; nets],
            log_w: vec![0.0; nets],
            started: false,
        }
    }

    /// One timing iteration with the worst slack `wns` and the criticality momentum `c_mom`
    /// (see [`criticality`]). With `wns >= 0` nothing changes, neither weights nor velocity:
    /// the weights stay as they are while timing is met (DP4-22 p. 941, DP4-23 p. 3378).
    ///
    /// # Panics
    ///
    /// When `c_mom` does not have one entry per net.
    pub fn update(&mut self, wns: f64, c_mom: &[f64]) {
        if wns >= 0.0 {
            return;
        }
        assert_eq!(c_mom.len(), self.log_w.len(), "one entry per net");
        let c: Vec<f64> = c_mom.iter().map(|&c| libm::log1p(c)).collect();
        self.velocity = if self.started {
            momentum(&self.velocity, &c, self.alpha)
        } else {
            c
        };
        self.started = true;
        for (w, v) in self.log_w.iter_mut().zip(&self.velocity) {
            *w = (*w + v).min(self.log_max);
        }
    }

    /// The number of nets at the bound. With the bound 1 no weight can rise and none counts.
    #[must_use]
    pub fn capped(&self) -> usize {
        self.log_w
            .iter()
            .filter(|&&w| self.log_max > 0.0 && w >= self.log_max)
            .count()
    }

    /// The weight of every net: `exp` of the log weight.
    #[must_use]
    pub fn weights(&self) -> Vec<f64> {
        self.log_w.iter().map(|&w| libm::exp(w)).collect()
    }
}

/// How well the weights rank the nets by criticality: the mean weight of the nets with
/// `c >= 0.9` over the mean weight of the nets with `0.45 <= c <= 0.55`, `c` the criticality of
/// the update (see [`criticality`]). It is 1 when a bound holds both sets at one weight, and
/// above 1 while the more critical nets weigh more. `None` when either set is empty.
///
/// # Panics
///
/// When `weights` and `c` differ in length.
#[must_use]
pub fn rank(weights: &[f64], c: &[f64]) -> Option<f64> {
    assert_eq!(weights.len(), c.len(), "one entry per net");
    let (mut hi, mut mid) = ((0.0, 0_usize), (0.0, 0_usize));
    for (&w, &c) in weights.iter().zip(c) {
        if c >= 0.9 {
            hi = (hi.0 + w, hi.1 + 1);
        } else if (0.45..=0.55).contains(&c) {
            mid = (mid.0 + w, mid.1 + 1);
        }
    }
    if hi.1 == 0 || mid.1 == 0 {
        return None;
    }
    #[allow(clippy::cast_precision_loss, reason = "a count far below 2^53")]
    Some((hi.0 / hi.1 as f64) / (mid.0 / mid.1 as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn momentum_hand_values() {
        // 0.5 * 2 + 0.5 * 4 = 3; 0.25 * 8 + 0.75 * 0 = 2; alpha 1 keeps prev, alpha 0 takes new.
        assert_eq!(momentum(&[2.0, 8.0], &[4.0, 0.0], 0.5)[0], 3.0);
        assert_eq!(momentum(&[2.0, 8.0], &[4.0, 0.0], 0.25)[1], 2.0);
        assert_eq!(momentum(&[2.0, 8.0], &[4.0, 0.0], 1.0), [2.0, 8.0]);
        assert_eq!(momentum(&[2.0, 8.0], &[4.0, 0.0], 0.0), [4.0, 0.0]);
        assert_eq!(momentum(&[], &[], 0.5), Vec::<f64>::new());
    }

    #[test]
    fn criticality_is_the_clamped_slack_ratio() {
        let c = criticality(
            &[-10.0, -5.0, 0.0, 3.0, f64::INFINITY, f64::NAN],
            -10.0,
            0.0,
        );
        assert_eq!(c, [1.0, 0.5, 0.0, 0.0, 0.0, 0.0]);
        // No violation: everything is 0, whatever the net slacks.
        assert_eq!(criticality(&[-1.0, 5.0], 0.0, 0.0), [0.0, 0.0]);
        assert_eq!(criticality(&[-1.0, 5.0], 2.0, 0.0), [0.0, 0.0]);
    }

    #[test]
    fn threshold_zero_is_eq_8_bit_for_bit() {
        // Slacks whose ratio is not exact in binary: the threshold form at t = 0 gives the
        // bits of s / wns.
        let s = [-0.3, -7.0 / 3.0, -1.0e-300, -123.456_789, -0.0];
        let wns = -173.999_181_955_161_02;
        let got = criticality(&s, wns, 0.0);
        for (k, (&g, &s)) in got.iter().zip(&s).enumerate() {
            assert_eq!(g.to_bits(), (s / wns).max(0.0).to_bits(), "net {k}");
        }
    }

    #[test]
    fn criticality_runs_from_the_threshold_to_the_worst_slack() {
        // t = -60, wns = -100: (t - s) / (t - wns) is 1 at -100, 0.5 at -80, 0 from -60 up.
        let c = criticality(
            &[-100.0, -80.0, -60.0, -50.0, 5.0, f64::INFINITY],
            -100.0,
            -60.0,
        );
        assert_eq!(c, [1.0, 0.5, 0.0, 0.0, 0.0, 0.0]);
        // A threshold at the worst slack leaves nothing critical (no division by zero).
        assert_eq!(criticality(&[-100.0, -50.0], -100.0, -100.0), [0.0, 0.0]);
        // Met timing: nothing, whatever the threshold.
        assert_eq!(criticality(&[-1.0, 5.0], 0.0, -1.0), [0.0, 0.0]);
    }

    #[test]
    fn the_threshold_bounds_the_critical_nets() {
        // Ten constrained nets, all late, one unconstrained.
        let s = [
            -10.0,
            -9.0,
            -8.0,
            -7.0,
            -6.0,
            -5.0,
            -4.0,
            -3.0,
            -2.0,
            -1.0,
            f64::INFINITY,
        ];
        // Share 0.3: k = 3, t = the 4th worst slack, -7: three nets below it.
        assert_eq!(slack_threshold(&s, 0.3), -7.0);
        // ceil: 0.25 of ten is 2.5, so k = 3 too.
        assert_eq!(slack_threshold(&s, 0.25), -7.0);
        // A product within rounding of a whole number is that number: 0.07 of 100 is 7 nets
        // (7.000000000000001 in binary), so the threshold is the 8th worst slack, not the 9th.
        let hundred: Vec<f64> = (0..100).map(|i| -100.0 + f64::from(i)).collect();
        assert_eq!(slack_threshold(&hundred, 0.07), -93.0);
        let crit = criticality(&s, -10.0, slack_threshold(&s, 0.3));
        assert_eq!(crit.iter().filter(|&&c| c > 0.0).count(), 3);
        // The order of the nets does not matter.
        let mut r = s;
        r.reverse();
        assert_eq!(slack_threshold(&r, 0.3), -7.0);
        // The whole share is Eq. 8: t = 0, every late net critical.
        assert_eq!(slack_threshold(&s, 1.0), 0.0);
        assert_eq!(
            criticality(&s, -10.0, 0.0)
                .iter()
                .filter(|&&c| c > 0.0)
                .count(),
            10,
            "every late net, down to -1 / -10 = 0.1; the unconstrained net is 0"
        );
        // A threshold above 0 is clamped to 0: only nets with a negative slack can be critical.
        let met = [-2.0, -1.0, 3.0, 4.0, 5.0];
        assert_eq!(slack_threshold(&met, 0.6), 0.0);
        // Ties: the threshold is a value, so tied nets at it are all left out.
        let tied = [-5.0, -3.0, -3.0, -3.0, -1.0];
        assert_eq!(slack_threshold(&tied, 0.4), -3.0);
        assert_eq!(
            criticality(&tied, -5.0, -3.0)
                .iter()
                .filter(|&&c| c > 0.0)
                .count(),
            1
        );
        // Share 0 weights nothing; no constrained net gives 0.
        assert_eq!(slack_threshold(&s, 0.0), -10.0);
        assert_eq!(slack_threshold(&[f64::INFINITY], 0.1), 0.0);
    }

    #[test]
    fn nets_tied_at_the_worst_slack_stay_critical() {
        // Three nets of one path at the worst slack and a share of one net: the slack of the
        // 2nd worst is the worst itself, so the threshold is the next slack above it, -2, and
        // the three tied nets are critical with 1, the others not.
        let s = [-5.0, -5.0, -2.0, -5.0, -1.0];
        assert_eq!(slack_threshold(&s, 0.2), -2.0);
        assert_eq!(
            criticality(&s, -5.0, slack_threshold(&s, 0.2)),
            [1.0, 1.0, 0.0, 1.0, 0.0]
        );
        // Every net at the worst slack: no slack above it, so the threshold is 0 (Eq. 8).
        assert_eq!(slack_threshold(&[-5.0, -5.0], 0.5), 0.0);
        // The next slack above is positive: clamped to 0.
        assert_eq!(slack_threshold(&[-5.0, -5.0, 3.0], 0.3), 0.0);
    }

    #[test]
    fn weights_follow_the_log_velocity() {
        let mut w = MomentumWeights::new(2, 0.5, 1.0e3);
        assert_eq!(w.weights(), [1.0, 1.0]);
        // First update: v = ln(1 + c); w = exp(v) = 1 + c.
        w.update(-1.0, &[1.0, 0.0]);
        assert!((w.weights()[0] - 2.0).abs() < 1e-12);
        assert_eq!(w.weights()[1], 1.0);
        // Second, critical again: v = 0.5 ln 2 + 0.5 ln 2 = ln 2, log w = 2 ln 2, w = 4.
        w.update(-1.0, &[1.0, 0.0]);
        let got = w.weights()[0];
        assert!((got - 4.0).abs() < 1e-12, "{got}");
        // The net that is no longer critical keeps its weight but its velocity halves:
        // v = 0.5 ln 2, log w = 2.5 ln 2.
        w.update(-1.0, &[0.0, 0.0]);
        let got = w.weights()[0];
        assert!((got - 2.0_f64.powf(2.5)).abs() < 1e-12, "{got}");
        assert_eq!(w.weights()[1], 1.0);
    }

    #[test]
    fn weights_stay_while_timing_is_met() {
        // Violate, then meet: a met update (every criticality 0, as `criticality` gives when
        // WNS >= 0) leaves weights and velocity as they were (DP4-22 p. 941, DP4-23 p. 3378).
        let mut w = MomentumWeights::new(2, 0.5, 1.0e3);
        w.update(-1.0, &[1.0, 0.0]);
        w.update(-1.0, &[1.0, 0.0]);
        let (weights, state) = (w.weights(), w.clone());
        assert!((weights[0] - 4.0).abs() < 1e-12, "{weights:?}");
        w.update(2.0, &criticality(&[-1.0, 5.0], 2.0, 0.0));
        assert_eq!(w.weights(), weights);
        assert_eq!(w, state, "the velocity is unchanged too");
        // The next violation continues from the velocity of before: v = ln 2, log w = 3 ln 2.
        w.update(-1.0, &[1.0, 0.0]);
        let got = w.weights()[0];
        assert!((got - 8.0).abs() < 1e-12, "{got}");
    }

    #[test]
    fn a_bound_of_one_caps_nothing() {
        // The weight 1 is the floor: with the bound 1 no net can rise, so none is at a bound
        // it was held back by.
        let mut w = MomentumWeights::new(2, 0.5, 1.0);
        w.update(-1.0, &[1.0, 0.0]);
        assert_eq!(w.weights(), [1.0, 1.0]);
        assert_eq!(w.capped(), 0);
    }

    #[test]
    fn a_critical_net_doubles_until_the_bound() {
        // A net that stays at criticality 1 has velocity ln 2: it doubles per update, up to the bound.
        let mut w = MomentumWeights::new(2, 0.5, 10.0);
        let mut seen = Vec::new();
        for _ in 0..6 {
            w.update(-1.0, &[1.0, 0.0]);
            seen.push((w.weights()[0], w.capped()));
        }
        // 2, 4, 8 and then the bound 10 (log weight clamped), still 10 after.
        let want = [2.0, 4.0, 8.0, 10.0, 10.0, 10.0];
        for (k, ((got, _), want)) in seen.iter().zip(want).enumerate() {
            assert!((got - want).abs() < 1e-9, "update {k}: {got}");
        }
        assert_eq!(
            seen.iter().map(|s| s.1).collect::<Vec<_>>(),
            [0, 0, 0, 1, 1, 1]
        );
        assert_eq!(w.weights()[1], 1.0);
    }

    #[test]
    fn rank_hand_values() {
        // Three nets at the bound: both sets weigh the same.
        assert_eq!(rank(&[3.0, 3.0, 3.0], &[1.0, 0.5, 0.5]), Some(1.0));
        // After one update: c = 1 gives 2, c = 0.5 gives 1.5.
        let r = rank(&[2.0, 1.5, 1.0], &[1.0, 0.5, 0.0]).unwrap();
        assert!((r - 2.0 / 1.5).abs() < 1e-12, "{r}");
        // The edges of both ranges count; just outside they do not.
        assert_eq!(rank(&[4.0, 2.0], &[0.9, 0.45]), Some(2.0));
        assert_eq!(rank(&[4.0, 2.0], &[0.55, 0.9]), Some(0.5));
        assert_eq!(rank(&[4.0, 2.0], &[0.89, 0.44]), None);
        assert_eq!(rank(&[4.0, 2.0], &[0.56, 0.9]), None);
        // Either set empty.
        assert_eq!(rank(&[2.0, 1.0], &[1.0, 0.0]), None);
        assert_eq!(rank(&[2.0, 1.0], &[0.5, 0.0]), None);
        assert_eq!(rank(&[], &[]), None);
    }
}
