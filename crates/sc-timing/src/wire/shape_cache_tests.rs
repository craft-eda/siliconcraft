//! Tests of the shape cache: one solve for the sinks of a net.

#![allow(
    clippy::many_single_char_names,
    reason = "hand values in numeric tests"
)]

use super::*;
use crate::wire::wave::tests::setup;

const PI: Pi = Pi {
    c1: 10.0,
    r: 1.0,
    c2: 2.0,
};

/// The sinks of a net ask for the same driver arc at the same slew on the same pi: the solve runs
/// once for the net and the edge, not once for each of 50 sinks, and every sink gets the bits of a
/// fresh solve.
#[test]
fn fifty_sinks_cost_one_solve() {
    clear();
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let want = solve_once(&p, a, &thr, Rf::Rise, 40.0, PI).unwrap();
    let before = solves();
    for _ in 0..50 {
        let got = arc_shape(&p, a, &thr, Rf::Rise, 40.0, PI).unwrap();
        assert_eq!(got.0.to_bits(), want.0.to_bits());
        assert_eq!(got.1, want.1);
    }
    assert_eq!(solves() - before, 1);
    // Another slew (the early side of the same net), another pi and another library are other
    // keys, each solved once.
    for _ in 0..50 {
        arc_shape(&p, a, &thr, Rf::Rise, 41.0, PI).unwrap();
    }
    assert_eq!(solves() - before, 2);
    let other = Pi { c1: 11.0, ..PI };
    for _ in 0..50 {
        arc_shape(&p, a, &thr, Rf::Rise, 40.0, other).unwrap();
    }
    assert_eq!(solves() - before, 3);
    let (q, qid) = setup();
    let qa = &q.arcs_of(qid)[0];
    for _ in 0..50 {
        arc_shape(&q, qa, &thr, Rf::Rise, 40.0, PI).unwrap();
    }
    assert_eq!(solves() - before, 4);
    // An arc with no waveform for the edge is no solve and no entry.
    assert_eq!(arc_shape(&p, a, &thr, Rf::Fall, 40.0, PI), None);
    assert_eq!(solves() - before, 4);
}

/// A failure (a slew that is no number) is kept as well, so a net that cannot be solved does not
/// try again for each sink.
#[test]
fn a_failure_is_solved_once_too() {
    clear();
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let before = solves();
    for _ in 0..20 {
        assert_eq!(arc_shape(&p, a, &thr, Rf::Rise, f64::NAN, PI), None);
    }
    assert_eq!(solves() - before, 1);
}

/// The shape of a solve is the smooth curve through the thresholds of the solve: its crossing of
/// each threshold is the solve's time, so the driver delay and slew do not change, and it has no
/// slope break at the output threshold.
#[test]
fn the_shape_of_a_solve_is_smooth_through_its_thresholds() {
    use crate::wire::wave::solve;
    let (p, id) = setup();
    let a = &p.arcs_of(id)[0];
    let thr = p.pins_of(id)[1].thresholds;
    let s = solve(&p, a, &thr, Rf::Rise, 40.0, PI).unwrap();
    let (_, shape) = arc_shape(&p, a, &thr, Rf::Rise, 40.0, PI).unwrap();
    assert!(!shape.is_ramp());
    for k in 0..s.frac.len() {
        let want = s.time[k] - s.t_zero;
        assert!(
            (shape.crossing(s.frac[k]) - want).abs() < 1e-9,
            "threshold {k}: {} against {want}",
            shape.crossing(s.frac[k])
        );
    }
    // The slope just before and just after the output threshold is the same.
    let t = s.time[1] - s.t_zero;
    let th = shape.crossing(s.frac[1]);
    assert!((th - t).abs() < 1e-9);
    let e = 1e-4;
    let before = (shape.at(th) - shape.at(th - e)) / e;
    let after = (shape.at(th + e) - shape.at(th)) / e;
    assert!(
        (before - after).abs() < 1e-3 * before.abs().max(1e-12),
        "slopes {before} {after}"
    );
}
