use std::num::NonZeroU8;

use craft_core::geom::Point;
use craft_core::mask::Mask;

use super::{LayerMasks, WireMasks};

fn m(n: u8) -> Mask {
    NonZeroU8::new(n)
}

fn at(x: i32, y: i32) -> Point {
    Point { x, y }
}

/// Horizontal layer 2 with tracks at 100, 300, 500 of masks 1, 2, 1; vertical layer 4 with
/// tracks at 200 and 600 of masks 2 and 1.
fn masks() -> WireMasks {
    WireMasks::new(vec![
        LayerMasks::new(
            4,
            false,
            vec![(600, m(1)), (200, m(2))],
            Vec::new(),
            Vec::new(),
        ),
        LayerMasks::new(
            2,
            true,
            vec![(100, m(1)), (300, m(2)), (500, m(1))],
            vec![(320, m(1)), (140, m(2)), (280, m(2)), (280, m(1))],
            vec![((50, 300), m(1))],
        ),
    ])
}

#[test]
fn a_line_has_the_mask_of_its_track_its_pin_or_the_nearest_track() {
    let w = masks();
    assert_eq!(w.line(2, 100), m(1));
    assert_eq!(w.line(2, 300), m(2));
    // A line through pin metal.
    assert_eq!(w.line(2, 320), m(1));
    assert_eq!(w.line(2, 140), m(2));
    // Pins of two masks on one line say nothing: the nearest track.
    assert_eq!(w.line(2, 280), m(2));
    assert_eq!(w.line(2, 260), m(2));
    // A tie takes the lower track.
    assert_eq!(w.line(2, 200), m(1));
    assert_eq!(w.line(2, 400), m(2));
    // Beyond the tracks.
    assert_eq!(w.line(2, 10), m(1));
    assert_eq!(w.line(2, 900), m(1));
    // A layer that is not read.
    assert!(!w.reads(3));
    assert_eq!(w.line(3, 100), None);
}

#[test]
fn a_wire_takes_its_line_and_a_wrong_way_wire_its_lower_end() {
    let w = masks();
    assert_eq!(w.wire(2, at(0, 300), at(900, 300)), m(2));
    assert_eq!(w.wire(4, at(200, 0), at(200, 900)), m(2));
    // Wrong way, across the lines 300 and 500: the mask of 300, both ways round.
    assert_eq!(w.wire(2, at(50, 300), at(50, 500)), m(2));
    assert_eq!(w.wire(2, at(50, 500), at(50, 300)), m(2));
}

#[test]
fn a_via_pad_takes_the_line_of_its_layer_and_the_pin_under_it_first() {
    let w = masks();
    assert_eq!(w.pad(2, at(600, 300)), m(2));
    assert_eq!(w.pad(2, at(50, 300)), m(1));
    assert_eq!(w.pad(4, at(600, 300)), m(1));
    let via = w.via(2, 4, at(200, 300));
    assert_eq!((via.bottom(), via.cut(), via.top()), (m(2), None, m(2)));
    let via = w.via(2, 3, at(600, 100));
    assert_eq!((via.bottom(), via.top()), (m(1), None));
    assert!(super::NO_MASKS.via(2, 4, at(0, 0)).is_none());
}
