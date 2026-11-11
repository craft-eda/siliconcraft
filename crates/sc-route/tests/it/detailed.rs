//! The first detailed pass on hand-made technologies: connections, costs, windows and threads.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "small numbers in test code"
)]

use sc_core::geom::{Point, Rect};
use sc_db::library::{Direction, Enclosure, Layer, LayerKind, LayerRules};
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, Owner, Partition, Rule, Scope, Shape, Store, Tech};
use sc_kernel::Job;
use sc_route::access::{AccessVia, Piece};
use sc_route::detailed::repair::RepairStop;
use sc_route::detailed::{
    DetailedInput, DetailedLayer, DetailedNet, DetailedOptions, DetailedResult, RoutedNet,
    Terminal, route, window_plan,
};

/// `m1` (horizontal), `m2` (vertical) and `m3` (horizontal) with cuts between, width 100, 1000 DBU
/// per micron, library indexes 0 to 4.
fn lib_layers() -> Vec<Layer> {
    let l = |name: &str, kind, direction| Layer {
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

fn tech(f: impl FnOnce(&mut [LayerRules])) -> Tech {
    let mut rules = vec![LayerRules::default(); 5];
    f(&mut rules);
    Tech::new(&lib_layers(), &rules, 1000, 1).0
}

fn via(name: &str, bottom: u16, cut: u16, top: u16) -> AccessVia {
    let p = |layer, r| Piece { layer, rect: r };
    AccessVia {
        name: name.to_owned(),
        default: true,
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

/// A die of `side` GCells of 2000 DBU with tracks every 200, from 100.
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
        xs: bounds.clone(),
        ys: bounds,
        layers: vec![layer(0, true), layer(2, false), layer(4, true)],
        vias: vec![via("v12", 0, 1, 2), via("v23", 2, 3, 4)],
        nets,
    }
}

fn options() -> DetailedOptions {
    DetailedOptions {
        window_cost: 1_000_000,
        window_min: 1,
        margin: 1,
        via_cost: 4,
        short_cost: 64,
        spacing_cost: 16,
        gap_cost: 16,
        outside_guide: 1,
        min_area_cost: 8,
        wrong_way_factor: 0,
        wrong_way_every: 10,
        wrong_way_near: 2,
        line_ends: true,
        gap_hops: true,
        iterations: 0,
        patience: 8,
        stall_fraction: 0.0,
        repair_window: 7,
        repair_margin: 2,
        inner: 3,
        first_inner: 0,
        stuck: 3,
        marker: [32, 16, 16, 8],
        growth: [1.25; 4],
        history_step: 8,
        timed: false,
    }
}

fn term(x: i32, y: i32, layer: u8) -> Terminal {
    Terminal {
        at: Point { x, y },
        layer,
        via: None,
    }
}

fn net(id: u32, terminals: Vec<Terminal>) -> DetailedNet {
    DetailedNet {
        id,
        terminals,
        wires: Vec::new(),
        vias: Vec::new(),
    }
}

fn store_of(t: Tech, fixed: Vec<Shape>) -> Store {
    Store::build(t, fixed, Scope::Routed).unwrap()
}

fn pass(i: &DetailedInput, e: &Store, o: &DetailedOptions) -> DetailedResult {
    route(i, e.clone(), o, &Job::default()).unwrap()
}

/// The shapes of a result.
fn shapes_of(i: &DetailedInput, r: &DetailedResult) -> Vec<Shape> {
    let mut out = Vec::new();
    for (n, route) in i.nets.iter().zip(&r.routes) {
        for w in &route.wires {
            let l = &i.layers[usize::from(w.layer)];
            let hw = l.width / 2;
            out.push(Shape {
                layer: l.lib,
                owner: Owner::Net(n.id),
                rect: rect(
                    w.a.x.min(w.b.x) - hw,
                    w.a.y.min(w.b.y) - hw,
                    w.a.x.max(w.b.x) + hw,
                    w.a.y.max(w.b.y) + hw,
                ),
                class: Class::Routed,
            });
        }
        for v in &route.vias {
            for p in &i.vias[v.via as usize].pieces {
                out.push(Shape {
                    layer: p.layer,
                    owner: Owner::Net(n.id),
                    rect: Rect {
                        lo: Point {
                            x: p.rect.lo.x + v.at.x,
                            y: p.rect.lo.y + v.at.y,
                        },
                        hi: Point {
                            x: p.rect.hi.x + v.at.x,
                            y: p.rect.hi.y + v.at.y,
                        },
                    },
                    class: Class::Routed,
                });
            }
        }
    }
    out
}

fn rules_of(t: &Tech, i: &DetailedInput, r: &DetailedResult) -> Vec<(Rule, u16, Rect)> {
    rules_with(t, i, r, Vec::new())
}

/// The violations of a result over the fixed shapes `fixed`, by an engine of its own.
fn rules_with(
    t: &Tech,
    i: &DetailedInput,
    r: &DetailedResult,
    mut fixed: Vec<Shape>,
) -> Vec<(Rule, u16, Rect)> {
    fixed.extend(shapes_of(i, r));
    let (e, _) = Engine::build(t.clone(), fixed, Scope::Routed).unwrap();
    sc_drc::check_full(&e, Partition::Adaptive)
        .unwrap()
        .into_iter()
        .map(|v| (v.rule, v.layer, v.rect))
        .collect()
}

fn length(r: &RoutedNet) -> i32 {
    r.wires
        .iter()
        .map(|w| (w.a.x - w.b.x).abs() + (w.a.y - w.b.y).abs())
        .sum()
}

#[test]
fn a_two_pin_net_on_one_track_is_one_straight_wire() {
    let i = input(1, vec![net(7, vec![term(100, 500, 0), term(1900, 500, 0)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(r.routes[0].vias, []);
    assert_eq!(length(&r.routes[0]), 1800);
    assert_eq!(r.routes[0].wires.len(), 1);
}

#[test]
fn two_pins_on_crossing_tracks_turn_through_a_via() {
    let i = input(1, vec![net(7, vec![term(100, 500, 0), term(900, 1500, 1)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(r.routes[0].vias.len(), 1);
    assert_eq!(r.routes[0].vias[0].at, Point { x: 900, y: 500 });
    assert_eq!(length(&r.routes[0]), 800 + 1000);
}

#[test]
fn a_later_net_goes_around_a_routed_one() {
    // The short net goes first (smaller box) and takes the track, so the long net must leave it.
    let i = input(
        1,
        vec![
            net(1, vec![term(100, 500, 0), term(1900, 500, 0)]),
            net(2, vec![term(700, 500, 0), term(1300, 500, 0)]),
        ],
    );
    let t = tech(|_| {});
    let e = store_of(t.clone(), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    let bad = rules_of(&t, &i, &r);
    assert_eq!(bad, []);
    assert_eq!(length(&r.routes[1]), 600);
    assert!(!r.routes[0].vias.is_empty(), "{:?}", r.routes[0]);
}

#[test]
fn a_wire_keeps_off_a_fixed_shape_of_another_owner_not_its_own() {
    let fixed = |owner| Shape {
        layer: 0,
        owner,
        rect: rect(700, 450, 1300, 550),
        class: Class::Fixed,
    };
    let i = input(1, vec![net(1, vec![term(100, 500, 0), term(1900, 500, 0)])]);
    let t = tech(|_| {});
    let other = store_of(t.clone(), vec![fixed(Owner::Blockage(0))]);
    let r = pass(&i, &other, &options());
    assert!(!r.routes[0].vias.is_empty(), "around {:?}", r.routes[0]);
    let mine = store_of(t, vec![fixed(Owner::Net(1))]);
    let r = pass(&i, &mine, &options());
    assert_eq!(r.routes[0].vias, [], "through {:?}", r.routes[0]);
}

/// Touching shapes of a net are one set, a cut joins the metals it touches: the terminals of a net
/// are connected when one set holds them. Reads only the shapes.
fn joined(i: &DetailedInput, r: &DetailedResult, k: usize) -> bool {
    let n = &i.nets[k];
    let mut items: Vec<(u16, Rect)> = shapes_of(i, r)
        .into_iter()
        .filter(|s| s.owner == Owner::Net(n.id))
        .map(|s| (s.layer, s.rect))
        .collect();
    let first = items.len();
    for t in &n.terminals {
        let lib = i.layers[usize::from(t.layer)].lib;
        items.push((lib, Rect { lo: t.at, hi: t.at }));
    }
    let mut set: Vec<usize> = (0..items.len()).collect();
    let touch = |a: Rect, b: Rect| {
        a.lo.x <= b.hi.x && b.lo.x <= a.hi.x && a.lo.y <= b.hi.y && b.lo.y <= a.hi.y
    };
    loop {
        let mut changed = false;
        for a in 0..items.len() {
            for b in a + 1..items.len() {
                let near = items[a].0.abs_diff(items[b].0) <= 1;
                if near && touch(items[a].1, items[b].1) && set[a] != set[b] {
                    let (x, y) = (set[a].min(set[b]), set[a].max(set[b]));
                    for s in &mut set {
                        if *s == y {
                            *s = x;
                        }
                    }
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
    }
    (first..items.len()).all(|t| set[t] == set[first])
}

#[test]
fn an_off_track_point_reaches_a_track_by_a_stub() {
    // Tracks at 100 + 200 k: y = 550 is on none.
    let i = input(1, vec![net(7, vec![term(300, 550, 0), term(1500, 500, 0)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    let stub = r.routes[0]
        .wires
        .iter()
        .find(|w| w.a.x == w.b.x && w.a.x == 300);
    let stub = stub.expect("a wrong-way stub at x = 300");
    assert_eq!(stub.a.y.min(stub.b.y), 500);
    assert_eq!(stub.a.y.max(stub.b.y), 550);
    assert!(joined(&i, &r, 0));
}

#[test]
fn a_point_between_coordinates_joins_its_line() {
    // x = 450 is on no track of `m2`, the only source of coordinates on `m1` here.
    let i = input(1, vec![net(7, vec![term(450, 500, 0), term(1500, 500, 0)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(r.routes[0].vias, []);
    assert_eq!(length(&r.routes[0]), 1050);
}

#[test]
fn pieces_in_two_windows_meet_at_one_point_on_the_edge() {
    // Two windows, one net along a guide on `m1` over all columns.
    let mut n = net(1, vec![term(100, 500, 0), term(7900, 500, 0)]);
    n.wires.push((0, 0, 0, 3));
    let i = input(4, vec![n]);
    let e = store_of(tech(|_| {}), Vec::new());
    let o = DetailedOptions {
        window_cost: 1,
        window_min: 1,
        ..options()
    };
    let r = pass(&i, &e, &o);
    assert!(r.stats.windows > 1, "{:?}", r.stats);
    assert_eq!(r.stats.crossings, r.stats.windows.min(3));
    assert_eq!(r.opens, Vec::<u32>::new());
    assert!(joined(&i, &r, 0), "{:?}", r.routes[0]);
    // The window with the earlier colour chose the track of the pins: one straight line.
    assert_eq!(r.routes[0].vias, []);
    assert_eq!(length(&r.routes[0]), 7800);
}

#[test]
fn a_net_through_a_window_with_no_pin_in_it_stays_connected() {
    // Bends in the middle, and a window of its own for each GCell.
    let mut n = net(1, vec![term(100, 500, 0), term(5900, 5500, 0)]);
    n.wires.push((0, 0, 0, 1));
    n.wires.push((1, 1, 0, 2));
    n.wires.push((0, 2, 1, 2));
    n.vias.push((0, 1, 0));
    n.vias.push((0, 1, 2));
    let i = input(3, vec![n]);
    let e = store_of(tech(|_| {}), Vec::new());
    let o = DetailedOptions {
        window_cost: 1,
        window_min: 1,
        ..options()
    };
    let r = pass(&i, &e, &o);
    assert!(r.stats.crossings >= 3, "{:?}", r.stats);
    assert_eq!(r.opens, Vec::<u32>::new());
    assert!(joined(&i, &r, 0), "{:?}", r.routes[0]);
}

#[test]
fn a_terminal_with_no_track_in_reach_is_an_open() {
    // No layer has a track: the check of the shapes reports it, it does not rest on the search.
    let mut i = input(1, vec![net(1, vec![term(100, 500, 0), term(1900, 500, 0)])]);
    for l in &mut i.layers {
        l.tracks.clear();
    }
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, [0]);
    assert!(!joined(&i, &r, 0));
}

#[test]
fn windows_are_small_where_the_cost_is_and_neighbours_differ_in_colour() {
    // All pins in the lower left GCells of an 8 by 8 grid.
    let mut nets = Vec::new();
    for k in 0..40 {
        let x = 100 + 200 * (k % 20);
        let y = 100 + 200 * (k / 2);
        nets.push(net(k as u32, vec![term(x, y, 0), term(x + 400, y, 0)]));
    }
    let i = input(8, nets);
    let t = tech(|r| {
        r[0].spacing.push(sc_db::library::Spacing {
            min: 700,
            rule: sc_db::library::SpacingRule::Plain,
        });
    });
    // Twice the largest via pad and the reach of a rule.
    let gap = 2 * 50 + t.max_halo();
    assert!(gap > 700, "{gap}");
    let e = store_of(t, Vec::new());
    let o = DetailedOptions {
        window_cost: 20,
        window_min: 1,
        ..options()
    };
    let plan = window_plan(&i, &e, &o).unwrap();
    assert!(plan.len() > 2, "{plan:?}");
    let area = |w: &Rect| w.width() * w.height();
    let at_pins = plan
        .iter()
        .find(|w| w.rect.lo == Point { x: 0, y: 0 })
        .unwrap();
    let largest = plan.iter().map(|w| area(&w.rect)).max().unwrap();
    assert!(area(&at_pins.rect) < largest, "{plan:?}");
    // They tile the die.
    assert_eq!(
        plan.iter().map(|w| area(&w.rect)).sum::<i64>(),
        16_000 * 16_000
    );
    // Two windows of one colour are apart by more than a rule reaches.
    let (a, b): (Vec<_>, Vec<_>) = (plan.clone(), plan.clone());
    for (k, x) in a.iter().enumerate() {
        for y in &b[k + 1..] {
            let dx = (y.rect.lo.x - x.rect.hi.x).max(x.rect.lo.x - y.rect.hi.x);
            let dy = (y.rect.lo.y - x.rect.hi.y).max(x.rect.lo.y - y.rect.hi.y);
            if x.colour == y.colour {
                assert!(dx >= gap || dy >= gap, "{gap} {x:?} {y:?}");
            }
        }
    }
}

/// A fixed stream (splitmix64).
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
fn the_routes_are_the_same_at_any_thread_count() {
    // Many nets with guides over many windows.
    let mut r = stream(11);
    let side = 8u16;
    let mut nets = Vec::new();
    for k in 0..200 {
        let (x0, x1) = (r(16_000) as i32, r(16_000) as i32);
        let (y0, y1) = (r(16_000) as i32, r(16_000) as i32);
        let snap = |v: i32| 100 + v / 200 * 200;
        let cell = |v: i32| u16::try_from(v / 2000).unwrap();
        let (x0, x1, y0, y1) = (snap(x0), snap(x1), snap(y0), snap(y1));
        let mut n = net(k, vec![term(x0, y0, 0), term(x1, y1, 0)]);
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
    let i = input(i32::from(side), nets);
    let t = tech(|_| {});
    let e = store_of(t, Vec::new());
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        wrong_way_factor: 3,
        ..options()
    };
    let at = |threads| {
        sc_kernel::run_at(threads, || {
            let x = pass(&i, &e, &o);
            (x.routes, x.opens, x.stats)
        })
        .unwrap()
    };
    let one = at(1);
    assert!(one.2.windows > 4, "{:?}", one.2);
    assert_eq!(one.1, Vec::<u32>::new());
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
    assert_eq!(one, at(8));
}

#[test]
fn a_point_past_the_last_coordinate_still_joins_its_line() {
    // A shape past the grid: x = 2100 is beyond the window edge at 2000.
    let i = input(1, vec![net(7, vec![term(2100, 500, 0), term(900, 500, 0)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(length(&r.routes[0]), 1200);
}

#[test]
fn a_window_above_the_bound_reports_its_nets_open_without_allocating() {
    // 2^16 tracks per axis on three layers is above 2^30 states.
    let mut i = input(1, vec![net(7, vec![term(100, 500, 0), term(900, 500, 0)])]);
    i.xs = vec![0, 70_000];
    i.ys = vec![0, 70_000];
    for l in &mut i.layers {
        l.tracks = (0..70_000).collect();
    }
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.stats.failed_pieces, 1);
    assert_eq!(r.opens, [0]);
}

#[test]
fn a_short_segment_grows_to_the_minimum_area() {
    // Up to `m2` and back: the piece of `m2` is what is left between the two vias.
    let i = input(1, vec![net(1, vec![term(900, 500, 0), term(900, 900, 0)])]);
    let area = 100 * 1200;
    let t = tech(|r| r[2].area_um2 = Some(f64::from(area) / 1e6));
    let e = store_of(t.clone(), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert!(r.stats.extended > 0, "{:?}", r.stats);
    let bad = rules_of(&t, &i, &r);
    assert!(
        !bad.iter().any(|v| v.0 == Rule::MinArea),
        "{bad:?} {:?}",
        r.routes[0]
    );
}

#[test]
fn a_via_with_a_legal_enclosure_goes_before_a_default_one() {
    let mut i = input(1, vec![net(7, vec![term(100, 500, 0), term(900, 1500, 1)])]);
    i.vias.retain(|v| v.name != "v12");
    // A default via with no enclosure on `m1`, then a legal one that is not default.
    let mut thin = via("thin", 0, 1, 2);
    thin.pieces[0].rect = rect(-30, -30, 30, 30);
    let mut wide = via("wide", 0, 1, 2);
    wide.default = false;
    i.vias.insert(0, thin);
    i.vias.insert(1, wide);
    let t = tech(|r| {
        r[1].enclosure.push(Enclosure {
            side: None,
            overhang1: 20,
            overhang2: 20,
            width: None,
            except_extra_cut: None,
            length: None,
        });
    });
    let e = store_of(t, Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.routes[0].vias[0].via, 1, "{:?}", r.routes[0].vias);
}

#[test]
fn a_pair_of_layers_without_a_via_is_an_error_that_names_them() {
    let mut i = input(1, vec![net(7, vec![term(100, 500, 0), term(900, 1500, 1)])]);
    i.vias.retain(|v| v.name != "v23");
    let e = store_of(tech(|_| {}), Vec::new());
    let err = route(&i, e.clone(), &options(), &Job::default()).unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0020");
    assert!(err.message.contains("layers 2 and 4"), "{}", err.message);
}

#[test]
fn neighbouring_layers_in_one_direction_are_an_error_that_names_them() {
    let mut i = input(1, Vec::new());
    i.layers[1].horizontal = true;
    let e = store_of(tech(|_| {}), Vec::new());
    let err = route(&i, e.clone(), &options(), &Job::default()).unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0021");
    assert!(err.message.contains("layers 0 and 2"), "{}", err.message);
}

/// Options whose first pass prices a short at one pitch, so that it leaves shorts, and a repair
/// whose prices grow eightfold per iteration.
fn cheap(iterations: u32) -> DetailedOptions {
    DetailedOptions {
        short_cost: 1,
        spacing_cost: 1,
        gap_cost: 1,
        iterations,
        patience: 4,
        growth: [8.0; 4],
        ..options()
    }
}

#[test]
fn the_repair_clears_a_short_the_first_pass_left() {
    let i = input(
        1,
        vec![
            net(1, vec![term(100, 500, 0), term(1900, 500, 0)]),
            net(2, vec![term(700, 500, 0), term(1300, 500, 0)]),
        ],
    );
    let t = tech(|_| {});
    let e = store_of(t.clone(), Vec::new());
    let first = pass(&i, &e, &cheap(0));
    let left = rules_of(&t, &i, &first);
    assert!(left.iter().any(|x| x.0 == Rule::Short), "{left:?}");
    assert_eq!(first.repair.stop, RepairStop::Off);
    let r = pass(&i, &e, &cheap(8));
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(rules_of(&t, &i, &r), []);
    let rep = &r.repair;
    assert_eq!(rep.stop, RepairStop::Clean);
    // The repair counts what an engine of the routes alone counts.
    assert_eq!(rep.iterations[0].violations, left.len() as u64);
    assert!(
        rep.iterations[0].rules.iter().any(|x| x.0 == Rule::Short),
        "{rep:?}"
    );
    let last = rep.iterations.last().unwrap();
    assert_eq!(last.violations, 0);
    assert_eq!(rep.best, last.iteration);
    assert!(rep.iterations[1].ripped >= 1, "{rep:?}");
    assert_eq!(rep.iterations[1].failed, 0);
    // Wire and vias as the routes have them.
    let wire: i32 = r.routes.iter().map(length).sum();
    let vias: usize = r.routes.iter().map(|x| x.vias.len()).sum();
    assert_eq!(last.wire_dbu, wire as u64);
    assert_eq!(last.vias, vias as u64);
}

#[test]
fn a_violation_no_route_can_clear_stops_the_repair_on_the_best_state() {
    // The pin of net 1 lies under a blockage: every route to it shorts.
    let block = Shape {
        layer: 0,
        owner: Owner::Blockage(0),
        rect: rect(1750, 450, 1950, 550),
        class: Class::Fixed,
    };
    let i = input(
        1,
        vec![
            net(1, vec![term(100, 500, 0), term(1900, 500, 0)]),
            net(2, vec![term(700, 500, 0), term(1300, 500, 0)]),
        ],
    );
    let t = tech(|_| {});
    let e = store_of(t.clone(), vec![block]);
    let r = pass(&i, &e, &cheap(30));
    let rep = &r.repair;
    assert_eq!(rep.stop, RepairStop::Patience, "{rep:?}");
    let least = rep.iterations.iter().map(|x| x.violations).min().unwrap();
    assert!(least > 0);
    let best = &rep.iterations[rep.best as usize];
    assert_eq!(best.violations, least);
    assert_eq!(
        rep.iterations.iter().position(|x| x.violations == least),
        Some(rep.best as usize)
    );
    // The routes returned are those of the best state.
    assert_eq!(rules_with(&t, &i, &r, vec![block]).len() as u64, least);
    assert_eq!(
        rep.iterations.len() as u32,
        rep.best + 1 + 4,
        "patience 4 after the best: {rep:?}"
    );
}

/// 120 random two-pin nets on eight layers, with a spacing rule on the first.
fn scatter() -> (DetailedInput, Tech) {
    let mut r = stream(5);
    let mut nets = Vec::new();
    for k in 0..120 {
        let (x0, x1) = (r(16_000) as i32, r(16_000) as i32);
        let (y0, y1) = (r(16_000) as i32, r(16_000) as i32);
        let snap = |v: i32| 100 + v / 200 * 200;
        let cell = |v: i32| u16::try_from(v / 2000).unwrap();
        let (x0, x1, y0, y1) = (snap(x0), snap(x1), snap(y0), snap(y1));
        let mut n = net(k, vec![term(x0, y0, 0), term(x1, y1, 0)]);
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
    let i = input(8, nets);
    let t = tech(|r| {
        r[0].spacing.push(sc_db::library::Spacing {
            min: 150,
            rule: sc_db::library::SpacingRule::Plain,
        });
    });
    (i, t)
}

#[test]
fn the_repair_is_the_same_at_any_thread_count() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        repair_window: 2,
        wrong_way_factor: 3,
        ..cheap(6)
    };
    let at = |threads| {
        sc_kernel::run_at(threads, || {
            let x = pass(&i, &e, &o);
            (x.routes, x.opens, x.repair.iterations)
        })
        .unwrap()
    };
    let one = at(1);
    assert!(one.2.len() > 2, "{:?}", one.2);
    assert!(
        one.2[1].colours > 1 && one.2[1].windows > 4,
        "{:?}",
        one.2[1]
    );
    assert!(one.2[0].violations > one.2.iter().map(|x| x.violations).min().unwrap());
    assert_eq!(one.1, Vec::<u32>::new());
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}

#[test]
fn the_routes_returned_are_those_of_the_best_round_when_later_rounds_changed_more_nets() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    // Patience stops the repair rounds after the best one, which changed nets since: the best
    // routes are the first pass with the nets that changed up to the best round replaced.
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        repair_window: 2,
        patience: 2,
        stall_fraction: 0.0,
        ..cheap(40)
    };
    let r = pass(&i, &e, &o);
    let rep = &r.repair;
    assert!(
        (rep.best as usize) + 1 < rep.iterations.len(),
        "the best round is before the last: {rep:?}"
    );
    assert!(rep.best > 0, "a repair round gave the best state: {rep:?}");
    // The routes are checked by an engine of their own, not by the count of the repair.
    assert_eq!(
        rules_of(&t, &i, &r).len() as u64,
        rep.iterations[rep.best as usize].violations,
        "{rep:?}"
    );
}

#[test]
fn a_net_is_routed_again_up_to_inner_times_and_more_tries_leave_fewer_violations() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let at = |inner| {
        let o = DetailedOptions {
            window_cost: 30,
            window_min: 1,
            repair_window: 2,
            inner,
            ..cheap(6)
        };
        let r = pass(&i, &e, &o);
        // The counts the repair reports are those of an engine of its routes.
        assert_eq!(
            r.repair.iterations[r.repair.best as usize].violations,
            rules_of(&t, &i, &r).len() as u64
        );
        // No net is routed more than `inner` times in a window, and the cap is reached.
        let most = r
            .repair
            .iterations
            .iter()
            .map(|x| x.most_tries)
            .max()
            .unwrap();
        assert!(
            most <= inner,
            "inner {inner}: a net was routed {most} times"
        );
        (r.repair.iterations[r.repair.best as usize].violations, most)
    };
    let ((one, most_one), (four, most_four)) = (at(1), at(4));
    assert_eq!(most_one, 1);
    assert!(most_four > 1, "the queue routes a net again: {most_four}");
    let first = rules_of(&t, &i, &pass(&i, &e, &cheap(0))).len() as u64;
    assert!(one < first, "one reroute: {one} of {first}");
    assert!(four < one, "four reroutes {four} against one {one}");
}

/// A net with pins on neighbouring rows of `m1`, pads 140 wide on tracks 200 apart and a spacing
/// of 100: a via up at one row and a via down at the other, in one column, leave a gap of 60
/// between the pads of one net, on `m1` and `m2`. The guide covers the die on all three layers, so
/// every track is a choice.
fn pins_on_neighbouring_rows(gap_cost: u32) -> (Tech, DetailedInput, DetailedResult) {
    pins_at(gap_cost, [(300, 500), (1500, 700)])
}

/// As [`pins_on_neighbouring_rows`], with the pins at `pins`.
fn pins_at(gap_cost: u32, pins: [(i32, i32); 2]) -> (Tech, DetailedInput, DetailedResult) {
    pins_with(
        DetailedOptions {
            gap_cost,
            ..options()
        },
        pins,
    )
}

/// As [`pins_on_neighbouring_rows`], with the options `o` and the pins at `pins`.
fn pins_with(o: DetailedOptions, pins: [(i32, i32); 2]) -> (Tech, DetailedInput, DetailedResult) {
    let mut n = net(
        1,
        vec![term(pins[0].0, pins[0].1, 0), term(pins[1].0, pins[1].1, 0)],
    );
    n.wires = vec![(0, 0, 0, 0), (1, 0, 0, 0), (2, 0, 0, 0)];
    let mut i = input(1, vec![n]);
    for v in &mut i.vias {
        v.pieces[0].rect = rect(-70, -70, 70, 70);
        v.pieces[2].rect = rect(-70, -70, 70, 70);
    }
    let t = tech(|r| {
        for l in [0, 2, 4] {
            r[l].spacing.push(sc_db::library::Spacing {
                min: 100,
                rule: sc_db::library::SpacingRule::Plain,
            });
        }
    });
    let e = store_of(t.clone(), Vec::new());
    let r = pass(&i, &e, &o);
    assert_eq!(r.opens, Vec::<u32>::new());
    (t, i, r)
}

/// The registered defaults of `route.detailed` where they differ from `options()`: the vias
/// at the two ends of a short run are not priced inside a path (`gap_hops` off), the via costs 32,
/// the gap 128 and wrong-way wire 12 times its length, with steps at every 5th coordinate and
/// 4 around a terminal.
fn defaults() -> DetailedOptions {
    DetailedOptions {
        via_cost: 32,
        gap_cost: 128,
        gap_hops: false,
        wrong_way_factor: 12,
        wrong_way_every: 5,
        wrong_way_near: 4,
        ..options()
    }
}

#[test]
fn without_a_price_the_pads_of_one_net_on_neighbouring_rows_leave_a_gap_under_the_spacing() {
    let (t, i, r) = pins_on_neighbouring_rows(0);
    let bad = rules_of(&t, &i, &r);
    for layer in [0u16, 2] {
        assert!(
            bad.iter()
                .any(|v| v.0 == Rule::MetalSpacing && v.1 == layer),
            "layer {layer}: {bad:?}"
        );
    }
}

#[test]
fn off_track_pins_route_with_the_gap_hops_on() {
    // The heuristic handed with every edge is checked against the graph in the debug build: this
    // run takes the hop states, the stubs to off-track pins and the vias in one search.
    let (t, i, r) = pins_at(64, [(310, 550), (1490, 750)]);
    assert!(
        r.routes[0]
            .wires
            .iter()
            .any(|w| w.a.x == 310 && w.b.x == 310),
        "{:?}",
        r.routes[0]
    );
    assert_eq!(rules_of(&t, &i, &r).len(), 0);
}

#[test]
fn a_price_on_the_gap_sends_the_vias_of_one_net_apart() {
    let (t, i, r) = pins_on_neighbouring_rows(64);
    assert_eq!(rules_of(&t, &i, &r), []);
    // The way round costs vias and wire: the route is longer than the direct one of 1400.
    assert!(length(&r.routes[0]) > 1400, "{:?}", r.routes[0]);
}

#[test]
fn a_jog_to_the_neighbouring_track_leaves_no_gap_under_the_spacing_with_the_defaults() {
    // The way to change a track is a wrong-way step on the layer itself: without it the route
    // is two vias and a stub on the next layer, whose two pads face each other across a gap
    // under the spacing, a violation of the checks although they are one net.
    let (t, i, r) = pins_with(defaults(), [(300, 500), (1500, 700)]);
    assert_eq!(rules_of(&t, &i, &r), []);
    let route = &r.routes[0];
    assert!(route.vias.is_empty(), "{route:?}");
    let jogs: Vec<_> = route
        .wires
        .iter()
        .filter(|w| w.layer == 0 && w.a.x == w.b.x && w.a.y != w.b.y)
        .collect();
    assert_eq!(jogs.len(), 1, "{route:?}");
    assert_eq!(length(route), 1400, "{route:?}");
}

/// The first pass of `scatter()` in small windows, with `first_inner` reroutes per net.
fn first_pass(first_inner: u32) -> (DetailedResult, usize) {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        first_inner,
        ..cheap(0)
    };
    let r = pass(&i, &e, &o);
    let n = rules_of(&t, &i, &r).len();
    (r, n)
}

#[test]
fn the_check_and_reroute_in_the_first_pass_leaves_fewer_violations_and_no_open() {
    let (off, n_off) = first_pass(0);
    let (one, n_one) = first_pass(1);
    let (two, n_two) = first_pass(2);
    assert!(n_off > 20, "the scatter has violations to clear: {n_off}");
    assert!(n_one < n_off, "one reroute: {n_one} of {n_off}");
    assert!(n_two <= n_one, "two reroutes {n_two}, one {n_one}");
    for r in [&off, &one, &two] {
        assert_eq!(r.opens, Vec::<u32>::new());
    }
    // The queue searches: more with more tries, none with the loop off.
    assert!(one.stats.searches > off.stats.searches);
    assert!(two.stats.searches >= one.stats.searches);
    // The same windows and colours.
    assert_eq!(off.stats.windows, one.stats.windows);
}

#[test]
fn a_piece_of_the_first_pass_is_routed_again_up_to_first_inner_times_and_not_more() {
    // `inner` of `cheap` is 3: the cap of the first pass is `first_inner`, not `inner`.
    let tries = |n| first_pass(n).0.stats;
    let (off, one, two, three) = (tries(0), tries(1), tries(2), tries(3));
    assert_eq!(off.queue_most_tries, 0);
    assert_eq!(off.queue_searches, 0);
    assert_eq!(one.queue_most_tries, 1);
    assert_eq!(two.queue_most_tries, 2);
    assert!(three.queue_most_tries <= 3);
    assert!(
        two.queue_searches > one.queue_searches,
        "a second try helps on the scatter: {} against {}",
        two.queue_searches,
        one.queue_searches
    );
}

#[test]
fn the_first_pass_with_the_queue_is_the_same_at_any_thread_count() {
    let (i, t) = scatter();
    let e = store_of(t, Vec::new());
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        first_inner: 2,
        wrong_way_factor: 3,
        ..cheap(0)
    };
    let at = |threads| {
        sc_kernel::run_at(threads, || {
            let x = pass(&i, &e, &o);
            (x.routes, x.opens)
        })
        .unwrap()
    };
    let one = at(1);
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}

/// `m2` (vertical) with an end-of-line rule: ends under 150 wide, 100 ahead, 50 beside, and 300
/// between two line ends.
fn end_to_end_tech() -> Tech {
    tech(|r| r[2].eol_spacing.push(end_rule()))
}

fn end_rule() -> sc_db::library::EolSpacing {
    sc_db::library::EolSpacing {
        space: 100,
        eol_width: 150,
        exact_width: false,
        wrong_dir_space: None,
        opposite_width: None,
        within: 50,
        wrong_dir_within: None,
        same_mask: false,
        end_prl: None,
        end_to_end: Some(sc_db::library::EolEndToEnd {
            space: 300,
            cut_space: None,
            extension: None,
            other_end_width: None,
        }),
        length: None,
        parallel_edge: None,
        enclose_cut: None,
    }
}

/// Two pins of `m1` in one column, 800 apart, and a fixed `m2` shape `other` of another owner
/// above the upper pad's place in that column: the direct route is a via up, `m2` and a via down.
fn column_with(other: Rect, line_ends: bool) -> (Tech, DetailedInput, DetailedResult, Vec<Shape>) {
    let i = input(1, vec![net(1, vec![term(500, 700, 0), term(500, 1500, 0)])]);
    let t = end_to_end_tech();
    let other = Shape {
        layer: 2,
        owner: Owner::Blockage(0),
        rect: other,
        class: Class::Fixed,
    };
    let e = store_of(t.clone(), vec![other]);
    let r = pass(
        &i,
        &e,
        &DetailedOptions {
            line_ends,
            ..options()
        },
    );
    assert_eq!(r.opens, Vec::<u32>::new());
    (t, i, r, vec![other])
}

#[test]
fn a_via_pad_keeps_the_end_to_end_spacing_from_the_end_of_another_wire() {
    // The wire above ends 200 over the pad: more than the end-of-line spacing (100), less than
    // the spacing between two ends (300).
    let other = rect(450, 1750, 550, 2050);
    let (t, i, r, fixed) = column_with(other, true);
    let bad = rules_with(&t, &i, &r, fixed);
    assert_eq!(bad, [], "{:?}", r.routes[0]);
    // The shape binds: the pass without the end marks routes into the violation.
    let (t, i, r, fixed) = column_with(other, false);
    assert_ne!(rules_with(&t, &i, &r, fixed), [], "{:?}", r.routes[0]);
}

#[test]
fn the_end_of_a_via_pad_keeps_the_end_of_line_spacing_from_the_side_of_a_wide_shape() {
    // The shape above is 300 wide, so it is no end: only the pad's end faces it, 50 away, on
    // the side the route did not come from.
    let other = rect(350, 1600, 650, 1900);
    let (t, i, r, fixed) = column_with(other, true);
    let bad = rules_with(&t, &i, &r, fixed);
    assert_eq!(bad, [], "{:?}", r.routes[0]);
    // The shape binds: the pass without the end marks routes into the violation.
    let (t, i, r, fixed) = column_with(other, false);
    assert_ne!(rules_with(&t, &i, &r, fixed), [], "{:?}", r.routes[0]);
}

/// Two nets that cross window edges in one window, on a die of 8 by 8 `GCell`s with tracks
/// every 200 from 0 (so the tracks at 4000 and 10000 lie on window edges), spacing 100 and the
/// registered defaults. The guide of each is an L (as in `scatter`). With `window_cost` the
/// windows split at x = 4000 and 10000 along the bottom rows.
fn crossing_pair(window_cost: u32) -> (Tech, DetailedInput, Store, DetailedOptions) {
    let pins = [(13200, 1400, 3000, 5200), (0, 1200, 15200, 6600)];
    let mut nets = Vec::new();
    for (k, &(x0, y0, x1, y1)) in pins.iter().enumerate() {
        let cell = |v: i32| u16::try_from(v / 2000).unwrap();
        let mut n = net(k as u32, vec![term(x0, y0, 0), term(x1, y1, 0)]);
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
    let mut i = input(8, nets);
    for l in &mut i.layers {
        l.tracks = (0..80).map(|k| k * 200).collect();
    }
    let t = tech(|r| {
        for l in [0, 2, 4] {
            r[l].spacing.push(sc_db::library::Spacing {
                min: 100,
                rule: sc_db::library::SpacingRule::Plain,
            });
        }
    });
    let e = store_of(t.clone(), Vec::new());
    let o = DetailedOptions {
        window_cost,
        window_min: 2,
        ..defaults()
    };
    (t, i, e, o)
}

#[test]
#[ignore = "diagnosis: a piece routed first takes the only approach to the fixed crossing of a later piece"]
fn the_first_piece_of_a_window_leaves_the_approach_to_the_fixed_crossing_of_the_next() {
    // One window: the two nets route clean.
    let (t, i, e, o) = crossing_pair(1_000_000);
    let r = pass(&i, &e, &o);
    assert_eq!(r.stats.windows, 1);
    assert_eq!(rules_of(&t, &i, &r), []);
    // Windows of 6000 by 4000 meet at x = 10000: net 1 crosses at (10000, 1800) on `m1` and net 0 at
    // (10000, 1400), both fixed by the windows of colour 0 before the window between them
    // routes. The only way to (10000, 1800) in that window is along `m1` from the west, and net 0
    // (routed first, a pass-through piece with fewer pins) runs along the same row.
    let (t, i, e, o) = crossing_pair(10);
    let plan = window_plan(&i, &e, &o).unwrap();
    assert!(
        plan.iter()
            .any(|w| w.rect == rect(4000, 0, 10000, 4000) && w.colour == 1),
        "{plan:?}"
    );
    let r = pass(&i, &e, &o);
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(rules_of(&t, &i, &r), []);
}

/// The wires of a route against the direction of their layer (the layers alternate from
/// horizontal).
fn wrong_way_wires(i: &DetailedInput, r: &RoutedNet) -> usize {
    r.wires
        .iter()
        .filter(|w| {
            let horizontal = i.layers[usize::from(w.layer)].horizontal;
            w.a != w.b && (w.a.y == w.b.y) != horizontal
        })
        .count()
}

#[test]
fn a_layer_with_rect_only_has_no_wrong_way_wire() {
    // The pins of the jog test, on a layer whose polygons must be rectangles: the route changes
    // track by vias, and the checks find no polygon that is not a rectangle.
    let mut n = net(1, vec![term(300, 500, 0), term(1500, 700, 0)]);
    n.wires = vec![(0, 0, 0, 0), (1, 0, 0, 0), (2, 0, 0, 0)];
    let i = input(1, vec![n]);
    let rect_only = |on: bool| {
        tech(|r| {
            r[0].spacing.push(sc_db::library::Spacing {
                min: 100,
                rule: sc_db::library::SpacingRule::Plain,
            });
            if on {
                r[0].rect_only = Some(sc_db::library::RectOnly {
                    except_non_core_pins: false,
                });
            }
        })
    };
    let o = DetailedOptions {
        wrong_way_factor: 3,
        via_cost: 32,
        ..options()
    };
    let t = rect_only(true);
    let r = pass(&i, &store_of(t.clone(), Vec::new()), &o);
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(wrong_way_wires(&i, &r.routes[0]), 0, "{:?}", r.routes[0]);
    assert!(!r.routes[0].vias.is_empty(), "{:?}", r.routes[0]);
    assert!(
        rules_of(&t, &i, &r).iter().all(|v| v.0 != Rule::RectOnly),
        "{:?}",
        rules_of(&t, &i, &r)
    );
    // Without the rule the same input jogs.
    let t = rect_only(false);
    let r = pass(&i, &store_of(t, Vec::new()), &o);
    assert_eq!(wrong_way_wires(&i, &r.routes[0]), 1, "{:?}", r.routes[0]);
}

#[test]
fn a_layer_with_line_end_rules_has_no_wrong_way_step_and_the_pass_says_so() {
    let mut n = net(1, vec![term(300, 500, 0), term(1500, 700, 0)]);
    n.wires = vec![(0, 0, 0, 0), (1, 0, 0, 0), (2, 0, 0, 0)];
    let i = input(1, vec![n]);
    let t = end_to_end_tech();
    let o = DetailedOptions {
        wrong_way_factor: 3,
        ..options()
    };
    let r = pass(&i, &store_of(t.clone(), Vec::new()), &o);
    let notes: Vec<_> = r
        .notes
        .iter()
        .map(|d| (d.code().as_str(), &d.message))
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, "RTE0037");
    assert!(notes[0].1.contains("layer m2:"), "{notes:?}");
    // `m1` has no end rules and keeps its wrong-way steps: the jog is on it.
    assert_eq!(wrong_way_wires(&i, &r.routes[0]), 1, "{:?}", r.routes[0]);
    // With the factor 0 or without line ends there is nothing to say.
    for o in [
        DetailedOptions {
            wrong_way_factor: 0,
            ..o
        },
        DetailedOptions {
            line_ends: false,
            ..o
        },
    ] {
        let r = pass(&i, &store_of(t.clone(), Vec::new()), &o);
        assert_eq!(r.notes.len(), 0, "{:?}", r.notes);
    }
}

/// The jog pins of the tests above on the layer rules `f` sets, the wrong-way factor 3: the
/// notes of the pass as (code, message), and the result.
fn jog_with(
    f: impl FnOnce(&mut [LayerRules]),
) -> (Vec<(String, String)>, DetailedInput, DetailedResult) {
    let mut n = net(1, vec![term(300, 500, 0), term(1500, 700, 0)]);
    n.wires = vec![(0, 0, 0, 0), (1, 0, 0, 0), (2, 0, 0, 0)];
    let i = input(1, vec![n]);
    let o = DetailedOptions {
        wrong_way_factor: 3,
        via_cost: 32,
        ..options()
    };
    let r = pass(&i, &store_of(tech(f), Vec::new()), &o);
    let notes = r
        .notes
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect();
    (notes, i, r)
}

#[test]
fn a_layer_with_a_wrong_direction_width_table_has_no_wrong_way_step_and_the_pass_says_so() {
    let (notes, i, r) = jog_with(|r| {
        r[0].width_tables.push(sc_db::library::WidthTable {
            widths: vec![100],
            wrong_direction: true,
            orthogonal: false,
        });
    });
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, "RTE0038");
    assert!(notes[0].1.contains("layer m1:"), "{notes:?}");
    assert_eq!(wrong_way_wires(&i, &r.routes[0]), 0, "{:?}", r.routes[0]);
    // A width table for the direction of the layer says nothing.
    let (notes, i, r) = jog_with(|r| {
        r[0].width_tables.push(sc_db::library::WidthTable {
            widths: vec![100],
            wrong_direction: false,
            orthogonal: false,
        });
    });
    assert_eq!(notes, []);
    assert_eq!(wrong_way_wires(&i, &r.routes[0]), 1, "{:?}", r.routes[0]);
}

#[test]
fn a_layer_with_a_wrong_direction_spacing_has_no_wrong_way_step_and_the_pass_says_so() {
    let (notes, i, r) = jog_with(|r| r[0].wrong_direction_spacing = true);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert_eq!(notes[0].0, "RTE0038");
    assert!(notes[0].1.contains("layer m1:"), "{notes:?}");
    assert_eq!(wrong_way_wires(&i, &r.routes[0]), 0, "{:?}", r.routes[0]);
}

#[test]
fn a_layer_with_rect_only_and_other_rules_raises_no_note() {
    // `LEF58_RECTONLY` decides first: the layer has no steps and nothing more to say, whatever
    // else it has.
    let (notes, i, r) = jog_with(|r| {
        r[0].rect_only = Some(sc_db::library::RectOnly {
            except_non_core_pins: false,
        });
        r[0].wrong_direction_spacing = true;
        r[2].eol_spacing.push(end_rule());
        r[2].rect_only = Some(sc_db::library::RectOnly {
            except_non_core_pins: false,
        });
    });
    assert_eq!(notes, []);
    assert_eq!(wrong_way_wires(&i, &r.routes[0]), 0, "{:?}", r.routes[0]);
}
