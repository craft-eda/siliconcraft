//! Pin access on hand-made cells with known access points.
//!
//! The stack: M1 (vertical), V1, M2 (horizontal), V2, M3 (vertical); wires may use M2 and M3.
//! Tracks every 100 DBU from 50 on M1 and M2 along x and y. Spacing 40 on metal and 60 between
//! cuts; the via has an M1 metal of 40 by 40, a cut of 30 by 30 and an M2 metal of 80 by 40.

use sc_core::geom::{Orient, Point, Rect};
use sc_db::library::{
    CutSpacing, Enclosure, LayerRules, MinStep, MinStepKind, ParallelEdge, Spacing, SpacingRule,
    SpacingTable,
};
use sc_db::tracks::TrackPattern;
use sc_kernel::Job;
use sc_route::access::sat::{Problem, select};
use sc_route::access::{
    AccessCell, AccessData, AccessInput, AccessInst, AccessLayer, AccessOptions, AccessPin,
    AccessResult, AccessRules, AccessVia, Hit, Item, LayerClass, LocalRules, NO_VIA, Piece, Reason,
    RuleKind, Selection, analyse,
};

const M1: u16 = 0;
const V1: u16 = 1;
const M2: u16 = 2;
const M3: u16 = 4;

fn r(a: i32, b: i32, c: i32, d: i32) -> Rect {
    Rect {
        lo: Point { x: a, y: b },
        hi: Point { x: c, y: d },
    }
}

fn tracks(start: i32, step: i32) -> Vec<TrackPattern> {
    // Far past the instances of the tests on both sides.
    vec![TrackPattern {
        start: start - 100 * step,
        count: 1000,
        step,
    }]
}

fn stack() -> Vec<AccessLayer> {
    let metal = |name: &str, horizontal: bool| AccessLayer {
        name: name.to_owned(),
        class: LayerClass::Routing,
        horizontal: Some(horizontal),
        width: 40,
        x_tracks: tracks(50, 100),
        y_tracks: tracks(50, 100),
    };
    let cut = |name: &str| AccessLayer {
        name: name.to_owned(),
        class: LayerClass::Cut,
        horizontal: None,
        width: 30,
        x_tracks: Vec::new(),
        y_tracks: Vec::new(),
    };
    vec![
        metal("M1", false),
        cut("V1"),
        metal("M2", true),
        cut("V2"),
        metal("M3", false),
    ]
}

fn plain(min: i32) -> LayerRules {
    LayerRules {
        spacing: vec![Spacing {
            min,
            rule: SpacingRule::Plain,
        }],
        ..LayerRules::default()
    }
}

fn cut_rule(min: i32) -> LayerRules {
    LayerRules {
        spacing: vec![Spacing {
            min,
            rule: SpacingRule::Cut {
                center_to_center: false,
                same_net: false,
                kind: CutSpacing::Plain,
            },
        }],
        ..LayerRules::default()
    }
}

fn rules() -> LocalRules {
    LocalRules::new(
        &stack(),
        &[plain(40), cut_rule(60), plain(40), cut_rule(60), plain(40)],
    )
}

fn via12() -> AccessVia {
    AccessVia {
        name: "VIA12".to_owned(),
        default: true,
        bottom: M1,
        cut: V1,
        top: M2,
        pieces: vec![
            Piece {
                layer: M1,
                rect: r(-20, -20, 20, 20),
            },
            Piece {
                layer: V1,
                rect: r(-15, -15, 15, 15),
            },
            Piece {
                layer: M2,
                rect: r(-40, -20, 40, 20),
            },
        ],
    }
}

fn pin(name: &str, layer: u16, rects: &[Rect]) -> AccessPin {
    AccessPin {
        name: name.to_owned(),
        signal: true,
        pieces: rects.iter().map(|&rect| Piece { layer, rect }).collect(),
    }
}

fn cell(name: &str, width: i32, pins: Vec<AccessPin>) -> AccessCell {
    AccessCell {
        name: name.to_owned(),
        size: Point { x: width, y: 300 },
        pins,
        obstructions: Vec::new(),
    }
}

fn at(cell: u32, x: i32, y: i32) -> AccessInst {
    AccessInst {
        cell,
        at: Point { x, y },
        orient: Orient::N,
        in_row: true,
    }
}

fn input(cells: Vec<AccessCell>, insts: Vec<AccessInst>) -> AccessInput {
    AccessInput {
        layers: stack(),
        vias: vec![via12()],
        cells,
        insts,
        fixed: vec![Vec::new(); 5],
        min_layer: M2,
        max_layer: M3,
        grid: 5,
    }
}

fn options(selection: Selection) -> AccessOptions {
    AccessOptions {
        points: 3,
        patterns: 3,
        alpha: 0.3,
        selection,
        timed: false,
    }
}

fn run(input: &AccessInput, selection: Selection) -> AccessResult {
    analyse(input, &rules(), &options(selection), &Job::default()).unwrap()
}

/// The points of pin `pin` of instance `inst`: x, y, the two coordinate types.
fn points(res: &AccessResult, inst: u32, pin: u16) -> Vec<(i32, i32, u8, u8)> {
    res.data
        .points_of(inst, pin)
        .map(|p| (p.x, p.y, p.point.t0, p.point.t1))
        .collect()
}

fn chosen_y(res: &AccessResult, inst: u32, pin: u16) -> i32 {
    res.data.chosen(inst, pin).unwrap().y
}

// Step 1: coordinate types in the published order.

#[test]
fn a_bar_on_a_track_gets_on_track_points_only() {
    let i = input(
        vec![cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])])],
        vec![at(0, 0, 0)],
    );
    let res = run(&i, Selection::Sat);
    assert_eq!(
        points(&res, 0, 0),
        vec![(50, 50, 0, 0), (50, 150, 0, 0), (50, 250, 0, 0)]
    );
    let p = res.data.chosen(0, 0).unwrap();
    assert_eq!((p.x, p.y), (50, 50));
    assert_eq!(res.data.via_names[usize::from(p.point.via)], "VIA12");
    assert_eq!(res.stats.no_access, 0);
}

#[test]
fn a_bar_between_tracks_gets_half_track_points() {
    let i = input(
        vec![cell("c", 200, vec![pin("A", M1, &[r(85, 0, 115, 300)])])],
        vec![at(0, 0, 0)],
    );
    let res = run(&i, Selection::Sat);
    assert_eq!(
        points(&res, 0, 0),
        vec![(100, 50, 1, 0), (100, 150, 1, 0), (100, 250, 1, 0)]
    );
}

#[test]
fn a_bar_away_from_tracks_and_half_tracks_gets_its_centre() {
    let i = input(
        vec![cell("c", 200, vec![pin("A", M1, &[r(110, 0, 130, 300)])])],
        vec![at(0, 0, 0)],
    );
    let res = run(&i, Selection::Sat);
    assert_eq!(
        points(&res, 0, 0),
        vec![(120, 50, 2, 0), (120, 150, 2, 0), (120, 250, 2, 0)]
    );
}

#[test]
fn a_centre_too_close_to_a_shape_moves_to_the_enclosure_boundary() {
    // The centre at 220 puts via metal at 240, 35 from the obstruction; the boundary point at 215
    // aligns the via metal with the upper side of the pin at 235 and is clean.
    let mut c = cell("c", 400, vec![pin("A", M1, &[r(205, 0, 235, 300)])]);
    c.obstructions.push(Piece {
        layer: M1,
        rect: r(275, 0, 300, 300),
    });
    let res = run(&input(vec![c], vec![at(0, 0, 0)]), Selection::Sat);
    assert_eq!(
        points(&res, 0, 0),
        vec![(215, 50, 3, 0), (215, 150, 3, 0), (215, 250, 3, 0)]
    );
}

#[test]
fn the_search_stops_once_a_class_gives_k_points() {
    // Three on-track points are enough for k = 3; for k = 4 the search goes on to half tracks
    // along y and stops at the end of that class with five.
    let i = input(
        vec![cell("c", 100, vec![pin("A", M1, &[r(30, 40, 70, 260)])])],
        vec![at(0, 0, 0)],
    );
    let mut o = options(Selection::Sat);
    o.points = 3;
    let res = analyse(&i, &rules(), &o, &Job::default()).unwrap();
    let got = points(&res, 0, 0);
    assert_eq!(got, vec![(50, 50, 0, 0), (50, 150, 0, 0), (50, 250, 0, 0)]);
    o.points = 4;
    let res = analyse(&i, &rules(), &o, &Job::default()).unwrap();
    let got = points(&res, 0, 0);
    assert_eq!(
        got,
        vec![
            (50, 50, 0, 0),
            (50, 150, 0, 0),
            (50, 250, 0, 0),
            (50, 100, 0, 1),
            (50, 200, 0, 1)
        ]
    );
}

#[test]
fn a_span_that_touches_two_tracks_has_no_centre_point() {
    // Tracks at 50 and 150 on the bar along x, the centre would be at 105.
    let i = input(
        vec![cell("c", 300, vec![pin("A", M1, &[r(45, 30, 165, 70)])])],
        vec![at(0, 0, 0)],
    );
    let mut o = options(Selection::Sat);
    o.points = 64;
    let res = analyse(&i, &rules(), &o, &Job::default()).unwrap();
    let got = points(&res, 0, 0);
    assert!(
        got.iter().any(|p| p.0 == 100 && p.2 == 1),
        "the half track: {got:?}"
    );
    assert!(got.iter().all(|p| p.0 != 105), "{got:?}");
}

#[test]
fn a_default_via_along_the_preferred_direction_is_primary() {
    let mut across = via12();
    across.name = "ACROSS".to_owned();
    across.pieces[2].rect = r(-20, -40, 20, 40);
    let mut plain_via = via12();
    plain_via.name = "NOTDEFAULT".to_owned();
    plain_via.default = false;
    plain_via.pieces[2].rect = r(-30, -20, 30, 20);
    let mut i = input(
        vec![cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])])],
        vec![at(0, 0, 0)],
    );
    i.vias = vec![plain_via, across, via12()];
    let res = run(&i, Selection::Sat);
    let p = res.data.chosen(0, 0).unwrap().point;
    assert_eq!(res.data.via_names[usize::from(p.via)], "VIA12");
    assert_eq!(res.data.via_lists[usize::from(M1)], vec![2, 1, 0]);
    assert_eq!(p.vias, 0b111, "all three are clean");
}

#[test]
fn a_pin_on_the_top_layer_has_planar_access_without_a_via() {
    let i = input(
        vec![cell("c", 400, vec![pin("A", M3, &[r(30, 0, 70, 300)])])],
        vec![at(0, 0, 0)],
    );
    let res = run(&i, Selection::Sat);
    let p = res.data.chosen(0, 0).unwrap();
    assert_eq!((p.x, p.y, p.point.via), (50, 50, NO_VIA));
    assert_eq!(p.point.dirs, 0b1111);
}

#[test]
fn a_planar_direction_with_a_shape_in_its_way_is_not_valid() {
    let mut c = cell("c", 400, vec![pin("A", M3, &[r(30, 0, 70, 300)])]);
    // East of the bar: the stub of one pitch from x = 50 ends at 150.
    c.obstructions.push(Piece {
        layer: M3,
        rect: r(160, 0, 200, 300),
    });
    let res = run(&input(vec![c], vec![at(0, 0, 0)]), Selection::Sat);
    let p = res.data.chosen(0, 0).unwrap();
    assert_eq!(p.point.dirs, 0b1110, "east is blocked, the others are not");
}

#[test]
fn tracks_stop_where_their_pattern_ends() {
    let mut i = input(
        vec![cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])])],
        vec![at(0, 0, 0), at(0, 1000, 0)],
    );
    let few = TrackPattern {
        start: 50,
        count: 5,
        step: 100,
    };
    i.layers[usize::from(M1)].x_tracks = vec![few];
    let res = run(&i, Selection::Sat);
    assert_ne!(res.data.inst_unique[0], res.data.inst_unique[1]);
    assert_eq!(points(&res, 0, 0)[0].2, 0, "a track at x = 50");
    assert!(
        points(&res, 1, 0).iter().all(|p| p.2 != 0),
        "{:?}",
        points(&res, 1, 0)
    );
}

#[test]
fn points_land_on_the_manufacturing_grid_of_the_design() {
    // The corner is 3 past the grid of 5, so a centre at local 20 would be 23 in the design.
    let i = input(
        vec![cell("c", 100, vec![pin("A", M1, &[r(5, 0, 37, 300)])])],
        vec![AccessInst {
            in_row: false,
            ..at(0, 103, 0)
        }],
    );
    let res = run(&i, Selection::Sat);
    let got = points(&res, 0, 0);
    assert_ne!(got.len(), 0);
    assert!(got.iter().all(|p| p.0 % 5 == 0), "{got:?}");
    // Corners that differ against the grid do not share an analysis.
    let c = cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])]);
    let mut two = input(vec![c], vec![at(0, 0, 0), at(0, 707, 0)]);
    two.layers[usize::from(M1)].x_tracks = tracks(0, 7);
    let res = run(&two, Selection::Sat);
    assert_ne!(res.data.inst_unique[0], res.data.inst_unique[1]);
}

// Reports.

fn diagnostics(i: &AccessInput, res: &AccessResult, net: bool) -> Vec<(String, String)> {
    let rs = rules();
    res.diagnostics(i, &rs, &|k| format!("u{k}"), &|_, _| net)
        .into_iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

#[test]
fn a_blocked_pin_is_an_error_naming_instance_pin_master_and_rule() {
    let mut c = cell("buried", 200, vec![pin("A", M1, &[r(85, 0, 115, 300)])]);
    c.obstructions.push(Piece {
        layer: M2,
        rect: r(0, 0, 200, 300),
    });
    let i = input(vec![c], vec![at(0, 0, 0)]);
    let res = run(&i, Selection::Sat);
    assert_eq!(res.stats.no_access, 1);
    assert_eq!(res.no_access[0].inst, 0);
    assert_eq!(res.no_access[0].pin, 0);
    assert!(matches!(
        res.no_access[0].reason,
        Reason::Rule {
            rule: RuleKind::Short,
            layer: M2,
            ..
        }
    ));
    let d = diagnostics(&i, &res, true);
    let msg = d
        .iter()
        .find(|x| x.0 == "RTE0012")
        .map(|x| x.1.clone())
        .unwrap();
    assert!(msg.contains("pin `A`"), "{msg}");
    assert!(msg.contains("instance `u0`"), "{msg}");
    assert!(msg.contains("master `buried`"), "{msg}");
    assert!(msg.contains("short on M2"), "{msg}");
    assert!(res.data.chosen(0, 0).is_none());
}

#[test]
fn an_unconnected_pin_without_access_is_a_note() {
    let mut c = cell("buried", 200, vec![pin("A", M1, &[r(85, 0, 115, 300)])]);
    c.obstructions.push(Piece {
        layer: M2,
        rect: r(0, 0, 200, 300),
    });
    let i = input(vec![c], vec![at(0, 0, 0)]);
    let d = diagnostics(&i, &run(&i, Selection::Sat), false);
    assert!(d.iter().any(|x| x.0 == "RTE0013"));
    assert!(!d.iter().any(|x| x.0 == "RTE0012"));
}

#[test]
fn a_pin_with_no_layer_in_reach_says_so() {
    let i = input(
        vec![cell("c", 200, vec![pin("A", V1, &[r(85, 0, 115, 300)])])],
        vec![at(0, 0, 0)],
    );
    let res = run(&i, Selection::Sat);
    assert_eq!(res.no_access[0].reason, Reason::NoLayer);
    let d = diagnostics(&i, &res, true);
    assert!(d[0].1.contains("no shape on a layer"), "{:?}", d[0]);
}

#[test]
fn a_power_pin_gets_no_points_and_obstructs() {
    let mut power = pin("VDD", M2, &[r(0, 280, 200, 300)]);
    power.signal = false;
    let i = input(
        vec![cell(
            "c",
            200,
            vec![pin("A", M1, &[r(30, 0, 70, 300)]), power],
        )],
        vec![at(0, 0, 0)],
    );
    let res = run(&i, Selection::Sat);
    assert_eq!(points(&res, 0, 1), vec![]);
    // A via at y = 250 has M2 up to 270: 10 from the rail. 50 and 150 stay; half tracks fill up.
    assert!(
        points(&res, 0, 0).iter().all(|p| p.1 != 250),
        "{:?}",
        points(&res, 0, 0)
    );
    assert_eq!(res.stats.no_access, 0);
    assert_eq!(res.stats.pins, 1);
}

#[test]
fn only_off_track_points_are_a_note_naming_the_first_pin() {
    let i = input(
        vec![cell("c", 200, vec![pin("B", M1, &[r(85, 0, 115, 300)])])],
        vec![at(0, 0, 0)],
    );
    let res = run(&i, Selection::Sat);
    assert_eq!(res.off_track, vec![(0, 0)]);
    let d = diagnostics(&i, &res, true);
    let note = d.iter().find(|x| x.0 == "RTE0018").unwrap();
    assert!(note.1.contains("pin `B` of master `c`"), "{}", note.1);
}

// Unique instances.

#[test]
fn instances_share_an_analysis_by_cell_orientation_and_track_offset() {
    let one = cell("a", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])]);
    let two = cell("b", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])]);
    let i = input(
        vec![one, two],
        vec![
            at(0, 0, 0),
            at(0, 1000, 600),  // same offsets: shares with the first
            at(0, 2030, 1200), // another offset along x
            at(1, 4000, 1800), // another cell
            AccessInst {
                orient: Orient::FN,
                ..at(0, 6000, 2400) // another orientation
            },
        ],
    );
    let res = run(&i, Selection::Sat);
    let u = &res.data.inst_unique;
    assert_eq!(u[0], u[1]);
    assert_ne!(u[0], u[2]);
    assert_ne!(u[0], u[3]);
    assert_ne!(u[0], u[4]);
    assert_eq!(res.stats.uniques, 4);
    assert_eq!(res.data.uniques[u[0] as usize].count, 2);
    // Shared points land at their own instance.
    assert_eq!(res.data.chosen(1, 0).map(|p| (p.x, p.y)), Some((1050, 650)));
    // At offset 30 the bar's on-track x moves: local 20 is outside 30..70, so half tracks.
    assert_eq!(points(&res, 2, 0)[0].2, 1);
}

#[test]
fn an_orientation_moves_the_shapes_in_the_frame() {
    let c = cell("c", 100, vec![pin("A", M1, &[r(0, 0, 40, 300)])]);
    let i = input(
        vec![c],
        vec![AccessInst {
            orient: Orient::FN,
            ..at(0, 0, 0)
        }],
    );
    let res = run(&i, Selection::Sat);
    // Mirrored about the middle of the cell: the bar is at 60..100.
    let got = points(&res, 0, 0);
    assert!(got.iter().all(|p| (60..=100).contains(&p.0)), "{got:?}");
}

#[test]
fn a_rail_across_the_window_splits_unique_instances_and_removes_points() {
    let c = cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])]);
    let mut i = input(vec![c], vec![at(0, 0, 0), at(0, 0, 3000)]);
    // A rail over the first instance only: a via at y = 50 has M2 down to 30, 10 from the rail.
    i.fixed[usize::from(M2)].push(r(-1000, 0, 2000, 20));
    let res = run(&i, Selection::Sat);
    assert_eq!(res.stats.uniques, 2);
    assert!(
        points(&res, 0, 0).iter().all(|p| p.1 != 50),
        "{:?}",
        points(&res, 0, 0)
    );
    assert_eq!(points(&res, 1, 0)[0].1, 3050);
}

#[test]
fn a_shape_that_ends_near_one_instance_blocks_it_there_and_shares_the_analysis() {
    let c = cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])]);
    let mut i = input(vec![c], vec![at(0, 0, 0), at(0, 0, 3000)]);
    // A small shape 10 above the via metal at y = 50; far from the other instance.
    i.fixed[usize::from(M2)].push(r(40, 80, 60, 90));
    for sel in [Selection::Sat, Selection::Dp] {
        let res = run(&i, sel);
        assert_eq!(res.stats.uniques, 1, "{sel:?}");
        assert_ne!(chosen_y(&res, 0, 0), 50, "{sel:?}");
        assert_eq!(chosen_y(&res, 1, 0), 3050, "{sel:?}");
    }
}

#[test]
fn a_planar_point_is_checked_against_a_shape_near_its_instance_and_its_neighbour() {
    // A pin on M3 has planar access only. A short bar with one on-track point and half tracks.
    let c = cell("c", 100, vec![pin("A", M3, &[r(30, 40, 70, 60)])]);
    let mut i = input(vec![c.clone()], vec![at(0, 0, 0)]);
    i.fixed[usize::from(M3)].push(r(45, 45, 55, 55));
    let res = run(&i, Selection::Sat);
    assert_eq!(res.stats.no_access, 1, "{:?}", points(&res, 0, 0));
    assert_eq!(res.no_access[0].reason, Reason::Blocked);
    assert!(
        res.data.chosen(0, 0).is_none(),
        "a blocked point is not handed on"
    );
    let d = diagnostics(&i, &res, true);
    assert!(
        d.iter()
            .any(|x| x.0 == "RTE0012" && x.1.contains("blocked")),
        "{d:?}"
    );
}

#[test]
fn neighbours_whose_vias_overhang_past_a_gap_are_still_compared() {
    // A via wider than a pitch: M2 metal of half width 200 with vias 340 apart at their centres.
    let wide = {
        let mut v = via12();
        v.pieces[2].rect = r(-200, -20, 200, 20);
        v
    };
    let c = cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])]);
    let mut i = input(vec![c], vec![at(0, 0, 0), at(0, 400, 0)]);
    i.vias = vec![wide];
    let res = run(&i, Selection::Sat);
    assert_eq!(res.stats.clusters, 1);
    assert_ne!(chosen_y(&res, 0, 0), chosen_y(&res, 1, 0));
    assert_eq!(res.stats.conflicts, 0);
}

// Step 2 and 3: patterns and selection.

fn two_pins() -> AccessCell {
    cell(
        "two",
        200,
        vec![
            pin("A", M1, &[r(30, 0, 70, 300)]),
            pin("B", M1, &[r(130, 0, 170, 300)]),
        ],
    )
}

#[test]
fn points_of_two_pins_in_a_cell_conflict_and_the_selection_avoids_it() {
    // Vias of A and B at one y have M2 metal 20 apart, below the spacing of 40.
    let i = input(vec![two_pins()], vec![at(0, 0, 0)]);
    for sel in [Selection::Sat, Selection::Dp] {
        let res = run(&i, sel);
        assert_eq!(res.stats.conflicts, 0, "{sel:?}");
        assert_ne!(chosen_y(&res, 0, 0), chosen_y(&res, 0, 1), "{sel:?}");
    }
    let res = run(&i, Selection::Sat);
    // Three pairs at equal y, nothing else.
    assert_eq!(res.stats.conflict_pairs, 3);
    assert_eq!(res.stats.sat_components, 1);
}

#[test]
fn patterns_differ_at_the_boundary_pins() {
    let i = input(vec![two_pins()], vec![at(0, 0, 0)]);
    let res = run(&i, Selection::Dp);
    let u = &res.data.uniques[0];
    assert!(u.patterns.len() >= 2, "{:?}", u.patterns);
    assert_ne!(u.patterns[0][0], u.patterns[1][0], "{:?}", u.patterns);
}

#[test]
fn abutting_cells_choose_compatible_points() {
    let c = cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])]);
    let i = input(
        vec![c],
        vec![at(0, 0, 0), at(0, 100, 0), at(0, 200, 0), at(0, 300, 0)],
    );
    for sel in [Selection::Sat, Selection::Dp] {
        let res = run(&i, sel);
        assert_eq!(res.stats.conflicts, 0, "{sel:?}");
        for k in 0..3 {
            assert_ne!(
                chosen_y(&res, k, 0),
                chosen_y(&res, k + 1, 0),
                "{sel:?} {k}"
            );
        }
        assert_eq!(res.stats.clusters, 1, "{sel:?}");
    }
}

#[test]
fn a_gap_beyond_reach_starts_a_new_cluster() {
    let c = cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])]);
    let i = input(vec![c], vec![at(0, 0, 0), at(0, 2000, 0), at(0, 0, 900)]);
    let res = run(&i, Selection::Sat);
    assert_eq!(res.stats.clusters, 3);
    assert_eq!(
        res.stats.sat_components, 0,
        "their cheapest points do not conflict"
    );
    assert_eq!(chosen_y(&res, 0, 0), 50);
    assert_eq!(chosen_y(&res, 1, 0), 50);
}

#[test]
fn only_sat_sees_a_conflict_across_a_narrow_cell() {
    // Two cells with a spacer of 10 between them: the vias of their pins are 20 apart on M2.
    let c = cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])]);
    let s = cell("s", 10, Vec::new());
    let i = input(vec![c, s], vec![at(0, 0, 0), at(1, 100, 0), at(0, 110, 0)]);
    let sat = run(&i, Selection::Sat);
    assert_eq!(sat.stats.conflicts, 0);
    assert_ne!(chosen_y(&sat, 0, 0), chosen_y(&sat, 2, 0));
    let dp = run(&i, Selection::Dp);
    assert_eq!(dp.stats.conflicts, 1);
    assert_eq!(dp.conflicts[0].inst_a, 0);
    assert_eq!(dp.conflicts[0].inst_b, 2);
    let d = diagnostics(&i, &dp, true);
    let msg = d
        .iter()
        .find(|x| x.0 == "RTE0014")
        .map(|x| x.1.clone())
        .unwrap();
    assert!(
        msg.contains("pin `A` of `u0`") && msg.contains("pin `A` of `u2`"),
        "{msg}"
    );
}

#[test]
fn a_neighbours_fixed_metal_blocks_a_point() {
    // The right neighbour has an obstruction on M2 at its left side, near y = 50: the via of the
    // left cell must move up.
    let left = cell("l", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])]);
    let mut right = cell("r", 100, Vec::new());
    right.obstructions.push(Piece {
        layer: M2,
        rect: r(0, 0, 20, 90),
    });
    let i = input(vec![left, right], vec![at(0, 0, 0), at(1, 100, 0)]);
    let res = run(&i, Selection::Sat);
    assert_eq!(chosen_y(&res, 0, 0), 150);
    assert_eq!(res.stats.conflicts + res.stats.blocked, 0);
}

#[test]
fn the_cheapest_point_is_chosen_first_under_sat() {
    // A long bar with a half-track point listed after on-track ones that are all free.
    let i = input(
        vec![cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])])],
        vec![at(0, 0, 0)],
    );
    let res = run(&i, Selection::Sat);
    let p = res.data.chosen(0, 0).unwrap().point;
    assert_eq!((p.t0, p.t1), (0, 0));
    assert_eq!(res.stats.cost, 0);
}

fn crowded() -> AccessInput {
    let c = two_pins();
    let d = cell(
        "d",
        300,
        vec![
            pin("X", M1, &[r(30, 0, 70, 300)]),
            pin("Y", M1, &[r(130, 0, 170, 300)]),
            pin("Z", M1, &[r(230, 0, 270, 300)]),
        ],
    );
    let mut insts = Vec::new();
    for row in 0..12 {
        let mut x = 0;
        for k in 0..40 {
            let (cell, w) = if (k + row) % 3 == 0 {
                (1, 300)
            } else {
                (0, 200)
            };
            insts.push(at(cell, x, row * 300));
            x += w;
        }
    }
    input(vec![c, d], insts)
}

#[test]
fn the_result_is_the_same_at_any_thread_count() {
    let i = crowded();
    for sel in [Selection::Sat, Selection::Dp] {
        let once = |t: usize| sc_kernel::run_at(t, || run(&i, sel).data.encode().unwrap());
        let base = once(1);
        for t in [2, 8] {
            assert!(once(t) == base, "{sel:?} at {t} threads");
        }
    }
}

#[test]
fn a_cancelled_job_stops_with_krn0003() {
    let i = crowded();
    let job = Job::default();
    job.cancel();
    let e = analyse(&i, &rules(), &options(Selection::Sat), &job).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0003");
}

// The stored data.

#[test]
fn the_access_data_round_trips() {
    let res = run(&crowded(), Selection::Sat);
    let bytes = res.data.encode().unwrap();
    assert_eq!(AccessData::decode(&bytes).unwrap(), res.data);
}

#[test]
fn a_bad_access_file_is_refused_with_its_code() {
    let res = run(&crowded(), Selection::Sat);
    let good = res.data.encode().unwrap();
    for bytes in [Vec::new(), vec![9u8], good[..good.len() / 2].to_vec(), {
        let mut b = good.clone();
        b[0] = 2;
        b
    }] {
        let e = AccessData::decode(&bytes).unwrap_err();
        assert_eq!(e.code().as_str(), "RTE0015");
    }
    let mut trailing = good.clone();
    trailing.push(0);
    let e = AccessData::decode(&trailing).unwrap_err();
    assert!(e.message.contains("after the data"), "{}", e.message);
    let mut bad = res.data.clone();
    bad.inst_unique[0] = 1_000_000;
    let e = AccessData::decode(&bad.encode().unwrap()).unwrap_err();
    assert!(e.message.contains("unique instance"), "{}", e.message);
    let mut bad = res.data.clone();
    bad.choice_start[1] = u32::MAX;
    let e = AccessData::decode(&bad.encode().unwrap()).unwrap_err();
    assert!(e.message.contains("choice"), "{}", e.message);
    let mut bad = res.data;
    bad.uniques[0].points[0].via = 77;
    let e = AccessData::decode(&bad.encode().unwrap()).unwrap_err();
    assert!(e.message.contains("via"), "{}", e.message);
}

// The selection by itself.

fn problem(pins: &[&[u32]], edges: &[(u32, u32)]) -> Problem {
    let mut p = Problem::default();
    p.pin_off.push(0);
    for routes in pins {
        p.routes.extend_from_slice(routes);
        p.pin_off.push(u32::try_from(p.routes.len()).unwrap());
    }
    p.edges = edges.to_vec();
    p
}

fn job() -> Job {
    Job::default()
}

#[test]
fn no_conflict_needs_no_solver() {
    let s = select(&problem(&[&[0, 1], &[2, 3]], &[(1, 3)]), &job()).unwrap();
    assert_eq!(s.choice, vec![0, 0]);
    assert_eq!(s.calls, 0);
}

#[test]
fn the_pins_of_the_core_widen_one_route_at_a_time() {
    // Routes 0 and 2 conflict, so one pin takes its second route; the rest keep their first.
    let s = select(
        &problem(&[&[0, 1, 7], &[2, 3, 8], &[4, 5]], &[(0, 2)]),
        &job(),
    )
    .unwrap();
    assert_eq!(s.choice[2], 0);
    assert!(s.choice[0] + s.choice[1] == 1, "{:?}", s.choice);
    assert!(s.choice[0] <= 1 && s.choice[1] <= 1);
    assert_eq!(s.unsat_components, 0);
    assert_eq!(s.solved_components, 1);
    assert_eq!(s.calls, 2);
}

#[test]
fn a_core_widens_by_one_route_per_call() {
    // Pin A needs its third route; each call adds one route to the pins of the core.
    let s = select(
        &problem(&[&[0, 1, 2], &[3, 4]], &[(0, 3), (1, 3), (0, 4), (1, 4)]),
        &job(),
    )
    .unwrap();
    assert_eq!(s.choice, vec![2, 0]);
    assert_eq!(s.calls, 3);
}

#[test]
fn no_choice_without_a_conflict_is_reported() {
    let s = select(&problem(&[&[0], &[1]], &[(0, 1)]), &job()).unwrap();
    assert_eq!(s.unsat_components, 1);
    assert_eq!(s.choice, vec![0, 0]);
}

#[test]
fn every_answer_is_conflict_free_when_brute_force_finds_one() {
    // All problems of three pins with two routes each and up to 2^12 edge sets over the routes
    // of different pins: the answer has no conflict exactly when brute force finds a choice.
    let pins: [&[u32]; 3] = [&[0, 1], &[2, 3], &[4, 5]];
    let mut all: Vec<(u32, u32)> = Vec::new();
    for a in 0..6u32 {
        for b in a + 1..6 {
            if a / 2 != b / 2 {
                all.push((a, b));
            }
        }
    }
    for mask in (0u32..1 << all.len()).step_by(7) {
        let edges: Vec<(u32, u32)> = all
            .iter()
            .enumerate()
            .filter(|(k, _)| mask >> k & 1 == 1)
            .map(|(_, e)| *e)
            .collect();
        let hit = |c: [u32; 3]| {
            let on = [c[0], 2 + c[1], 4 + c[2]];
            edges
                .iter()
                .any(|&(a, b)| on.contains(&a) && on.contains(&b))
        };
        let mut brute = false;
        for x in 0..8u32 {
            brute |= !hit([x & 1, x >> 1 & 1, x >> 2 & 1]);
        }
        let s = select(&problem(&pins, &edges), &job()).unwrap();
        let c = [s.choice[0], s.choice[1], s.choice[2]];
        if brute {
            assert!(!hit(c), "mask {mask}: {c:?}");
            assert_eq!(s.unsat_components, 0, "mask {mask}");
        } else {
            assert_eq!(s.unsat_components, 1, "mask {mask}");
        }
    }
}

// The rules of the local checks: each with a violation and its fixed version.

fn routed(layer: u16, owner: u32, rect: Rect) -> Item {
    Item {
        layer,
        owner,
        rect,
        routed: true,
    }
}

fn fixed(layer: u16, owner: u32, rect: Rect) -> Item {
    Item {
        layer,
        owner,
        rect,
        routed: false,
    }
}

fn hit(rs: &LocalRules, items: &[Item]) -> Option<(RuleKind, u16)> {
    rs.first_violation(items).map(|h: Hit| (h.rule, h.layer))
}

fn one_layer(rule: LayerRules) -> LocalRules {
    LocalRules::new(&stack(), &[rule])
}

#[test]
fn a_short_is_overlap_or_contact_with_another_owner() {
    let rs = rules();
    let via = routed(M2, 1, r(0, 0, 40, 40));
    assert_eq!(
        hit(&rs, &[via, fixed(M2, 2, r(30, 0, 70, 40))]),
        Some((RuleKind::Short, M2))
    );
    assert_eq!(
        hit(&rs, &[via, fixed(M2, 2, r(40, 0, 70, 40))]),
        Some((RuleKind::Short, M2))
    );
    assert_eq!(
        hit(&rs, &[via, fixed(M2, 1, r(40, 0, 70, 40))]),
        None,
        "the same owner"
    );
}

#[test]
fn a_pair_of_fixed_shapes_is_not_checked() {
    let rs = rules();
    assert_eq!(
        hit(
            &rs,
            &[
                fixed(M2, 1, r(0, 0, 40, 40)),
                fixed(M2, 2, r(40, 0, 70, 40))
            ]
        ),
        None
    );
}

#[test]
fn plain_spacing_is_a_euclidean_distance() {
    let rs = rules();
    let via = routed(M2, 1, r(0, 0, 40, 40));
    let side = |x: i32| fixed(M2, 2, r(x, 0, x + 40, 40));
    assert_eq!(hit(&rs, &[via, side(79)]), Some((RuleKind::Spacing, M2)));
    assert_eq!(hit(&rs, &[via, side(80)]), None);
    // At the corner: 30 and 30 is 42.4 apart, 25 and 30 is 39.05.
    let corner = |dx: i32, dy: i32| fixed(M2, 2, r(40 + dx, 40 + dy, 80 + dx, 80 + dy));
    assert_eq!(hit(&rs, &[via, corner(30, 30)]), None);
    assert_eq!(
        hit(&rs, &[via, corner(25, 30)]),
        Some((RuleKind::Spacing, M2))
    );
}

fn prl_rule() -> LayerRules {
    // Spacing 40; width at least 100 with a run of at least 50: 80.
    LayerRules {
        spacing_tables: vec![SpacingTable::ParallelRunLength {
            lengths: vec![0, 50],
            widths: vec![0, 100],
            spacing: vec![40, 40, 40, 80],
        }],
        ..LayerRules::default()
    }
}

#[test]
fn spacing_reads_the_table_by_width_and_run() {
    let rs = one_layer(prl_rule());
    let narrow = routed(M1, 1, r(0, 0, 40, 200));
    let wide = fixed(M1, 2, r(100, 0, 300, 200));
    assert_eq!(
        hit(&rs, &[narrow, wide]),
        Some((RuleKind::Spacing, M1)),
        "wide neighbour"
    );
    let far = fixed(M1, 2, r(120, 0, 320, 200));
    assert_eq!(hit(&rs, &[narrow, far]), None);
    // A run of 40 is under the second column.
    let short_run = fixed(M1, 2, r(100, 160, 300, 400));
    assert_eq!(hit(&rs, &[narrow, short_run]), None);
}

#[test]
fn a_via_merged_with_its_pin_takes_the_width_of_the_merged_rectangle() {
    // The via alone is 40 wide; on a pin 60 wide beside it, one maximal rectangle is 100 wide.
    let rs = one_layer(prl_rule());
    let via = routed(M1, 1, r(0, 0, 40, 200));
    let pin = fixed(M1, 1, r(40, 0, 100, 200));
    let other = fixed(M1, 2, r(170, 0, 200, 200));
    assert_eq!(hit(&rs, &[via, pin, other]), Some((RuleKind::Spacing, M1)));
    assert_eq!(
        hit(&rs, &[via, other]),
        None,
        "without the pin the width is 40"
    );
}

#[test]
fn a_fixed_shape_alone_does_not_raise_the_spacing() {
    // The routed shape lies inside the wide pin: the pin's rectangle is the pin's own affair.
    let rs = one_layer(prl_rule());
    let via = routed(M1, 1, r(10, 10, 50, 50));
    let pin = fixed(M1, 1, r(0, 0, 200, 200));
    let other = fixed(M1, 2, r(250, 0, 300, 200));
    assert_eq!(hit(&rs, &[via, pin, other]), None);
}

#[test]
fn metal_of_one_owner_that_does_not_touch_keeps_the_spacing_of_the_layer() {
    let rs = rules();
    let via = routed(M2, 1, r(0, 0, 40, 40));
    let own = fixed(M2, 1, r(60, 0, 100, 40));
    assert_eq!(hit(&rs, &[via, own]), Some((RuleKind::Spacing, M2)));
    let far = fixed(M2, 1, r(80, 0, 120, 40));
    assert_eq!(hit(&rs, &[via, far]), None);
}

#[test]
fn a_via_past_one_leg_of_a_u_keeps_its_spacing_to_the_other_leg() {
    let rs = rules();
    let legs = [
        fixed(M2, 1, r(0, 0, 40, 200)),
        fixed(M2, 1, r(60, 0, 100, 200)),
        fixed(M2, 1, r(0, 0, 100, 40)),
    ];
    // Past the top of the leg: a new rectangle, 20 from the other leg.
    let mut past = legs.to_vec();
    past.push(routed(M2, 1, r(0, 180, 40, 220)));
    assert_eq!(hit(&rs, &past), Some((RuleKind::Spacing, M2)));
    // Inside the leg: no new rectangle, the notch stays the cell's own.
    let mut inside = legs.to_vec();
    inside.push(routed(M2, 1, r(0, 120, 40, 160)));
    assert_eq!(hit(&rs, &inside), None);
}

#[test]
fn minimum_width_counts_the_merged_rectangle() {
    let rs = rules();
    let thin = routed(M2, 1, r(0, 0, 20, 100));
    assert_eq!(hit(&rs, &[thin]), Some((RuleKind::Width, M2)));
    assert_eq!(hit(&rs, &[routed(M2, 1, r(0, 0, 40, 100))]), None);
}

fn eol_rule(parallel: Option<ParallelEdge>) -> LayerRules {
    LayerRules {
        spacing: vec![Spacing {
            min: 60,
            rule: SpacingRule::EndOfLine {
                width: 50,
                within: 10,
                parallel,
            },
        }],
        ..LayerRules::default()
    }
}

#[test]
fn end_of_line_spacing_looks_past_a_short_edge() {
    let rs = one_layer(eol_rule(None));
    let line = routed(M1, 1, r(0, 0, 40, 200));
    // 50 above the end: within 60.
    let ahead = fixed(M1, 2, r(0, 250, 40, 300));
    assert_eq!(hit(&rs, &[line, ahead]), Some((RuleKind::EndOfLine, M1)));
    let farther = fixed(M1, 2, r(0, 260, 40, 300));
    assert_eq!(hit(&rs, &[line, farther]), None);
    // A wide end has no such rule.
    let wide = routed(M1, 1, r(0, 0, 50, 200));
    assert_eq!(hit(&rs, &[wide, ahead]), None);
    // Sideways beyond `within`.
    let aside = fixed(M1, 2, r(50, 250, 90, 300));
    assert_eq!(hit(&rs, &[line, aside]), None);
}

#[test]
fn end_of_line_with_a_parallel_edge_needs_the_side_shape() {
    let rs = one_layer(eol_rule(Some(ParallelEdge {
        space: 30,
        within: 50,
        two_edges: false,
    })));
    let line = routed(M1, 1, r(0, 0, 40, 200));
    let ahead = fixed(M1, 2, r(0, 250, 40, 300));
    assert_eq!(hit(&rs, &[line, ahead]), None, "no shape beside the line");
    let side = fixed(M1, 3, r(60, 170, 100, 195));
    assert_eq!(
        hit(&rs, &[line, ahead, side]),
        Some((RuleKind::EndOfLine, M1))
    );
}

#[test]
fn two_edges_needs_a_shape_on_both_sides() {
    let rs = one_layer(eol_rule(Some(ParallelEdge {
        space: 30,
        within: 50,
        two_edges: true,
    })));
    let line = routed(M1, 1, r(0, 0, 40, 200));
    let ahead = fixed(M1, 2, r(0, 250, 40, 300));
    let right = fixed(M1, 3, r(60, 170, 100, 195));
    let left = fixed(M1, 4, r(-60, 170, -20, 195));
    assert_eq!(hit(&rs, &[line, ahead, right]), None, "one side only");
    assert_eq!(
        hit(&rs, &[line, ahead, right, left]),
        Some((RuleKind::EndOfLine, M1))
    );
}

#[test]
fn minimum_step_reads_a_short_edge_between_a_convex_and_a_concave_corner() {
    let step = |kind| {
        one_layer(LayerRules {
            min_step: vec![MinStep {
                length: 30,
                kind,
                length_sum: None,
                max_edges: None,
            }],
            ..LayerRules::default()
        })
    };
    // A via 20 wider than the pin on one side: a step of 20.
    let pin = fixed(M1, 1, r(0, 0, 100, 300));
    let via = routed(M1, 1, r(90, 100, 120, 140));
    let rs = step(None);
    assert_eq!(hit(&rs, &[pin, via]), Some((RuleKind::MinStep, M1)));
    let rs = step(Some(MinStepKind::Step));
    assert_eq!(hit(&rs, &[pin, via]), Some((RuleKind::MinStep, M1)));
    // A line end has two convex corners: no step, however short.
    let rs2 = LocalRules::new(
        &stack(),
        &[LayerRules {
            min_step: vec![MinStep {
                length: 50,
                kind: None,
                length_sum: None,
                max_edges: None,
            }],
            ..LayerRules::default()
        }],
    );
    assert_eq!(hit(&rs2, &[routed(M1, 1, r(0, 0, 40, 100))]), None);
    // Inside corners are not at this edge.
    let rs = step(Some(MinStepKind::InsideCorner));
    assert_eq!(hit(&rs, &[pin, via]), None);
    // A step of 30 is long enough.
    let via = routed(M1, 1, r(90, 100, 130, 140));
    let rs = step(None);
    assert_eq!(hit(&rs, &[pin, via]), None);
}

#[test]
fn cuts_keep_their_spacing_whoever_owns_them() {
    let rs = rules();
    let a = routed(V1, 1, r(0, 0, 30, 30));
    let at_x = |x: i32, o: u32| fixed(V1, o, r(x, 0, x + 30, 30));
    assert_eq!(
        hit(&rs, &[a, at_x(89, 2)]),
        Some((RuleKind::CutSpacing, V1))
    );
    assert_eq!(hit(&rs, &[a, at_x(90, 2)]), None);
    assert_eq!(
        hit(&rs, &[a, at_x(89, 1)]),
        Some((RuleKind::CutSpacing, V1)),
        "same owner"
    );
    assert_eq!(hit(&rs, &[a, at_x(0, 1)]), None, "one cut twice");
}

#[test]
fn a_plain_spacing_on_a_cut_layer_is_the_spacing_of_cuts() {
    let rs = LocalRules::new(&stack(), &[LayerRules::default(), plain(60)]);
    let a = routed(V1, 1, r(0, 0, 30, 30));
    assert_eq!(
        hit(&rs, &[a, fixed(V1, 2, r(89, 0, 119, 30))]),
        Some((RuleKind::CutSpacing, V1))
    );
}

#[test]
fn enclosure_reads_both_sides_of_the_rule() {
    let rule = LayerRules {
        enclosure: vec![Enclosure {
            side: None,
            overhang1: 5,
            overhang2: 20,
            width: None,
            except_extra_cut: None,
            length: None,
        }],
        ..LayerRules::default()
    };
    let rs = LocalRules::new(&stack(), &[LayerRules::default(), rule]);
    let cut = routed(V1, 1, r(0, 0, 30, 30));
    let m = |x: i32, y: i32| routed(M1, 1, r(-x, -y, 30 + x, 30 + y));
    let m2 = routed(M2, 1, r(-20, -5, 50, 35));
    assert_eq!(hit(&rs, &[cut, m(5, 20), m2]), None);
    assert_eq!(hit(&rs, &[cut, m(20, 5), m2]), None, "the other way round");
    assert_eq!(
        hit(&rs, &[cut, m(5, 5), m2]),
        Some((RuleKind::Enclosure, V1))
    );
    assert_eq!(
        hit(&rs, &[cut, m2]),
        Some((RuleKind::Enclosure, V1)),
        "no metal below"
    );
}

#[test]
fn the_rules_the_checks_do_not_cover_are_listed() {
    let rule = LayerRules {
        area_um2: Some(0.1),
        spacing: vec![Spacing {
            min: 10,
            rule: SpacingRule::NotchLength(20),
        }],
        ..LayerRules::default()
    };
    let rs = LocalRules::new(&stack(), &[rule]);
    let got = rs.unchecked(&[M1]);
    assert_eq!(
        got,
        vec![
            "NOTCHLENGTH on M1",
            "AREA (left to the detailed router) on M1"
        ]
    );
    assert_eq!(rs.unchecked(&[M2]), Vec::<String>::new());
}
