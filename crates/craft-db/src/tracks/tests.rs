use std::num::NonZeroU8;

use craft_core::geom::{Point, Rect};
use craft_core::id::{LayerId, TrackId};

use super::{
    BadValue, Made, TrackMask, TrackPattern, TrackRule, Tracks, design_tracks, make_tracks,
    tracks_of,
};
use crate::design::Design;
use crate::library::{Direction, Layer, LayerKind};
use crate::tables::TrackDir;

fn die(w: i32, h: i32) -> Rect {
    Rect::new(Point { x: 0, y: 0 }, Point { x: w, y: h })
}

fn rule(xo: i32, xp: i32, yo: i32, yp: i32) -> TrackRule {
    TrackRule {
        layer: LayerId::new(0),
        x_offset: xo,
        x_pitch: xp,
        y_offset: yo,
        y_pitch: yp,
    }
}

fn pat(start: i32, count: u32, step: i32) -> TrackPattern {
    TrackPattern {
        start,
        count,
        step,
        mask: None,
    }
}

fn layer(pitch: i32, offset: i32, width: i32) -> Layer {
    Layer {
        masks: None,
        name: "met1".to_owned(),
        kind: LayerKind::Routing,
        direction: Some(Direction::Horizontal),
        pitch: Point { x: pitch, y: pitch },
        offset: Point {
            x: offset,
            y: offset,
        },
        width,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    }
}

/// The `TRACKS` of the floorplan of `serial_link` that OpenROAD-flow-scripts (commit `d4559fcd`)
/// made on sky130hd with its `make_tracks.tcl` (die 496795 DBU square): offset, pitch and LEF
/// width of each layer, then the X and Y patterns of its DEF.
#[test]
fn the_sky130_rules_give_the_tracks_of_the_reference_flow() {
    let rows = [
        (
            "li1",
            rule(230, 460, 170, 340),
            170,
            pat(230, 1080, 460),
            pat(170, 1461, 340),
        ),
        (
            "met1",
            rule(170, 340, 170, 340),
            140,
            pat(170, 1461, 340),
            pat(170, 1461, 340),
        ),
        (
            "met2",
            rule(230, 460, 230, 460),
            140,
            pat(230, 1080, 460),
            pat(230, 1080, 460),
        ),
        (
            "met3",
            rule(340, 680, 340, 680),
            300,
            pat(340, 730, 680),
            pat(340, 730, 680),
        ),
        (
            "met4",
            rule(460, 920, 460, 920),
            300,
            pat(460, 540, 920),
            pat(460, 540, 920),
        ),
        (
            "met5",
            rule(1700, 3400, 1700, 3400),
            1600,
            pat(1700, 146, 3400),
            pat(1700, 146, 3400),
        ),
    ];
    for (name, r, w, x, y) in rows {
        assert_eq!(
            make_tracks(die(496_795, 496_795), &r, w),
            Made::Tracks {
                x: Some(x),
                y: Some(y)
            },
            "{name}"
        );
    }
}

#[test]
fn an_offset_of_zero_is_one_pitch() {
    // Tracks at 0 would be the die edge: the rule starts one pitch in.
    assert_eq!(
        make_tracks(die(1000, 1000), &rule(0, 100, 0, 200), 0),
        Made::Tracks {
            x: Some(pat(100, 10, 100)),
            y: Some(pat(200, 5, 200))
        }
    );
}

#[test]
fn a_first_track_whose_half_width_leaves_the_die_moves_one_pitch_in() {
    // Offset 40, half width 50: 40 - 50 < 0, so the first track is 140 and one track less.
    // (1000 - 40) / 100 + 1 = 10, then 9: 140 .. 940; 940 + 50 <= 1000 stays.
    assert_eq!(
        make_tracks(die(1000, 1000), &rule(40, 100, 50, 100), 100),
        Made::Tracks {
            x: Some(pat(140, 9, 100)),
            y: Some(pat(50, 10, 100))
        }
    );
    // A die that does not start at 0: the offset counts from its lower edge.
    let shifted = Rect::new(Point { x: 500, y: -300 }, Point { x: 1500, y: 700 });
    assert_eq!(
        make_tracks(shifted, &rule(40, 100, 50, 100), 100),
        Made::Tracks {
            x: Some(pat(640, 9, 100)),
            y: Some(pat(-250, 10, 100))
        }
    );
}

#[test]
fn half_an_odd_width_is_rounded_down() {
    // Width 101: half 50. A first track at 50 keeps 50 - 50 = 0 inside; the last at 950 keeps
    // 950 + 50 = 1000 inside.
    assert_eq!(
        make_tracks(die(1000, 1000), &rule(50, 100, 50, 100), 101),
        Made::Tracks {
            x: Some(pat(50, 10, 100)),
            y: Some(pat(50, 10, 100))
        }
    );
}

#[test]
fn a_last_track_whose_half_width_leaves_the_die_is_dropped() {
    // Offset 60, pitch 100, die 1000: tracks 60 .. 960, and 960 + 50 > 1000, so 9 tracks.
    // At exactly the edge (960 + 40 = 1000) it stays.
    assert_eq!(
        make_tracks(die(1000, 1000), &rule(60, 100, 60, 100), 100),
        Made::Tracks {
            x: Some(pat(60, 9, 100)),
            y: Some(pat(60, 9, 100))
        }
    );
    assert_eq!(
        make_tracks(die(1000, 1000), &rule(60, 100, 60, 100), 80),
        Made::Tracks {
            x: Some(pat(60, 10, 100)),
            y: Some(pat(60, 10, 100))
        }
    );
}

#[test]
fn an_axis_with_no_room_for_a_track_has_none() {
    // One track at 100 in a die of 120 whose half width is 30 reaches past 120.
    assert_eq!(
        make_tracks(die(120, 1000), &rule(100, 100, 100, 100), 60),
        Made::Tracks {
            x: None,
            y: Some(pat(100, 9, 100))
        }
    );
}

#[test]
fn an_offset_past_the_die_gives_the_layer_no_tracks() {
    assert_eq!(
        make_tracks(die(1000, 50), &rule(10, 100, 60, 100), 0),
        Made::OffsetPastDie {
            name: "y_offset",
            offset: 60,
            side: 50
        }
    );
    // An offset of 0 becomes one pitch first.
    assert_eq!(
        make_tracks(die(80, 1000), &rule(0, 100, 10, 100), 0),
        Made::OffsetPastDie {
            name: "x_offset",
            offset: 100,
            side: 80
        }
    );
    // At exactly the side it is not past.
    assert!(matches!(
        make_tracks(die(100, 1000), &rule(100, 100, 10, 100), 0),
        Made::Tracks { x: Some(_), .. }
    ));
}

#[test]
fn values_out_of_range_make_nothing() {
    for (r, name, value) in [
        (rule(-1, 100, 0, 100), "x_offset", -1),
        (rule(0, 0, 0, 100), "x_pitch", 0),
        (rule(0, 100, -270, 100), "y_offset", -270),
        (rule(0, 100, 0, -5), "y_pitch", -5),
    ] {
        assert_eq!(
            make_tracks(die(1000, 1000), &r, 0),
            Made::Bad(BadValue { name, value })
        );
    }
}

#[test]
fn the_design_patterns_come_first_and_in_table_order() {
    let mut d = Design::new();
    let l = layer(340, 170, 140);
    let id = LayerId::new(0);
    let area = die(3400, 3400);
    assert_eq!(
        tracks_of(&d, id, &l, TrackDir::Y, area),
        Tracks::Default(vec![pat(170, 10, 340)])
    );
    d.tracks.push(id, TrackDir::Y, 9, 3, 7, None);
    d.tracks.push(LayerId::new(1), TrackDir::Y, 1, 1, 1, None);
    d.tracks.push(id, TrackDir::X, 2, 2, 2, None);
    let dead = d.tracks.push(id, TrackDir::Y, 5, 5, 5, None);
    d.tracks.kill(dead);
    d.tracks.push(id, TrackDir::Y, 4, 4, 4, None);
    assert_eq!(
        design_tracks(&d, id, TrackDir::Y),
        vec![pat(9, 3, 7), pat(4, 4, 4)]
    );
    assert_eq!(
        tracks_of(&d, id, &l, TrackDir::Y, area),
        Tracks::Design(vec![pat(9, 3, 7), pat(4, 4, 4)])
    );
    assert_eq!(
        tracks_of(&d, id, &l, TrackDir::X, area),
        Tracks::Design(vec![pat(2, 2, 2)])
    );
    assert!(d.tracks.is_alive(TrackId::new(0)));
}

#[test]
fn a_default_rule_out_of_range_is_said() {
    let d = Design::new();
    let mut l = layer(36, -270, 18);
    l.pitch.x = 45;
    assert_eq!(
        tracks_of(&d, LayerId::new(0), &l, TrackDir::Y, die(1000, 1000)),
        Tracks::NoDefault(Made::Bad(BadValue {
            name: "x_offset",
            value: -270
        }))
    );
}

fn masked(first: u8, same: bool) -> TrackPattern {
    TrackPattern {
        mask: Some(TrackMask {
            first: NonZeroU8::new(first).unwrap(),
            same,
        }),
        ..pat(10, 7, 5)
    }
}

fn masks_of(p: &TrackPattern, n: u32) -> Vec<u8> {
    (0..8)
        .map(|k| p.mask_of(k, n).map_or(0, NonZeroU8::get))
        .collect()
}

#[test]
fn the_masks_of_the_tracks_cycle_from_the_first_or_stay() {
    // Seven tracks; there is no eighth.
    assert_eq!(masks_of(&masked(2, false), 2), [2, 1, 2, 1, 2, 1, 2, 0]);
    assert_eq!(masks_of(&masked(2, false), 3), [2, 3, 1, 2, 3, 1, 2, 0]);
    assert_eq!(masks_of(&masked(3, false), 3), [3, 1, 2, 3, 1, 2, 3, 0]);
    assert_eq!(masks_of(&masked(2, true), 3), [2, 2, 2, 2, 2, 2, 2, 0]);
    // A first mask the layer does not have, and no mask data.
    assert_eq!(masks_of(&masked(3, false), 2), [0; 8]);
    assert_eq!(masks_of(&pat(10, 7, 5), 2), [0; 8]);
}

#[test]
fn the_mask_at_a_position_is_that_of_the_track_there() {
    let p = masked(2, false);
    let at = |x| p.mask_at(x, 3).map_or(0, NonZeroU8::get);
    assert_eq!([5, 10, 12, 15, 20, 40, 45].map(at), [0, 2, 0, 3, 1, 2, 0]);
    // One track without a step.
    let lone = TrackPattern {
        count: 1,
        step: 0,
        ..p
    };
    assert_eq!(lone.mask_at(10, 3), lone.mask_of(0, 3));
    assert_eq!(lone.mask_at(11, 3), None);
}

#[test]
fn the_first_mask_that_gives_a_track_its_mask() {
    for masks in [2, 3] {
        for k in -7..7 {
            for mask in 1..=masks {
                let first = TrackMask::first_for(k, mask, masks).unwrap();
                // Track k of the lattice, as a track of a pattern that starts at k mod masks.
                let p = masked(first.get(), false);
                let k = u32::try_from(k.rem_euclid(i64::from(masks))).unwrap();
                assert_eq!(p.mask_of(k, masks).map(|m| u32::from(m.get())), Some(mask));
            }
        }
    }
    assert_eq!(TrackMask::first_for(0, 3, 2), None);
    assert_eq!(TrackMask::first_for(0, 0, 2), None);
}

#[test]
fn the_design_tracks_keep_their_masks() {
    let mut d = Design::new();
    let id = LayerId::new(0);
    let p = masked(2, true);
    d.tracks
        .push(id, TrackDir::Y, p.start, p.count, p.step, p.mask);
    assert_eq!(design_tracks(&d, id, TrackDir::Y), vec![p]);
}
