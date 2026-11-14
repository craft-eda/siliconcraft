//! `LEF58_RIGHTWAYONGRIDONLY`: wires in the preferred direction on the tracks.

use sc_core::geom::Point;
use sc_db::library::{LayerRules, RightWayOnGridOnly};
use sc_db::tracks::TrackPattern;
use sc_drc::right_way::Wire;
use sc_drc::shape::rect;
use sc_drc::{OnGrid, Owner, Rule};

use crate::common::tech;

const M1: u16 = 0;
const M2: u16 = 2;

/// M1 is horizontal with tracks at y = 100, 300, 500 (3 tracks, step 200); M2 is vertical with
/// tracks at x = 50 and 250.
fn grid() -> OnGrid {
    let p = |start, count, step| TrackPattern { start, count, step };
    OnGrid::new(vec![
        Some((true, vec![p(100, 3, 200)])),
        None,
        Some((false, vec![p(50, 1, 1), p(250, 1, 1)])),
    ])
}

fn h(y: i32, x0: i32, x1: i32) -> Wire {
    Wire {
        layer: M1,
        owner: Owner::Net(7),
        a: Point { x: x0, y },
        b: Point { x: x1, y },
        rect: rect(x0 - 50, y - 50, x1 + 50, y + 50),
    }
}

#[test]
fn a_wire_on_a_track_passes_and_one_off_a_track_fails() {
    let g = grid();
    assert_eq!(
        g.check(&[h(100, 0, 900), h(300, 0, 900), h(500, 0, 900)]),
        []
    );
    let v = g.check(&[h(101, 0, 900)]);
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].rule, Rule::RightWayOnGrid);
    assert_eq!(v[0].layer, M1);
    assert_eq!(v[0].rect, rect(-50, 51, 950, 151));
    assert_eq!(v[0].owners, [Some(Owner::Net(7)), None]);
}

#[test]
fn between_two_tracks_and_past_the_last_track_fail() {
    let g = grid();
    assert_eq!(g.check(&[h(200, 0, 900)]).len(), 1);
    assert_eq!(g.check(&[h(700, 0, 900)]).len(), 1);
    assert_eq!(g.check(&[h(-100, 0, 900)]).len(), 1);
}

#[test]
fn a_wire_against_the_preferred_direction_is_not_checked() {
    // A short jog from an off-track via to the track: vertical on the horizontal M1.
    let g = grid();
    let jog = Wire {
        layer: M1,
        owner: Owner::Net(7),
        a: Point { x: 130, y: 100 },
        b: Point { x: 130, y: 160 },
        rect: rect(80, 50, 180, 210),
    };
    assert_eq!(g.check(&[jog]), []);
}

#[test]
fn a_wire_of_no_length_is_not_checked() {
    let g = grid();
    assert_eq!(g.check(&[h(101, 40, 40)]), []);
}

#[test]
fn a_vertical_layer_reads_the_x_of_its_wires() {
    let g = grid();
    let v = |x: i32| Wire {
        layer: M2,
        owner: Owner::Net(1),
        a: Point { x, y: 0 },
        b: Point { x, y: 600 },
        rect: rect(x - 50, -50, x + 50, 650),
    };
    assert_eq!(g.check(&[v(50), v(250)]), []);
    let bad = g.check(&[v(150)]);
    assert_eq!(bad.len(), 1);
    assert_eq!(bad[0].layer, M2);
}

#[test]
fn a_layer_without_the_rule_is_not_checked() {
    let g = grid();
    let w = Wire {
        layer: 1,
        ..h(101, 0, 900)
    };
    assert_eq!(g.check(&[w]), []);
}

#[test]
fn the_violations_are_sorted_and_counted_once() {
    let g = grid();
    let v = g.check(&[h(301, 0, 900), h(101, 0, 900), h(101, 0, 900)]);
    assert_eq!(v.len(), 2);
    assert!(v[0].rect.lo.y < v[1].rect.lo.y);
}

#[test]
fn the_rule_is_read_from_the_layer_and_checkmask_is_a_note() {
    let on = |mask| {
        move |r: &mut [LayerRules]| {
            r[0].right_way_on_grid_only = Some(RightWayOnGridOnly { check_mask: mask });
        }
    };
    assert!(tech(0, on(false)).layers[0].right_way_on_grid.is_some());
    assert!(tech(0, |_| {}).layers[0].right_way_on_grid.is_none());
    // CHECKMASK is not checked: the layer carries no rule and `Tech::new` notes it.
    let mut rules = vec![LayerRules::default(); 3];
    on(true)(&mut rules);
    let (t, notes) = sc_drc::Tech::new(&crate::common::layers(), &rules, 1000, 0);
    assert!(t.layers[0].right_way_on_grid.is_none());
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code().as_str(), "DRC0101");
    assert!(
        notes[0]
            .message
            .contains("LEF58_RIGHTWAYONGRIDONLY CHECKMASK")
    );
}
