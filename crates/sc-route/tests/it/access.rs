//! Pin access on hand-made cells with known access points.
//!
//! The stack: M1 (vertical), V1, M2 (horizontal), V2, M3 (vertical); wires may use M2 and M3.
//! Tracks every 100 DBU from 50 on M1 and M2 along x and y. Spacing 40 on metal and 60 between
//! cuts; the via has an M1 metal of 40 by 40, a cut of 30 by 30 and an M2 metal of 80 by 40.

use craft_api::live::Live;
use craft_core::geom::{Orient, Point, Rect};
use craft_db::library::{
    CutSpacing, Direction, EolKeepOut, Layer, LayerKind, LayerRules, Spacing, SpacingRule,
};
use craft_db::tracks::TrackPattern;
use craft_kernel::Job;
use sc_drc::{Rule, Tech};
use sc_route::access::points::DIR_SOUTH;
use sc_route::access::rules::{OWNER_CONTEXT, OWNER_OBS};
use sc_route::access::sat::{Problem, select};
use sc_route::access::{
    AccessCell, AccessData, AccessInput, AccessInst, AccessLayer, AccessOptions, AccessPin,
    AccessResult, AccessRules, AccessVia, DrcRules, Hit, Item, LayerClass, NO_VIA, Piece, Reason,
    Selection, analyse,
};

const M1: u16 = 0;
const V1: u16 = 1;
const M2: u16 = 2;
const V2: u16 = 3;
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
        mask: None,
    }]
}

fn stack() -> Vec<AccessLayer> {
    let metal = |name: &str, horizontal: bool| AccessLayer {
        name: name.to_owned(),
        class: LayerClass::Routing,
        horizontal: Some(horizontal),
        width: 40,
        min_width: 40,
        x_tracks: tracks(50, 100),
        y_tracks: tracks(50, 100),
        on_grid: false,
    };
    let cut = |name: &str| AccessLayer {
        name: name.to_owned(),
        class: LayerClass::Cut,
        horizontal: None,
        width: 30,
        min_width: 30,
        x_tracks: Vec::new(),
        y_tracks: Vec::new(),
        on_grid: false,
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

fn with_rules(rules: &[LayerRules]) -> DrcRules {
    let layers: Vec<Layer> = stack()
        .into_iter()
        .map(|l| Layer {
            masks: None,
            name: l.name,
            kind: if l.class == LayerClass::Cut {
                LayerKind::Cut
            } else {
                LayerKind::Routing
            },
            direction: l.horizontal.map(|h| {
                if h {
                    Direction::Horizontal
                } else {
                    Direction::Vertical
                }
            }),
            pitch: Point { x: 100, y: 100 },
            offset: Point { x: 50, y: 50 },
            width: l.width,
            r_kohm_per_um: None,
            c_ff_per_um: None,
            via_r_kohm: None,
        })
        .collect();
    DrcRules::new(Tech::new(&layers, rules, 1000, 5).0)
}

fn rules() -> DrcRules {
    with_rules(&[plain(40), cut_rule(60), plain(40), cut_rule(60), plain(40)])
}

fn via12() -> AccessVia {
    AccessVia {
        name: "VIA12".to_owned(),
        default: true,
        generated: false,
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
        port: None,
        via_only: false,
    }
}

fn cell(name: &str, width: i32, pins: Vec<AccessPin>) -> AccessCell {
    AccessCell {
        name: name.to_owned(),
        size: Point { x: width, y: 300 },
        pins,
        obstructions: Vec::new(),
        block: false,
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
        candidates: 3,
        patterns: 3,
        alpha: 0.3,
        selection,
    }
}

fn run(input: &AccessInput, selection: Selection) -> AccessResult {
    analyse(
        input,
        &rules(),
        &options(selection),
        &Job::default(),
        &Live::none(),
    )
    .unwrap()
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
fn a_pin_over_a_layer_that_holds_its_wires_on_the_tracks_gets_points_on_those_tracks_only() {
    // The bar spans 60 to 140 along y and no track of M2 (50, 150): without the rule it gets its
    // half-track and boundary points, with the rule none, and a block keeps them; a bar that spans a track gets
    // the same points either way.
    let bar = |on_grid: bool, block: bool, y0: i32, y1: i32| {
        let mut c = cell("c", 100, vec![pin("A", M1, &[r(30, y0, 70, y1)])]);
        c.block = block;
        let mut i = input(vec![c], vec![at(0, 0, 0)]);
        i.layers[usize::from(M2)].on_grid = on_grid;
        let res = run(&i, Selection::Sat);
        (points(&res, 0, 0), res.stats.no_access)
    };
    assert_eq!(
        bar(false, false, 60, 140).0,
        vec![(50, 100, 0, 1), (50, 80, 0, 3), (50, 120, 0, 3)]
    );
    assert_eq!(bar(true, false, 60, 140), (Vec::new(), 1));
    assert_eq!(bar(true, true, 60, 140).0, bar(false, false, 60, 140).0);
    assert_eq!(bar(true, false, 0, 300).0, bar(false, false, 0, 300).0);
}

#[test]
fn a_point_off_the_tracks_of_a_layer_with_the_rule_has_no_planar_access_along_the_preferred_direction()
 {
    // An M2 bar (horizontal) between the tracks y = 50 and 150: its half-track point at y = 100
    // is off the tracks of M2. With the rule M2 takes no east or west there; without it all four.
    let dirs = |on_grid: bool| {
        let mut i = input(
            vec![cell("c", 400, vec![pin("A", M2, &[r(0, 60, 400, 140)])])],
            vec![at(0, 0, 0)],
        );
        i.layers[usize::from(M2)].on_grid = on_grid;
        let res = run(&i, Selection::Sat);
        res.data
            .points_of(0, 0)
            .filter(|p| p.point.t0 != 0)
            .map(|p| p.point.dirs)
            .collect::<Vec<_>>()
    };
    let free = dirs(false);
    assert!(
        !free.is_empty() && free.iter().any(|d| d & 0b0011 != 0),
        "{free:?}"
    );
    let held = dirs(true);
    assert!(held.iter().all(|d| d.trailing_zeros() >= 2), "{held:?}");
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
    let res = analyse(&i, &rules(), &o, &Job::default(), &Live::none()).unwrap();
    let got = points(&res, 0, 0);
    assert_eq!(got, vec![(50, 50, 0, 0), (50, 150, 0, 0), (50, 250, 0, 0)]);
    o.points = 4;
    let res = analyse(&i, &rules(), &o, &Job::default(), &Live::none()).unwrap();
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
fn the_candidate_target_goes_on_to_the_enclosure_boundary_along_the_pin() {
    // A bar on the track with room for three on-track points. With the published count alone the
    // search stops there. With a target of 16 it goes on through the half-track points along y
    // (type 1), no centre (the span touches tracks) and then the enclosure boundary along y
    // (type 3): the via metal flush with the lower side of the bar at 40 (y 60) and with the
    // upper side at 260 (y 240). Another point is no use to the route if it is not stored.
    let i = input(
        vec![cell("c", 100, vec![pin("A", M1, &[r(30, 40, 70, 260)])])],
        vec![at(0, 0, 0)],
    );
    let mut o = options(Selection::Sat);
    let few = analyse(&i, &rules(), &o, &Job::default(), &Live::none()).unwrap();
    assert!(
        points(&few, 0, 0).iter().all(|p| p.3 == 0),
        "{:?}",
        points(&few, 0, 0)
    );
    o.candidates = 16;
    let res = analyse(&i, &rules(), &o, &Job::default(), &Live::none()).unwrap();
    let got = points(&res, 0, 0);
    assert_eq!(
        got,
        vec![
            (50, 50, 0, 0),
            (50, 150, 0, 0),
            (50, 250, 0, 0),
            (50, 100, 0, 1),
            (50, 200, 0, 1),
            (50, 60, 0, 3),
            (50, 240, 0, 3),
        ]
    );
    // The preferred point stays the cheapest.
    let c = res.data.chosen(0, 0).unwrap();
    assert_eq!((c.x, c.y), (50, 50));
}

#[test]
fn the_candidates_of_a_pin_are_bounded_by_the_target() {
    let i = input(
        vec![cell("c", 100, vec![pin("A", M1, &[r(30, 40, 70, 260)])])],
        vec![at(0, 0, 0)],
    );
    let mut o = options(Selection::Sat);
    o.candidates = 5;
    let res = analyse(&i, &rules(), &o, &Job::default(), &Live::none()).unwrap();
    // The search ends at the end of the first class that gives 5: the half tracks along y.
    assert_eq!(points(&res, 0, 0).len(), 5);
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
    let res = analyse(&i, &rules(), &o, &Job::default(), &Live::none()).unwrap();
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

/// A via of no rule default with pads 60 by 40 on M1 (vertical) and M2 (horizontal), each along
/// its layer or across it.
fn padded(name: &str, bottom_along: bool, top_along: bool) -> AccessVia {
    let mut v = via12();
    name.clone_into(&mut v.name);
    v.default = false;
    v.pieces[0].rect = if bottom_along {
        r(-20, -30, 20, 30)
    } else {
        r(-30, -20, 30, 20)
    };
    v.pieces[2].rect = if top_along {
        r(-30, -20, 30, 20)
    } else {
        r(-20, -30, 20, 30)
    };
    v
}

fn one_pin_input() -> AccessInput {
    input(
        vec![cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])])],
        vec![at(0, 0, 0)],
    )
}

#[test]
fn vias_with_both_pads_along_their_layers_are_tried_first() {
    let mut i = one_pin_input();
    i.vias = vec![
        padded("NONE", false, false),
        padded("BOTTOM", true, false),
        padded("TOP", false, true),
        padded("BOTH", true, true),
    ];
    let res = run(&i, Selection::Sat);
    assert_eq!(res.data.via_lists[usize::from(M1)], vec![3, 2, 1, 0]);
}

#[test]
fn the_cap_on_the_vias_of_a_layer_drops_generated_vias_before_library_vias() {
    let mut i = one_pin_input();
    // The library via has no pad along its layer, so every generated via is tried before it.
    i.vias = vec![padded("LIB", false, false)];
    i.vias.extend((0..40).map(|k| {
        let mut v = padded(&format!("GEN{k}"), true, true);
        v.generated = true;
        v
    }));
    let res = run(&i, Selection::Sat);
    let list = &res.data.via_lists[usize::from(M1)];
    let mut want: Vec<u32> = (1..32).collect();
    want.push(0);
    assert_eq!(*list, want);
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
        mask: None,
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
    res.diagnostics(i, &|k| format!("u{k}"), &|_, _| net)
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
    let Reason::Rule { rule, .. } = res.no_access[0].reason else {
        panic!("{:?}", res.no_access[0].reason);
    };
    assert_eq!(Rule::ALL[usize::from(rule)], Rule::Short);
    assert_eq!(res.no_access[0].inst, 0);
    assert_eq!(res.no_access[0].pin, 0);
    assert!(matches!(
        res.no_access[0].reason,
        Reason::Rule { layer: M2, .. }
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
    assert!(msg.contains(" on M2"), "{msg}");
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
fn a_block_pin_with_a_shape_that_ends_in_its_window_still_gets_a_point() {
    // A block with a short pin on M3, which has planar access only: a stub leaves it north or
    // south. A shape of M3 ends 40 above the pin, inside the window of the block, and covers the
    // north stub. The shape is part of what the points of the block see, so the point leaves
    // south; with the shape checked only after the points are made, its first stub would be the
    // blocked one and the pin would have no access.
    let mut c = cell("block", 100, vec![pin("A", M3, &[r(30, 40, 70, 60)])]);
    c.block = true;
    let mut i = input(vec![c], vec![at(0, 0, 0)]);
    i.fixed[usize::from(M3)].push(r(30, 100, 70, 140));
    for sel in [Selection::Sat, Selection::Dp] {
        let res = run(&i, sel);
        assert_eq!(res.stats.no_access, 0, "{sel:?}: {:?}", res.no_access);
        let p = res.data.chosen(0, 0).expect("a point");
        assert_eq!((p.x, p.y, p.point.layer), (50, 50, M3), "{sel:?}");
        assert_eq!(p.point.dirs, DIR_SOUTH, "{sel:?}");
    }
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
        let once = |t: usize| craft_kernel::run_at(t, || run(&i, sel).data.encode().unwrap());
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
    let e = analyse(&i, &rules(), &options(Selection::Sat), &job, &Live::none()).unwrap_err();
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

// What `DrcRules` asks of the rule engine; the rules themselves are tested in `sc-drc`.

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

fn hit(rs: &DrcRules, items: &[Item]) -> Option<(Rule, u16)> {
    rs.first_violation(items).map(|h: Hit| (h.rule, h.layer))
}

#[test]
fn owners_decide_shorts_and_the_same_owner_merges() {
    let rs = rules();
    let via = routed(M2, 1, r(0, 0, 40, 40));
    assert_eq!(
        hit(&rs, &[via, fixed(M2, 2, r(30, 0, 70, 40))]),
        Some((Rule::Short, M2))
    );
    assert_eq!(hit(&rs, &[via, fixed(M2, 1, r(40, 0, 70, 40))]), None);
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
fn the_spacing_of_the_layer_is_read_to_the_unit() {
    let rs = rules();
    let via = routed(M2, 1, r(0, 0, 40, 40));
    assert_eq!(
        hit(&rs, &[via, fixed(M2, 2, r(79, 0, 119, 40))]),
        Some((Rule::MetalSpacing, M2))
    );
    assert_eq!(hit(&rs, &[via, fixed(M2, 2, r(80, 0, 120, 40))]), None);
}

#[test]
fn minimum_area_is_left_to_the_router_and_other_shape_rules_are_not() {
    let area = LayerRules {
        area_um2: Some(1.0),
        ..LayerRules::default()
    };
    let rs = with_rules(&[area, cut_rule(60), plain(40), cut_rule(60), plain(40)]);
    assert_eq!(hit(&rs, &[routed(M1, 1, r(0, 0, 40, 40))]), None);
    // The same small shape under a minimum width is a violation.
    let width = LayerRules {
        min_width: Some(60),
        ..LayerRules::default()
    };
    let rs = with_rules(&[width, cut_rule(60), plain(40), cut_rule(60), plain(40)]);
    assert_eq!(
        hit(&rs, &[routed(M1, 1, r(0, 0, 40, 40))]),
        Some((Rule::MinWidth, M1))
    );
}

#[test]
fn a_cell_obstruction_and_a_fixed_shape_of_the_design_obstruct_like_any_owner() {
    let rs = rules();
    let via = routed(M2, 1, r(0, 0, 40, 40));
    for owner in [OWNER_OBS, OWNER_CONTEXT, OWNER_OBS | (1 << 21)] {
        assert_eq!(
            hit(&rs, &[via, fixed(M2, owner, r(40, 0, 70, 40))]),
            Some((Rule::Short, M2)),
            "{owner}"
        );
    }
}

#[test]
fn the_reach_is_the_halo_of_the_layer() {
    let rs = rules();
    assert_eq!(rs.reach(M2), 40);
    assert_eq!(rs.reach(V1), 60);
}

#[test]
fn a_keep_out_of_the_technology_moves_a_point() {
    // End-of-line keep-out on M2: a via metal end keeps other metal 100 ahead and 30 beside, so
    // vias of the two pins on neighbouring tracks conflict too. The rule reaches pin access
    // through the rule engine with no code of its own.
    let keep = LayerRules {
        eol_keepout: vec![EolKeepOut {
            mask: None,
            eol_width: 1000,
            backward: 0,
            side: 30,
            forward: 100,
            except_within: None,
            corner_only: false,
            clauses: craft_db::library::KeepOutClauses::default(),
        }],
        ..plain(40)
    };
    let i = input(vec![two_pins()], vec![at(0, 0, 0)]);
    let rs = with_rules(&[plain(40), cut_rule(60), keep, cut_rule(60), plain(40)]);
    let res = analyse(
        &i,
        &rs,
        &options(Selection::Sat),
        &Job::default(),
        &Live::none(),
    )
    .unwrap();
    assert_eq!(res.stats.no_access, 0);
    assert!(res.stats.conflict_pairs > 3, "{}", res.stats.conflict_pairs);
}

#[test]
fn a_component_without_a_clean_choice_takes_the_choice_with_the_fewest_conflicts() {
    // Pin A has routes 0 and 1, pins B and C one route each (2 and 3). Route 2 conflicts with
    // both routes of A, route 3 with route 0 only: no clean choice exists. The first routes
    // leave two conflicts; A on route 1 leaves one.
    let s = select(
        &problem(&[&[0, 1], &[2], &[3]], &[(0, 2), (1, 2), (0, 3)]),
        &job(),
    )
    .unwrap();
    assert_eq!(s.unsat_components, 1);
    assert_eq!(s.choice, vec![1, 0, 0]);
}

#[test]
fn four_pins_on_one_track_get_a_plan_with_no_conflict() {
    // The shape of a four-pin cell: four narrow bars 100 apart, each two tracks tall. A via on
    // the row y = 50 of every bar leaves 20 between the pads of neighbours (spacing 40), so a
    // plan needs the rows to alternate. It exists, the solver finds it, and no pair of the
    // chosen points conflicts.
    let bar = |name: &str, x: i32| pin(name, M1, &[r(x - 10, 30, x + 10, 170)]);
    let c = cell(
        "quad",
        500,
        vec![bar("A", 100), bar("B", 200), bar("C", 300), bar("D", 400)],
    );
    let res = run(&input(vec![c], vec![at(0, 0, 0)]), Selection::Sat);
    assert_eq!(res.stats.sat_unsat, 0);
    assert_eq!(res.stats.conflicts, 0);
    assert_eq!(res.stats.no_access, 0);
    let ys: Vec<i32> = (0..4).map(|p| chosen_y(&res, 0, p)).collect();
    for w in ys.windows(2) {
        assert_ne!(w[0], w[1], "{ys:?}");
    }
}

#[test]
fn a_via_with_no_exit_in_any_direction_is_no_access_point() {
    // The M2 pad at (150, 50) is the one clean point of the bar (the others have a fixed shape
    // closer than 40). Fixed M2 shapes lie 40 from the pad on all four sides, so a wire of three
    // widths leaving it in any direction shorts with one of them: the point is not valid and
    // the pin has no access.
    let bar = || pin("A", M1, &[r(140, 40, 160, 60)]);
    let mut c = cell("boxed", 300, vec![bar()]);
    for rect in [
        r(230, 20, 260, 80),
        r(40, 20, 70, 80),
        r(120, 110, 180, 140),
        r(120, -40, 180, -10),
    ] {
        c.obstructions.push(Piece { layer: M2, rect });
    }
    let res = run(&input(vec![c], vec![at(0, 0, 0)]), Selection::Sat);
    assert_eq!(res.stats.no_access, 1);
    let Reason::Rule { layer, .. } = res.no_access[0].reason else {
        panic!("{:?}", res.no_access[0].reason);
    };
    assert_eq!(layer, M2);
    // With one side open the same pad is a point.
    let mut open = cell("open", 300, vec![bar()]);
    for rect in [
        r(230, 20, 260, 80),
        r(40, 20, 70, 80),
        r(120, 110, 180, 140),
    ] {
        open.obstructions.push(Piece { layer: M2, rect });
    }
    let res = run(&input(vec![open], vec![at(0, 0, 0)]), Selection::Sat);
    assert_eq!(res.stats.no_access, 0);
    let c = res.data.chosen(0, 0).unwrap();
    assert_eq!((c.x, c.y), (150, 50));
}

#[test]
fn a_via_pad_that_makes_a_polygon_with_its_pin_that_is_no_rectangle_is_no_point() {
    // M1 allows rectangles only. The pin is 80 wide and 40 tall; the pad of the via is 40 wide
    // and 60 tall, so it sticks out above and below the pin: with the pin the pad is a T or an L
    // at every point. With the rule off the same points are valid.
    let build = |rect_only: bool| {
        let mut rules_v = vec![plain(40), cut_rule(60), plain(40), cut_rule(60), plain(40)];
        if rect_only {
            rules_v[0].rect_only = Some(craft_db::library::RectOnly {
                except_non_core_pins: false,
            });
        }
        let mut v = via12();
        v.pieces[0].rect = r(-20, -30, 20, 30);
        let mut i = input(
            vec![cell("c", 200, vec![pin("A", M1, &[r(30, 30, 110, 70)])])],
            vec![at(0, 0, 0)],
        );
        i.vias = vec![v];
        analyse(
            &i,
            &with_rules(&rules_v),
            &options(Selection::Sat),
            &Job::default(),
            &Live::none(),
        )
        .unwrap()
    };
    assert_eq!(build(false).stats.no_access, 0);
    let res = build(true);
    assert_eq!(res.stats.no_access, 1);
    let Reason::Rule { rule, layer, .. } = res.no_access[0].reason else {
        panic!("{:?}", res.no_access[0].reason);
    };
    assert_eq!(Rule::ALL[usize::from(rule)], Rule::RectOnly);
    assert_eq!(layer, M1);
}

#[test]
fn an_access_via_is_checked_with_the_end_that_the_router_adds_past_its_cut() {
    // 50 past the cut at a line end of `M2` under 100: the upper pad of `VIA12` has 25.
    let mut m2 = plain(40);
    m2.eol_enclosures.push(craft_db::library::EolEnclosure {
        eol_width: 100,
        mask: None,
        cut_within: None,
        except_no_cut: None,
        cut_class: None,
        side: None,
        need: craft_db::library::EolEnclosureNeed::Spacings(vec![(0, 50)]),
    });
    let ruled = with_rules(&[plain(40), cut_rule(60), m2, cut_rule(60), plain(40)]);
    let item = |layer, owner, rect, routed| Item {
        layer,
        owner,
        rect,
        routed,
    };
    let via: Vec<Item> = via12()
        .pieces
        .iter()
        .map(|p| item(p.layer, 1, p.rect, true))
        .collect();
    assert_eq!(ruled.first_violation(&via), None);
    // A shape 50 from the pad and 25 from the longer end.
    let mut near = via.clone();
    near.push(item(M2, 2, r(90, -20, 200, 20), false));
    assert_eq!(rules().first_violation(&near), None);
    assert_eq!(
        ruled.first_violation(&near).map(|h| (h.rule, h.layer)),
        Some((sc_drc::Rule::MetalSpacing, M2))
    );
}

/// The rules of [`rules`] with a `LAYER` table of 30 between `V2` and `V1`, layers without cut
/// classes.
fn rules_between_cuts() -> DrcRules {
    use craft_db::library::{CutClassRef, CutSpacingTable, CutTableEntry, CutTableLayer};
    let all = CutClassRef {
        class: CutClassRef::ALL,
        edge: None,
    };
    let mut v2 = cut_rule(60);
    v2.cut_spacing_tables.push(CutSpacingTable {
        default: None,
        same: None,
        same_mask: false,
        layer: Some(CutTableLayer {
            layer: craft_core::id::LayerId::new(u32::from(V1)),
            no_stack: false,
            non_zero_enclosure: false,
            except_enclosure: None,
        }),
        center_to_center: Vec::new(),
        center_and_edge: None,
        prl: None,
        cols: vec![all],
        rows: vec![all],
        entries: vec![CutTableEntry {
            spacing1: Some(30),
            spacing2: Some(30),
        }],
    });
    with_rules(&[plain(40), cut_rule(60), plain(40), v2, plain(40)])
}

#[test]
fn an_access_via_keeps_off_a_cut_of_the_layer_above_in_its_cell_and_in_the_design() {
    let cell_of = || cell("c", 100, vec![pin("A", M1, &[r(30, 0, 70, 300)])]);
    let blocked = |i: &AccessInput| {
        let run = |rules: &DrcRules| {
            analyse(
                i,
                rules,
                &options(Selection::Sat),
                &Job::default(),
                &Live::none(),
            )
            .unwrap()
        };
        let y = |res: &AccessResult| res.data.chosen(0, 0).map(|p| p.point.y);
        assert_eq!(y(&run(&rules())), Some(50));
        assert_eq!(y(&run(&rules_between_cuts())), Some(150));
    };
    // A `V2` cut 10 below the cut of the via at (50, 50), clear of its `M2` pad: a cut of an
    // obstruction on the pad would be of the net.
    let cut = r(35, 0, 65, 25);
    let mut c = cell_of();
    c.obstructions.push(Piece {
        layer: V2,
        rect: cut,
    });
    blocked(&input(vec![c], vec![at(0, 0, 0)]));
    let mut i = input(vec![cell_of()], vec![at(0, 0, 0)]);
    i.fixed[usize::from(V2)].push(cut);
    blocked(&i);
}

#[test]
fn pin_access_takes_an_enclosure_clause_as_met_whatever_metal_it_sees() {
    use craft_db::library::{
        CutClassRef, CutExceptEnclosure, CutSpacingTable, CutTableEntry, CutTableLayer,
    };
    let all = CutClassRef {
        class: CutClassRef::ALL,
        edge: None,
    };
    let mut v2 = cut_rule(60);
    v2.cut_spacing_tables.push(CutSpacingTable {
        default: None,
        same: None,
        same_mask: false,
        layer: Some(CutTableLayer {
            layer: craft_core::id::LayerId::new(u32::from(V1)),
            no_stack: false,
            non_zero_enclosure: false,
            except_enclosure: Some(CutExceptEnclosure {
                enclosure: 1000,
                side: None,
            }),
        }),
        center_to_center: Vec::new(),
        center_and_edge: None,
        prl: None,
        cols: vec![all],
        rows: vec![all],
        entries: vec![CutTableEntry {
            spacing1: Some(30),
            spacing2: Some(30),
        }],
    });
    let ruled = with_rules(&[plain(40), cut_rule(60), plain(40), v2, plain(40)]);
    let item = |layer, owner, rect, routed| Item {
        layer,
        owner,
        rect,
        routed,
    };
    let mut items: Vec<Item> = via12()
        .pieces
        .iter()
        .map(|p| item(p.layer, 1, p.rect, true))
        .collect();
    // A `V2` cut 20 above the `V1` cut of the via, with no `M3` over it: the metal that a route
    // adds there is not known.
    items.push(item(V2, 2, r(-15, 35, 15, 65), false));
    assert_eq!(
        ruled.first_violation(&items).map(|h| (h.rule, h.layer)),
        Some((sc_drc::Rule::CutLayerSpacing, V2))
    );
}

#[test]
fn a_keep_out_exception_for_absent_metal_does_not_pass_an_access_point() {
    use craft_db::library::{KeepOutClauses, KeepOutCut};
    // A keep-out of `M2` with each exception that holds because something is absent. Pin access
    // does not have the routes yet, so it reads the rule without them.
    let base = KeepOutClauses::default();
    for clauses in [
        KeepOutClauses {
            except_no_opposite_side: Some((0, 30, 100)),
            ..base.clone()
        },
        KeepOutClauses {
            except_eol_spacing: Some(20),
            ..base.clone()
        },
        KeepOutClauses {
            within_cut: Some(KeepOutCut {
                within: 20,
                side: None,
            }),
            ..base.clone()
        },
    ] {
        let mut m2 = plain(40);
        m2.eol_keepout.push(EolKeepOut {
            mask: None,
            eol_width: 100,
            backward: 0,
            side: 30,
            forward: 100,
            except_within: None,
            corner_only: true,
            clauses: clauses.clone(),
        });
        let rs = with_rules(&[plain(40), cut_rule(60), m2, cut_rule(60), plain(40)]);
        let items = [
            routed(M2, 1, r(0, 0, 40, 200)),
            routed(M2, 2, r(60, 260, 260, 400)),
        ];
        assert_eq!(
            hit(&rs, &items),
            Some((Rule::EolKeepOut, M2)),
            "{clauses:?}"
        );
    }
}

// A pin reached by a via inside it only (`VIAINPINONLY`).

/// `VIA12`, and `via23` of the same shapes one level up with a cut `cut` wide.
fn two_vias(cut: i32) -> Vec<AccessVia> {
    let mut up = via12();
    "VIA23".clone_into(&mut up.name);
    (up.bottom, up.cut, up.top) = (M2, V2, M3);
    up.pieces[0].layer = M2;
    up.pieces[1] = Piece {
        layer: V2,
        rect: r(-cut / 2, -cut / 2, cut / 2, cut / 2),
    };
    up.pieces[2].layer = M3;
    vec![via12(), up]
}

/// Every point of the pin: its x, y, planar directions and whether it has a via.
fn reach(res: &AccessResult) -> Vec<(i32, i32, u8, bool)> {
    res.data
        .points_of(0, 0)
        .map(|p| (p.x, p.y, p.point.dirs, p.point.via != NO_VIA))
        .collect()
}

/// One cell with one pin of `rect` on `layer`, `via_only` or not.
fn one_pin(layer: u16, rect: Rect, via_only: bool, cut: i32) -> AccessResult {
    let mut p = pin("A", layer, &[rect]);
    p.via_only = via_only;
    let mut i = input(vec![cell("c", 400, vec![p])], vec![at(0, 0, 0)]);
    i.vias = two_vias(cut);
    i.max_layer = M3;
    run(&i, Selection::Sat)
}

#[test]
fn a_pin_reached_by_a_via_only_has_no_planar_access() {
    // A bar of M2, a layer of the range, on the track y = 150.
    let bar = r(0, 130, 400, 170);
    let plain = reach(&one_pin(M2, bar, false, 30));
    assert!(plain.iter().any(|p| p.2 != 0), "{plain:?}");
    let only = reach(&one_pin(M2, bar, true, 30));
    assert_ne!(only.len(), 0);
    assert!(only.iter().all(|p| p.2 == 0 && p.3), "{only:?}");
    // The cut, 30 wide, is inside the bar, 40 wide.
    assert!(only.iter().all(|p| (145..=155).contains(&p.1)), "{only:?}");
}

#[test]
fn a_via_with_its_cut_outside_such_a_pin_is_no_access_to_it() {
    // A bar of M1 from x = 60 to 90: the pad of a via at x = 80 overlaps it, its cut, 30 wide,
    // leaves it. Only x = 75 keeps the cut inside.
    let bar = r(60, 0, 90, 100);
    let plain = reach(&one_pin(M1, bar, false, 30));
    assert!(plain.iter().any(|p| p.0 != 75), "{plain:?}");
    let only = reach(&one_pin(M1, bar, true, 30));
    assert_ne!(only.len(), 0);
    assert!(only.iter().all(|p| p.0 == 75), "{only:?}");
}

#[test]
fn a_pin_no_cut_fits_in_has_no_access_and_says_why() {
    // A bar 20 wide holds no cut of 30.
    let bar = r(65, 0, 85, 300);
    assert_ne!(reach(&one_pin(M1, bar, false, 30)).len(), 0);
    let res = one_pin(M1, bar, true, 30);
    assert_eq!(reach(&res).len(), 0);
    assert_eq!(res.stats.no_access, 1);
    let mut p = pin("A", M1, &[bar]);
    p.via_only = true;
    let i = input(vec![cell("c", 400, vec![p])], vec![at(0, 0, 0)]);
    let said = res.diagnostics(&i, &|_| "u".to_owned(), &|_, _| true);
    assert!(
        said.iter()
            .any(|d| d.message.contains("reached by a via inside it only")),
        "{said:?}"
    );
}

#[test]
fn a_cut_wider_than_the_pin_is_inside_by_one_of_two_expansions() {
    // A bar of M2 as wide as the layer, 40, and a cut of 60: the cut is inside when the bar holds
    // 60 along it and 40 across it, about the centre of the cut, so the point is on the centre
    // line of the bar. The bar is flat here and upright on M1.
    let flat = reach(&one_pin(M2, r(0, 130, 400, 170), true, 60));
    assert_ne!(flat.len(), 0);
    assert!(flat.iter().all(|p| p.1 == 150 && p.2 == 0), "{flat:?}");
    let mut p = pin("A", M1, &[r(30, 0, 70, 300)]);
    p.via_only = true;
    let mut i = input(vec![cell("c", 400, vec![p])], vec![at(0, 0, 0)]);
    i.vias[0].pieces[1] = Piece {
        layer: V1,
        rect: r(-30, -30, 30, 30),
    };
    i.vias[0].pieces[0].rect = r(-30, -30, 30, 30);
    i.vias[0].pieces[2].rect = r(-40, -30, 40, 30);
    let upright = reach(&run(&i, Selection::Sat));
    assert_ne!(upright.len(), 0);
    assert!(upright.iter().all(|p| p.0 == 50), "{upright:?}");
}

#[test]
fn a_pin_with_shapes_on_two_layers_is_reached_from_the_upper_one() {
    // A short bar of M1 under a strap of M2, as a clock pin has: every via of the bar that has
    // its cut inside it lands on the strap, so it is left out and the pin is reached from the
    // strap by the via above it. Without the property the bar is reached.
    let layers = |via_only: bool| {
        let mut p = pin("A", M1, &[r(30, 110, 70, 190)]);
        p.pieces.push(Piece {
            layer: M2,
            rect: r(0, 130, 400, 170),
        });
        p.via_only = via_only;
        let mut i = input(vec![cell("c", 400, vec![p])], vec![at(0, 0, 0)]);
        i.vias = two_vias(30);
        i.max_layer = M3;
        run(&i, Selection::Sat)
            .data
            .points_of(0, 0)
            .map(|q| q.point.layer)
            .collect::<Vec<_>>()
    };
    let plain = layers(false);
    assert!(plain.contains(&M1), "{plain:?}");
    let only = layers(true);
    assert_ne!(only.len(), 0);
    assert!(only.iter().all(|&l| l == M2), "{only:?}");
}
