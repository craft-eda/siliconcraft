//! The tapping point of one merge under the Elmore delay \[@tsay93\].
//!
//! Two subtrees `a` and `b` at distance `L` are joined by a wire of length `L`; the tapping
//! point at fraction `x` from `a` balances the delays when
//!
//! `t_a + r x L (c x L / 2 + C_a) = t_b + r (1 - x) L (c (1 - x) L / 2 + C_b)`,
//!
//! that is `x = ((t_b - t_a) + r L (C_b + c L / 2)) / (r L (c L + C_a + C_b))` (Tsay, eq. 5).
//! When `x` falls outside `[0, 1]` the tapping point sits on the slower subtree and the wire to
//! the faster one is longer than `L` (a detour, wire snaking), of the length `l` that solves
//! `r l (c l / 2 + C) = t_slow - t_fast` (Tsay, section III). Lengths are rounded to the
//! database unit: the interior split half to even, the detour up, so the skew left by
//! rounding is at most the delay of one database unit of wire.
//!
//! With a skew bound `B > 0` a merge that would need a detour takes only the detour that keeps
//! the skew of the merged subtree (its latest minus its earliest sink) at `B`, and none when
//! the plain wire already does. The merging region stays a Manhattan arc; this is our
//! simplification of bounded-skew merging \[@huang95; @cong98\], whose regions are polygons.

use crate::model::WireRc;

/// The delays and load seen at the top of a subtree.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Side {
    /// The latest sink delay in ps, offsets included.
    pub tmax: f64,
    /// The earliest sink delay in ps, offsets included.
    pub tmin: f64,
    /// The capacitance in fF.
    pub cap: f64,
}

/// The wire lengths of a merge from the tapping point to each subtree, in database units.
/// `ea + eb` is the distance, or more with a detour.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Split {
    /// To `a`.
    pub ea: i64,
    /// To `b`.
    pub eb: i64,
}

/// The shortest length `l >= min` with `r l (c l / 2 + cap) >= target`.
fn detour(w: WireRc, cap: f64, target: f64, min: i64) -> i64 {
    if target <= w.elmore(min, cap) {
        return min;
    }
    let (a, b) = (w.r * w.c / 2.0, w.r * cap);
    let l = if a > 0.0 {
        (-b + (b * b + 4.0 * a * target).sqrt()) / (2.0 * a)
    } else if b > 0.0 {
        target / b
    } else {
        // No resistance: wire adds no delay, no detour helps.
        return min;
    };
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a finite length in DBU, far below 2^63"
    )]
    let mut n = l.ceil() as i64;
    // Round-off of the root: step up until the delay is reached.
    while w.elmore(n, cap) < target {
        n += 1;
    }
    n.max(min)
}

/// The split of the merge of `a` and `b` at distance `l` with skew bound `bound`.
#[must_use]
pub fn split(a: Side, b: Side, l: i64, w: WireRc, bound: f64) -> Split {
    #[allow(
        clippy::cast_precision_loss,
        reason = "a wire length in DBU is far below 2^52"
    )]
    let lf = l as f64;
    let den = w.r * lf * (w.c * lf + a.cap + b.cap);
    let x = if den > 0.0 {
        ((b.tmax - a.tmax) + w.r * lf * (b.cap + w.c * lf / 2.0)) / den
    } else {
        // No wire between them (they touch): only a detour can delay the faster side.
        match a.tmax.total_cmp(&b.tmax) {
            std::cmp::Ordering::Equal => 0.0,
            std::cmp::Ordering::Greater => -1.0,
            std::cmp::Ordering::Less => 2.0,
        }
    };
    if (0.0..=1.0).contains(&x) {
        #[allow(clippy::cast_possible_truncation, reason = "x L lies in [0, L]")]
        let ea = (x * lf).round_ties_even() as i64;
        let ea = ea.clamp(0, l);
        return Split { ea, eb: l - ea };
    }
    // The slower side keeps the tapping point; the wire to the faster side must delay it so
    // that the merged skew is at most the bound: zero skew balances the latest sinks, a bound
    // lets the earliest sink of the faster side stay `bound` before the latest of the slower.
    let target = |slow: Side, fast: Side| {
        if bound > 0.0 {
            (slow.tmax - fast.tmin - bound).max(0.0)
        } else {
            (slow.tmax - fast.tmax).max(0.0)
        }
    };
    if x < 0.0 {
        Split {
            ea: 0,
            eb: detour(w, b.cap, target(a, b), l),
        }
    } else {
        Split {
            ea: detour(w, a.cap, target(b, a), l),
            eb: 0,
        }
    }
}

/// The side seen at the tapping point through a wire of `e` units.
#[must_use]
pub fn through(s: Side, e: i64, w: WireRc) -> Side {
    let d = w.elmore(e, s.cap);
    Side {
        tmax: s.tmax + d,
        tmin: s.tmin + d,
        cap: s.cap + w.cap(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: WireRc = WireRc { r: 0.1, c: 0.2 };

    fn side(t: f64, cap: f64) -> Side {
        Side {
            tmax: t,
            tmin: t,
            cap,
        }
    }

    /// Two equal sinks: the tapping point is the middle.
    #[test]
    fn equal_sides_split_in_the_middle() {
        let s = split(side(0.0, 5.0), side(0.0, 5.0), 100, W, 0.0);
        assert_eq!(s, Split { ea: 50, eb: 50 });
    }

    /// The formula by hand: `t_a = 0`, `t_b = 40`, `C_a = C_b = 10`, `L = 100`, `r = 0.1`,
    /// `c = 0.2`: `x = (40 + 0.1 * 100 * (10 + 10)) / (0.1 * 100 * (20 + 20)) = 240 / 400 = 0.6`.
    /// Both sides then see `0.1 * 60 * (6 + 10) = 96` and `40 + 0.1 * 40 * (4 + 10) = 96` ps.
    #[test]
    fn the_tapping_point_follows_the_formula() {
        let s = split(side(0.0, 10.0), side(40.0, 10.0), 100, W, 0.0);
        assert_eq!(s, Split { ea: 60, eb: 40 });
        let (ta, tb) = (
            through(side(0.0, 10.0), 60, W),
            through(side(40.0, 10.0), 40, W),
        );
        assert!(
            (ta.tmax - 96.0).abs() < 1e-9 && (tb.tmax - 96.0).abs() < 1e-9,
            "{ta:?} {tb:?}"
        );
    }

    /// `b` is 1000 ps late: the tapping point sits on `b`, and the wire to `a` delays it by
    /// 1000 ps: 0.01 l^2 + l = 1000 gives l = 270.16, rounded up to 271.
    #[test]
    fn a_late_side_takes_a_detour() {
        let s = split(side(0.0, 10.0), side(1000.0, 10.0), 100, W, 0.0);
        assert_eq!(s, Split { ea: 271, eb: 0 });
        assert!(W.elmore(271, 10.0) >= 1000.0 && W.elmore(270, 10.0) < 1000.0);
    }

    /// Subtrees that touch (distance 0) are balanced by a detour too.
    #[test]
    fn touching_sides_take_a_detour() {
        let s = split(side(0.0, 10.0), side(5.0, 10.0), 0, W, 0.0);
        // 0.01 l^2 + l >= 5: l = 4.88.
        assert_eq!(s, Split { ea: 5, eb: 0 });
        assert_eq!(
            split(side(5.0, 10.0), side(5.0, 10.0), 0, W, 0.0),
            Split { ea: 0, eb: 0 }
        );
    }

    /// With a bound the detour shrinks by the bound.
    #[test]
    fn a_bound_shortens_the_detour() {
        let z = split(side(0.0, 10.0), side(1000.0, 10.0), 100, W, 0.0);
        let b = split(side(0.0, 10.0), side(1000.0, 10.0), 100, W, 300.0);
        assert!(b.ea < z.ea, "{b:?} {z:?}");
        // 0.01 l^2 + l >= 700: l = 219.3.
        assert_eq!(b.ea, 220);
        // A bound above the whole difference needs no detour.
        let n = split(side(0.0, 10.0), side(1000.0, 10.0), 100, W, 2000.0);
        assert_eq!(n, Split { ea: 100, eb: 0 });
    }
}
