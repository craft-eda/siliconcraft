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

use sc_api::diag::Diagnostic;
use sc_kernel::Job;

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

/// The criticality momentum `c_mom` of each net (DP4-22 Eq. 8, p. 941; DP4-23 Eq. 8, p. 3378):
/// 0 for every net when the worst slack `wns` is not negative, otherwise `max(0, s_e / wns)`.
/// A net with no constrained path has the slack `INFINITY` (or NaN) and gets 0, as does a net
/// with a non-negative slack.
#[must_use]
pub fn criticality(net_slack: &[f64], wns: f64) -> Vec<f64> {
    net_slack
        .iter()
        .map(|&s| {
            if wns >= 0.0 || !s.is_finite() {
                0.0
            } else {
                (s / wns).max(0.0)
            }
        })
        .collect()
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
        let c = criticality(&[-10.0, -5.0, 0.0, 3.0, f64::INFINITY, f64::NAN], -10.0);
        assert_eq!(c, [1.0, 0.5, 0.0, 0.0, 0.0, 0.0]);
        // No violation: everything is 0, whatever the net slacks.
        assert_eq!(criticality(&[-1.0, 5.0], 0.0), [0.0, 0.0]);
        assert_eq!(criticality(&[-1.0, 5.0], 2.0), [0.0, 0.0]);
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
        w.update(2.0, &criticality(&[-1.0, 5.0], 2.0));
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
