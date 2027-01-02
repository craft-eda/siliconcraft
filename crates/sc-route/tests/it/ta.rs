//! Track assignment through its public entry: the tracks of small guides, the report, and the
//! same result at any thread count over strips of 50 `GCell`s.

use craft_api::live::Live;
use craft_core::geom::Point;
use craft_db::library::{Direction, Layer, LayerKind, LayerRules, Spacing, SpacingRule};
use craft_kernel::Job;
use sc_drc::shape::rect;
use sc_drc::{Scope, Store, Tech};
use sc_route::access::{AccessVia, Piece};
use sc_route::detailed::{DetailedInput, DetailedLayer, DetailedNet, DetailedOptions, Terminal};
use sc_route::ta::{TaResult, assign_tracks};

fn lib_layers() -> Vec<Layer> {
    let l = |name: &str, kind, direction| Layer {
        masks: None,
        name: name.to_owned(),
        kind,
        direction,
        pitch: Point { x: 200, y: 200 },
        offset: Point { x: 0, y: 0 },
        width: 100,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: None,
    };
    vec![
        l("m1", LayerKind::Routing, Some(Direction::Horizontal)),
        l("v1", LayerKind::Cut, None),
        l("m2", LayerKind::Routing, Some(Direction::Vertical)),
        l("v2", LayerKind::Cut, None),
        l("m3", LayerKind::Routing, Some(Direction::Horizontal)),
    ]
}

fn tech() -> Tech {
    let mut rules = vec![LayerRules::default(); 5];
    rules[0].spacing.push(Spacing {
        min: 250,
        rule: SpacingRule::Plain,
    });
    Tech::new(&lib_layers(), &rules, 1000, 1).0
}

fn via(name: &str, bottom: u16, cut: u16, top: u16) -> AccessVia {
    let p = |layer, r| Piece { layer, rect: r };
    AccessVia {
        name: name.to_owned(),
        default: true,
        generated: false,
        bottom,
        cut,
        top,
        pieces: vec![
            p(bottom, rect(-50, -50, 50, 50)),
            p(cut, rect(-30, -30, 30, 30)),
            p(top, rect(-50, -50, 50, 50)),
        ],
    }
}

/// A die of `side` `GCell`s of 2000 DBU with tracks every 200 from 100.
fn input(side: i32, nets: Vec<DetailedNet>) -> DetailedInput {
    let bounds: Vec<i32> = (0..=side).map(|k| k * 2000).collect();
    let tracks: Vec<i32> = (0..side * 10).map(|k| 100 + k * 200).collect();
    let layer = |lib: u16, horizontal| DetailedLayer {
        lib,
        horizontal,
        width: 100,
        tracks: tracks.clone(),
    };
    DetailedInput {
        held: sc_route::detailed::held::Held::default(),
        xs: bounds.clone(),
        ys: bounds,
        layers: vec![layer(0, true), layer(2, false), layer(4, true)],
        pin_layers: Vec::new(),
        vias: vec![via("v12", 0, 1, 2), via("v23", 2, 3, 4)],
        nets,
        masks: sc_route::masks::WireMasks::default(),
    }
}

fn options() -> DetailedOptions {
    DetailedOptions {
        outside_guide: 1,
        wrong_way_factor: 0,
        access_points: true,
        access_cost: 0,
        repair_access: false,
        stall: sc_route::detailed::stall::StallRule::OFF,
        iterations: 0,
    }
}

fn net(
    id: u32,
    wires: Vec<(u8, u16, u16, u16)>,
    vias: Vec<(u8, u16, u16)>,
    at: &[(i32, i32)],
) -> DetailedNet {
    DetailedNet {
        id,
        terminals: at
            .iter()
            .map(|&(x, y)| Terminal {
                at: Point { x, y },
                layer: 0,
                via: None,
            })
            .collect(),
        alts: Vec::new(),
        pin_metal: Vec::new(),
        wires,
        vias,
        class: sc_route::detailed::NetClass::default(),
        via_only: Vec::new(),
    }
}

fn run(i: &DetailedInput) -> TaResult {
    let store = Store::build(tech(), Vec::new(), Scope::Routed).unwrap();
    assign_tracks(i, &store, &options(), &[], &Job::default(), &Live::none()).unwrap()
}

fn stream(seed: u64) -> impl FnMut(u64) -> u64 {
    let mut s = seed;
    move |m| {
        s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        (z ^ (z >> 31)) % m
    }
}

#[test]
fn a_wire_goes_to_the_side_the_next_wire_of_its_net_lies_on_and_the_two_meet_at_their_tracks() {
    // m1 in row 1 from cell 0 to 2, m2 in column 2 from row 1 to 3, a via at (2, 1): the m1 wire
    // takes the highest track of its row (the net goes up from its end) and the m2 wire the
    // lowest of its column (the net comes from below); each reaches the other's track.
    let i = input(
        4,
        vec![net(
            0,
            vec![(0, 1, 0, 2), (1, 2, 1, 3)],
            vec![(0, 2, 1)],
            &[],
        )],
    );
    let r = run(&i);
    let w: Vec<(u8, i32, i32, i32)> = r
        .wires
        .iter()
        .map(|w| (w.layer, w.track, w.lo, w.hi))
        .collect();
    assert_eq!(w, [(0, 3900, 1000, 4100), (1, 4100, 3900, 7000)]);
    assert_eq!(r.report.iroutes, 2);
}

#[test]
fn the_first_zero_overlap_track_from_the_pin_ends_the_scan_even_when_a_later_one_is_cheaper() {
    // A pin at y 1150 between the tracks 1100 and 1300: the scan starts at 1300 (the first track
    // not below the pin), which is free, so it ends there although 1100 is nearer.
    let i = input(4, vec![net(0, vec![(0, 0, 0, 1)], vec![], &[(300, 1150)])]);
    let r = run(&i);
    assert_eq!(r.wires[0].track, 1300);
}

#[test]
fn a_cheap_overlap_is_taken_in_iteration_zero_and_removed_in_iteration_one() {
    // Two nets with the pin on the track 1100: in iteration 0 the overlap weighs 0.05, so the
    // second takes the pin track too; in iteration 1 it weighs 32 and the first moves two
    // tracks away (the spacing blocks the next one).
    let at = [(300, 1100)];
    let i = input(
        4,
        vec![
            net(0, vec![(0, 0, 0, 1)], vec![], &at),
            net(1, vec![(0, 0, 0, 1)], vec![], &at),
        ],
    );
    let r = run(&i);
    let t: Vec<i32> = r.wires.iter().map(|w| w.track).collect();
    assert_eq!(t, [700, 1100]);
    assert_eq!(r.report.assigned, [2, 1]);
    assert_eq!(r.report.cost[1], 0);
}

fn random_input(side: u16, count: u32, seed: u64) -> DetailedInput {
    let mut r = stream(seed);
    let span = u64::from(side) * 2000;
    let mut nets = Vec::new();
    for k in 0..count {
        let snap = |v: u64| 100 + i32::try_from(v / 200 * 200).unwrap();
        let cell = |v: i32| u16::try_from(v / 2000).unwrap();
        let (x0, x1, y0, y1) = (snap(r(span)), snap(r(span)), snap(r(span)), snap(r(span)));
        let mut n = net(k, vec![], vec![], &[(x0, y0), (x1, y1)]);
        let (cx0, cx1, cy0, cy1) = (cell(x0), cell(x1), cell(y0), cell(y1));
        if cx0 != cx1 {
            n.wires.push((0, cy0, cx0.min(cx1), cx0.max(cx1)));
        }
        if cy0 != cy1 {
            n.wires.push((1, cx1, cy0.min(cy1), cy0.max(cy1)));
            n.vias.push((0, cx1, cy0));
        }
        nets.push(n);
    }
    input(i32::from(side), nets)
}

#[test]
fn the_tracks_are_the_same_at_any_thread_count_over_strips_and_batches() {
    // 60 rows and columns: two strips of each direction; a fixed seed.
    let i = random_input(60, 300, 7);
    let at = |threads| craft_kernel::run_at(threads, || run(&i)).unwrap();
    let one = at(1);
    assert_eq!(one.report.units, 8);
    assert!(one.report.iroutes > 300, "{:?}", one.report);
    assert!(
        one.report.assigned[1] > 0,
        "iteration 1 has overlaps to repair"
    );
    let key = |r: &TaResult| {
        (
            r.wires.clone(),
            r.report.assigned,
            r.report.cost,
            r.report.iroutes,
        )
    };
    for t in [2, 8, 16] {
        assert_eq!(key(&one), key(&at(t)), "{t} threads");
    }
}

#[test]
fn a_wire_of_the_guides_off_the_grid_does_not_stop_the_run_and_the_others_are_placed() {
    // The die has 4 cells: the wires to cell 7 and in row 9 lie off it.
    let wires = vec![(0, 1, 0, 1), (0, 2, 2, 7), (0, 9, 0, 1)];
    let r = run(&input(4, vec![net(0, wires, vec![], &[])]));
    assert!(r.report.iroutes >= 1, "{:?}", r.report);
    assert!(r.wires.iter().any(|w| w.lo < 4000), "{:?}", r.wires);
    assert!(r.wires.iter().all(|w| w.hi <= 8000 + 100), "{:?}", r.wires);
}
