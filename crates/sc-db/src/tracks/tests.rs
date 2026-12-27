use sc_core::geom::{Point, Rect};
use sc_core::id::{LayerId, TrackId};

use super::{
    BadValue, Made, TrackPattern, TrackRule, Tracks, design_tracks, make_tracks, tracks_of,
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
    TrackPattern { start, count, step }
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
    d.tracks.push(id, TrackDir::Y, 9, 3, 7);
    d.tracks.push(LayerId::new(1), TrackDir::Y, 1, 1, 1);
    d.tracks.push(id, TrackDir::X, 2, 2, 2);
    let dead = d.tracks.push(id, TrackDir::Y, 5, 5, 5);
    d.tracks.kill(dead);
    d.tracks.push(id, TrackDir::Y, 4, 4, 4);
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
