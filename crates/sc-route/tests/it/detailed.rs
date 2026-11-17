//! The first detailed pass on hand-made technologies: connections, costs, windows and threads.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "small numbers in test code"
)]

use sc_api::live::Live;
use sc_core::geom::{Point, Rect};
use sc_db::library::{Direction, Enclosure, Layer, LayerKind, LayerRules};
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, Owner, Partition, Rule, Scope, Shape, Store, Tech};
use sc_kernel::Job;
use sc_route::access::{AccessVia, Piece};
use sc_route::detailed::repair::{RepairIter, RepairStop};
use sc_route::detailed::strategy::{RipUp, TABLE};
use sc_route::detailed::{
    DetailedInput, DetailedLayer, DetailedNet, DetailedOptions, DetailedResult, RoutedNet,
    RoutedWire, Terminal, route, route_rows, route_with, saved::RowIo, window_plan,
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

pub(crate) fn tech(f: impl FnOnce(&mut [LayerRules])) -> Tech {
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
pub(crate) fn input(side: i32, nets: Vec<DetailedNet>) -> DetailedInput {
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

pub(crate) fn options() -> DetailedOptions {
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
        access_points: true,
        access_cost: 0,
        repair_access: false,
        line_ends: true,
        gap_hops: true,
        iterations: 0,
        window_first_pass: true,
    }
}

pub(crate) fn term(x: i32, y: i32, layer: u8) -> Terminal {
    Terminal {
        at: Point { x, y },
        layer,
        via: None,
    }
}

pub(crate) fn net(id: u32, terminals: Vec<Terminal>) -> DetailedNet {
    DetailedNet {
        id,
        terminals,
        alts: Vec::new(),
        wires: Vec::new(),
        vias: Vec::new(),
    }
}

pub(crate) fn store_of(t: Tech, fixed: Vec<Shape>) -> Store {
    Store::build(t, fixed, Scope::Routed).unwrap()
}

fn pass(i: &DetailedInput, e: &Store, o: &DetailedOptions) -> DetailedResult {
    route(
        i,
        e.clone(),
        o,
        &Job::default(),
        &Live::none(),
        &crate::common::units(3),
    )
    .unwrap()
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

pub(crate) fn rules_of(t: &Tech, i: &DetailedInput, r: &DetailedResult) -> Vec<(Rule, u16, Rect)> {
    rules_with(t, i, r, Vec::new())
}

/// The violations of a result over the fixed shapes `fixed`, by an engine of its own.
pub(crate) fn rules_with(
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
fn two_nets_on_one_track_end_without_a_short_one_of_them_around_the_other() {
    // The long net takes the track first (the order of the reference is by the terminals, then
    // the area of the pin box, then the id), the short one must leave it: either its first route
    // goes around, or the check of the long net's route makes the queue move the one routed
    // first.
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
    assert!(
        r.routes.iter().any(|n| !n.vias.is_empty()),
        "{:?}",
        r.routes
    );
    assert!(r.routes.iter().all(|n| length(n) >= 600));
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
fn an_off_track_pin_leaves_along_its_own_row_and_is_joined_to_the_other_pin() {
    // Tracks at 100 + 200 k: y = 550 is on none. The point has its own row and leaves along it.
    let i = input(1, vec![net(7, vec![term(300, 550, 0), term(1500, 500, 0)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert!(
        r.routes[0].wires.iter().any(|w| w.layer == 0
            && w.a.y == 550
            && w.b.y == 550
            && (w.a.x == 300 || w.b.x == 300)),
        "{:?}",
        r.routes[0]
    );
    assert!(joined(&i, &r, 0));
}

#[test]
fn a_pin_on_the_top_layer_off_every_track_is_joined() {
    // The pin of an I/O port on the top layer, off the tracks along the wires: its coordinate
    // is a line of the layer below, since no layer lies above.
    let i = input(1, vec![net(7, vec![term(450, 550, 2), term(1500, 500, 2)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert!(joined(&i, &r, 0));
}

#[test]
fn a_planar_point_off_the_tracks_gets_no_via_of_its_own_when_a_way_on_tracks_exists() {
    // Two pins on `m1` with no via of their own and no other point, both off every track along
    // x (x = 450). A via at the point would put a pad on the pin that no rule check of the access
    // analysis saw, so it costs a short: the route leaves along the row to the track and joins
    // there. Without the price the stack at x = 450 is cheaper.
    let mut i = input(1, vec![net(7, vec![term(450, 550, 0), term(450, 750, 0)])]);
    // `m2` has one track, 650 away, so the way on tracks costs more than a stack at x = 450 and
    // less than the price of the two vias.
    i.layers[1].tracks = vec![1100];
    let e = store_of(tech(|_| {}), Vec::new());
    let o = DetailedOptions {
        wrong_way_factor: 12,
        ..options()
    };
    let r = pass(&i, &e, &o);
    assert_eq!(r.opens, Vec::<u32>::new());
    assert!(joined(&i, &r, 0));
    let at450: Vec<_> = r.routes[0].vias.iter().filter(|v| v.at.x == 450).collect();
    assert!(at450.is_empty(), "{:?}", r.routes[0]);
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
fn a_net_with_pins_off_the_tracks_is_joined_across_two_windows_without_wrong_way_steps() {
    // `m1` has no wrong-way steps (factor 0). Both pins are on the row 520, which is no track; the
    // crossing between the windows is on a track, and each window joins its pin to it.
    let mut n = net(1, vec![term(100, 520, 0), term(7900, 520, 0)]);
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
    assert!(r.stats.crossings > 0, "{:?}", r.stats);
    assert_eq!(r.opens, Vec::<u32>::new());
    assert!(joined(&i, &r, 0), "{:?}", r.routes[0]);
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
fn a_terminal_with_no_track_in_reach_routes_on_the_lines_of_its_own_point() {
    // No layer has a track: every point is a line of the graph all the same (as in the
    // published router), so the two pins join on the row they share.
    let mut i = input(1, vec![net(1, vec![term(100, 500, 0), term(1900, 500, 0)])]);
    for l in &mut i.layers {
        l.tracks.clear();
    }
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert!(joined(&i, &r, 0));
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
    let err = route(
        &i,
        e.clone(),
        &options(),
        &Job::default(),
        &Live::none(),
        &crate::common::units(3),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0020");
    assert!(err.message.contains("layers 2 and 4"), "{}", err.message);
}

#[test]
fn neighbouring_layers_in_one_direction_are_an_error_that_names_them() {
    let mut i = input(1, Vec::new());
    i.layers[1].horizontal = true;
    let e = store_of(tech(|_| {}), Vec::new());
    let err = route(
        &i,
        e.clone(),
        &options(),
        &Job::default(),
        &Live::none(),
        &crate::common::units(3),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0021");
    assert!(err.message.contains("layers 0 and 2"), "{}", err.message);
}

/// Options whose first pass prices a short at one pitch, so that it leaves shorts, and a repair
/// whose prices grow eightfold per iteration.
pub(crate) fn cheap(iterations: u32) -> DetailedOptions {
    DetailedOptions {
        short_cost: 1,
        spacing_cost: 1,
        gap_cost: 1,
        iterations,
        ..options()
    }
}

#[test]
fn the_repair_lowers_the_violations_the_first_pass_left_and_counts_what_an_engine_counts() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let o = |n| DetailedOptions {
        window_cost: 30,
        window_min: 1,
        ..cheap(n)
    };
    let first = pass(&i, &e, &o(0));
    let left = rules_of(&t, &i, &first);
    assert!(left.iter().any(|x| x.0 == Rule::Short), "{}", left.len());
    assert_eq!(first.repair.stop, RepairStop::Off);
    let r = pass(&i, &e, &o(8));
    assert_eq!(r.opens, Vec::<u32>::new());
    let after = rules_of(&t, &i, &r);
    assert!(
        after.len() * 2 < left.len(),
        "{} of {}",
        after.len(),
        left.len()
    );
    let rep = &r.repair;
    // The repair counts what an engine of the routes alone counts, at its start and at the state
    // it keeps.
    assert_eq!(rep.iterations[0].violations, left.len() as u64);
    assert!(
        rep.iterations[0].rules.iter().any(|x| x.0 == Rule::Short),
        "{rep:?}"
    );
    let best = rep
        .iterations
        .iter()
        .find(|x| x.iteration == rep.best)
        .unwrap();
    assert_eq!(best.violations, after.len() as u64);
    assert!(rep.iterations[1].ripped >= 1, "{rep:?}");
    // Wire and vias as the routes have them.
    let wire: i32 = r.routes.iter().map(length).sum();
    let vias: usize = r.routes.iter().map(|x| x.vias.len()).sum();
    assert_eq!(best.wire_dbu, wire as u64);
    assert_eq!(best.vias, vias as u64);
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
    assert_eq!(rep.stop, RepairStop::Iterations, "{rep:?}");
    assert_eq!(
        rep.iterations.len(),
        31,
        "one iteration per row up to row 30"
    );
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
}

/// 120 random two-pin nets on eight layers, with a spacing rule on the first.
pub(crate) fn scatter() -> (DetailedInput, Tech) {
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
        one.2[1].colours > 1 && one.2[1].windows >= 4,
        "{:?}",
        one.2[1]
    );
    assert!(one.2[0].violations > one.2.iter().map(|x| x.violations).min().unwrap());
    assert_eq!(one.1, Vec::<u32>::new());
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}

#[test]
fn one_engine_edit_per_colour_gives_the_routes_and_violations_of_one_edit_per_window() {
    use std::sync::atomic::Ordering;
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        wrong_way_factor: 3,
        ..cheap(6)
    };
    let run = || {
        let x = pass(&i, &e, &o);
        (x.routes, x.opens, x.repair.iterations)
    };
    // The switch is process-wide: nextest runs this test in a process of its own.
    sc_route::detailed::repair::EDIT_PER_WINDOW.store(true, Ordering::Relaxed);
    let per_window = run();
    sc_route::detailed::repair::EDIT_PER_WINDOW.store(false, Ordering::Relaxed);
    let per_colour = run();
    assert!(per_colour.2.len() > 2 && per_colour.2[1].colours > 1 && per_colour.2[1].windows >= 4);
    assert_eq!(per_window, per_colour);
}

#[test]
fn the_routes_returned_are_those_of_the_best_round_when_later_rounds_changed_more_nets() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    // The rows run to the end of the table: the best routes are the first pass with the nets that
    // changed up to the best round replaced.
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        ..cheap(20)
    };
    let r = pass(&i, &e, &o);
    let rep = &r.repair;
    assert!(rep.best > 0, "a repair round gave the best state: {rep:?}");
    // The routes are checked by an engine of their own, not by the count of the repair.
    assert_eq!(
        rules_of(&t, &i, &r).len() as u64,
        rep.iterations[rep.best as usize].violations,
        "{rep:?}"
    );
}

#[test]
fn a_net_is_routed_again_up_to_the_limit_of_its_row_and_the_best_state_is_never_worse_than_the_first_pass()
 {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    for gap_hops in [false, true] {
        let base = |iterations| DetailedOptions {
            window_cost: 30,
            window_min: 1,
            gap_hops,
            ..cheap(iterations)
        };
        let r = pass(&i, &e, &base(8));
        // The counts the repair reports are those of an engine of its routes.
        assert_eq!(
            r.repair.iterations[r.repair.best as usize].violations,
            rules_of(&t, &i, &r).len() as u64,
            "gap_hops {gap_hops}"
        );
        // No net is routed more often in a clip than the row allows.
        for it in &r.repair.iterations[1..] {
            let limit = TABLE[it.iteration as usize].maze_end_iter;
            assert!(
                it.most_tries <= limit,
                "gap_hops {gap_hops}, row {}: a net was routed {} times of {limit}",
                it.iteration,
                it.most_tries
            );
        }
        let most = r
            .repair
            .iterations
            .iter()
            .map(|x| x.most_tries)
            .max()
            .unwrap();
        assert!(
            most > 1,
            "gap_hops {gap_hops}: the queue routes a net again: {most}"
        );
        // The repair keeps its best state, which is at most the first pass.
        let first = rules_of(&t, &i, &pass(&i, &e, &base(0))).len() as u64;
        let best = r.repair.iterations[r.repair.best as usize].violations;
        assert!(best <= first, "gap_hops {gap_hops}: {best} of {first}");
    }
}

#[test]
fn each_iteration_is_handed_over_when_it_ends_with_the_counts_of_the_report() {
    let (i, t) = scatter();
    let e = store_of(t, Vec::new());
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        ..cheap(8)
    };
    let mut seen: Vec<(u32, u32, u32, u64, RepairIter)> = Vec::new();
    let r = route_with(
        &i,
        e,
        &o,
        &Job::default(),
        &Live::none(),
        &crate::common::units(3),
        &mut |d| {
            seen.push((d.iter.iteration, d.row, d.clip_size, d.pops, d.iter.clone()));
        },
    )
    .unwrap();
    let rep = &r.repair;
    assert!(rep.iterations.len() > 2, "{rep:?}");
    assert_eq!(seen.len(), rep.iterations.len());
    for (k, (iter, row, size, pops, it)) in seen.iter().enumerate() {
        assert_eq!(*iter as usize, k);
        assert_eq!(*row, *iter);
        assert_eq!(*it, rep.iterations[k]);
        assert_eq!(*pops, rep.pops[k]);
        if k > 0 {
            assert!(*size > 0, "{size}");
        }
    }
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

/// The registered defaults of `route.detailed` where they differ from `options()`: the via costs 32,
/// the gap 128 and wrong-way wire 12 times its length, with steps at every 5th coordinate and
/// 4 around a terminal.
fn defaults() -> DetailedOptions {
    DetailedOptions {
        via_cost: 32,
        gap_cost: 128,
        gap_hops: true,
        wrong_way_factor: 12,
        wrong_way_every: 5,
        wrong_way_near: 4,
        access_points: true,
        access_cost: 0,
        repair_access: false,
        ..options()
    }
}

#[test]
fn without_a_price_the_pads_of_one_net_on_neighbouring_rows_leave_a_gap_under_the_spacing() {
    let (t, i, r) = pins_with(
        DetailedOptions {
            gap_cost: 0,
            gap_hops: false,
            ..options()
        },
        [(300, 500), (1500, 700)],
    );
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
    // run takes the hop states, the lines of off-track pins and the vias in one search. The
    // pin at (310, 550) leaves along its own row, with no jog to a track.
    let (t, i, r) = pins_at(64, [(310, 550), (1490, 950)]);
    assert!(
        r.routes[0].wires.iter().any(|w| w.layer == 0
            && w.a.y == 550
            && w.b.y == 550
            && (w.a.x == 310 || w.b.x == 310)),
        "{:?}",
        r.routes[0]
    );
    assert_eq!(rules_of(&t, &i, &r), []);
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

/// The first pass of `scatter()` in small windows.
fn first_pass() -> (DetailedResult, usize) {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        ..cheap(0)
    };
    let r = pass(&i, &e, &o);
    let n = rules_of(&t, &i, &r).len();
    (r, n)
}

#[test]
fn the_check_and_reroute_in_the_first_pass_leaves_few_violations_and_no_open() {
    let (r, n) = first_pass();
    assert_eq!(r.opens, Vec::<u32>::new());
    // The first routes of the scatter leave 750 violations; the queue of the first row clears a
    // part of them.
    assert!(n < 700, "the first pass leaves {n} violations");
    assert!(
        r.stats.queue_searches > 0 && r.stats.queue_changed > 0,
        "{:?}",
        r.stats
    );
    // The searches of the queue are among those of the pass.
    assert!(r.stats.searches > r.stats.queue_searches);
}

#[test]
fn a_piece_of_the_first_pass_is_routed_at_most_as_often_as_the_first_row_allows() {
    // The first row of the table allows 3 routes per net, the first one included, and the count
    // of the queue holds the first route; `inner` of `cheap` is 3 and does not decide it.
    let stats = first_pass().0.stats;
    assert_eq!(stats.queue_most_tries, 3, "{stats:?}");
}

#[test]
fn the_first_pass_with_the_queue_is_the_same_at_any_thread_count() {
    let (i, t) = scatter();
    let e = store_of(t, Vec::new());
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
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

// Access point sets: the pins sit on `li` (below the range) and the route ends at one of the
// points of a pin through an `mcon` via to `m1`.

/// `li` (vertical), `mcon`, `m1` (horizontal), `v1`, `m2`, `v2`, `m3`: library indexes 0 to 6.
fn tech7(f: impl FnOnce(&mut [LayerRules])) -> Tech {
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
    let layers = vec![
        l("li", LayerKind::Routing, Some(Direction::Vertical)),
        l("mcon", LayerKind::Cut, None),
        l("m1", LayerKind::Routing, Some(Direction::Horizontal)),
        l("v1", LayerKind::Cut, None),
        l("m2", LayerKind::Routing, Some(Direction::Vertical)),
        l("v2", LayerKind::Cut, None),
        l("m3", LayerKind::Routing, Some(Direction::Horizontal)),
    ];
    let mut rules = vec![LayerRules::default(); 7];
    f(&mut rules);
    Tech::new(&layers, &rules, 1000, 1).0
}

/// A die of `side` GCells with the range `m1` to `m3`; via 0 is the access via `li` to `m1`.
fn input7(side: i32, nets: Vec<DetailedNet>) -> DetailedInput {
    let mut i = input(side, nets);
    for (k, l) in i.layers.iter_mut().enumerate() {
        l.lib = 2 + 2 * k as u16;
    }
    i.vias = vec![
        via("mcon", 0, 1, 2),
        via("v12", 2, 3, 4),
        via("v23", 4, 5, 6),
    ];
    i
}

/// A pin end: the top of the access via on `m1`.
fn pad_at(x: i32, y: i32) -> Terminal {
    Terminal {
        at: Point { x, y },
        layer: 0,
        via: Some(0),
    }
}

fn pin_net(id: u32, pins: Vec<(Terminal, Vec<Terminal>)>) -> DetailedNet {
    let (terminals, alts) = pins.into_iter().unzip();
    DetailedNet {
        id,
        terminals,
        alts,
        wires: Vec::new(),
        vias: Vec::new(),
    }
}

/// The store of the preferred access vias, as `route.detailed` fills it.
fn access_store(t: &Tech, i: &DetailedInput) -> Store {
    access_store_with(t, i, Vec::new())
}

/// [`access_store`] and the fixed shapes `fixed`.
fn access_store_with(t: &Tech, i: &DetailedInput, fixed: Vec<Shape>) -> Store {
    let mut shapes = fixed;
    for n in &i.nets {
        for tm in &n.terminals {
            for p in &i.vias[tm.via.unwrap() as usize].pieces {
                shapes.push(Shape {
                    layer: p.layer,
                    owner: Owner::Net(n.id),
                    rect: Rect {
                        lo: Point {
                            x: p.rect.lo.x + tm.at.x,
                            y: p.rect.lo.y + tm.at.y,
                        },
                        hi: Point {
                            x: p.rect.hi.x + tm.at.x,
                            y: p.rect.hi.y + tm.at.y,
                        },
                    },
                    class: Class::Routed,
                });
            }
        }
    }
    store_of(t.clone(), shapes)
}

fn access_vias(r: &RoutedNet) -> Vec<Point> {
    r.vias.iter().filter(|v| v.via == 0).map(|v| v.at).collect()
}

fn at(x: i32, y: i32) -> Point {
    Point { x, y }
}

#[test]
fn a_pin_takes_the_point_on_the_row_of_the_other_pin() {
    // Pin A prefers row 500, pin B sits on row 700 and A has a point there too: one straight
    // wire on `m1`, no routing via. Wrong-way wiring is off, so a jog is no way out.
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 500), vec![pad_at(300, 700)]),
            (pad_at(1500, 700), Vec::new()),
        ],
    )];
    let i = input7(1, nets);
    let t = tech7(|_| {});
    let e = access_store(&t, &i);
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    let route = &r.routes[0];
    assert_eq!(
        route.wires,
        [RoutedWire {
            layer: 0,
            a: at(300, 700),
            b: at(1500, 700)
        }],
        "{route:?}"
    );
    assert_eq!(access_vias(route), [at(300, 700), at(1500, 700)]);
    assert_eq!(route.vias.len(), 2, "no routing via: {route:?}");
    assert_eq!(r.stats.alt_taken, 1);
    assert_eq!(rules_of(&t, &i, &r), []);
    // With one point per pin the same net needs two more vias and a stub of m2.
    let one = pass(
        &i,
        &e,
        &DetailedOptions {
            access_points: false,
            ..options()
        },
    );
    assert!(one.routes[0].vias.len() > 2, "{:?}", one.routes[0]);
    assert_eq!(one.stats.alt_points, 0);
    assert_eq!(one.stats.alt_taken, 0);
}

#[test]
fn only_the_chosen_point_of_a_pin_gets_a_via() {
    let col = |x: i32, y: i32| (pad_at(x, y), vec![pad_at(x, y + 200), pad_at(x, y + 400)]);
    let nets = vec![pin_net(7, vec![col(300, 500), col(1500, 500)])];
    let i = input7(1, nets);
    let t = tech7(|_| {});
    let e = access_store(&t, &i);
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    let vias = access_vias(&r.routes[0]);
    assert_eq!(vias.len(), 2, "{vias:?}");
    assert_eq!(vias.iter().filter(|p| p.x == 300).count(), 1);
    assert_eq!(vias.iter().filter(|p| p.x == 1500).count(), 1);
    assert_eq!(rules_of(&t, &i, &r), []);
}

#[test]
fn the_root_pin_keeps_one_point() {
    // The pin the tree starts from has points on both sides of the other pins; the route keeps
    // the one its first path leaves from, and the net is joined.
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 900), vec![pad_at(300, 500), pad_at(300, 1300)]),
            (pad_at(1500, 500), Vec::new()),
            (pad_at(1500, 1300), Vec::new()),
        ],
    )];
    let i = input7(1, nets);
    let t = tech7(|_| {});
    let e = access_store(&t, &i);
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    let vias = access_vias(&r.routes[0]);
    assert_eq!(vias.len(), 3, "{vias:?}");
    assert_eq!(vias.iter().filter(|p| p.x == 300).count(), 1, "{vias:?}");
    assert_eq!(rules_of(&t, &i, &r), []);
}

#[test]
fn the_preferred_via_of_a_pin_is_an_obstacle_for_the_nets_that_pass() {
    // Net 2 runs straight over the preferred point of net 1's pin on row 500 unless the via is
    // there; net 1 keeps its point and the pass leaves no short.
    let nets = vec![
        pin_net(
            1,
            vec![
                (pad_at(700, 500), vec![pad_at(700, 900)]),
                (pad_at(700, 1700), Vec::new()),
            ],
        ),
        pin_net(
            2,
            vec![
                (pad_at(100, 500), Vec::new()),
                (pad_at(1300, 500), Vec::new()),
            ],
        ),
    ];
    let i = input7(1, nets);
    let t = tech7(|_| {});
    let e = access_store(&t, &i);
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(rules_of(&t, &i, &r), []);
    assert!(
        r.routes[1].vias.len() > 2,
        "net 2 goes around the pad of the point net 1 may still take: {:?}",
        r.routes[1]
    );
    // Without that via in the store net 2 runs straight.
    let bare = pass(&i, &store_of(t.clone(), Vec::new()), &options());
    assert_eq!(bare.routes[1].wires.len(), 1, "{:?}", bare.routes[1]);
}

#[test]
fn two_pins_never_take_points_whose_access_vias_clash() {
    // The cuts of the two points on rows 900 and 1100 in one column are closer than the cut
    // spacing. Each point is clean alone; only one of the two nets may take its point.
    let cut_spacing = |r: &mut [LayerRules]| {
        r[1].spacing.push(sc_db::library::Spacing {
            min: 300,
            rule: sc_db::library::SpacingRule::Cut {
                center_to_center: false,
                same_net: false,
                kind: sc_db::library::CutSpacing::Plain,
            },
        });
    };
    let nets = vec![
        pin_net(
            1,
            vec![
                (pad_at(300, 500), vec![pad_at(700, 900)]),
                (pad_at(1500, 900), Vec::new()),
            ],
        ),
        pin_net(
            2,
            vec![
                (pad_at(300, 1500), vec![pad_at(700, 1100)]),
                (pad_at(1900, 1100), Vec::new()),
            ],
        ),
    ];
    let i = input7(1, nets);
    let t = tech7(cut_spacing);
    let e = access_store(&t, &i);
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    let bad: Vec<_> = rules_of(&t, &i, &r)
        .into_iter()
        .filter(|b| b.1 == 1)
        .collect();
    assert_eq!(bad, [], "cut spacing: {:?}", r.routes);
    let both = access_vias(&r.routes[0]).contains(&at(700, 900))
        && access_vias(&r.routes[1]).contains(&at(700, 1100));
    assert!(!both, "{:?}", r.routes);
    assert!(
        access_vias(&r.routes[0]).contains(&at(700, 900))
            || access_vias(&r.routes[1]).contains(&at(700, 1100)),
        "one of them still takes its point: {:?}",
        r.routes
    );
    assert_eq!(r.stats.alt_taken, 1);
    assert!(r.stats.alt_rejected >= 1, "{:?}", r.stats);
}

#[test]
fn a_point_whose_via_breaks_a_rule_with_a_fixed_shape_is_not_taken() {
    // A fixed shape of another owner on `m1` beside the point on row 700 leaves it no room: the
    // search ends at it, its via is checked, and the pin keeps its preferred point.
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 500), vec![pad_at(300, 700)]),
            (pad_at(1500, 700), Vec::new()),
        ],
    )];
    let i = input7(1, nets);
    let t = tech7(|r| {
        r[2].spacing.push(sc_db::library::Spacing {
            min: 100,
            rule: sc_db::library::SpacingRule::Plain,
        });
    });
    let block = Shape {
        layer: 2,
        owner: Owner::Blockage(0),
        rect: rect(300, 780, 500, 880),
        class: Class::Fixed,
    };
    let mut shapes = vec![block];
    for tm in &i.nets[0].terminals {
        for p in &i.vias[0].pieces {
            shapes.push(Shape {
                layer: p.layer,
                owner: Owner::Net(7),
                rect: rect(
                    p.rect.lo.x + tm.at.x,
                    p.rect.lo.y + tm.at.y,
                    p.rect.hi.x + tm.at.x,
                    p.rect.hi.y + tm.at.y,
                ),
                class: Class::Routed,
            });
        }
    }
    let e = store_of(t.clone(), shapes);
    // The marks of the search are free here, so only the check of the via keeps the point out.
    let free = DetailedOptions {
        short_cost: 0,
        spacing_cost: 0,
        gap_cost: 0,
        ..options()
    };
    let r = pass(&i, &e, &free);
    assert_eq!(r.stats.alt_points, 1, "{:?} {:?}", r.stats, r.routes);
    assert_eq!(r.stats.alt_rejected, 1, "{:?} {:?}", r.stats, r.routes);
    assert_eq!(r.stats.alt_taken, 0);
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(access_vias(&r.routes[0]), [at(300, 500), at(1500, 700)]);
}

/// 100 nets of two pins with two other points each, on `li` below a die of 8 by 8 GCells. The
/// pins are 400 apart in a row and the nets 800 and 600 apart, so no two pads meet.
fn scatter_points() -> (DetailedInput, Tech) {
    let mut nets = Vec::new();
    for k in 0..100 {
        let (x, y) = (300 + 800 * (k % 18), 300 + 600 * (k / 18));
        let pin = |x: i32, y: i32| (pad_at(x, y), vec![pad_at(x, y + 200), pad_at(x, y - 200)]);
        nets.push(pin_net(k as u32, vec![pin(x, y), pin(x + 400, y + 400)]));
    }
    // The guide: the row of each pin and the column of the second.
    for n in &mut nets {
        let cell = |v: i32| (v / 2000) as u16;
        let (a, b) = (n.terminals[0].at, n.terminals[1].at);
        n.wires = vec![
            (
                0,
                cell(a.y),
                cell(a.x).min(cell(b.x)),
                cell(a.x).max(cell(b.x)),
            ),
            (
                1,
                cell(b.x),
                cell(a.y).min(cell(b.y)),
                cell(a.y).max(cell(b.y)),
            ),
            (0, cell(b.y), cell(b.x), cell(b.x)),
        ];
        n.vias = vec![(0, cell(b.x), cell(a.y)), (0, cell(b.x), cell(b.y))];
    }
    let i = input7(8, nets);
    (i, tech7(|_| {}))
}

#[test]
fn the_points_chosen_are_the_same_at_any_thread_count() {
    let (i, t) = scatter_points();
    let e = access_store(&t, &i);
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        ..cheap(3)
    };
    let at = |threads| {
        sc_kernel::run_at(threads, || {
            let x = pass(&i, &e, &o);
            (x.routes, x.opens, x.stats.alt_taken, x.stats.alt_points)
        })
        .unwrap()
    };
    let one = at(1);
    assert!(
        one.2 > 0 && one.3 > one.2,
        "points taken: {} of {}",
        one.2,
        one.3
    );
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}

#[test]
fn a_root_pin_whose_near_point_is_banned_starts_at_its_far_point() {
    // The pin the tree starts from has a point beside the other pin that breaks a rule against a
    // fixed shape and its preferred point is ten pitches further: the banned point neither
    // starts the search nor sets the distance the other starts are measured from.
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 2500), vec![pad_at(300, 500)]),
            (pad_at(1500, 500), vec![pad_at(1500, 700)]),
        ],
    )];
    let i = input7(2, nets);
    let t = tech7(|r| {
        r[2].spacing.push(sc_db::library::Spacing {
            min: 100,
            rule: sc_db::library::SpacingRule::Plain,
        });
    });
    let mut shapes = vec![Shape {
        layer: 2,
        owner: Owner::Blockage(0),
        rect: rect(300, 580, 500, 680),
        class: Class::Fixed,
    }];
    for tm in &i.nets[0].terminals {
        for p in &i.vias[0].pieces {
            shapes.push(Shape {
                layer: p.layer,
                owner: Owner::Net(7),
                rect: rect(
                    p.rect.lo.x + tm.at.x,
                    p.rect.lo.y + tm.at.y,
                    p.rect.hi.x + tm.at.x,
                    p.rect.hi.y + tm.at.y,
                ),
                class: Class::Routed,
            });
        }
    }
    let e = store_of(t.clone(), shapes);
    let free = DetailedOptions {
        short_cost: 0,
        spacing_cost: 0,
        gap_cost: 0,
        ..options()
    };
    let r = pass(&i, &e, &free);
    assert_eq!(r.opens, Vec::<u32>::new(), "{:?} {:?}", r.stats, r.routes);
    assert!(
        access_vias(&r.routes[0]).contains(&at(300, 2500)),
        "{:?}",
        r.routes
    );
    assert!(r.stats.alt_rejected >= 1, "{:?}", r.stats);
}

#[test]
fn an_off_grid_point_is_a_crossing_of_its_own_lines_and_the_route_ends_at_it() {
    // The preferred point (350, 550) and the other point (370, 650) are off the tracks of
    // `m1` and `m2`; each has lines of its own. The route from the pin on row 700 ends at the
    // second and takes its via.
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(350, 550), vec![pad_at(370, 650)]),
            (pad_at(1500, 700), Vec::new()),
        ],
    )];
    let i = input7(1, nets);
    let t = tech7(|_| {});
    let e = access_store(&t, &i);
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(r.stats.alt_taken, 1, "{:?} {:?}", r.stats, r.routes);
    assert!(
        access_vias(&r.routes[0]).contains(&at(370, 650)),
        "{:?}",
        r.routes
    );
    assert_eq!(r.stats.off_grid_pins, 1);
    assert_eq!(r.stats.off_grid_moved, 1);
}

#[test]
fn the_first_pass_queue_runs_over_a_set_of_points_and_leaves_one_access_via_per_pin() {
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 500), vec![pad_at(300, 700)]),
            (pad_at(1500, 700), Vec::new()),
        ],
    )];
    let i = input7(1, nets);
    let t = tech7(|_| {});
    let e = access_store(&t, &i);
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    // The access vias of the pins are in the route once each: the queue held them as metal of
    // the piece and the result took them out again before the steps after the windows put the
    // chosen ones in.
    let acc = access_vias(&r.routes[0]);
    assert_eq!(acc.len(), 2, "{:?}", r.routes);
    assert!(acc.contains(&at(1500, 700)), "{acc:?}");
    assert!(
        acc.contains(&at(300, 500)) || acc.contains(&at(300, 700)),
        "{acc:?}"
    );
    assert_eq!(rules_of(&t, &i, &r).len(), 0, "{:?}", r.routes);
}

#[test]
fn the_repair_keeps_the_chosen_point_and_the_via_of_the_preferred_one_is_gone() {
    // Net 7 takes its point on row 700. Net 2 runs along row 300, within the spacing of the
    // pad of the preferred point of net 7 on row 500 that is not used. The repair counts the
    // violations of the routes it starts from as the check of the result does: the pad of
    // the point that is not used is no shape of the result.
    let nets = vec![
        pin_net(
            7,
            vec![
                (pad_at(300, 500), vec![pad_at(300, 700)]),
                (pad_at(1500, 700), Vec::new()),
            ],
        ),
        pin_net(
            2,
            vec![
                (pad_at(100, 300), Vec::new()),
                (pad_at(500, 300), Vec::new()),
            ],
        ),
    ];
    let i = input7(1, nets);
    let t = tech7(|r| {
        r[2].spacing.push(sc_db::library::Spacing {
            min: 150,
            rule: sc_db::library::SpacingRule::Plain,
        });
    });
    let e = access_store(&t, &i);
    let free = DetailedOptions {
        short_cost: 0,
        spacing_cost: 0,
        gap_cost: 0,
        ..options()
    };
    let first = pass(&i, &e, &free);
    assert_eq!(access_vias(&first.routes[0]), [at(300, 700), at(1500, 700)]);
    let expect = rules_of(&t, &i, &first).len() as u64;
    let rep = pass(
        &i,
        &e,
        &DetailedOptions {
            iterations: 1,
            ..free
        },
    );
    assert_eq!(
        rep.repair.iterations[0].violations,
        expect,
        "{:?} {:?} {:?}",
        rep.repair,
        first.routes,
        rules_of(&t, &i, &first)
    );
    // The point it took stays: the repair never moves it.
    assert_eq!(access_vias(&rep.routes[0]), [at(300, 700), at(1500, 700)]);
}

/// A blockage on `m1` over the point `(x, y)`: it shorts with a pad there.
fn pad_block(x: i32, y: i32) -> Shape {
    Shape {
        layer: 2,
        owner: Owner::Blockage(0),
        rect: rect(x - 50, y - 60, x + 50, y + 60),
        class: Class::Fixed,
    }
}

/// Prices that leave the first pass at the preferred point whatever it meets, and a repair that
/// may choose the points again.
fn repairing(access: bool, iterations: u32) -> DetailedOptions {
    DetailedOptions {
        short_cost: 0,
        spacing_cost: 0,
        gap_cost: 0,
        // A point other than the preferred one costs 10 pitches, so the first pass keeps the
        // preferred points and the repair moves a pin only when the price of the violation at
        // its via has grown past that.
        access_cost: 10,
        repair_access: access,
        ..cheap(iterations)
    }
}

fn moved_pins(r: &DetailedResult) -> u64 {
    r.repair.iterations.iter().map(|x| x.moved).sum()
}

#[test]
fn a_ripped_net_moves_its_pin_to_another_point_when_the_old_one_is_blocked() {
    // A blockage lies over the preferred point of the pin of net 7. The first search keeps that
    // point (no mark is priced in it), so the pad shorts with the blockage; the queue of the first
    // pass rips the net and offers the pin's set again: it ends at the point on row 900 and the
    // old via is gone.
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 500), vec![pad_at(300, 900)]),
            (pad_at(1500, 500), Vec::new()),
        ],
    )];
    let i = input7(1, nets);
    let t = tech7(|_| {});
    let e = access_store_with(&t, &i, vec![pad_block(300, 500)]);
    // One point per pin: the short stays, in the first pass and in the repair.
    let one = |n| DetailedOptions {
        access_points: false,
        ..repairing(false, n)
    };
    let fixed = pass(&i, &e, &one(8));
    let last = fixed.repair.iterations.last().unwrap();
    assert!(last.violations > 0, "{:?}", fixed.repair);
    assert_eq!(access_vias(&fixed.routes[0]), [at(300, 500), at(1500, 500)]);
    assert_eq!(moved_pins(&fixed), 0);
    // The set offered: the queue of the first pass moves the pin (the net owns the short, the
    // search ends at the other point), the engine of the queue holds no via at the old point (a
    // short with the blockage would be left), and the net is joined. There is nothing left for
    // the repair.
    let first = pass(&i, &e, &repairing(true, 0));
    assert_eq!(first.opens, Vec::<u32>::new());
    assert_eq!(access_vias(&first.routes[0]), [at(300, 900), at(1500, 500)]);
    assert_eq!(rules_with(&t, &i, &first, vec![pad_block(300, 500)]), []);
    let r = pass(&i, &e, &repairing(true, 8));
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(access_vias(&r.routes[0]), [at(300, 900), at(1500, 500)]);
    assert_eq!(rules_with(&t, &i, &r, vec![pad_block(300, 500)]), []);
}

#[test]
fn an_alternate_point_off_the_tracks_is_reachable_in_the_repair() {
    // As above, with the other point of the pin off every track of `m1` and `m2` (310, 930). It
    // has lines of its own in the graph, so the repair moves the pin there although the point
    // it was at is a crossing, and the route leaves it along its own row.
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 500), vec![pad_at(310, 930)]),
            (pad_at(1500, 500), Vec::new()),
        ],
    )];
    let i = input7(1, nets);
    let t = tech7(|_| {});
    let e = access_store_with(&t, &i, vec![pad_block(300, 500)]);
    let r = pass(&i, &e, &repairing(true, 8));
    assert_eq!(r.opens, Vec::<u32>::new());
    let last = r.repair.iterations.last().unwrap();
    assert_eq!(last.violations, 0, "{:?}", r.repair);
    assert_eq!(access_vias(&r.routes[0]), [at(310, 930), at(1500, 500)]);
    assert_eq!(rules_with(&t, &i, &r, vec![pad_block(300, 500)]), []);
}

#[test]
fn a_pin_that_is_not_ripped_keeps_its_point() {
    // Net 9 has a set at each pin and no violation near it: the repair never touches it.
    let nets = vec![
        pin_net(
            7,
            vec![
                (pad_at(300, 500), vec![pad_at(300, 900)]),
                (pad_at(1500, 500), Vec::new()),
            ],
        ),
        pin_net(
            9,
            vec![
                (pad_at(300, 3300), vec![pad_at(300, 3500)]),
                (pad_at(1500, 3300), vec![pad_at(1500, 3500)]),
            ],
        ),
    ];
    let i = input7(2, nets);
    let t = tech7(|_| {});
    let e = access_store_with(&t, &i, vec![pad_block(300, 500)]);
    let first = pass(&i, &e, &repairing(true, 0));
    let r = pass(&i, &e, &repairing(true, 8));
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(access_vias(&r.routes[0]), [at(300, 900), at(1500, 500)]);
    assert_eq!(access_vias(&r.routes[1]), access_vias(&first.routes[1]));
    assert_eq!(r.routes[1], first.routes[1]);
    // The pin of net 7 moved in the first pass; the repair moves none.
    assert_eq!(access_vias(&first.routes[0]), [at(300, 900), at(1500, 500)]);
    assert_eq!(moved_pins(&r), 0);
}

/// 100 nets as in `scatter_points`, with a fixed shape over the first pin of each.
fn scatter_blocked() -> (DetailedInput, Store) {
    let (i, t) = scatter_points();
    let block: Vec<Shape> = i
        .nets
        .iter()
        .map(|n| Shape {
            // A fixed shape of an unconnected pin: the first pass prices it as a short, a
            // blockage would be blocked there and the first pass would keep off it.
            owner: Owner::Pin(0, 0),
            ..pad_block(n.terminals[0].at.x, n.terminals[0].at.y)
        })
        .collect();
    let e = access_store_with(&t, &i, block);
    (i, e)
}

#[test]
fn the_pins_the_repair_moves_are_the_same_at_any_thread_count() {
    let (i, e) = scatter_blocked();
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        ..repairing(true, 6)
    };
    let at = |threads| {
        sc_kernel::run_at(threads, || {
            let x = pass(&i, &e, &o);
            let moved = moved_pins(&x);
            (x.routes, x.opens, moved, x.repair.iterations)
        })
        .unwrap()
    };
    let one = at(1);
    assert!(one.2 > 0, "pins moved: {}", one.2);
    assert_eq!(one.1, Vec::<u32>::new(), "open nets");
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}

#[test]
fn a_net_whose_only_metal_in_the_window_is_an_access_via_keeps_it() {
    // A net of one pin has no wire and nothing to connect: its via is ripped with the net and
    // added back, whatever violation it owns.
    let nets = vec![pin_net(7, vec![(pad_at(300, 500), vec![pad_at(300, 900)])])];
    let i = input7(1, nets);
    let t = tech7(|_| {});
    let e = access_store_with(&t, &i, vec![pad_block(300, 500)]);
    let r = pass(&i, &e, &repairing(true, 4));
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(access_vias(&r.routes[0]), [at(300, 500)]);
    assert_eq!(moved_pins(&r), 0);
    assert!(r.repair.iterations.last().unwrap().violations > 0);
}

#[test]
fn a_point_whose_via_breaks_a_rule_is_not_taken_by_the_repair() {
    // The preferred point of the pin is blocked (a short) and its other point has a fixed shape
    // 30 DBU from where the pad would be, under the spacing of `m1`: the check of the via in the
    // repair bans the point, so the pin stays where it is.
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 500), vec![pad_at(300, 900)]),
            (pad_at(1500, 500), Vec::new()),
        ],
    )];
    let i = input7(1, nets);
    let t = tech7(|r| {
        r[2].spacing.push(sc_db::library::Spacing {
            min: 100,
            rule: sc_db::library::SpacingRule::Plain,
        });
    });
    let near = Shape {
        layer: 2,
        owner: Owner::Blockage(1),
        rect: rect(300, 980, 500, 1080),
        class: Class::Fixed,
    };
    // Two shorts at the preferred point, so that a move to the other point (one spacing
    // violation) would leave fewer violations: only the check of the via keeps the pin.
    let under = Shape {
        layer: 0,
        owner: Owner::Blockage(2),
        rect: rect(250, 440, 350, 560),
        class: Class::Fixed,
    };
    let e = access_store_with(&t, &i, vec![pad_block(300, 500), under, near]);
    let r = pass(&i, &e, &repairing(true, 8));
    assert_eq!(moved_pins(&r), 0, "{:?}", r.repair);
    assert_eq!(access_vias(&r.routes[0]), [at(300, 500), at(1500, 500)]);
}

#[test]
fn the_rows_that_rip_every_net_are_the_same_at_any_thread_count() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        wrong_way_factor: 3,
        ..cheap(4)
    };
    let at = |threads| {
        sc_kernel::run_at(threads, || {
            let x = pass(&i, &e, &o);
            (x.routes, x.opens, x.repair.iterations)
        })
        .unwrap()
    };
    let one = at(1);
    // Rows 1 and 2 rip every net of every clip, the next two the nets with a violation.
    let modes: Vec<_> = one.2.iter().map(|x| x.mode).collect();
    assert_eq!(
        modes,
        [
            None,
            Some(RipUp::All),
            Some(RipUp::All),
            Some(RipUp::Drc),
            Some(RipUp::Drc)
        ]
    );
    assert!(
        one.2[1].windows > 1 && one.2[1].ripped > 0,
        "{:?}",
        one.2[1]
    );
    assert_eq!(one.1, Vec::<u32>::new());
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}

#[test]
fn the_repair_returns_the_best_state_and_the_routes_have_what_it_counts() {
    // The pin of net 1 lies under a blockage: no route clears it, so the rows keep rerouting.
    // What the repair returns is the best state of the run, never a later and worse one.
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
    let least = rep.iterations.iter().map(|x| x.violations).min().unwrap();
    assert!(least > 0);
    assert_eq!(rep.iterations[rep.best as usize].violations, least);
    assert_eq!(rules_with(&t, &i, &r, vec![block]).len() as u64, least);
    assert_eq!(r.opens, Vec::<u32>::new());
}

#[test]
fn the_clips_of_the_rows_give_no_open_and_are_the_same_at_any_thread_count() {
    // Most nets of a clip keep their metal in the engine and are ripped only when a route of them
    // is written back: ripping them all (`rip_edit` selecting every deferred plan) drops the metal
    // of the nets nothing named and opens them.
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let base = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        wrong_way_factor: 3,
        ..cheap(6)
    };
    let ran: u64 = pass(&i, &e, &base)
        .repair
        .iterations
        .iter()
        .filter(|x| x.mode == Some(RipUp::Drc))
        .map(|x| x.ripped)
        .sum();
    assert!(ran > 0, "a row that rips the owners ran");
    let at = |threads| {
        sc_kernel::run_at(threads, || {
            let x = pass(&i, &e, &base);
            (x.routes, x.opens, x.repair.iterations)
        })
        .unwrap()
    };
    let one = at(1);
    assert_eq!(one.1, Vec::<u32>::new());
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}

#[test]
fn the_repair_ends_after_the_last_row_it_is_given_and_a_clean_state_ends_it_earlier() {
    // The pin of net 1 lies under a blockage: no route clears it, the repair goes on to the last
    // row of the table that runs.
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
    for last in [4u32, 17] {
        let rep = pass(&i, &e, &cheap(last)).repair;
        assert_eq!(rep.stop, RepairStop::Iterations, "{rep:?}");
        assert_eq!(rep.stop_iteration, last, "{rep:?}");
        assert_eq!(rep.iterations.len() as u32, last + 1, "{rep:?}");
        assert_eq!(
            rep.iterations[last as usize].mode,
            Some(TABLE[last as usize].mode)
        );
    }
    // Row 17 is the first row after the first block that rips every net.
    assert_eq!(TABLE[17].mode, RipUp::All);
    // A repair with no violation to start with runs no row.
    let clean = pass(
        &input(1, vec![net(1, vec![term(100, 500, 0), term(1900, 500, 0)])]),
        &store_of(tech(|_| {}), Vec::new()),
        &cheap(30),
    )
    .repair;
    assert_eq!(clean.stop, RepairStop::Clean);
    assert_eq!(clean.iterations.len(), 1);
}

#[test]
fn a_via_dropped_onto_a_small_planar_pin_gets_a_stub_for_the_minimum_area() {
    // The pin of an I/O port on `m2`, 40 by 40, and a second terminal on `m3` above it: the path
    // leaves the pin by a via at once, so the pin and the pad of the via are all the metal of
    // `m2`, under the rule.
    let i = input(1, vec![net(1, vec![term(900, 500, 1), term(1900, 500, 2)])]);
    let t = tech(|r| r[2].area_um2 = Some(120_000.0 / 1e6));
    let pin = Shape {
        layer: 2,
        owner: Owner::Net(1),
        rect: rect(880, 480, 920, 520),
        class: Class::Fixed,
    };
    let e = store_of(t.clone(), vec![pin]);
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    let bad = rules_with(&t, &i, &r, vec![pin]);
    assert!(
        !bad.iter().any(|v| v.0 == Rule::MinArea),
        "{bad:?} {:?}",
        r.routes[0]
    );
}

#[test]
fn the_counters_of_the_first_pass_count_its_searches_and_graph() {
    // One window of 3 layers, 10 tracks of each by 12 coordinates: the straight route of 9 steps
    // pops 10 states, and its box is the whole window.
    let i = input(1, vec![net(7, vec![term(100, 500, 0), term(1900, 500, 0)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    let c = &r.first;
    assert_eq!((c.searches, c.pops, c.pushes), (1, 10, 23));
    assert_eq!(c.searches, r.stats.searches);
    assert_eq!(c.pops, r.stats.pops);
    assert_eq!(c.pops_per_search.count(), 1);
    assert_eq!((c.pops_per_search.sum(), c.pops_per_search.max()), (10, 10));
    assert_eq!((c.box_states.sum(), c.box_permille.max()), (360, 1000));
    assert_eq!(c.windows, 1);
    assert_eq!(
        (c.nodes.sum, c.track_nodes.sum, c.line_nodes.sum),
        (360, 360, 0)
    );
    assert_eq!((c.states.sum, c.states.max), (360, 360));
    // The marks hold 5 words per node and 6 with the line ends; the records 16 bytes per state.
    assert_eq!(c.marks_bytes.max, 360 * 11 * 4);
    assert_eq!(c.record_bytes.max, 360 * 16);
    assert_eq!((c.refused, c.refused_same), (0, 0));
    assert_eq!(r.repair.search.windows, 0);
}

#[test]
fn a_pin_off_the_tracks_adds_nodes_on_a_line_made_for_it() {
    let i = input(1, vec![net(7, vec![term(300, 550, 0), term(1500, 500, 0)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    let c = &r.first;
    // The row 550 is a line on each layer it crosses: 12 nodes beside the 370 of the tracks.
    assert_eq!(
        (c.nodes.sum, c.track_nodes.sum, c.line_nodes.sum),
        (382, 370, 12)
    );
}

#[test]
fn the_repair_counts_its_clips_and_the_ones_it_refused() {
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
    let e = store_of(tech(|_| {}), vec![block]);
    let r = pass(&i, &e, &cheap(30));
    let rep = &r.repair;
    let kept: u64 = rep.iterations.iter().map(|x| x.refused).sum();
    let c = &rep.search;
    assert_eq!(c.refused, kept);
    // One violation is left that no route clears (the shape blocks the pin), so from row 3 on the
    // flows of a few violations run: the guides, then the stubborn clips (the five boxes of the
    // marker with nine pairs of costs each), then nothing until the costs of the row change.
    let flows: Vec<(&str, u64)> = rep.iterations[..12]
        .iter()
        .map(|x| (x.flow, x.windows))
        .collect();
    assert_eq!(
        flows,
        [
            ("", 0),
            ("optimization", 1),
            ("optimization", 1),
            ("guides tiles", 0),
            ("stubborn tiles", 45),
            ("skip", 0),
            ("skip", 0),
            ("skip", 0),
            ("skip", 0),
            ("skip", 0),
            ("guides tiles", 0),
            ("stubborn tiles", 45),
        ]
    );
    // Only one of the 45 clips of a worker is written back, each ends no worse than it started.
    assert_eq!((c.refused, c.refused_same), (0, 0));
    assert!(c.windows >= 30, "{}", c.windows);
    assert!(
        c.searches >= c.windows,
        "a net is searched in each clip: {}",
        c.searches
    );
    assert_eq!(kept, 0);
    assert!(c.refused_pops <= c.pops && c.refused_busy_ns <= c.busy_ns);
}

#[test]
fn the_flows_of_few_violations_run_clips_and_are_the_same_at_any_thread_count() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        wrong_way_factor: 3,
        ..cheap(12)
    };
    let at = |threads| {
        sc_kernel::run_at(threads, || {
            let x = pass(&i, &e, &o);
            (x.routes, x.opens, x.repair.iterations)
        })
        .unwrap()
    };
    let one = at(1);
    let flows: Vec<(&str, u64)> = one.2.iter().map(|x| (x.flow, x.windows)).collect();
    // Under 100 violations: the guides run, then the stubborn clips (up to five boxes with nine
    // pairs of costs per cluster); both run clips.
    let names: Vec<&str> = flows.iter().map(|f| f.0).collect();
    let guides = names
        .iter()
        .position(|&n| n == "guides tiles")
        .expect("a guides flow");
    let stubborn = names
        .iter()
        .position(|&n| n == "stubborn tiles")
        .expect("a stubborn flow");
    assert!(guides < stubborn, "{names:?}");
    assert!(flows[guides].1 > 0 && flows[stubborn].1 > 0, "{flows:?}");
    // The state machine of the reference: the flows of few violations run only at 100 violations or
    // fewer, a flow that runs clips has windows, a skipped iteration has none, and the guides flow
    // finds a clip for every violation of a net that has a guide, so while a violation is left it
    // never ends with no clip.
    for (k, it) in one.2.iter().enumerate().skip(1) {
        let before = one.2[k - 1].violations;
        match it.flow {
            "guides tiles" | "stubborn tiles" => {
                assert!(before <= 100, "iteration {k} ran {} at {before}", it.flow);
                assert!(it.windows > 0, "iteration {k} ran {} with no clip", it.flow);
            }
            "skip" => assert_eq!((before <= 100, it.windows), (true, 0), "iteration {k}"),
            "optimization" => assert!(it.windows > 0 || before == 0, "iteration {k}"),
            other => panic!("iteration {k}: unknown flow {other:?}"),
        }
    }
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}

/// What a run gives that a run resumed at a row must give again: the routes, the opens, the stop,
/// the best row and the counts of every iteration.
type Outcome = (Vec<RoutedNet>, Vec<u32>, RepairStop, u32, Vec<RepairIter>);

fn outcome(r: DetailedResult) -> Outcome {
    (
        r.routes,
        r.opens,
        r.repair.stop,
        r.repair.best,
        r.repair.iterations,
    )
}

/// A run that saves the state after every row: its outcome and the file of each row.
fn saving(
    i: &DetailedInput,
    e: &Store,
    o: &DetailedOptions,
    threads: usize,
) -> (Outcome, Vec<(u32, Vec<u8>)>) {
    sc_kernel::run_at(threads, || {
        let mut files: Vec<(u32, Vec<u8>)> = Vec::new();
        let mut save = |row: u32, bytes: &[u8]| {
            files.push((row, bytes.to_vec()));
            Ok(())
        };
        let mut io = RowIo {
            save: Some(&mut save),
            ..RowIo::default()
        };
        let r = route_rows(
            i,
            e.clone(),
            o,
            &Job::default(),
            &Live::none(),
            &crate::common::units(3),
            &mut |_| {},
            &mut io,
        )
        .unwrap();
        (outcome(r), files)
    })
    .unwrap()
}

/// A run that goes on at `start_row` from `file`, with the rows it reports.
fn resumed(
    i: &DetailedInput,
    e: &Store,
    o: &DetailedOptions,
    file: &[u8],
    start_row: u32,
    threads: usize,
) -> Result<(Outcome, Vec<u32>), sc_api::diag::Diagnostic> {
    sc_kernel::run_at(threads, || {
        let mut rows: Vec<u32> = Vec::new();
        let mut io = RowIo {
            resume: Some(file),
            start_row,
            ..RowIo::default()
        };
        let r = route_rows(
            i,
            e.clone(),
            o,
            &Job::default(),
            &Live::none(),
            &crate::common::units(3),
            &mut |d| rows.push(d.row),
            &mut io,
        )?;
        Ok((outcome(r), rows))
    })
    .unwrap()
}

/// A run resumed after each row in `after` equals the run that saved the file: the routes, the
/// stop, and the counts of every row after it, at one and at sixteen threads.
fn resume_equals(i: &DetailedInput, e: &Store, o: &DetailedOptions, after: &[u32]) {
    let (full, files) = saving(i, e, o, 1);
    let rows = full.4.len() as u32 - 1;
    assert!(rows >= 3, "rows: {rows}");
    assert_eq!(
        files.iter().map(|f| f.0).collect::<Vec<_>>(),
        (1..=rows).collect::<Vec<_>>(),
        "a file after every row"
    );
    assert_eq!(saving(i, e, o, 16).0, full, "saving at 16 threads");
    for &k in after {
        let file = &files[k as usize - 1].1;
        for threads in [1, 16] {
            let (got, seen) = resumed(i, e, o, file, k + 1, threads).unwrap();
            assert_eq!(seen[0], k, "the state at the start is row {k}");
            assert_eq!(
                seen[1..].to_vec(),
                (k + 1..=rows).collect::<Vec<_>>(),
                "rows run after {k}"
            );
            assert_eq!(
                got.0, full.0,
                "routes, resumed after {k} at {threads} threads"
            );
            assert_eq!(got.1, full.1, "opens, after {k}");
            assert_eq!((got.2, got.3), (full.2, full.3), "stop and best, after {k}");
            let violations = |x: &Outcome| x.4.iter().map(|r| r.violations).collect::<Vec<_>>();
            assert_eq!(violations(&got), violations(&full), "violations, after {k}");
            assert_eq!(
                got.4[k as usize + 1..],
                full.4[k as usize + 1..],
                "counts of the rows after {k} at {threads} threads"
            );
        }
    }
}

#[test]
fn a_run_resumed_at_a_row_equals_the_run_that_saved_it() {
    let (i, t) = scatter();
    let e = store_of(t, Vec::new());
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        wrong_way_factor: 3,
        ..cheap(8)
    };
    resume_equals(&i, &e, &o, &[2, 6]);
}

#[test]
fn a_run_resumed_after_the_repair_moved_pins_equals_the_run_that_saved_it() {
    let (i, e) = scatter_blocked();
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        ..repairing(true, 6)
    };
    assert!(moved_pins(&pass(&i, &e, &o)) > 0);
    resume_equals(&i, &e, &o, &[1, 2]);
}

#[test]
fn a_run_resumed_in_the_flows_of_few_violations_equals_the_run_that_saved_it() {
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
    let e = store_of(tech(|_| {}), vec![block]);
    resume_equals(&i, &e, &cheap(30), &[2, 3, 4, 6, 10]);
}

#[test]
fn saved_rows_that_do_not_fit_are_refused_with_their_cause() {
    let (i, t) = scatter();
    let e = store_of(t, Vec::new());
    let o = DetailedOptions {
        window_cost: 30,
        window_min: 1,
        ..cheap(6)
    };
    let (_, files) = saving(&i, &e, &o, 1);
    let file = &files[2].1;
    let refused = |bytes: &[u8], start: u32| {
        let err = resumed(&i, &e, &o, bytes, start, 1).unwrap_err();
        assert_eq!(err.code().as_str(), "RTE0043");
        err.message.clone()
    };
    // Another row than the one before the start.
    assert!(refused(file, 5).contains("holds row 3"));
    assert!(refused(file, 0).contains("start at row 0"));
    // Not a file of saved rows, cut off, damaged, another version.
    assert!(refused(b"nothing", 4).contains("no file of saved rows"));
    assert!(refused(&file[..5], 4).contains("damaged"));
    assert!(refused(&file[..file.len() / 2], 4).contains("damaged"));
    let mut other = file.clone();
    other[4] = 9;
    assert!(refused(&other, 4).contains("version 9"));
    // Another design.
    let j = input(1, vec![net(7, vec![term(300, 500, 0), term(900, 500, 0)])]);
    let err = resumed(&j, &e, &o, file, 4, 1).unwrap_err();
    assert_eq!(err.code().as_str(), "RTE0043");
    assert!(err.message.contains("nets"), "{}", err.message);
    // With the repair off there is nothing to resume.
    let off = DetailedOptions { iterations: 0, ..o };
    let err = resumed(&i, &e, &off, file, 4, 1).unwrap_err();
    assert!(err.message.contains("repair is off"), "{}", err.message);
}
