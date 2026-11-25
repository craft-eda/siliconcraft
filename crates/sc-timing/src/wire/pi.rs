//! The pi model of the driving-point admittance of an RC tree.
//!
//! O'Brien and Savarino (ICCAD 1989, reprinted in *The Best of ICCAD*, Kluwer 2003, pp. 393 to
//! 402) expand the driving-point admittance `Y(s) = y1 s + y2 s^2 + y3 s^3 + ...` (eq. 8) of the
//! net and match the first three terms with a pi circuit, `C2` at the driver, a resistor `R`
//! and `C1` behind it (eq. 13):
//!
//! ```text
//! C1 = y2^2 / y3          (eq. 14)
//! C2 = y1 - y2^2 / y3     (eq. 15)
//! R  = -y3^2 / y2^3       (eq. 16)
//! ```
//!
//! The coefficients are propagated from the leaves to the root with their rules: a lumped
//! capacitor `C` to ground adds `C` to `y1` (eq. 19 to 21, p. 399), a uniform distributed RC
//! segment of total `R` and `C` maps `(y1, y2, y3)` by eq. 25 to 27 (p. 399), and branches in
//! parallel add term by term (eq. 30 to 32, p. 400). Every tree edge is a distributed segment,
//! so the moments of a long edge are exact; only the pin capacitances are lumped. The
//! series-resistor rule (eq. 22 to 24) is the case `C = 0` of eq. 25 to 27; the tests use it
//! for hand values.

use super::Fallback;
use super::elmore::RcTree;

/// A pi model: `c2` at the driver, `r` between, `c1` behind the resistor. fF and kOhm.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pi {
    /// The far capacitance, behind the resistor.
    pub c1: f64,
    /// The resistance.
    pub r: f64,
    /// The near capacitance, at the driver.
    pub c2: f64,
}

impl Pi {
    /// The purely capacitive pi of total capacitance `c`.
    #[must_use]
    pub fn lumped(c: f64) -> Pi {
        Pi {
            c1: 0.0,
            r: 0.0,
            c2: c,
        }
    }

    /// The total capacitance `c1 + c2`, which is `y1`.
    #[must_use]
    pub fn total(&self) -> f64 {
        self.c1 + self.c2
    }
}

/// The admittance coefficients behind a uniform distributed RC segment of total resistance `r` and
/// total capacitance `c` that has the admittance `y` at its far end (eq. 25 to 27).
#[must_use]
pub fn series(y: [f64; 3], r: f64, c: f64) -> [f64; 3] {
    let [y1, y2, y3] = y;
    [
        y1 + c,
        y2 - r * (y1 * y1 + c * y1 + c * c / 3.0),
        y3 - r * (2.0 * y1 * y2 + c * y2)
            + r * r
                * (y1 * y1 * y1
                    + 4.0 / 3.0 * c * y1 * y1
                    + 2.0 / 3.0 * c * c * y1
                    + 2.0 / 15.0 * c * c * c),
    ]
}

impl Pi {
    /// The first three admittance coefficients of the pi: `c1 + c2`, `-r c1^2`, `r^2 c1^3`.
    #[must_use]
    pub fn moments(&self) -> [f64; 3] {
        [
            self.c1 + self.c2,
            -self.r * self.c1 * self.c1,
            self.r * self.r * self.c1 * self.c1 * self.c1,
        ]
    }
}

/// The first three admittance coefficients `(y1, y2, y3)` at the root of `t` (eq. 8).
///
/// Nodes are folded in reverse index order into their parents, so the sum order is fixed.
#[must_use]
#[allow(clippy::many_single_char_names, reason = "the symbols of the paper")]
pub fn moments(t: &RcTree) -> [f64; 3] {
    let n = t.len();
    // Eq. 19 to 21 on an empty admittance: a capacitor alone is (C, 0, 0).
    let mut y: Vec<[f64; 3]> = t.pin_c.iter().map(|&c| [c, 0.0, 0.0]).collect();
    for i in (1..n).rev() {
        let (r, c) = (t.r[i], t.edge_c[i]);
        // Eq. 25 to 27: the edge from the parent is a uniform distributed RC segment with
        // total resistance `r` and total capacitance `c`.
        let up = series(y[i], r, c);
        // Eq. 30 to 32: parallel branches add.
        let p = t.parent[i] as usize;
        for k in 0..3 {
            y[p][k] += up[k];
        }
    }
    y.first().copied().unwrap_or([0.0; 3])
}

/// The pi model of `t`, and the reason it is a lumped capacitance instead when the moments give
/// no usable pi.
///
/// A tree with no resistance (`y2 == 0`: one node, or all resistances 0) is purely capacitive
/// and not a fallback. A pi with a negative or non-finite element is not usable
/// ([`Fallback::Pi`]); a `c2` that is negative only by rounding (below `1e-9` of `y1`) is taken
/// as 0.
#[must_use]
pub fn pi_model(t: &RcTree) -> (Pi, Option<Fallback>) {
    pi_of_moments(moments(t))
}

/// The pi model of the admittance coefficients `y` (eq. 14 to 16), with the fallback of
/// [`pi_model`].
#[must_use]
pub fn pi_of_moments(y: [f64; 3]) -> (Pi, Option<Fallback>) {
    let [y1, y2, y3] = y;
    if y2 == 0.0 {
        return (Pi::lumped(y1), None);
    }
    let c1 = y2 * y2 / y3;
    let mut c2 = y1 - c1;
    let r = -y3 * y3 / (y2 * y2 * y2);
    if c2 < 0.0 && c2 > -1e-9 * y1.abs() {
        c2 = 0.0;
    }
    let ok = [c1, c2, r].iter().all(|v| v.is_finite() && *v >= 0.0);
    if ok {
        (Pi { c1, r, c2 }, None)
    } else {
        (Pi::lumped(y1), Some(Fallback::Pi))
    }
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

    fn tree(parent: &[u32], r: &[f64], c: &[f64]) -> RcTree {
        RcTree {
            parent: parent.to_vec(),
            r: r.to_vec(),
            c: c.to_vec(),
            edge_c: vec![0.0; parent.len()],
            pin_c: c.to_vec(),
            node: (0..u32::try_from(parent.len()).unwrap()).collect(),
        }
    }

    fn near(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-12 * b.abs().max(1.0)
    }

    #[test]
    fn pi_model_matches_hand_moments() {
        // Root cap c0, resistor R, cap c behind it. y = (c0 + c, -R c^2, R^2 c^3).
        let (c0, r, c) = (3.0, 0.5, 4.0);
        let t = tree(&[0, 0], &[0.0, r], &[c0, c]);
        let m = moments(&t);
        assert!(
            near(m[0], 7.0) && near(m[1], -0.5 * 16.0) && near(m[2], 0.25 * 64.0),
            "{m:?}"
        );
        // Eq. 14 to 16 recover the circuit exactly.
        let (pi, fb) = pi_model(&t);
        assert_eq!(fb, None);
        assert!(near(pi.c1, c) && near(pi.r, r) && near(pi.c2, c0), "{pi:?}");
    }

    #[test]
    fn long_edge_matches_the_distributed_line_closed_form() {
        // One uniform edge of total R and C and nothing else: the pi model of eq. 36 to 38
        // (O'Brien and Savarino, p. 400): C1 = 5/6 C, C2 = 1/6 C, R = 12/25 R.
        let (r, c) = (3.0, 12.0);
        let t = RcTree {
            parent: vec![0, 0],
            r: vec![0.0, r],
            c: vec![c / 2.0, c / 2.0],
            edge_c: vec![0.0, c],
            pin_c: vec![0.0, 0.0],
            node: vec![0, 1],
        };
        let m = moments(&t);
        // The series of eq. 33: y1 = C, y2 = -R C^2 / 3, y3 = 2 R^2 C^3 / 15.
        assert!(near(m[0], c) && near(m[1], -r * c * c / 3.0), "{m:?}");
        assert!(near(m[2], 2.0 * r * r * c * c * c / 15.0), "{m:?}");
        let (pi, fb) = pi_model(&t);
        assert_eq!(fb, None);
        assert!(near(pi.c1, 5.0 / 6.0 * c), "{pi:?}");
        assert!(near(pi.c2, 1.0 / 6.0 * c), "{pi:?}");
        assert!(near(pi.r, 12.0 / 25.0 * r), "{pi:?}");
    }

    #[test]
    fn branches_add_in_parallel() {
        // Root with two branches: (R1 = 1, C1 = 2) and (R2 = 3, C2 = 5).
        let t = tree(&[0, 0, 0], &[0.0, 1.0, 3.0], &[1.0, 2.0, 5.0]);
        let m = moments(&t);
        assert!(near(m[0], 8.0));
        assert!(near(m[1], -(1.0 * 4.0 + 3.0 * 25.0)));
        assert!(near(m[2], 1.0 * 8.0 + 9.0 * 125.0));
    }

    #[test]
    fn two_resistors_in_series_match_eq_22_to_24_twice() {
        // R1 = 1 then R2 = 2, caps 1 (root), 2, 3 at the far end.
        let t = tree(&[0, 0, 1], &[0.0, 1.0, 2.0], &[1.0, 2.0, 3.0]);
        // Far node: (3, 0, 0). Through R2: (3, -2*9, 4*27) = (3, -18, 108).
        // Plus the cap 2 of the middle node: (5, -18, 108). Through R1: y2 = -18 - 25 = -43,
        // y3 = 108 - 2*1*5*(-18) + 125 = 108 + 180 + 125 = 413. Plus the root cap 1: y1 = 6.
        let m = moments(&t);
        assert!(
            near(m[0], 6.0) && near(m[1], -43.0) && near(m[2], 413.0),
            "{m:?}"
        );
    }

    #[test]
    fn a_series_segment_on_the_moments_is_the_segment_in_the_tree() {
        // The load: root (no cap) behind R1 of the middle node (cap 2), behind R2 the far node.
        let load = tree(&[0, 0, 1], &[0.0, 0.0, 2.0], &[0.0, 2.0, 3.0]);
        let (pi, _) = pi_model(&load);
        // The pi has the moments of the load, so a segment in front of it gives those of the tree
        // with the segment as one more edge, with a capacitance of its own.
        let (r, c) = (0.7, 0.4);
        let mut with = load.clone();
        with.parent = vec![0, 0, 1, 2];
        with.r = vec![0.0, r, 0.0, 2.0];
        with.edge_c = vec![0.0, c, 0.0, 0.0];
        with.pin_c = vec![0.0, 0.0, 2.0, 3.0];
        with.c = with.pin_c.clone();
        with.node = vec![0, 1, 2, 3];
        let want = moments(&with);
        let got = series(pi.moments(), r, c);
        for k in 0..3 {
            assert!(
                (got[k] - want[k]).abs() <= 1e-9 * want[k].abs().max(1.0),
                "{k}: {got:?} against {want:?}"
            );
        }
        // And the pi of the moments of a pi is that pi.
        let back = pi_of_moments(pi.moments()).0;
        assert!(near(back.c1, pi.c1) && near(back.c2, pi.c2) && near(back.r, pi.r));
    }

    #[test]
    fn tree_without_resistance_is_capacitive_and_not_a_fallback() {
        let t = tree(&[0, 0], &[0.0, 0.0], &[1.5, 2.5]);
        let (pi, fb) = pi_model(&t);
        assert_eq!(fb, None);
        assert_eq!(pi, Pi::lumped(4.0));
    }

    #[test]
    fn non_physical_moments_fall_back_with_a_reason() {
        // A negative resistance gives y2 > 0 and a pi with a negative element.
        let t = tree(&[0, 0], &[0.0, -1.0], &[1.0, 2.0]);
        let (pi, fb) = pi_model(&t);
        assert_eq!(fb, Some(Fallback::Pi));
        assert_eq!(pi, Pi::lumped(3.0));
        // A NaN cap is not usable either.
        let t = tree(&[0, 0], &[0.0, 1.0], &[1.0, f64::NAN]);
        assert_eq!(pi_model(&t).1, Some(Fallback::Pi));
    }
}
