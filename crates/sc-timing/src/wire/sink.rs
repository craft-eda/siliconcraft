//! The delay and slew at a sink of a net.
//!
//! The wire delay of a sink is its Elmore delay `T`, the time constant of the one-pole
//! approximation of its voltage transfer (O'Brien and Savarino, ICCAD 1989, eq. 2 and 3, p.
//! 395).
//!
//! - `lumped` (a port with no driver model): the slew is the driver slew plus
//!   `T ln((1 - p_l)/(1 - p_h))` and the delay `T ln(1/(1 - p_in))`, the times a one-pole
//!   response to a step takes between the thresholds of the sink pin; `p` is the fraction of
//!   the swing made (so a falling edge uses `1 - p` of its percentages).
//! - `ceff`: the driver waveform, a saturated ramp that crosses the output threshold of the
//!   driver at the driver delay and takes `slew * derate` between the slew thresholds of the
//!   driver, goes through the pole. The wire delay is the crossing of the input threshold of
//!   the sink pin minus the driver's own crossing, and the slew is the time between the slew
//!   thresholds of the sink pin divided by the slew derate, never below the driver slew. An
//!   Elmore delay below `1e-3` of the driver slew gives wire delay = Elmore delay and the
//!   driver slew.
//!
//! The rule is the behaviour of `OpenSTA` (`DmpCeff.cc`, `DelayCalcBase.cc`), written here from
//! the one-pole response; `OpenSTA` is a behavioural reference only.

use super::Fallback;
use super::ceff::progress;
use crate::delay::PinThr;
use crate::types::Rf;

/// The delay and slew at a sink, in ps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SinkOut {
    /// The wire delay from the driver output to the sink.
    pub delay: f64,
    /// The slew at the sink.
    pub slew: f64,
    /// Why the Elmore delay and the driver slew stand in for the waveform, if they do.
    pub fallback: Option<Fallback>,
}

/// The sink of a `lumped` net with Elmore delay `elmore`, driver slew `drv_slew` and edge `rf`
/// at the sink pin with thresholds `sink`.
#[must_use]
pub fn sink_lumped(elmore: f64, drv_slew: f64, sink: &PinThr, rf: Rf) -> SinkOut {
    let s = progress(sink, rf);
    SinkOut {
        delay: elmore * (1.0 / (1.0 - s.inp)).ln(),
        slew: drv_slew + elmore * ((1.0 - s.lo) / (1.0 - s.hi)).ln(),
        fallback: None,
    }
}

/// The sink of a `ceff` net: the driver delay is not needed (the wire delay is relative to it),
/// the driver slew `drv_slew` is that of the driver model (`CeffOut::drv_slew`), `drv` the
/// thresholds of the driver pin, `sink` those of the sink pin (with the library slew derate),
/// `elmore` the Elmore delay of the sink and `rf` the edge at the sink.
#[must_use]
pub fn sink_ceff(elmore: f64, drv_slew: f64, drv: &PinThr, sink: &PinThr, rf: Rf) -> SinkOut {
    let bypass = SinkOut {
        delay: elmore,
        slew: drv_slew,
        fallback: None,
    };
    if elmore <= 0.0 || elmore < 1e-3 * drv_slew {
        return bypass;
    }
    let (d, s) = (progress(drv, rf), progress(sink, rf));
    // The ramp takes `t_ramp` for the whole swing and reaches the output threshold of the
    // driver after `d.out * t_ramp`.
    let t_ramp = drv_slew * drv.derate / (d.hi - d.lo);
    let cross = |p: f64| crossing(p, t_ramp, elmore);
    let (t_in, t_lo, t_hi) = (cross(s.inp), cross(s.lo), cross(s.hi));
    let delay = t_in - d.out * t_ramp;
    let slew = ((t_hi - t_lo) / sink.derate).max(drv_slew);
    if delay.is_finite() && slew.is_finite() {
        SinkOut {
            delay,
            slew,
            fallback: None,
        }
    } else {
        SinkOut {
            fallback: Some(Fallback::Sink),
            ..bypass
        }
    }
}

/// The response at time `t` of a pole with time constant `tau` to a saturated ramp of duration
/// `t_ramp` (a step for 0) and swing 1.
///
/// After the ramp the form `1 - tau/T (e^{(T - t)/tau} - e^{-t/tau})` has no exponent above 0,
/// so it cannot overflow when `T/tau` is large.
fn pole_response(t: f64, t_ramp: f64, tau: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    if t_ramp <= 0.0 {
        return 1.0 - (-t / tau).exp();
    }
    if t <= t_ramp {
        (t - tau * (1.0 - (-t / tau).exp())) / t_ramp
    } else {
        1.0 - tau / t_ramp * (((t_ramp - t) / tau).exp() - (-t / tau).exp())
    }
}

/// The time at which the response first reaches `p`, by bisection over a fixed number of
/// halvings so the result is the same on every run. The response rises monotonically.
fn crossing(p: f64, t_ramp: f64, tau: f64) -> f64 {
    let (mut lo, mut hi) = (0.0, t_ramp + 60.0 * tau);
    let at_end = pole_response(hi, t_ramp, tau);
    if at_end.is_nan() || at_end < p {
        return f64::NAN;
    }
    for _ in 0..100 {
        let mid = f64::midpoint(lo, hi);
        if pole_response(mid, t_ramp, tau) < p {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    f64::midpoint(lo, hi)
}

#[cfg(test)]
#[allow(
    clippy::manual_midpoint,
    clippy::many_single_char_names,
    clippy::float_cmp,
    reason = "hand values in numeric tests"
)]
mod tests {
    use super::*;
    use crate::delay::PinThr;

    /// 50 percent input and output thresholds, 20 and 80 percent slew thresholds, derate 1.
    fn thr() -> PinThr {
        PinThr {
            input: [50.0; 2],
            output: [50.0; 2],
            slew_lower: [20.0; 2],
            slew_upper: [80.0; 2],
            derate: 1.0,
        }
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-9 * b.abs().max(1.0)
    }

    #[test]
    fn lumped_sink_slew_formula() {
        let (t, drv) = (10.0, 30.0);
        let o = sink_lumped(t, drv, &thr(), Rf::Rise);
        // delay = T ln 2, slew = drv + T ln((1 - 0.2)/(1 - 0.8)) = drv + T ln 4.
        assert!(near(o.delay, 10.0 * 2.0_f64.ln()), "{}", o.delay);
        assert!(near(o.slew, 30.0 + 10.0 * 4.0_f64.ln()), "{}", o.slew);
        assert_eq!(o.fallback, None);
    }

    #[test]
    fn lumped_falling_edge_uses_the_fraction_of_the_swing_made() {
        // A falling edge with an input threshold of 30 percent and slew thresholds of 10 and
        // 90 percent: the fractions made are 0.7, 0.1 and 0.9. delay = T ln(1/(1-0.7)).
        let t = PinThr {
            input: [50.0, 30.0],
            output: [50.0; 2],
            slew_lower: [10.0; 2],
            slew_upper: [90.0; 2],
            derate: 1.0,
        };
        let o = sink_lumped(10.0, 0.0, &t, Rf::Fall);
        assert!(near(o.delay, 10.0 * (1.0 / 0.3_f64).ln()), "{}", o.delay);
        assert!(near(o.slew, 10.0 * (0.9_f64 / 0.1).ln()), "{}", o.slew);
    }

    #[test]
    fn tiny_elmore_passes_driver_slew() {
        // Below 1e-3 of the driver slew: wire delay is the Elmore delay, slew the driver's.
        let o = sink_ceff(0.0299, 30.0, &thr(), &thr(), Rf::Rise);
        assert_eq!((o.delay, o.slew, o.fallback), (0.0299, 30.0, None));
        // Above the limit the waveform is used and the slew moves.
        let o = sink_ceff(3.0, 30.0, &thr(), &thr(), Rf::Rise);
        assert!(o.slew > 30.0, "{}", o.slew);
        let o = sink_ceff(0.0, 30.0, &thr(), &thr(), Rf::Rise);
        assert_eq!((o.delay, o.slew), (0.0, 30.0));
    }

    #[test]
    fn elmore_just_above_the_limit_does_not_overflow() {
        // Elmore 1.5e-3 of the slew: the ramp lasts about 1100 time constants, which
        // overflowed the closed form `exp_m1(T/tau)`. The result is a real waveform result.
        let o = sink_ceff(0.045, 30.0, &thr(), &thr(), Rf::Rise);
        assert_eq!(o.fallback, None);
        assert!(o.delay.is_finite() && near(o.delay, 0.045), "{}", o.delay);
        assert!(o.slew.is_finite() && o.slew >= 30.0, "{}", o.slew);
    }

    #[test]
    fn step_driver_gives_the_pole_response() {
        // A driver slew of 0 is a step into the pole: delay T ln 2, slew T ln 4.
        let o = sink_ceff(10.0, 0.0, &thr(), &thr(), Rf::Rise);
        assert!(near(o.delay, 10.0 * 2.0_f64.ln()), "{}", o.delay);
        assert!(near(o.slew, 10.0 * 4.0_f64.ln()), "{}", o.slew);
    }

    #[test]
    fn sink_crossing_uses_the_input_threshold_of_the_sink_pin() {
        // Step driver; the sink pin has an input threshold of 30 percent and the driver an
        // output threshold of 50 percent: the delay is T ln(1/0.7) and is measured from the
        // driver crossing, which is at 0 for a step.
        let mut sink = thr();
        sink.input = [30.0; 2];
        let o = sink_ceff(10.0, 0.0, &thr(), &sink, Rf::Rise);
        assert!(near(o.delay, 10.0 * (1.0_f64 / 0.7).ln()), "{}", o.delay);
        // The output threshold of the sink pin is not read.
        let mut sink = thr();
        sink.output = [10.0; 2];
        let o = sink_ceff(10.0, 0.0, &thr(), &sink, Rf::Rise);
        assert!(near(o.delay, 10.0 * 2.0_f64.ln()), "{}", o.delay);
    }

    #[test]
    fn derate_scales_the_ramp_and_the_result_consistently() {
        // With a derate of 0.6 the waveform takes `slew * 0.6` between the thresholds. A pole
        // that barely filters it must give back the driver slew: the ramp is built with the
        // derate and the output divides by it.
        let mut t = thr();
        t.derate = 0.6;
        let o = sink_ceff(0.05, 30.0, &t, &t, Rf::Rise);
        assert!(o.slew >= 30.0 && o.slew < 30.01, "{}", o.slew);
        // A slower pole: the same waveform measured without the derate would give a slew that
        // is 0.6 times smaller and be clamped to the driver slew. With the derate the result
        // equals that of derate 1 at the same measured duration.
        let derated = sink_ceff(8.0, 30.0, &t, &t, Rf::Rise);
        let plain = sink_ceff(8.0, 18.0, &thr(), &thr(), Rf::Rise);
        assert!(
            near(derated.slew * 0.6, plain.slew),
            "{derated:?} {plain:?}"
        );
        assert!(near(derated.delay, plain.delay));
    }

    #[test]
    fn ramp_through_a_pole_matches_the_closed_form() {
        // Ramp of duration 50, tau 20. At the end of the ramp the response is
        // (T - tau (1 - e^{-T/tau})) / T.
        let want = (50.0 - 20.0 * (1.0 - (-2.5_f64).exp())) / 50.0;
        assert!(near(pole_response(50.0, 50.0, 20.0), want));
        // The two branches agree at the end of the ramp.
        let just_after = pole_response(50.0 + 1e-9, 50.0, 20.0);
        assert!((just_after - want).abs() < 1e-9);
        // The crossing inverts the response.
        let t = crossing(0.5, 50.0, 20.0);
        assert!((pole_response(t, 50.0, 20.0) - 0.5).abs() < 1e-12);
    }

    #[test]
    fn sink_slew_never_below_driver() {
        // A tiny pole barely filters the ramp; the slew stays at least the driver's, also
        // with a derate above 1 that would shrink it.
        let mut t = thr();
        t.derate = 2.0;
        let o = sink_ceff(0.5, 30.0, &t, &t, Rf::Rise);
        assert_eq!(o.slew, 30.0);
        // With derate 1 the same sink is slower than the driver by a small amount.
        let o = sink_ceff(0.5, 30.0, &thr(), &thr(), Rf::Rise);
        assert!(o.slew > 30.0 && o.slew < 30.1, "{}", o.slew);
    }

    #[test]
    fn long_net_degrades_slew() {
        // Slew grows with the Elmore delay.
        let s = |t| sink_ceff(t, 30.0, &thr(), &thr(), Rf::Rise).slew;
        assert!(
            s(5.0) < s(20.0) && s(20.0) < s(80.0),
            "{} {} {}",
            s(5.0),
            s(20.0),
            s(80.0)
        );
        // For a large Elmore delay the slew is close to the one-pole step value T ln 4.
        assert!((s(1000.0) / (1000.0 * 4.0_f64.ln()) - 1.0).abs() < 0.02);
    }

    #[test]
    fn unusable_waveform_falls_back_with_a_reason() {
        let o = sink_ceff(f64::NAN, 30.0, &thr(), &thr(), Rf::Rise);
        // NaN is not below the limits, so the waveform path runs and is refused.
        assert_eq!(o.fallback, Some(Fallback::Sink));
        assert!(o.delay.is_nan() && o.slew == 30.0);
    }
}
