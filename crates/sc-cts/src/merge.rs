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

/// The longest wire a detour makes, in database units: the largest length whose square an `f64`
/// still holds exactly. A delay that needs more is out of reach of any wire the builders make.
const MAX_DETOUR_DBU: i64 = 1 << 52;

/// The steps of one database unit that make up the round-off of the root of [`detour`]; after
/// them the step doubles, so the search ends for every input.
const FINE_STEPS: u32 = 16;

/// The shortest length `l >= min` with `r l (c l / 2 + cap) >= target`.
///
/// A target that is not a finite number (a side with no sink delay, `-inf`, gives `+inf`; `NaN`)
/// or a load or wire that is not finite has no length that reaches it: the caller gets `min`,
/// the plain wire. A target that needs more than [`MAX_DETOUR_DBU`] gets that length. The
/// closed form is exact up to round-off; the correction is bounded.
fn detour(w: WireRc, cap: f64, target: f64, min: i64) -> i64 {
    if !(target.is_finite() && cap.is_finite() && w.r.is_finite() && w.c.is_finite()) {
        return min;
    }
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
    #[allow(clippy::cast_precision_loss, reason = "a power of two")]
    let most = MAX_DETOUR_DBU as f64;
    if l.is_nan() || l >= most {
        // Too long, or the root is not a number: the longest wire there is.
        return MAX_DETOUR_DBU.max(min);
    }
    #[allow(
        clippy::cast_possible_truncation,
        reason = "a finite length below 2^52 DBU"
    )]
    let mut n = (l.ceil() as i64).max(min);
    // Round-off of the root: step up until the delay is reached, in a bounded number of steps.
    let mut step = 1i64;
    for k in 0..FINE_STEPS + 62 {
        if w.elmore(n, cap) >= target || n >= MAX_DETOUR_DBU {
            break;
        }
        n = n.saturating_add(step).min(MAX_DETOUR_DBU);
        if k >= FINE_STEPS {
            step = step.saturating_mul(2);
        }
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

    /// Runs `f` on its own thread and fails when it does not end in ten seconds, so a loop that
    /// does not end fails the test and does not hang the suite.
    #[allow(
        clippy::disallowed_methods,
        reason = "a time limit needs a thread the test can leave behind; it gives one result"
    )]
    fn bounded<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(f());
        });
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("the merge does not end")
    }

    /// A target that is not finite has no wire that reaches it: the plain wire.
    #[test]
    fn a_target_that_is_not_finite_gets_the_plain_wire() {
        for t in [f64::INFINITY, f64::NAN, f64::NEG_INFINITY] {
            assert_eq!(bounded(move || detour(W, 10.0, t, 123)), 123, "{t}");
        }
    }

    /// A load or a wire that is not finite gives the plain wire too.
    #[test]
    fn a_load_that_is_not_finite_gets_the_plain_wire() {
        for c in [f64::INFINITY, f64::NAN] {
            assert_eq!(bounded(move || detour(W, c, 1000.0, 7)), 7, "{c}");
        }
        let bad = WireRc {
            r: f64::INFINITY,
            c: 0.2,
        };
        assert_eq!(bounded(move || detour(bad, 10.0, 1000.0, 7)), 7);
    }

    /// A target no wire reaches gets the longest wire, and the delay of one wire as the target
    /// grows never ends the search.
    #[test]
    fn a_huge_target_gets_the_longest_wire() {
        for t in [1e30, 1e300, f64::MAX] {
            assert_eq!(
                bounded(move || detour(W, 10.0, t, 5)),
                MAX_DETOUR_DBU,
                "{t}"
            );
        }
        // Only the load adds delay: the root is a division.
        let linear = WireRc { r: 0.1, c: 0.0 };
        assert_eq!(
            bounded(move || detour(linear, 10.0, 1e300, 5)),
            MAX_DETOUR_DBU
        );
        // The minimum above the longest wire stays.
        assert_eq!(
            bounded(move || detour(W, 10.0, 1e300, MAX_DETOUR_DBU + 9)),
            MAX_DETOUR_DBU + 9
        );
    }

    /// A target the longest wire reaches is met to the unit even where the round-off of the
    /// root is many units.
    #[test]
    fn a_large_target_is_met_to_the_unit() {
        for t in [1e9, 1e15, 1e20, 1e23] {
            let n = bounded(move || detour(W, 10.0, t, 0));
            assert!(W.elmore(n, 10.0) >= t, "{t} {n}");
            assert!(W.elmore(n - 1, 10.0) < t, "{t} {n}");
        }
    }

    /// A side without a sink delay (`-inf`, the figure of a tree that reaches no sink) ends the
    /// split with the plain wire to it, with a bound or without.
    #[test]
    fn a_side_with_no_delay_gets_the_plain_wire() {
        let none = Side {
            tmax: f64::NEG_INFINITY,
            tmin: f64::NEG_INFINITY,
            cap: 2.0,
        };
        for bound in [0.0, 30.0] {
            let s = bounded(move || split(side(0.0, 1.0), none, 500, W, bound));
            assert_eq!(s, Split { ea: 0, eb: 500 }, "{bound}");
            let s = bounded(move || split(none, side(0.0, 1.0), 500, W, bound));
            assert_eq!(s, Split { ea: 500, eb: 0 }, "{bound}");
        }
        let nan = Side {
            tmax: f64::NAN,
            tmin: f64::NAN,
            cap: f64::NAN,
        };
        let s = bounded(move || split(side(0.0, 1.0), nan, 500, W, 0.0));
        assert_eq!(s.ea + s.eb, 500);
    }

    /// A very long wire against a short one: the detour is large and still ends.
    #[test]
    fn a_large_difference_ends() {
        let s = bounded(|| split(side(0.0, 1.0), side(1e12, 1.0), 10, W, 0.0));
        assert!(s.ea > 10 && s.eb == 0, "{s:?}");
        assert!(W.elmore(s.ea, 1.0) >= 1e12);
    }

    /// The detour of the one-step loop that the bounded search replaced, for inputs it ends on.
    #[allow(clippy::cast_possible_truncation, reason = "test inputs")]
    fn detour_by_steps(w: WireRc, cap: f64, target: f64, min: i64) -> i64 {
        if target <= w.elmore(min, cap) {
            return min;
        }
        let (a, b) = (w.r * w.c / 2.0, w.r * cap);
        let l = (-b + (b * b + 4.0 * a * target).sqrt()) / (2.0 * a);
        let mut n = l.ceil() as i64;
        while w.elmore(n, cap) < target {
            n += 1;
        }
        n.max(min)
    }

    /// For finite inputs of every size a design has, the result is that of the old loop.
    #[test]
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        reason = "test inputs"
    )]
    fn finite_inputs_give_the_result_of_the_old_loop() {
        let mut x = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            (x >> 11) as f64 / (1u64 << 53) as f64
        };
        for _ in 0..20000 {
            let w = WireRc {
                r: 1e-7 + next() * 1e-3,
                c: 1e-5 + next() * 1e-3,
            };
            let cap = next() * 500.0;
            let target = next() * 10f64.powi((next() * 6.0) as i32);
            let min = (next() * 1e6) as i64;
            assert_eq!(
                detour(w, cap, target, min),
                detour_by_steps(w, cap, target, min),
                "{w:?} {cap} {target} {min}"
            );
        }
    }
}
