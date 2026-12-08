#![allow(
    clippy::manual_midpoint,
    clippy::many_single_char_names,
    clippy::float_cmp,
    reason = "hand values in numeric tests"
)]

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

/// An ideal ramp: no driver resistance. The shape of the argument of `sink_ceff`.
#[allow(clippy::unnecessary_wraps, reason = "the closure type of the drive")]
fn ramp() -> Result<Drive, (Drive, Fallback)> {
    Ok(Drive {
        rd: 0.0,
        pi: Pi::lumped(0.0),
        shape: None,
    })
}

fn driven(rd: f64, c2: f64, r: f64, c1: f64) -> impl Fn() -> Result<Drive, (Drive, Fallback)> {
    move || {
        Ok(Drive {
            rd,
            pi: Pi { c1, r, c2 },
            shape: None,
        })
    }
}

/// The ramp of duration `t_ramp` (swing 1) through one pole `tau`: closed form.
fn pole_response(t: f64, t_ramp: f64, tau: f64) -> f64 {
    if t <= 0.0 {
        return 0.0;
    }
    if t <= t_ramp {
        (t - tau * (1.0 - (-t / tau).exp())) / t_ramp
    } else {
        1.0 - tau / t_ramp * (((t_ramp - t) / tau).exp() - (-t / tau).exp())
    }
}

/// The first time a monotone `f` reaches `p` on `[0, hi]`, by a long bisection.
fn bisect(f: impl Fn(f64) -> f64, p: f64, hi: f64) -> f64 {
    let (mut lo, mut hi) = (0.0, hi);
    for _ in 0..200 {
        let m = (lo + hi) / 2.0;
        if f(m) < p {
            lo = m;
        } else {
            hi = m;
        }
    }
    (lo + hi) / 2.0
}

/// The source ramp behind `rd` into `C2 - R - C1`, the near node buffered into one pole `tau`:
/// the voltage at the far end of that pole over time, by the classical Runge-Kutta method.
fn integrate(rd: f64, pi: Pi, tau: f64, dt: f64, h: f64, t_end: f64) -> Vec<(f64, f64)> {
    let src = |t: f64| (t / dt).clamp(0.0, 1.0);
    let deriv = |t: f64, y: [f64; 3]| {
        let [v2, v1, vs] = y;
        let i_r = (v2 - v1) / pi.r;
        [
            ((src(t) - v2) / rd - i_r) / pi.c2,
            i_r / pi.c1,
            (v2 - vs) / tau,
        ]
    };
    let mut y = [0.0; 3];
    let mut t = 0.0;
    let mut out = vec![(0.0, 0.0)];
    while t < t_end {
        let k1 = deriv(t, y);
        let a = |k: [f64; 3], s: f64| [y[0] + s * k[0], y[1] + s * k[1], y[2] + s * k[2]];
        let k2 = deriv(t + h / 2.0, a(k1, h / 2.0));
        let k3 = deriv(t + h / 2.0, a(k2, h / 2.0));
        let k4 = deriv(t + h, a(k3, h));
        for i in 0..3 {
            y[i] += h / 6.0 * (k1[i] + 2.0 * k2[i] + 2.0 * k3[i] + k4[i]);
        }
        t += h;
        out.push((t, y[2]));
    }
    out
}

fn first_crossing(w: &[(f64, f64)], p: f64) -> f64 {
    let i = w.iter().position(|x| x.1 >= p).unwrap();
    let ((t0, v0), (t1, v1)) = (w[i - 1], w[i]);
    t0 + (p - v0) / (v1 - v0) * (t1 - t0)
}

#[test]
fn lumped_sink_slew_formula() {
    let (t, drv) = (10.0, 30.0);
    let o = sink_lumped(t, drv, &thr(), &thr(), Rf::Rise);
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
    let o = sink_lumped(10.0, 0.0, &t, &t, Rf::Fall);
    assert!(near(o.delay, 10.0 * (1.0 / 0.3_f64).ln()), "{}", o.delay);
    assert!(near(o.slew, 10.0 * (0.9_f64 / 0.1).ln()), "{}", o.slew);
}

#[test]
fn tiny_elmore_passes_driver_slew_and_never_asks_for_the_drive() {
    // Below 1e-3 of the driver slew: wire delay is the Elmore delay, slew the driver's, and the
    // driver resistance is not worked out.
    let never = || -> Result<Drive, (Drive, Fallback)> { panic!("asked for the drive") };
    let o = sink_ceff(0.0299, 30.0, never, &thr(), &thr(), Rf::Rise);
    assert_eq!((o.delay, o.slew, o.fallback), (0.0299, 30.0, None));
    let o = sink_ceff(0.0, 30.0, never, &thr(), &thr(), Rf::Rise);
    assert_eq!((o.delay, o.slew), (0.0, 30.0));
    // Above the limit the waveform is used and the slew moves.
    let o = sink_ceff(3.0, 30.0, ramp, &thr(), &thr(), Rf::Rise);
    assert!(o.slew > 30.0, "{}", o.slew);
}

#[test]
fn an_ideal_ramp_through_the_pole_is_the_closed_form() {
    // Rd = 0: the driver slew is a linear ramp of 30 / 0.6 = 50 ps for the whole swing, and the
    // sink is that ramp through the pole of 20 ps.
    let (t_ramp, tau) = (50.0, 20.0);
    let o = sink_ceff(tau, 30.0, ramp, &thr(), &thr(), Rf::Rise);
    let f = |t| pole_response(t, t_ramp, tau);
    let hi = t_ramp + 60.0 * tau;
    let (t50, t20, t80) = (bisect(f, 0.5, hi), bisect(f, 0.2, hi), bisect(f, 0.8, hi));
    assert!((o.delay - (t50 - 0.5 * t_ramp)).abs() < 1e-6, "{o:?}");
    // The slew is the driver slew plus the growth of the span from the ramp to the sink.
    assert!((o.slew - (t80 - t20)).abs() < 1e-6, "{o:?}");
    assert_eq!(o.fallback, None);
}

#[test]
fn a_step_driver_gives_the_pole_response() {
    // A driver slew of 0 is a step into the pole: delay T ln 2, slew T ln 4.
    let o = sink_ceff(10.0, 0.0, ramp, &thr(), &thr(), Rf::Rise);
    assert!((o.delay - 10.0 * 2.0_f64.ln()).abs() < 1e-4, "{}", o.delay);
    assert!((o.slew - 10.0 * 4.0_f64.ln()).abs() < 1e-4, "{}", o.slew);
}

#[test]
fn the_sink_behind_a_shielding_resistance_matches_a_numerical_integration() {
    // A strong driver behind 1 kOhm into a far capacitance: the driving point has a long tail
    // that a ramp of the driver slew does not have, and the sink inherits it.
    let (rd, pi, tau) = (
        0.3,
        Pi {
            c2: 30.0,
            r: 1.0,
            c1: 100.0,
        },
        60.0,
    );
    let thr = thr();
    let drive = driven(rd, pi.c2, pi.r, pi.c1);
    // The ramp the rule finds for a driver slew of 40 ps, and the waveform of the circuit with
    // that ramp, measured between the thresholds.
    let point = driving_point(&drive().unwrap()).unwrap();
    let dt = ramp_for(&point, 0.2, 0.8, 40.0);
    let span = point.crossing(0.8, 0.0, dt) - point.crossing(0.2, 0.0, dt);
    assert!((span - 40.0).abs() < 1e-4, "{span}");
    let w = integrate(rd, pi, tau, dt, 2e-3, 2000.0);
    let num_slew = first_crossing(&w, 0.8) - first_crossing(&w, 0.2);
    let num_t50 = first_crossing(&w, 0.5);
    let o = sink_ceff(tau, 40.0, &drive, &thr, &thr, Rf::Rise);
    assert_eq!(o.fallback, None);
    assert!((o.slew - num_slew).abs() < 1e-2, "{o:?} {num_slew}");
    let t_out = point.crossing(0.5, 0.0, dt);
    assert!(
        (o.delay - (num_t50 - t_out)).abs() < 1e-2,
        "{o:?} {num_t50}"
    );
    // Today's rule, the ramp of the driver slew through the pole, is far below it.
    let r = sink_ceff(tau, 40.0, ramp, &thr, &thr, Rf::Rise);
    assert!(r.slew < 0.85 * o.slew, "{r:?} {o:?}");
}

#[test]
fn the_slew_grows_with_the_elmore_delay_and_stays_at_least_the_driver_slew() {
    let drive = driven(0.5, 20.0, 0.8, 200.0);
    let s = |t| sink_ceff(t, 150.0, &drive, &thr(), &thr(), Rf::Rise).slew;
    let ts = [0.2, 1.0, 5.0, 20.0, 80.0, 300.0, 1000.0];
    for w in ts.windows(2) {
        assert!(s(w[0]) <= s(w[1]), "{} {}", s(w[0]), s(w[1]));
    }
    assert!(ts.iter().all(|&t| s(t) >= 150.0));
}

#[test]
fn a_driver_slew_below_the_step_span_gives_the_step() {
    // The span of the step response of Rd into this pi is about 0.84 ns; a driver slew of 0.5 ns
    // has no ramp. The rule takes the step and adds the growth to the driver slew.
    let drive = driven(0.588, 167.7, 1.052, 750.1);
    let point = driving_point(&drive().unwrap()).unwrap();
    let step = ramp_for(&point, 0.2, 0.8, 500.0);
    // The smallest ramp of the search: a thousandth of its bound.
    assert!((step - 1e-3 * 500.0 / 0.6).abs() < 1e-12, "{step}");
    let o = sink_ceff(958.7, 500.0, &drive, &thr(), &thr(), Rf::Rise);
    assert_eq!(o.fallback, None);
    // The driver slew plus the growth of the span of the step from the driving point to the
    // sink.
    let at_sink = point.through(958.7);
    let span = |r: &Response| r.crossing(0.8, 0.0, step) - r.crossing(0.2, 0.0, step);
    let want = 500.0 + span(&at_sink) - span(&point);
    assert!((o.slew - want).abs() < 1e-9, "{o:?} {want}");
}

#[test]
fn derate_scales_the_ramp_and_the_result_consistently() {
    // With a derate of 0.6 the waveform takes `slew * 0.6` between the thresholds: the result
    // equals that of derate 1 at the same measured duration.
    let mut t = thr();
    t.derate = 0.6;
    let derated = sink_ceff(8.0, 30.0, ramp, &t, &t, Rf::Rise);
    let plain = sink_ceff(8.0, 18.0, ramp, &thr(), &thr(), Rf::Rise);
    assert!(
        (derated.slew * 0.6 - plain.slew).abs() < 1e-6,
        "{derated:?} {plain:?}"
    );
    assert!((derated.delay - plain.delay).abs() < 1e-6);
}

#[test]
fn the_sink_crossing_uses_the_input_threshold_of_the_sink_pin() {
    // Step driver; the sink pin has an input threshold of 30 percent: the delay is T ln(1/0.7).
    let mut sink = thr();
    sink.input = [30.0; 2];
    let o = sink_ceff(10.0, 0.0, ramp, &thr(), &sink, Rf::Rise);
    assert!(
        (o.delay - 10.0 * (1.0_f64 / 0.7).ln()).abs() < 1e-4,
        "{}",
        o.delay
    );
    // The output threshold of the sink pin is not read.
    let mut sink = thr();
    sink.output = [10.0; 2];
    let o = sink_ceff(10.0, 0.0, ramp, &thr(), &sink, Rf::Rise);
    assert!((o.delay - 10.0 * 2.0_f64.ln()).abs() < 1e-4, "{}", o.delay);
}

#[test]
fn a_fallback_of_the_drive_is_passed_on_with_the_ramp() {
    let noted = || {
        Err((
            Drive {
                rd: 0.0,
                pi: Pi::lumped(0.0),
                shape: None,
            },
            Fallback::DriveRes,
        ))
    };
    let o = sink_ceff(20.0, 30.0, noted, &thr(), &thr(), Rf::Rise);
    let r = sink_ceff(20.0, 30.0, ramp, &thr(), &thr(), Rf::Rise);
    assert_eq!(o.fallback, Some(Fallback::DriveRes));
    assert_eq!((o.delay, o.slew), (r.delay, r.slew));
}

#[test]
fn an_unusable_waveform_falls_back_with_a_reason() {
    let o = sink_ceff(f64::NAN, 30.0, ramp, &thr(), &thr(), Rf::Rise);
    // NaN is not below the limits, so the waveform path runs and is refused.
    assert_eq!(o.fallback, Some(Fallback::Sink));
    assert!(o.delay.is_nan() && o.slew == 30.0);
}

#[test]
fn the_ramp_search_agrees_with_a_long_bisection() {
    for (rd, c2, r, c1, want) in [
        (0.5, 20.0, 0.8, 200.0, 300.0),
        (0.588, 167.7, 1.052, 750.1, 900.0),
        (0.05, 5.0, 0.5, 20.0, 40.0),
    ] {
        let point = driving_point(&driven(rd, c2, r, c1)().unwrap()).unwrap();
        let span = |dt: f64| point.crossing(0.8, 0.0, dt) - point.crossing(0.2, 0.0, dt);
        let dt = ramp_for(&point, 0.2, 0.8, want);
        let long = bisect(span, want, want / 0.6);
        assert!((dt - long).abs() < 1e-5 * long, "{dt} {long}");
    }
}

type Case = (f64, f64, f64, f64, f64, f64, bool, Rf);

/// The cache of the driver side gives the bits of a fresh evaluation, also when other drivers,
/// slews and sinks come in between.
#[test]
fn the_driver_cache_gives_the_bits_of_a_fresh_evaluation() {
    let t = thr();
    let u = PinThr {
        slew_lower: [10.0; 2],
        slew_upper: [90.0; 2],
        derate: 0.5,
        ..thr()
    };
    // (rd, c2, r, c1, drv_slew, elmore, other sink thresholds, edge)
    let cases: Vec<Case> = vec![
        (2.0, 0.01, 0.5, 0.02, 40.0, 3.0, false, Rf::Rise),
        (2.0, 0.01, 0.5, 0.02, 40.0, 9.0, true, Rf::Rise),
        (2.0, 0.01, 0.5, 0.02, 41.0, 3.0, false, Rf::Rise),
        (2.0, 0.01, 0.5, 0.02, 40.0, 3.0, false, Rf::Fall),
        (2.5, 0.01, 0.5, 0.02, 40.0, 3.0, false, Rf::Rise),
        (2.0, 0.01, 0.6, 0.02, 40.0, 3.0, false, Rf::Rise),
        (2.0, 0.02, 0.5, 0.02, 40.0, 3.0, false, Rf::Rise),
        (2.0, 0.01, 0.5, 0.03, 40.0, 3.0, false, Rf::Rise),
        (2.0, 0.01, 0.5, 0.02, 40.0, 3.0, true, Rf::Rise),
        // A step: the duration is a millionth of the pole, so it follows the sink.
        (2.0, 0.01, 0.5, 0.02, 0.0, 3.0, false, Rf::Rise),
        (2.0, 0.01, 0.5, 0.02, 0.0, 9.0, false, Rf::Rise),
    ];
    let run = |order: Vec<usize>| -> Vec<(usize, SinkOut)> {
        clear_driver_cache();
        order
            .into_iter()
            .map(|i| {
                let (rd, c2, r, c1, slew, el, other, rf) = cases[i];
                let sink = if other { &u } else { &t };
                (i, sink_ceff(el, slew, driven(rd, c2, r, c1), &t, sink, rf))
            })
            .collect()
    };
    let n = cases.len();
    // One case at a time on an empty cache.
    let fresh: Vec<SinkOut> = (0..n).map(|i| run(vec![i])[0].1).collect();
    // All of them, several times over, on one thread: the cache is hit.
    let order: Vec<usize> = (0..3).flat_map(|_| (0..n).chain((0..n).rev())).collect();
    for (i, got) in run(order) {
        let w = fresh[i];
        assert_eq!(got.delay.to_bits(), w.delay.to_bits(), "delay of case {i}");
        assert_eq!(got.slew.to_bits(), w.slew.to_bits(), "slew of case {i}");
        assert_eq!(got.fallback, w.fallback, "fallback of case {i}");
    }
}

/// A 10/90 driver pin and a 20/80 sink pin: a waveform with a 100 ps span between 10 and 90
/// percent has a 75 ps span between 20 and 80 percent.
fn wide() -> PinThr {
    PinThr {
        slew_lower: [10.0; 2],
        slew_upper: [90.0; 2],
        ..thr()
    }
}

#[test]
fn slew_scale_converts_between_threshold_sets() {
    assert_eq!(
        slew_scale(&thr(), &thr(), Rf::Rise).to_bits(),
        1.0_f64.to_bits()
    );
    assert!(near(slew_scale(&wide(), &thr(), Rf::Rise), 0.75));
    assert!(near(slew_scale(&thr(), &wide(), Rf::Fall), 80.0 / 60.0));
    // A library slew is the span divided by the derate: a driver with derate 0.5 holds half
    // the span of the waveform, so a sink with derate 1 holds 0.5 of it, and the reverse
    // doubles it.
    let half = PinThr {
        derate: 0.5,
        ..thr()
    };
    assert!(near(slew_scale(&half, &thr(), Rf::Rise), 0.5));
    assert!(near(slew_scale(&thr(), &half, Rf::Rise), 2.0));
}

#[test]
fn a_net_with_no_wire_converts_the_slew_and_shifts_the_thresholds() {
    use crate::prop::fwd::sink_hop;
    // No wire: the sink slew is the driver slew in the table convention of the sink.
    let (d, s, f) = sink_hop(
        true,
        None,
        0,
        Some(&wide()),
        Some(&thr()),
        Rf::Rise,
        100.0,
        |_| unreachable!("no wire, no driver resistance"),
    );
    assert!(near(s, 75.0), "{s}");
    assert_eq!(f, None);
    // Both pins cross at 50 percent: no shift.
    assert!(near(d, 0.0), "{d}");
    // A sink input threshold of 60 percent against the 50 percent output of the driver: the
    // ramp takes 0.1 of its 125 ps full swing (100 ps between 10 and 90 percent is 0.8).
    let late = PinThr {
        input: [60.0; 2],
        ..thr()
    };
    let (d, _, _) = sink_hop(
        true,
        None,
        0,
        Some(&wide()),
        Some(&late),
        Rf::Rise,
        100.0,
        |_| unreachable!(),
    );
    assert!(near(d, 12.5), "{d}");
    // Same pins: the slew passes on bit for bit and there is no shift.
    let (d, s, _) = sink_hop(
        true,
        None,
        0,
        Some(&thr()),
        Some(&thr()),
        Rf::Rise,
        100.0,
        |_| unreachable!(),
    );
    assert_eq!(
        (d.to_bits(), s.to_bits()),
        (0.0_f64.to_bits(), 100.0_f64.to_bits())
    );
}

#[test]
fn the_derate_of_a_sink_converts_the_slew() {
    use crate::prop::fwd::sink_hop;
    let half = PinThr {
        derate: 0.5,
        ..thr()
    };
    let (_, s, _) = sink_hop(
        false,
        None,
        0,
        Some(&thr()),
        Some(&half),
        Rf::Rise,
        80.0,
        |_| unreachable!(),
    );
    // The physical span is 80; the table of the sink holds span / 0.5.
    assert!(near(s, 160.0), "{s}");
}

#[test]
fn lumped_and_ceff_sinks_start_from_the_converted_slew() {
    let o = sink_lumped(10.0, 100.0, &wide(), &thr(), Rf::Rise);
    assert!(near(o.slew, 75.0 + 10.0 * 4.0_f64.ln()), "{}", o.slew);
    // The ceff bypass (an Elmore delay below 1e-3 of the slew) passes the converted slew on.
    let o = sink_ceff(0.0, 100.0, ramp, &wide(), &thr(), Rf::Rise);
    assert!(near(o.slew, 75.0), "{}", o.slew);
    // With a wave, the slew stays at or above the converted base.
    let o = sink_ceff(10.0, 100.0, ramp, &wide(), &thr(), Rf::Rise);
    assert!(o.slew >= 75.0 && o.slew < 100.0, "{}", o.slew);
}

fn shaped(shape: Shape) -> impl Fn() -> Result<Drive, (Drive, Fallback)> {
    move || {
        Ok(Drive {
            rd: 3.0,
            pi: Pi {
                c1: 20.0,
                r: 1.0,
                c2: 4.0,
            },
            shape: Some(shape),
        })
    }
}

/// A single ramp as the shape is the ramp of `Rd = 0`: the bits of the effective capacitance
/// model with no driver resistance, whatever the resistance and the pi.
#[test]
fn a_single_ramp_shape_gives_the_bits_of_sink_ceff() {
    for (elmore, slew) in [(3.0, 40.0), (25.0, 60.0), (0.5, 120.0)] {
        for rf in Rf::ALL {
            let want = sink_ceff(elmore, slew, ramp, &thr(), &thr(), rf);
            let got = sink_ceff(elmore, slew, shaped(Shape::ramp()), &thr(), &thr(), rf);
            assert_eq!(got.delay.to_bits(), want.delay.to_bits());
            assert_eq!(got.slew.to_bits(), want.slew.to_bits());
            assert_eq!(got.fallback, want.fallback);
            // The resistance and the pi do change the result when there is no shape.
            let plain = sink_ceff(
                elmore,
                slew,
                driven(3.0, 4.0, 1.0, 20.0),
                &thr(),
                &thr(),
                rf,
            );
            assert_ne!(plain.slew.to_bits(), want.slew.to_bits());
        }
    }
}

/// The delay and slew of a sink from the shape by a numerical integration of the pole, on the
/// shape stretched in time by hand (the factor between the span of the shape between the
/// slew thresholds and the slew of the driver).
fn numeric_sink(shape: &Shape, elmore: f64, slew: f64, lo: f64, hi: f64, mid: f64) -> (f64, f64) {
    use crate::wire::shape::tests::{crossing_of, integrate};
    let s = slew / (shape.crossing(hi) - shape.crossing(lo));
    let by_hand = crate::wire::shape::tests::scaled(shape, s);
    let y = integrate(&by_hand, elmore, 400.0);
    let point_span = by_hand.crossing(hi) - by_hand.crossing(lo);
    let span = crossing_of(&y, hi) - crossing_of(&y, lo);
    (
        crossing_of(&y, mid) - by_hand.crossing(mid),
        slew + (span - point_span),
    )
}

#[test]
fn a_shaped_sink_follows_the_integration_of_the_stretched_shape() {
    let shape = crate::wire::shape::tests::six_pieces();
    for (elmore, slew) in [(3.0, 40.0), (12.0, 40.0), (12.0, 90.0), (30.0, 25.0)] {
        let o = sink_ceff(elmore, slew, shaped(shape), &thr(), &thr(), Rf::Rise);
        let (delay, grown) = numeric_sink(&shape, elmore, slew, 0.2, 0.8, 0.5);
        assert!(
            (o.delay - delay).abs() < 2e-3 && (o.slew - grown).abs() < 2e-3,
            "elmore {elmore} slew {slew}: {} {} against {delay} {grown}",
            o.delay,
            o.slew
        );
        assert_eq!(o.fallback, None);
    }
}

/// Without the stretch the shape would keep the slew of its own solve: a driver slew twice as long
/// gives a slower sink, so the sink slew grows with the driver slew.
#[test]
fn the_sink_slew_follows_the_driver_slew_not_the_slew_of_the_shape() {
    let shape = crate::wire::shape::tests::six_pieces();
    let own = shape.crossing(0.8) - shape.crossing(0.2);
    let slow = sink_ceff(10.0, 4.0 * own, shaped(shape), &thr(), &thr(), Rf::Rise);
    let fast = sink_ceff(10.0, own, shaped(shape), &thr(), &thr(), Rf::Rise);
    // The same pole delays a slow driver by less than a fast one relative to its slew.
    assert!(slow.slew >= 4.0 * own && fast.slew >= own);
    assert!(
        (slow.slew - 4.0 * own) < 0.6 * (fast.slew - own),
        "{} {} {own}",
        slow.slew,
        fast.slew
    );
}

#[test]
fn a_missing_shape_falls_back_to_the_resistance_and_is_noted() {
    use crate::prop::fwd::sink_hop_with;
    let wire = crate::para::NetWire::new(
        [Pi {
            c1: 20.0,
            r: 1.0,
            c2: 4.0,
        }; 2],
        [vec![12.0], vec![12.0]],
    );
    let none = |_pi: Pi| -> Result<Shape, Fallback> { Err(Fallback::WaveShape) };
    let (d, s, f) = sink_hop_with(
        true,
        Some(&wire),
        0,
        (Some(&thr()), Some(&thr())),
        Rf::Rise,
        40.0,
        (|_| Ok(3.0), Some(none)),
    );
    assert_eq!(f, Some(Fallback::WaveShape));
    let rd_only = sink_ceff(
        12.0,
        40.0,
        driven(3.0, 4.0, 1.0, 20.0),
        &thr(),
        &thr(),
        Rf::Rise,
    );
    assert_eq!(
        (d.to_bits(), s.to_bits()),
        (rd_only.delay.to_bits(), rd_only.slew.to_bits())
    );
}
