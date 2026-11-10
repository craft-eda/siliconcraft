//! The rulers along the top and the left edge of the canvas (like the rulers of an image editor):
//! ticks and labels in micrometres in die coordinates. Pure: the canvas draws what this gives.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "tick indices are bounded by the ruler length over MINOR_POINTS and by MAX_TICKS"
)]

use crate::ruler::nice_step;

/// How thick a viewport ruler is, in points.
pub const THICKNESS: f32 = 18.0;

/// The least distance between two labelled (major) ticks, in points.
pub const MAJOR_POINTS: f64 = 80.0;

/// The least distance between two ticks, in points; closer ticks are left out.
pub const MINOR_POINTS: f64 = 7.0;

/// A tick of a viewport ruler.
#[derive(Clone, Debug, PartialEq)]
pub struct Tick {
    /// Where, in points from the start of the ruler (the left end, or the top end).
    pub pos: f64,
    /// The value in micrometres, or in DBU when the unit is unknown.
    pub value: f64,
    /// A labelled tick.
    pub major: bool,
    /// The label of a major tick.
    pub label: Option<String>,
}

/// The unit shown in the corner of the rulers.
#[must_use]
pub fn unit_label(dbu_per_micron: Option<u32>) -> &'static str {
    if dbu_per_micron.is_some_and(|d| d > 0) {
        "\u{b5}m"
    } else {
        "DBU"
    }
}

/// The decimals of a label for a major step of `step` units: none from 1.
fn decimals(step: f64) -> usize {
    if step >= 1.0 {
        0
    } else {
        (-step.log10().floor()) as usize
    }
}

/// The ticks of a ruler `len` points long. `origin` is the world coordinate in DBU at its start,
/// `scale` the points per DBU, and `flip` is set for a vertical ruler, where the world coordinate
/// falls as the position grows (y points up, the screen down). Major ticks are 1, 2 or 5 times a
/// power of ten units apart and at least [`MAJOR_POINTS`] apart; minor ticks are a fifth of that
/// and left out when closer than [`MINOR_POINTS`]. The unit is micrometres, or DBU when
/// `dbu_per_micron` is unknown.
#[must_use]
pub fn ticks(
    origin: f64,
    scale: f64,
    flip: bool,
    len: f64,
    dbu_per_micron: Option<u32>,
) -> Vec<Tick> {
    let per_unit = f64::from(dbu_per_micron.filter(|d| *d > 0).unwrap_or(1));
    let pts_per_unit = scale * per_unit;
    if !(pts_per_unit.is_finite() && pts_per_unit > 0.0 && len > 0.0) {
        return Vec::new();
    }
    let major = nice_step(MAJOR_POINTS / pts_per_unit);
    let minor = if major * pts_per_unit / 5.0 >= MINOR_POINTS {
        major / 5.0
    } else {
        major
    };
    let steps_per_major = (major / minor).round() as i64;
    let start = origin / per_unit;
    let (lo, hi) = if flip {
        (start - len / pts_per_unit, start)
    } else {
        (start, start + len / pts_per_unit)
    };
    let first = (lo / minor).ceil() as i64;
    let last = (hi / minor).floor() as i64;
    let dec = decimals(major);
    let mut out = Vec::new();
    for i in first..=last {
        if out.len() >= 4000 {
            break;
        }
        let value = i as f64 * minor;
        let pos = if flip {
            (start - value) * pts_per_unit
        } else {
            (value - start) * pts_per_unit
        };
        // The ends of the ruler may be off by a rounding error.
        let pos = pos.clamp(0.0, len);
        let is_major = i.rem_euclid(steps_per_major) == 0;
        out.push(Tick {
            pos,
            value,
            major: is_major,
            label: is_major.then(|| {
                // Never "-0".
                let v = if value == 0.0 { 0.0 } else { value };
                format!("{v:.dec$}")
            }),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The world coordinate in DBU at `pos` points along a ruler that starts at `origin`.
    fn world_at(origin: f64, scale: f64, flip: bool, pos: f64) -> f64 {
        if flip {
            origin - pos / scale
        } else {
            origin + pos / scale
        }
    }

    #[test]
    fn viewport_ruler_ticks_match_the_world_at_fractional_scales() {
        for unit in [Some(1000), Some(2000), None] {
            for scale in [0.001_37, 0.0371, 0.37, 1.7, 12.345, 91.3, 999.9] {
                for (origin, flip) in [
                    (12_345.6, false),
                    (-7_890.1, false),
                    (2_418_080.3, true),
                    (0.0, true),
                ] {
                    let len = 1200.0;
                    let t = ticks(origin, scale, flip, len, unit);
                    assert!(!t.is_empty(), "{unit:?} {scale}");
                    let per = f64::from(unit.unwrap_or(1));
                    let mut last_major: Option<f64> = None;
                    for tick in &t {
                        assert!((0.0..=len).contains(&tick.pos), "{tick:?}");
                        // The tick maps back to the world within half a pixel.
                        let w = world_at(origin, scale, flip, tick.pos);
                        let err_px = (w - tick.value * per).abs() * scale;
                        assert!(
                            err_px < 0.5,
                            "{unit:?} {scale} {origin}: {tick:?} off by {err_px}"
                        );
                        if let Some(label) = &tick.label {
                            // The label is the value to the decimals of the major step.
                            let shown: f64 = label.parse().unwrap();
                            let dec = label.split('.').nth(1).map_or(0, str::len);
                            assert!(
                                (shown - tick.value).abs()
                                    <= 0.5 * 10f64.powi(-i32::try_from(dec).unwrap()) + 1e-12,
                                "{label} for {}",
                                tick.value
                            );
                            // Major ticks are far enough apart to hold their labels.
                            if let Some(prev) = last_major {
                                assert!((tick.pos - prev).abs() >= MAJOR_POINTS - 1e-6);
                            }
                            last_major = Some(tick.pos);
                        } else {
                            assert!(!tick.major);
                        }
                    }
                    // Every tick that lies in the ruler is there: the count is the span over the step.
                    let majors = t.iter().filter(|x| x.major).count();
                    assert!(majors >= 1 && majors as f64 <= len / MAJOR_POINTS + 2.0);
                    // Ticks are at least MINOR_POINTS apart.
                    let mut pos: Vec<f64> = t.iter().map(|x| x.pos).collect();
                    pos.sort_by(f64::total_cmp);
                    assert!(pos.windows(2).all(|w| w[1] - w[0] >= MINOR_POINTS - 1e-6));
                }
            }
        }
        assert_eq!(unit_label(Some(1000)), "\u{b5}m");
        assert_eq!(unit_label(None), "DBU");
        assert_eq!(unit_label(Some(0)), "DBU");
        // Degenerate input gives nothing, not a loop.
        assert_eq!(ticks(0.0, 0.0, false, 100.0, Some(1000)).len(), 0);
        assert_eq!(ticks(0.0, f64::NAN, false, 100.0, Some(1000)).len(), 0);
        assert_eq!(ticks(0.0, 1.0, false, 0.0, Some(1000)).len(), 0);
        // The first labels of a known case: 1000 DBU per um, 1 pt per um from 0: majors at
        // 100 um (100 pts is over 80), minors every 20 um.
        let t = ticks(0.0, 0.001, false, 500.0, Some(1000));
        let labels: Vec<_> = t.iter().filter_map(|x| x.label.clone()).collect();
        assert_eq!(labels, ["0", "100", "200", "300", "400", "500"]);
        assert_eq!(t.len(), 26);
    }
}
