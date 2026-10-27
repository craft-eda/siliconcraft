//! I/O pin positions on the core boundary.
//!
//! The boundary is walked counter-clockwise from the lower-left corner: along the bottom edge
//! to the right, up the right edge, along the top edge to the left, down the left edge. Pin
//! `i` of `n` sits at distance `(2i + 1) * P / (2n)` (rounded down) from the start, where `P`
//! is the perimeter. So the pins are evenly spaced and the first is half a step from the
//! start.
//!
//! Provenance: no publication gives this spacing. It is a proposed convention with no tuning
//! parameter, to be measured on ISPD 2005 (the HPWL gate). The half-step offset and the rule
//! that a snap tie goes to the higher track are conventions of the same kind.

use sc_core::geom::{Point, Rect};

/// The track grid a pin snaps to: pitch and offset of the layer, per axis. A pitch of 0 or
/// less on an axis leaves that axis unsnapped.
#[derive(Copy, Clone, Debug)]
pub struct Tracks {
    /// Track pitch in DBU.
    pub pitch: Point,
    /// Track offset in DBU.
    pub offset: Point,
}

/// The pin positions of [`boundary_points`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pins {
    /// One point per pin, in order.
    pub points: Vec<Point>,
    /// The number of pins whose edge holds no track, which keep the unsnapped coordinate.
    pub no_track: u32,
}

/// The positions of `n` pins on the boundary of `core`, in order. Points lie on the closed
/// boundary, so the `hi` edges of `core` are included.
///
/// # Panics
/// Never for a `core` with `i32` corners: each conversion is bounded by them.
#[must_use]
#[allow(
    clippy::expect_used,
    reason = "each conversion is bounded by the i32 corners of `core`"
)]
pub fn boundary_points(core: Rect, n: usize, tracks: Option<Tracks>) -> Pins {
    let perimeter = 2 * (core.width() + core.height());
    let count = i128::try_from(n).expect("a pin count fits i128");
    let mut no_track = 0_u32;
    let points = (0..count)
        .map(|i| {
            let d = (2 * i + 1) * i128::from(perimeter) / (2 * count);
            let d = i64::try_from(d).expect("a distance below the perimeter fits i64");
            let (at, along_x) = walk(core, d);
            let (snap_x, snap_y) = match tracks {
                Some(t) if along_x => {
                    let (lo, hi) = (core.lo.x.into(), core.hi.x.into());
                    let x = snap(at.0, lo, hi, t.pitch.x.into(), t.offset.x.into());
                    (x, Some(at.1))
                }
                Some(t) => {
                    let (lo, hi) = (core.lo.y.into(), core.hi.y.into());
                    let y = snap(at.1, lo, hi, t.pitch.y.into(), t.offset.y.into());
                    (Some(at.0), y)
                }
                None => (Some(at.0), Some(at.1)),
            };
            if snap_x.is_none() || snap_y.is_none() {
                no_track += 1;
            }
            let (x, y) = (snap_x.unwrap_or(at.0), snap_y.unwrap_or(at.1));
            // The point is on the boundary of `core`, whose corners are `i32`, and a snapped
            // coordinate stays inside its edge.
            Point {
                x: i32::try_from(x).expect("a boundary coordinate fits i32"),
                y: i32::try_from(y).expect("a boundary coordinate fits i32"),
            }
        })
        .collect();
    Pins { points, no_track }
}

/// The point at distance `d` along the boundary from the lower-left corner, counter-clockwise,
/// and whether it is on a bottom or top edge (so it moves along x).
fn walk(core: Rect, d: i64) -> ((i64, i64), bool) {
    let (lo_x, lo_y) = (i64::from(core.lo.x), i64::from(core.lo.y));
    let (hi_x, hi_y) = (i64::from(core.hi.x), i64::from(core.hi.y));
    let (width, height) = (core.width(), core.height());
    if d < width {
        return ((lo_x + d, lo_y), true);
    }
    let d = d - width;
    if d < height {
        return ((hi_x, lo_y + d), false);
    }
    let d = d - height;
    if d < width {
        return ((hi_x - d, hi_y), true);
    }
    ((lo_x, hi_y - (d - width)), false)
}

/// The coordinate `coord` moved to the nearest track (a tie goes up) that lies in `lo..=hi`.
/// A pitch that is not positive means the axis has no tracks: `coord` stays. `None` when the
/// pitch is positive and the segment holds no track.
fn snap(coord: i64, lo: i64, hi: i64, pitch: i64, offset: i64) -> Option<i64> {
    if pitch <= 0 {
        return Some(coord);
    }
    let track = (2 * (coord - offset) + pitch).div_euclid(2 * pitch);
    let mut snapped = offset + track * pitch;
    if snapped < lo {
        snapped += (lo - snapped + pitch - 1) / pitch * pitch;
    }
    if snapped > hi {
        snapped -= (snapped - hi + pitch - 1) / pitch * pitch;
    }
    (lo..=hi).contains(&snapped).then_some(snapped)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core() -> Rect {
        Rect {
            lo: Point { x: 0, y: 0 },
            hi: Point { x: 400, y: 200 },
        }
    }

    fn p(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    #[test]
    fn io_pins_even_and_ordered() {
        // Perimeter 1200, 8 pins: distances 75, 225, ..., 1125.
        let got = boundary_points(core(), 8, None);
        let want = [
            p(75, 0),
            p(225, 0),
            p(375, 0),
            p(400, 125),
            p(325, 200),
            p(175, 200),
            p(25, 200),
            p(0, 75),
        ];
        assert_eq!(got.points, want);
        assert_eq!(got.no_track, 0);
    }

    #[test]
    fn a_single_pin_sits_half_way_round() {
        let sq = Rect {
            lo: p(10, 10),
            hi: p(110, 110),
        };
        assert_eq!(boundary_points(sq, 1, None).points, [p(110, 110)]);
    }

    #[test]
    fn pins_snap_to_the_track_grid() {
        let t = Tracks {
            pitch: p(100, 50),
            offset: p(20, 0),
        };
        let got = boundary_points(core(), 8, Some(t));
        // Bottom and top: x on 20 + 100k, nearest (ties up). Right and left: y on 50k.
        let want = [
            p(120, 0),   // 75 is 55 from 20, nearest track 120 (distance 45)
            p(220, 0),   // 225: tracks 220 and 320
            p(320, 0),   // 375 is nearest to 420, past the edge: back one pitch
            p(400, 150), // 125 is on the tie between 100 and 150: ties go up
            p(320, 200),
            p(220, 200), // 175: tracks 120 (55) and 220 (45)
            p(20, 200),
            p(0, 100), // 75: tracks 50 (25) and 100 (25), ties go up
        ];
        assert_eq!(got.points, want);
        assert_eq!(got.no_track, 0);
    }

    #[test]
    fn snap_keeps_pins_on_their_edge() {
        // 375 is closest to track 420, which is past the edge at 400: back one pitch.
        assert_eq!(snap(375, 0, 400, 100, 20), Some(320));
        // A segment with no track has none to give.
        assert_eq!(snap(30, 0, 40, 100, 50), None);
        // No pitch, no snapping.
        assert_eq!(snap(30, 0, 40, 0, 50), Some(30));
    }

    #[test]
    fn edges_without_a_track_are_counted() {
        let t = Tracks {
            pitch: p(1000, 1000),
            offset: p(500, 500),
        };
        // No track in 0..=400 (x) or 0..=200 (y): all 8 pins keep their coordinate.
        let got = boundary_points(core(), 8, Some(t));
        assert_eq!(got.no_track, 8);
        assert_eq!(got.points, boundary_points(core(), 8, None).points);
    }
}
