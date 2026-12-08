//! Tests of the waveform at a sink from a driving-point waveform.
#![allow(
    clippy::many_single_char_names,
    clippy::float_cmp,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "hand values in numeric tests"
)]

use super::*;

/// A driving point of six pieces and a two-term tail (`1 - v = 0.12 e^{-0.2 u} + 0.08 e^{-0.05 u}`
/// after the last vertex, `v = 0.8` there).
pub(in crate::wire) fn six_pieces() -> Shape {
    let v = [0.0, 0.2, 0.35, 0.5, 0.6, 0.7, 0.8];
    let t = [0.0, 6.0, 9.0, 13.0, 16.5, 21.0, 27.0];
    let mut vv = [0.0; POINTS];
    let mut tt = [0.0; POINTS];
    vv[..7].copy_from_slice(&v);
    tt[..7].copy_from_slice(&t);
    Shape {
        n: 7,
        v: vv,
        t: tt,
        m: None,
        tail: Some(Tail {
            n: 2,
            a: [0.12, 0.08],
            p: [0.2, 0.05],
        }),
    }
}

const H: f64 = 0.002;

/// The shape stretched in time by the factor `s`, written out here (the times and the rates of the
/// tail), not by [`Shape::stretched`].
pub(in crate::wire) fn scaled(shape: &Shape, s: f64) -> Shape {
    let mut out = *shape;
    for k in 0..shape.n {
        out.t[k] = shape.t[k] * s;
    }
    if let Some(tail) = &mut out.tail {
        for k in 0..tail.n {
            tail.p[k] = shape.tail.unwrap().p[k] / s;
        }
    }
    out
}

/// The pole `tau` driven by the shape, by the classical Runge-Kutta method with a small step:
/// the voltage at each step.
pub(in crate::wire) fn integrate(shape: &Shape, tau: f64, until: f64) -> Vec<f64> {
    let f = |t: f64, y: f64| (shape.at(t) - y) / tau;
    let mut y = 0.0;
    let mut out = vec![0.0];
    let steps = (until / H) as usize;
    for k in 0..steps {
        let t = k as f64 * H;
        let k1 = f(t, y);
        let k2 = f(t + 0.5 * H, y + 0.5 * H * k1);
        let k3 = f(t + 0.5 * H, y + 0.5 * H * k2);
        let k4 = f(t + H, y + H * k3);
        y += H / 6.0 * (k1 + 2.0 * k2 + 2.0 * k3 + k4);
        out.push(y);
    }
    out
}

/// The first time the integrated voltage makes `p`, by linear interpolation of the steps.
pub(in crate::wire) fn crossing_of(y: &[f64], p: f64) -> f64 {
    let k = y.iter().position(|v| *v >= p).unwrap();
    let f = (p - y[k - 1]) / (y[k] - y[k - 1]);
    (k as f64 - 1.0 + f) * H
}

#[test]
fn a_piecewise_linear_input_through_one_pole_follows_the_integration() {
    // Without a tail the last voltage is held.
    let mut shape = six_pieces();
    shape.tail = None;
    for tau in [0.5, 4.0, 15.0] {
        let y = integrate(&shape, tau, 200.0);
        let th = shape.through(tau);
        for (k, v) in y.iter().enumerate().step_by(2500) {
            let t = k as f64 * H;
            assert!(
                (th.at(t) - v).abs() < 1e-6,
                "tau {tau} t {t}: {} {v}",
                th.at(t)
            );
        }
        for p in [0.1, 0.2, 0.5, 0.7, 0.79] {
            let (got, want) = (th.crossing(p), crossing_of(&y, p));
            assert!(
                (got - want).abs() < 1e-3,
                "tau {tau} p {p}: {got} against {want}"
            );
        }
    }
}

#[test]
fn the_tail_through_one_pole_follows_the_integration() {
    let shape = six_pieces();
    for tau in [0.5, 4.0, 15.0, 5.0] {
        let y = integrate(&shape, tau, 250.0);
        let th = shape.through(tau);
        // Only the tail: after the last vertex.
        for (k, v) in y.iter().enumerate().skip(14_000).step_by(3000) {
            let t = k as f64 * H;
            assert!(
                (th.at(t) - v).abs() < 1e-6,
                "tau {tau} t {t}: {} {v}",
                th.at(t)
            );
        }
        for p in [0.8, 0.85, 0.9, 0.95] {
            let (got, want) = (th.crossing(p), crossing_of(&y, p));
            assert!(
                (got - want).abs() < 1e-3,
                "tau {tau} p {p}: {got} against {want}"
            );
        }
    }
}

#[test]
fn a_single_ramp_through_the_pole_is_the_closed_form() {
    let shape = Shape::ramp().stretched(0.2, 0.8, 30.0).unwrap();
    let dt = 30.0 / 0.6;
    assert!((shape.t[1] - dt).abs() < 1e-12);
    let tau = 7.0;
    let th = shape.through(tau);
    for t in [1.0, 20.0, 49.0, 50.0, 80.0, 200.0] {
        let want = if t <= dt {
            (t - tau * (1.0 - (-t / tau).exp())) / dt
        } else {
            1.0 - tau / dt * (((dt - t) / tau).exp() - (-t / tau).exp())
        };
        assert!(
            (th.at(t) - want).abs() < 1e-12,
            "t {t}: {} {want}",
            th.at(t)
        );
    }
}

#[test]
fn the_stretch_gives_the_span_and_scales_the_tail() {
    let shape = six_pieces();
    let (lo, hi) = (0.2, 0.8);
    let span = shape.crossing(hi) - shape.crossing(lo);
    let s = shape.stretched(lo, hi, 2.0 * span).unwrap();
    assert!((s.crossing(hi) - s.crossing(lo) - 2.0 * span).abs() < 1e-12);
    // Twice as slow: the tail has half the rates and the same coefficients.
    let (a, b) = (shape.tail.unwrap(), s.tail.unwrap());
    assert!((b.p[0] - a.p[0] / 2.0).abs() < 1e-15 && b.a == a.a);
    // The voltage at twice the time is the same.
    assert!((s.at(100.0) - shape.at(50.0)).abs() < 1e-12);
    // A slew that is not positive or not a number gives none.
    assert_eq!(shape.stretched(lo, hi, 0.0), None);
    assert_eq!(shape.stretched(lo, hi, f64::NAN), None);
}

#[test]
fn the_crossings_of_the_input_are_the_vertices_and_the_tail() {
    let shape = six_pieces();
    assert_eq!(shape.crossing(0.5), 13.0);
    assert!((shape.crossing(0.425) - 11.0).abs() < 1e-12);
    // In the tail: 1 - v = 0.12 e^{-0.2 u} + 0.08 e^{-0.05 u} = 0.1 at some u.
    let t = shape.crossing(0.9);
    let u = t - 27.0;
    assert!((0.12 * (-0.2 * u).exp() + 0.08 * (-0.05 * u).exp() - 0.1).abs() < 1e-9);
    // A held ramp never makes more than it holds.
    assert!(Shape::ramp().crossing(1.5).is_nan());
}
