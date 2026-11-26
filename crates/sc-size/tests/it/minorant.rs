//! The slew minorants: each sign case of the fitted slew part is below the line on 1000 points of
//! the domain, has a slope of at least 0, and the constant bound is the least value.
#![allow(clippy::cast_precision_loss, reason = "test code")]

use sc_size::group::{chord_envelope, minorant, phi_min};

fn phi(a: f64, c: f64, e: f64, s: f64) -> f64 {
    a + c * s + e * s.ln()
}

/// `(a, c, e)` for each sign case of `c` and `e`, with a positive and a negative start.
const CASES: &[(f64, f64, f64)] = &[
    (10.0, 0.2, 5.0),   // e > 0, c > 0: concave, increasing
    (10.0, -0.01, 8.0), // e > 0, c < 0: concave, may fall at the end
    (10.0, 0.3, -2.0),  // e < 0, c > 0: convex, may fall at the start
    (10.0, -0.1, -3.0), // e < 0, c < 0: falling
    (10.0, 0.4, 0.0),   // e = 0, c > 0
    (10.0, -0.4, 0.0),  // e = 0, c < 0
    (-5.0, 0.0, 6.0),   // c = 0
    (-5.0, 0.0, -6.0),
    (3.0, 0.0, 0.0),
];

#[test]
fn every_sign_case_is_below_the_line_with_a_slope_of_at_least_zero() {
    let (lo, hi) = (4.0, 600.0);
    for &(a, c, e) in CASES {
        let (p, q) = minorant(a, c, e, lo, hi);
        assert!(q >= 0.0, "slope {q} for {a} {c} {e}");
        let mut least = f64::INFINITY;
        for j in 0..1000 {
            let s = lo + (hi - lo) * f64::from(j) / 999.0;
            let v = phi(a, c, e, s);
            least = least.min(v);
            assert!(
                p + q * s <= v + 1e-9,
                "minorant above the line at {s} for {a} {c} {e}: {} > {v}",
                p + q * s
            );
        }
        let m0 = phi_min(a, c, e, lo, hi);
        assert!(m0 <= least + 1e-9, "{m0} > sampled least {least}");
        // The constant bound is tight: the sampled least is within the grid error of it.
        assert!(least - m0 < 0.5, "M0 {m0} far from sampled least {least}");
    }
}

#[test]
fn a_falling_line_is_replaced_by_its_least_value_not_by_a_negative_slope() {
    let (p, q) = minorant(10.0, -0.4, 0.0, 4.0, 600.0);
    assert!(q.abs() < 1e-12);
    assert!((p - (10.0 - 0.4 * 600.0)).abs() < 1e-9, "{p}");
}

#[test]
fn the_chord_of_the_minimum_over_the_pieces_is_below_every_piece() {
    let (lo, hi) = (4.0, 600.0);
    let pieces: Vec<(f64, f64)> = CASES
        .iter()
        .map(|&(a, c, e)| minorant(a, c, e, lo, hi))
        .collect();
    let (p, q) = chord_envelope(&pieces, lo, hi);
    assert!(q >= 0.0);
    for j in 0..1000 {
        let s = lo + (hi - lo) * f64::from(j) / 999.0;
        for &(pp, qq) in &pieces {
            assert!(p + q * s <= pp + qq * s + 1e-9, "at {s}");
        }
    }
    // Two crossing lines: the chord through the minimum at both ends is below their minimum.
    let (p, q) = chord_envelope(&[(0.0, 2.0), (50.0, 0.0)], 0.0, 100.0);
    for s in [0.0, 10.0, 25.0, 40.0, 100.0] {
        assert!(p + q * s <= (2.0 * s).min(50.0) + 1e-9, "at {s}");
    }
}
