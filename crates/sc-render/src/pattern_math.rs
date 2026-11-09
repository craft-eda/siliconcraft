//! The coverage of a fill pattern at a point, in pixels. The tile shader of `sc-ui` has the same
//! formulas; the tests here pin them and the offscreen previews call this function.
//!
//! Points are measured from a pattern origin. Every period (8, 6, 4 and 10 pixels) divides
//! [`PHASE_PERIOD`], so a caller can keep the origin in f64 and pass the remainder.

use crate::FillPattern;

/// The common period of all patterns, in pixels.
pub const PHASE_PERIOD: f64 = 120.0;
/// The spacing of lines in pixels and their width, by weight tier: fine, normal, heavy. Every
/// spacing divides [`PHASE_PERIOD`].
const SPACINGS: [f32; 3] = [6.0, 8.0, 10.0];
const LINES: [f32; 3] = [1.0, 1.4, 1.8];

/// Coverage of a line of `LINE` pixels at multiples of `period` along `v`; `v` is a distance in
/// pixels measured across the line.
fn line(v: f32, period: f32, width: f32) -> f32 {
    let m = v.rem_euclid(period);
    let d = m.min(period - m);
    (width * 0.5 - d + 0.5).clamp(0.0, 1.0)
}

/// Coverage of a dot of `radius` on a square lattice of `spacing`.
fn dots(q: [f32; 2], spacing: f32, radius: f32) -> f32 {
    let f = |v: f32| {
        let m = v.rem_euclid(spacing);
        m.min(spacing - m)
    };
    let r = f(q[0]).hypot(f(q[1]));
    (radius + 0.5 - r).clamp(0.0, 1.0)
}

/// Coverage, 0 to 1, of `pattern` at `q` (x right, y down, in pixels from the pattern origin) in
/// the normal weight.
#[must_use]
pub fn pattern_coverage(pattern: FillPattern, q: [f32; 2]) -> f32 {
    pattern_coverage_tier(pattern, q, 1)
}

/// [`pattern_coverage`] in a weight tier: 0 fine (6 pixel spacing, thin lines), 1 normal, 2 heavy
/// (10 pixel spacing, wide lines). The dots do not change with the tier.
#[must_use]
pub fn pattern_coverage_tier(pattern: FillPattern, q: [f32; 2], tier: u8) -> f32 {
    let t = usize::from(tier.min(2));
    let (spacing, width) = (SPACINGS[t], LINES[t]);
    // Distance across a diagonal line is the difference of the coordinates over the square root
    // of two.
    let across = std::f32::consts::FRAC_1_SQRT_2;
    let forward = || line((q[0] + q[1]) * across, spacing * across, width);
    let backward = || line((q[0] - q[1]) * across, spacing * across, width);
    let across_x = || line(q[0], spacing, width);
    let across_y = || line(q[1], spacing, width);
    match pattern {
        FillPattern::None => 0.0,
        FillPattern::Horizontal => across_y(),
        FillPattern::Vertical => across_x(),
        FillPattern::Diagonal => forward(),
        FillPattern::ReverseDiagonal => backward(),
        FillPattern::Dots => dots(q, 6.0, 1.0),
        FillPattern::Cross => across_x().max(across_y()),
        FillPattern::Solid => 1.0,
        FillPattern::DotsDense => dots(q, 4.0, 0.9),
        FillPattern::DotsSparse => dots(q, 10.0, 1.0),
        FillPattern::DiagonalCross => forward().max(backward()),
    }
}

#[cfg(test)]
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    reason = "pixel coordinates of a few hundred"
)]
mod tests {
    use super::*;

    fn mean(p: FillPattern) -> f32 {
        let n = 120;
        let mut sum = 0.0;
        for y in 0..n {
            for x in 0..n {
                sum += pattern_coverage(p, [x as f32 + 0.5, y as f32 + 0.5]);
            }
        }
        sum / (n * n) as f32
    }

    #[test]
    fn every_pattern_repeats_with_the_common_period() {
        for p in FillPattern::ALL {
            for (x, y) in [(0.5, 0.5), (3.25, 7.75), (11.0, 2.0), (-5.5, 40.25)] {
                let a = pattern_coverage(p, [x, y]);
                let b = pattern_coverage(p, [x + PHASE_PERIOD as f32, y - PHASE_PERIOD as f32]);
                assert!((a - b).abs() < 1e-3, "{p:?} at {x} {y}: {a} {b}");
            }
        }
    }

    #[test]
    fn the_tiers_set_the_spacing_and_weight_of_lines_and_repeat_with_the_common_period() {
        let mean_of = |p: FillPattern, tier: u8| {
            let n = 120;
            let mut sum = 0.0;
            for y in 0..n {
                for x in 0..n {
                    sum += pattern_coverage_tier(p, [x as f32 + 0.5, y as f32 + 0.5], tier);
                }
            }
            sum / (n * n) as f32
        };
        for p in [
            FillPattern::Horizontal,
            FillPattern::Diagonal,
            FillPattern::Cross,
        ] {
            // Fine lines are closer and thinner: a fine layer has more lines but covers a
            // similar or smaller share than a heavy one, which is wider.
            let (fine, normal, heavy) = (mean_of(p, 0), mean_of(p, 1), mean_of(p, 2));
            assert!(fine > 0.0 && heavy > 0.0);
            assert!(
                (heavy - normal).abs() > 1e-4 && (normal - fine).abs() > 1e-4,
                "{p:?}: {fine} {normal} {heavy}"
            );
            for tier in 0..=2 {
                for (x, y) in [(0.5, 0.5), (3.25, 7.75), (-5.5, 40.25)] {
                    let a = pattern_coverage_tier(p, [x, y], tier);
                    let b = pattern_coverage_tier(p, [x + 120.0, y - 120.0], tier);
                    assert!((a - b).abs() < 1e-3, "{p:?} tier {tier}");
                }
            }
        }
        // The horizontal lines repeat every 6, 8 and 10 pixels by tier.
        for (tier, period) in [(0u8, 6.0), (1, 8.0), (2, 10.0)] {
            let a = pattern_coverage_tier(FillPattern::Horizontal, [0.0, 0.2], tier);
            let b = pattern_coverage_tier(FillPattern::Horizontal, [0.0, 0.2 + period], tier);
            let off =
                pattern_coverage_tier(FillPattern::Horizontal, [0.0, 0.2 + period / 2.0], tier);
            assert!(
                (a - b).abs() < 1e-4 && a > off,
                "tier {tier}: {a} {b} {off}"
            );
        }
        // The dots do not depend on the tier.
        assert_eq!(
            pattern_coverage_tier(FillPattern::Dots, [1.0, 1.0], 0),
            pattern_coverage_tier(FillPattern::Dots, [1.0, 1.0], 2)
        );
    }

    #[test]
    fn the_patterns_are_told_apart_by_what_they_cover() {
        assert_eq!(mean(FillPattern::None), 0.0);
        assert!((mean(FillPattern::Solid) - 1.0).abs() < 1e-6);
        // Dot densities grow from sparse to dense.
        let (sparse, plain, dense) = (
            mean(FillPattern::DotsSparse),
            mean(FillPattern::Dots),
            mean(FillPattern::DotsDense),
        );
        assert!(sparse < plain && plain < dense, "{sparse} {plain} {dense}");
        // A cross covers more than its lines, and the diagonal cross more than one diagonal.
        assert!(mean(FillPattern::Cross) > mean(FillPattern::Horizontal) * 1.5);
        assert!(mean(FillPattern::DiagonalCross) > mean(FillPattern::Diagonal) * 1.5);
        // The two directions cover the same and are not the same pattern.
        let (f, b) = (
            mean(FillPattern::Diagonal),
            mean(FillPattern::ReverseDiagonal),
        );
        assert!((f - b).abs() < 0.01, "{f} {b}");
        let differ = (0..16)
            .flat_map(|y| (0..16).map(move |x| [x as f32 + 0.5, y as f32 + 0.5]))
            .filter(|q| {
                (pattern_coverage(FillPattern::Diagonal, *q)
                    - pattern_coverage(FillPattern::ReverseDiagonal, *q))
                .abs()
                    > 0.5
            })
            .count();
        assert!(differ > 20, "{differ}");
        // Horizontal lines vary along y only, vertical ones along x only.
        for k in 0..16 {
            let v = k as f32 * 0.7;
            assert!(
                (pattern_coverage(FillPattern::Horizontal, [v, 0.5])
                    - pattern_coverage(FillPattern::Horizontal, [v + 3.0, 0.5]))
                .abs()
                    < 1e-6
            );
            assert!(
                (pattern_coverage(FillPattern::Vertical, [0.5, v])
                    - pattern_coverage(FillPattern::Vertical, [0.5, v + 3.0]))
                .abs()
                    < 1e-6
            );
        }
        // A forward diagonal runs from bottom left to top right: constant along x + y.
        let a = pattern_coverage(FillPattern::Diagonal, [3.0, 5.0]);
        let b = pattern_coverage(FillPattern::Diagonal, [5.0, 3.0]);
        assert!((a - b).abs() < 1e-5);
    }
}
