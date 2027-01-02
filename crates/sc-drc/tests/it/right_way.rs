//! `LEF58_RIGHTWAYONGRIDONLY`: wires in the preferred direction on the tracks.

use std::sync::Arc;

use craft_core::geom::{Point, Rect};
use craft_core::id::LayerId;
use craft_db::library::{
    DelayKind, DesignRules, LayerRules, Library, RightWayOnGridOnly, RouteRules, Thresholds,
    WireLoads,
};
use craft_db::tracks::TrackPattern;
use craft_db::{Db, Design, LibSet, LoadedLib, RouteKind, Seg, SegForm, TrackDir};
use sc_drc::right_way::Wire;
use sc_drc::shape::rect;
use sc_drc::{OnGrid, Owner, Rule};

use crate::common::tech;

const M1: u16 = 0;
const M2: u16 = 2;

/// M1 is horizontal with tracks at y = 100, 300, 500 (3 tracks, step 200); M2 is vertical with
/// tracks at x = 50 and 250.
fn grid() -> OnGrid {
    let p = |start, count, step| TrackPattern {
        start,
        count,
        step,
        mask: None,
    };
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
        mask: None,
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
        mask: None,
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
        mask: None,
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
fn the_rule_is_read_from_the_layer_and_checkmask_checks_the_tracks_and_notes_the_mask() {
    let on = |mask| {
        move |r: &mut [LayerRules]| {
            r[0].right_way_on_grid_only = Some(RightWayOnGridOnly { check_mask: mask });
        }
    };
    assert!(tech(0, on(false)).layers[0].right_way_on_grid.is_some());
    assert!(tech(0, |_| {}).layers[0].right_way_on_grid.is_none());
    // CHECKMASK: the on-track part is checked, the mask part is a note.
    let mut rules = vec![LayerRules::default(); 3];
    on(true)(&mut rules);
    let (t, notes) = sc_drc::Tech::new(&crate::common::layers(), &rules, 1000, 0);
    assert!(t.layers[0].right_way_on_grid.is_some());
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code().as_str(), "DRC0101");
    assert!(
        notes[0]
            .message
            .contains("LEF58_RIGHTWAYONGRIDONLY CHECKMASK (the mask part)"),
        "{}",
        notes[0].message
    );
}

#[test]
fn the_rule_on_a_cut_layer_is_a_note_that_names_the_layer_kind() {
    let mut rules = vec![LayerRules::default(); 3];
    rules[1].right_way_on_grid_only = Some(RightWayOnGridOnly { check_mask: false });
    let (t, notes) = sc_drc::Tech::new(&crate::common::layers(), &rules, 1000, 0);
    assert!(t.layers[1].right_way_on_grid.is_none());
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0]
            .message
            .contains("LEF58_RIGHTWAYONGRIDONLY on a layer that is no routing layer"),
        "{}",
        notes[0].message
    );
}

/// A library set whose layers are those of the tests.
fn libs() -> LibSet {
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: RouteRules::default(),
        name: "t".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 0,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: Thresholds::default(),
        design_rules: DesignRules::default(),
        wire_loads: WireLoads::default(),
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: crate::common::layers(),
        sites: Vec::new(),
        masters: Vec::new(),
        families: Vec::new(),
        footprints: Vec::new(),
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "t.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

fn on_grid_tech() -> sc_drc::Tech {
    tech(0, |r| {
        r[0].right_way_on_grid_only = Some(RightWayOnGridOnly { check_mask: false });
    })
}

/// A design with a die, `tracks` (y of the first track, count, step) on `m1` and the segments
/// `segs` as `(form, kind, a, b, killed)`.
fn design(
    die: Option<Rect>,
    tracks: Option<(i32, u32, i32)>,
    segs: &[(SegForm, RouteKind, Point, Point, bool)],
) -> Design {
    let mut db = Db::new();
    let mut t = db.begin();
    let m = t.add_module("top");
    let net = t.add_net(craft_db::ROOT_SCOPE, "n", m).unwrap();
    t.set_die(die).unwrap();
    if let Some((start, count, step)) = tracks {
        t.add_track(LayerId::new(0), TrackDir::Y, start, count, step)
            .unwrap();
    }
    for &(form, kind, a, b, killed) in segs {
        let width = if form == SegForm::Rect { 0 } else { 100 };
        let id = t
            .add_seg(Seg {
                kind,
                form,
                a,
                b,
                width,
                ..Seg::wire(net, LayerId::new(0), a, b, 100)
            })
            .unwrap();
        if killed {
            t.delete_seg(id).unwrap();
        }
    }
    let _ = t.commit("test");
    db.snapshot().design.clone()
}

fn pt(x: i32, y: i32) -> Point {
    Point { x, y }
}

#[test]
fn the_tracks_of_the_design_win_over_the_default_rule_and_a_layer_without_tracks_is_noted() {
    let t = on_grid_tech();
    let area = rect(0, 0, 2000, 2000);
    let die = Some(area);
    // Design tracks at y = 100, 300, 500: a wire at 300 passes, one at 200 fails.
    let d = design(
        die,
        Some((100, 3, 200)),
        &[
            (
                SegForm::Path,
                RouteKind::Regular,
                pt(0, 300),
                pt(900, 300),
                false,
            ),
            (
                SegForm::Path,
                RouteKind::Regular,
                pt(0, 200),
                pt(900, 200),
                false,
            ),
        ],
    );
    let (g, notes) = OnGrid::of_design(&d, &libs(), &t);
    assert!(notes.is_empty(), "{notes:?}");
    let v = g.check_design(&d).unwrap();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].rule, Rule::RightWayOnGrid);
    assert_eq!(v[0].rect.lo.y, 150);
    // No design tracks and a die: the default rule makes the tracks, and a wire on one of them
    // passes.
    let d = design(die, None, &[]);
    let layer = &libs().layers()[0].clone();
    let first = match craft_db::tracks::tracks_of(&d, LayerId::new(0), layer, TrackDir::Y, area) {
        craft_db::tracks::Tracks::Default(tracks) => tracks[0].start,
        other => panic!("no default tracks: {other:?}"),
    };
    let d = design(
        die,
        None,
        &[
            (
                SegForm::Path,
                RouteKind::Regular,
                pt(0, first),
                pt(900, first),
                false,
            ),
            (
                SegForm::Path,
                RouteKind::Regular,
                pt(0, first + 1),
                pt(900, first + 1),
                false,
            ),
        ],
    );
    let (g, notes) = OnGrid::of_design(&d, &libs(), &t);
    assert!(notes.is_empty(), "{notes:?}");
    let v = g.check_design(&d).unwrap();
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].rect.lo.y, first + 1 - 50);
    // No design tracks and no die: DRC0106 names the layer and the layer is not checked.
    let d = design(
        None,
        None,
        &[(
            SegForm::Path,
            RouteKind::Regular,
            pt(0, 7),
            pt(900, 7),
            false,
        )],
    );
    let (g, notes) = OnGrid::of_design(&d, &libs(), &t);
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].code().as_str(), "DRC0106");
    assert_eq!(
        notes[0].message,
        "layer `m1` asks for wires on tracks and has none in the design, so the rule is not checked on it"
    );
    assert!(g.is_empty());
    assert_eq!(g.check_design(&d).unwrap(), []);
}

#[test]
fn only_live_regular_path_segments_are_checked_and_the_result_is_the_same_at_any_thread_count() {
    let t = on_grid_tech();
    let die = Some(rect(0, 0, 2000, 2000));
    let off = |form, kind, killed| (form, kind, pt(0, 101), pt(900, 101), killed);
    let rect_seg = (
        SegForm::Rect,
        RouteKind::Regular,
        pt(0, 51),
        pt(900, 151),
        false,
    );
    let d = design(
        die,
        Some((100, 3, 200)),
        &[
            off(SegForm::Path, RouteKind::Special, false),
            rect_seg,
            off(SegForm::Path, RouteKind::Regular, true),
            off(SegForm::Path, RouteKind::Regular, false),
        ],
    );
    let (g, _) = OnGrid::of_design(&d, &libs(), &t);
    let v = craft_kernel::determinism_check(|| g.check_design(&d).unwrap());
    // Only the live regular path segment is a violation: not the special wire, the rectangle
    // or the deleted wire.
    assert_eq!(v.len(), 1);
    assert_eq!(v[0].rect, rect(-50, 51, 950, 151));
}
