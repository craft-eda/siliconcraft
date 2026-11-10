//! Rulers on the layout canvas: the state of the ones drawn, the axis constraint, the length
//! label and the tick spacing. Everything here is pure; the canvas draws it. Rulers are view
//! state and are not saved.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "tick counts are bounded by MAX_TICKS before they are converted"
)]

use std::fmt::Write as _;

/// Points between two ticks, at least.
pub const MIN_TICK_POINTS: f64 = 40.0;

/// The most ticks one ruler draws, whatever the zoom.
pub const MAX_TICKS: usize = 4000;

/// One ruler: its two ends in DBU.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ruler {
    /// Where the press was.
    pub a: [f64; 2],
    /// Where the pointer is or was released.
    pub b: [f64; 2],
}

impl Ruler {
    /// The horizontal and vertical extent in DBU, both not negative.
    #[must_use]
    pub fn extent(&self) -> [f64; 2] {
        [(self.b[0] - self.a[0]).abs(), (self.b[1] - self.a[1]).abs()]
    }

    /// The length in DBU.
    #[must_use]
    pub fn length(&self) -> f64 {
        let [dx, dy] = self.extent();
        dx.hypot(dy)
    }
}

/// The rulers on screen and the live one.
///
/// A click starts a ruler; the live ruler follows the pointer; the next click fixes its end and
/// starts the next ruler at that point (a chain). `Esc` drops the live ruler and ends the chain.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Rulers {
    /// The fixed rulers, in the order they were made.
    pub done: Vec<Ruler>,
    /// The ruler that follows the pointer.
    pub live: Option<Ruler>,
    /// The index in `done` at which each chain began, ascending; the last one is the current
    /// chain, which the live ruler belongs to.
    chain_starts: Vec<usize>,
}

impl Rulers {
    /// A click at `p` (DBU, already constrained and snapped). With no live ruler it starts one at
    /// `p` and a new chain. With one it fixes it from its start to `p` and starts the next at `p`;
    /// a click on the start itself changes nothing.
    pub fn click(&mut self, p: [f64; 2]) {
        match self.live {
            None => {
                self.chain_starts.push(self.done.len());
                self.live = Some(Ruler { a: p, b: p });
            }
            Some(r) => {
                let fixed = Ruler { a: r.a, b: p };
                if fixed.length() > 0.0 {
                    self.done.push(fixed);
                    self.live = Some(Ruler { a: p, b: p });
                }
            }
        }
    }

    /// Puts the free end of the live ruler at `end`, which the caller has constrained and
    /// snapped.
    pub fn follow(&mut self, end: [f64; 2]) {
        if let Some(r) = &mut self.live {
            r.b = end;
        }
    }

    /// `Esc`: drops the live ruler and ends the chain; the fixed rulers stay. Returns whether
    /// there was a live ruler, so a second `Esc` does nothing.
    pub fn esc(&mut self) -> bool {
        self.live.take().is_some()
    }

    /// Removes every ruler.
    pub fn clear(&mut self) {
        self.done.clear();
        self.live = None;
        self.chain_starts.clear();
    }

    /// Every ruler to draw, the live one last.
    pub fn all(&self) -> impl Iterator<Item = &Ruler> {
        self.done.iter().chain(self.live.iter())
    }

    /// The total length in DBU of each chain of two or more rulers, as `(index, total)` where
    /// `index` is the position of the chain's last ruler in [`Rulers::all`] (the live ruler for
    /// the current chain while one is being drawn, including its length). A chain that `Esc`
    /// ended keeps its total on its last fixed ruler.
    #[must_use]
    pub fn totals(&self) -> Vec<(usize, f64)> {
        let n = self.done.len();
        let mut out = Vec::new();
        for (k, &start) in self.chain_starts.iter().enumerate() {
            let end = self.chain_starts.get(k + 1).copied().unwrap_or(n);
            let live = if k + 1 == self.chain_starts.len() {
                self.live.as_ref()
            } else {
                None
            };
            if (end - start) + usize::from(live.is_some()) < 2 {
                continue;
            }
            let sum = self.done[start..end].iter().map(Ruler::length).sum::<f64>()
                + live.map_or(0.0, Ruler::length);
            out.push((if live.is_some() { n } else { end - 1 }, sum));
        }
        out
    }
}

/// The total of a chain: `\u{3a3} 123.45 \u{b5}m`, or in DBU when the unit is unknown.
#[must_use]
pub fn total_text(total: f64, dbu_per_micron: Option<u32>) -> String {
    match dbu_per_micron.filter(|d| *d > 0) {
        Some(d) => format!("\u{3a3} {} \u{b5}m", um_text(total / f64::from(d))),
        None => format!("\u{3a3} {total:.0} DBU"),
    }
}

/// The end `b` of a ruler from `a`; with `shift` it lies on the horizontal or vertical line
/// through `a`, whichever is nearer.
#[must_use]
pub fn constrain(a: [f64; 2], b: [f64; 2], shift: bool) -> [f64; 2] {
    if !shift {
        return b;
    }
    if (b[0] - a[0]).abs() >= (b[1] - a[1]).abs() {
        [b[0], a[1]]
    } else {
        [a[0], b[1]]
    }
}

/// A length in micrometres: three decimals below 10, two below 1000, otherwise whole. The band
/// is the one of the rounded value, so 9.9996 is "10.00" and 999.996 is "1000".
#[must_use]
pub fn um_text(v: f64) -> String {
    let v = v.abs();
    if (v * 1000.0).round() / 1000.0 < 10.0 {
        format!("{v:.3}")
    } else if (v * 100.0).round() / 100.0 < 1000.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.0}")
    }
}

/// The label of a ruler: its length, and its horizontal and vertical extent when it is diagonal.
/// Without a known `dbu_per_micron` the numbers are DBU and the label says so.
#[must_use]
pub fn label(r: &Ruler, dbu_per_micron: Option<u32>) -> String {
    let [dx, dy] = r.extent();
    let diagonal = dx > 0.0 && dy > 0.0;
    let mut s = String::new();
    if let Some(d) = dbu_per_micron.filter(|d| *d > 0) {
        let d = f64::from(d);
        let _ = write!(s, "{} \u{b5}m", um_text(r.length() / d));
        if diagonal {
            let _ = write!(
                s,
                "\ndx {} \u{b5}m, dy {} \u{b5}m",
                um_text(dx / d),
                um_text(dy / d)
            );
        }
    } else {
        let _ = write!(s, "{:.0} DBU (DBU per micron unknown)", r.length());
        if diagonal {
            let _ = write!(s, "\ndx {dx:.0} DBU, dy {dy:.0} DBU");
        }
    }
    s
}

/// The smallest 1, 2 or 5 times a power of ten that is at least `min`. 1 when `min` is not a
/// positive finite number.
#[must_use]
pub fn nice_step(min: f64) -> f64 {
    if !(min.is_finite() && min > 0.0) {
        return 1.0;
    }
    let base = 10f64.powf(min.log10().floor());
    for m in [1.0, 2.0, 5.0, 10.0] {
        let step = m * base;
        if step >= min * (1.0 - 1e-12) {
            return step;
        }
    }
    10.0 * base
}

/// The distance between ticks in DBU at `points_per_dbu`: a nice step in micrometres (in DBU
/// when the unit is unknown) that is at least [`MIN_TICK_POINTS`] points long.
#[must_use]
pub fn tick_step(points_per_dbu: f64, dbu_per_micron: Option<u32>) -> f64 {
    match dbu_per_micron.filter(|d| *d > 0) {
        Some(d) => {
            let d = f64::from(d);
            nice_step(MIN_TICK_POINTS / (points_per_dbu * d)) * d
        }
        None => nice_step(MIN_TICK_POINTS / points_per_dbu),
    }
}

/// The tick positions as fractions of the ruler that lie in `[t0, t1]`, one every `step` DBU
/// from the start of a ruler of `length` DBU; at most [`MAX_TICKS`].
#[must_use]
pub fn ticks(length: f64, step: f64, t0: f64, t1: f64) -> Vec<f64> {
    if !(length > 0.0 && step > 0.0 && length.is_finite() && step.is_finite()) {
        return Vec::new();
    }
    let first = (t0.max(0.0) * length / step).ceil();
    let last = (t1.min(1.0) * length / step).floor();
    if first.is_nan() || last.is_nan() || first > last {
        return Vec::new();
    }
    let n = ((last - first) as usize).saturating_add(1).min(MAX_TICKS);
    (0..n).map(|i| (first + i as f64) * step / length).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ruler(dx: f64, dy: f64) -> Ruler {
        Ruler {
            a: [100.0, 200.0],
            b: [100.0 + dx, 200.0 + dy],
        }
    }

    #[test]
    fn ruler_length_and_label_format() {
        // 1000 DBU per micron: three decimals below 10 um, two below 1000 um, then whole.
        let k = Some(1000);
        assert_eq!(label(&ruler(1234.0, 0.0), k), "1.234 \u{b5}m");
        assert_eq!(label(&ruler(0.0, -9999.0), k), "9.999 \u{b5}m");
        assert_eq!(label(&ruler(10_000.0, 0.0), k), "10.00 \u{b5}m");
        assert_eq!(label(&ruler(123_456.0, 0.0), k), "123.46 \u{b5}m");
        assert_eq!(label(&ruler(999_994.0, 0.0), k), "999.99 \u{b5}m");
        assert_eq!(label(&ruler(1_000_000.0, 0.0), k), "1000 \u{b5}m");
        assert_eq!(label(&ruler(12_345_678.0, 0.0), k), "12346 \u{b5}m");
        // The band is the one of the rounded value, at both edges.
        assert_eq!(um_text(9.9994), "9.999");
        assert_eq!(um_text(9.9996), "10.00");
        assert_eq!(um_text(10.0), "10.00");
        assert_eq!(um_text(999.994), "999.99");
        assert_eq!(um_text(999.996), "1000");
        assert_eq!(um_text(1000.0), "1000");
        assert_eq!(um_text(0.0), "0.000");
        assert_eq!(um_text(-9.9996), "10.00");
        // A diagonal adds dx and dy; 3-4-5 is exactly 5.
        assert_eq!(
            label(&ruler(3000.0, -4000.0), k),
            "5.000 \u{b5}m\ndx 3.000 \u{b5}m, dy 4.000 \u{b5}m"
        );
        // Another unit scales every number.
        assert_eq!(
            label(&ruler(3000.0, 4000.0), Some(2000)),
            "2.500 \u{b5}m\ndx 1.500 \u{b5}m, dy 2.000 \u{b5}m"
        );
        // An unknown unit shows DBU and says so; zero is the same as unknown.
        for none in [None, Some(0)] {
            assert_eq!(
                label(&ruler(3.0, 4.0), none),
                "5 DBU (DBU per micron unknown)\ndx 3 DBU, dy 4 DBU"
            );
        }
        assert_eq!(
            label(&ruler(7.0, 0.0), None),
            "7 DBU (DBU per micron unknown)"
        );
        assert!((ruler(3.0, -4.0).length() - 5.0).abs() < 1e-12);
    }

    #[test]
    fn ruler_tick_step_is_nice_and_spaced() {
        for unit in [None, Some(1000), Some(2000), Some(100)] {
            let mut scale = 1e-4;
            while scale < 1500.0 {
                let step = tick_step(scale, unit);
                let in_unit = step / f64::from(unit.unwrap_or(1));
                // The step is 1, 2 or 5 times a power of ten.
                let m = in_unit / 10f64.powf(in_unit.log10().floor());
                assert!(
                    [1.0, 2.0, 5.0, 10.0].iter().any(|n| (m - n).abs() < 1e-9),
                    "scale {scale} unit {unit:?}: {in_unit}"
                );
                // At least 40 points apart, and the next smaller nice step would be closer.
                let pts = step * scale;
                assert!(pts >= MIN_TICK_POINTS * (1.0 - 1e-9), "{scale}: {pts}");
                assert!(pts < MIN_TICK_POINTS * 2.5 + 1e-9, "{scale}: {pts}");
                scale *= 1.37;
            }
        }
        assert_eq!(nice_step(0.9), 1.0);
        assert_eq!(nice_step(1.1), 2.0);
        assert_eq!(nice_step(2.1), 5.0);
        assert_eq!(nice_step(5.1), 10.0);
        assert_eq!(nice_step(0.03), 0.05);
        assert_eq!(nice_step(f64::NAN), 1.0);
        assert_eq!(nice_step(-3.0), 1.0);
        // The ticks of a ruler: every step from the start, only those in the visible part, and
        // a bounded count however far the ruler reaches.
        let near = |a: &[f64], b: &[f64]| {
            a.len() == b.len() && a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-12)
        };
        assert!(near(
            &ticks(10.0, 2.0, 0.0, 1.0),
            &[0.0, 0.2, 0.4, 0.6, 0.8, 1.0]
        ));
        assert!(near(&ticks(10.0, 2.0, 0.35, 0.65), &[0.4, 0.6]));
        assert_eq!(ticks(10.0, 2.0, 0.9, 0.95), Vec::<f64>::new());
        assert_eq!(ticks(1e12, 1.0, 0.0, 1.0).len(), MAX_TICKS);
        assert_eq!(ticks(0.0, 1.0, 0.0, 1.0), Vec::<f64>::new());
    }

    #[test]
    fn shift_constrains_ruler_axis() {
        let a = [10.0, 20.0];
        // Without shift the end is free.
        assert_eq!(constrain(a, [40.0, 30.0], false), [40.0, 30.0]);
        // With shift it follows the longer extent.
        assert_eq!(constrain(a, [40.0, 30.0], true), [40.0, 20.0]);
        assert_eq!(constrain(a, [15.0, -50.0], true), [10.0, -50.0]);
        assert_eq!(constrain(a, [-30.0, 25.0], true), [-30.0, 20.0]);
        // A tie goes horizontal.
        assert_eq!(constrain(a, [20.0, 30.0], true), [20.0, 20.0]);
    }

    #[test]
    fn click_click_makes_a_ruler_and_chains_the_next() {
        let mut r = Rulers::default();
        // The first click starts a live ruler, which follows the pointer.
        r.click([10.0, 10.0]);
        assert_eq!(r.live.unwrap().a, [10.0, 10.0]);
        assert_eq!(r.done.len(), 0);
        r.follow([40.0, 50.0]);
        assert_eq!(r.live.unwrap().b, [40.0, 50.0]);
        // No total before there is a fixed ruler.
        assert_eq!(r.totals(), vec![]);
        // The second click fixes the end and starts the next ruler at that point.
        r.click([40.0, 50.0]);
        assert_eq!(
            r.done,
            [Ruler {
                a: [10.0, 10.0],
                b: [40.0, 50.0]
            }]
        );
        assert_eq!(
            r.live,
            Some(Ruler {
                a: [40.0, 50.0],
                b: [40.0, 50.0]
            })
        );
        // The chain goes on: a third point, and the total is the sum with the live ruler.
        r.follow([40.0, 80.0]);
        assert_eq!(r.totals(), vec![(1, 80.0)]);
        r.click([40.0, 80.0]);
        assert_eq!(r.done.len(), 2);
        assert_eq!(r.done[1].a, [40.0, 50.0]);
        assert_eq!(r.live.unwrap().a, [40.0, 80.0]);
        // A click on the start of the live ruler changes nothing.
        r.click([40.0, 80.0]);
        assert_eq!(r.done.len(), 2);
        assert!(r.live.is_some());
        assert_eq!(total_text(123_450.0, Some(1000)), "\u{3a3} 123.45 \u{b5}m");
        assert_eq!(total_text(7.0, None), "\u{3a3} 7 DBU");
    }

    #[test]
    fn esc_ends_the_chain_and_keeps_fixed_rulers() {
        let mut r = Rulers::default();
        r.click([0.0, 0.0]);
        r.click([10.0, 0.0]);
        r.follow([10.0, 5.0]);
        assert_eq!(r.totals(), vec![(1, 15.0)]);
        // Esc drops the live ruler, the fixed one stays, and the chain is over: a chain of one
        // has no total.
        assert!(r.esc());
        assert_eq!((r.done.len(), r.live), (1, None));
        assert_eq!(r.totals(), vec![]);
        // A second Esc does nothing.
        assert!(!r.esc());
        assert_eq!((r.done.len(), r.live), (1, None));
        // The next click begins a new chain: its total does not count the old ruler.
        r.click([100.0, 100.0]);
        r.follow([100.0, 130.0]);
        assert_eq!(r.totals(), vec![]);
        r.click([100.0, 130.0]);
        r.follow([100.0, 140.0]);
        assert_eq!(r.totals(), vec![(2, 40.0)]);
        assert_eq!(r.all().count(), 3);
        // Clear removes everything, live ruler included.
        r.clear();
        assert_eq!(r, Rulers::default());
    }

    #[test]
    fn the_total_is_on_the_last_ruler_of_a_chain_with_the_live_segment() {
        let mut r = Rulers::default();
        // A chain of two fixed rulers (10 and 20 long) and a live one of 5.
        r.click([0.0, 0.0]);
        r.click([10.0, 0.0]);
        r.click([10.0, 20.0]);
        r.follow([10.0, 25.0]);
        // The total, 35, is on the live ruler (index 2), live segment included.
        assert_eq!(r.totals(), vec![(2, 35.0)]);
        // It follows the pointer.
        r.follow([10.0, 30.0]);
        assert_eq!(r.totals(), vec![(2, 40.0)]);
        // After Esc the fixed chain keeps its total on its last fixed ruler (index 1).
        r.esc();
        assert_eq!(r.totals(), vec![(1, 30.0)]);
        // A second chain: both totals show, each on the last ruler of its chain.
        r.click([100.0, 0.0]);
        r.click([100.0, 7.0]);
        r.click([100.0, 10.0]);
        r.follow([100.0, 11.0]);
        assert_eq!(r.totals(), vec![(1, 30.0), (4, 11.0)]);
        // Esc: the second chain keeps its total on its last fixed ruler.
        r.esc();
        assert_eq!(r.totals(), vec![(1, 30.0), (3, 10.0)]);
        assert_eq!(r.all().count(), 4);
    }
}
