//! Detailed routing on hand-made technologies: connections, costs, clips and threads.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_possible_wrap,
    reason = "small numbers in test code"
)]

use craft_api::live::Live;
use craft_core::geom::{Point, Rect};
use craft_db::library::{Direction, Enclosure, Layer, LayerKind, LayerRules};
use craft_kernel::Job;
use sc_drc::shape::rect;
use sc_drc::{Class, Engine, Owner, Partition, Rule, Scope, Shape, Store, Tech};
use sc_route::access::{AccessVia, Piece};
use sc_route::detailed::repair::{RepairIter, RepairStop};
use sc_route::detailed::stall::StallRule;
use sc_route::detailed::strategy::{RipUp, TABLE};
use sc_route::detailed::{
    DetailedInput, DetailedLayer, DetailedNet, DetailedOptions, DetailedResult, RoutedNet,
    RoutedWire, Terminal, route, route_rows, route_with, saved::RowIo,
};

/// `m1` (horizontal), `m2` (vertical) and `m3` (horizontal) with cuts between, width 100, 1000 DBU
/// per micron, library indexes 0 to 4.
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

pub(crate) fn options() -> DetailedOptions {
    DetailedOptions {
        outside_guide: 1,
        wrong_way_factor: 0,
        access_points: true,
        access_cost: 0,
        repair_access: true,
        stall: sc_route::detailed::stall::StallRule::OFF,
        iterations: 0,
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
        pin_metal: Vec::new(),
        wires: Vec::new(),
        vias: Vec::new(),
        class: sc_route::detailed::NetClass::default(),
        via_only: Vec::new(),
    }
}

/// A store of `fixed`.
pub(crate) fn store_of(t: Tech, fixed: Vec<Shape>) -> Store {
    Store::build(t, fixed, Scope::Routed).unwrap()
}

fn pass(i: &DetailedInput, e: &Store, o: &DetailedOptions) -> DetailedResult {
    let r = route(
        i,
        e.clone(),
        o,
        &Job::default(),
        &Live::none(),
        &crate::common::units(3),
    )
    .unwrap();
    crate::loops::assert_loop_free(i, e.tech(), &r);
    r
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
                mask: None,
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
                    mask: None,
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
        mask: None,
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
fn a_net_along_its_guide_over_four_gcells_is_one_straight_wire() {
    // Two windows, one net along a guide on `m1` over all columns.
    let mut n = net(1, vec![term(100, 500, 0), term(7900, 500, 0)]);
    n.wires.push((0, 0, 0, 3));
    let i = input(4, vec![n]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert!(joined(&i, &r, 0), "{:?}", r.routes[0]);
    // The window with the earlier colour chose the track of the pins: one straight line.
    assert_eq!(r.routes[0].vias, []);
    assert_eq!(length(&r.routes[0]), 7800);
}

#[test]
fn a_net_with_pins_off_the_tracks_is_joined_across_gcells_without_wrong_way_steps() {
    // `m1` has no wrong-way steps (factor 0). Both pins are on the row 520, which is no track; the
    // crossing between the windows is on a track, and each window joins its pin to it.
    let mut n = net(1, vec![term(100, 520, 0), term(7900, 520, 0)]);
    n.wires.push((0, 0, 0, 3));
    let i = input(4, vec![n]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert!(joined(&i, &r, 0), "{:?}", r.routes[0]);
}

#[test]
fn a_net_through_gcells_with_no_pin_in_them_stays_connected() {
    // Bends in the middle, and a window of its own for each GCell.
    let mut n = net(1, vec![term(100, 500, 0), term(5900, 5500, 0)]);
    n.wires.push((0, 0, 0, 1));
    n.wires.push((1, 1, 0, 2));
    n.wires.push((0, 2, 1, 2));
    n.vias.push((0, 1, 0));
    n.vias.push((0, 1, 2));
    let i = input(3, vec![n]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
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
        wrong_way_factor: 3,
        ..options()
    };
    let at = |threads| {
        craft_kernel::run_at(threads, || {
            let x = pass(&i, &e, &o);
            (x.routes, x.opens)
        })
        .unwrap()
    };
    let one = at(1);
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
fn a_short_segment_grows_to_the_minimum_area() {
    // Up to `m2` and back: the piece of `m2` is what is left between the two vias.
    let i = input(1, vec![net(1, vec![term(900, 500, 0), term(900, 900, 0)])]);
    let area = 100 * 1200;
    let t = tech(|r| r[2].area_um2 = Some(f64::from(area) / 1e6));
    let e = store_of(t.clone(), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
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

/// Options whose row 0 prices a short at one pitch, so that it leaves shorts, and a repair
/// whose prices grow eightfold per iteration.
pub(crate) fn cheap(iterations: u32) -> DetailedOptions {
    DetailedOptions {
        iterations,
        ..options()
    }
}

#[test]
fn the_repair_lowers_the_violations_row_0_left_and_counts_what_an_engine_counts() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let o = |n| DetailedOptions { ..cheap(n) };
    let first = pass(&i, &e, &o(0));
    let left = rules_of(&t, &i, &first);
    assert!(left.iter().any(|x| x.0 == Rule::Short), "{}", left.len());
    assert_eq!(first.repair.stop, RepairStop::Iterations);
    assert_eq!(first.repair.iterations.len(), 1);
    let r = pass(&i, &e, &o(3));
    assert_eq!(r.opens, Vec::<u32>::new());
    let after = rules_of(&t, &i, &r);
    assert!(
        after.len() < left.len(),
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
        mask: None,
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

/// A pin under a blockage, so that every row leaves violations, and the options that stop on any
/// stall: the floor 1 and a share of 1, which a best count above 0 never reaches.
fn stuck() -> (DetailedInput, Tech, Store, Shape, DetailedOptions) {
    let block = Shape {
        layer: 0,
        owner: Owner::Blockage(0),
        rect: rect(1750, 450, 1950, 550),
        class: Class::Fixed,
        mask: None,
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
    let o = DetailedOptions {
        stall: StallRule {
            violations: 1,
            share: 1.0,
        },
        ..cheap(40)
    };
    (i, t, e, block, o)
}

#[test]
fn a_stalled_repair_stops_at_the_end_of_a_block_and_keeps_its_best_state() {
    let (i, t, e, block, o) = stuck();
    let r = pass(&i, &e, &o);
    let rep = &r.repair;
    assert_eq!(rep.stop, RepairStop::Stall, "{rep:?}");
    let s = rep.stall.expect("the figures of the stall");
    assert_eq!(s.row, 24);
    assert_eq!(rep.stop_iteration, 24);
    assert_eq!(rep.iterations.len(), 25, "rows 0 to 24 ran and no more");
    let counts: Vec<u64> = rep.iterations.iter().map(|x| x.violations).collect();
    assert_eq!(s.best, *counts.iter().min().unwrap());
    assert_eq!(s.before, *counts[..=16].iter().min().unwrap());
    assert!(s.best > 0);
    // The state kept is the best one, as for every other end.
    assert_eq!(rep.iterations[rep.best as usize].violations, s.best);
    assert_eq!(rules_with(&t, &i, &r, vec![block]).len() as u64, s.best);
    // Off, the same run goes on to its last row.
    let off = DetailedOptions {
        stall: StallRule::OFF,
        ..o
    };
    let all = pass(&i, &e, &off);
    assert_eq!(all.repair.stop, RepairStop::Iterations);
    assert_eq!(all.repair.iterations.len(), 41);
    assert_eq!(all.repair.stall, None);
}

#[test]
fn a_run_resumed_at_the_end_of_a_block_stops_where_the_run_that_saved_it_stopped() {
    let (i, _, e, _, o) = stuck();
    let (full, files) = saving(&i, &e, &o, 1);
    assert_eq!(full.2, RepairStop::Stall);
    assert_eq!(files.len(), 25, "a file after each of the rows 0 to 24");
    let violations = |x: &Outcome| x.4.iter().map(|r| r.violations).collect::<Vec<_>>();
    // From the file of row 24 no row runs; from an earlier file the rows run up to row 24.
    for (k, rows_run) in [(24u32, 0usize), (22, 2)] {
        let (got, seen) = resumed(&i, &e, &o, &files[k as usize].1, k + 1, 1).unwrap();
        assert_eq!(seen.len(), 1 + rows_run, "rows reported, after {k}");
        assert_eq!((got.2, got.3), (full.2, full.3), "stop and best, after {k}");
        assert_eq!(got.0, full.0, "routes, after {k}");
        assert_eq!(violations(&got), violations(&full), "violations, after {k}");
    }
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
        r[0].spacing.push(craft_db::library::Spacing {
            min: 150,
            rule: craft_db::library::SpacingRule::Plain,
        });
    });
    (i, t)
}

#[test]
fn the_repair_is_the_same_at_any_thread_count() {
    let (mut i, t) = scatter();
    for (k, n) in i.nets.iter_mut().enumerate() {
        n.class.clock = k % 3 == 0;
        n.class.ndr = k % 5 == 0;
    }
    let e = store_of(t.clone(), Vec::new());
    let o = DetailedOptions {
        wrong_way_factor: 3,
        ..cheap(6)
    };
    let at = |threads| {
        craft_kernel::run_at(threads, || {
            let x = pass(&i, &e, &o);
            // The byte counters follow the pooled memory of a thread and are not compared.
            let rows: Vec<_> = x
                .repair
                .row_ctr
                .iter()
                .map(|c| {
                    (
                        (c.searches, c.pops, c.pushes, c.clock, c.ndr),
                        (
                            c.tries.clone(),
                            c.searches_per_route.clone(),
                            c.wide_searches,
                        ),
                        (c.pops_per_search.clone(), c.windows, c.refused),
                    )
                })
                .collect();
            (x.routes, x.opens, x.repair.iterations, rows)
        })
        .unwrap()
    };
    let one = at(1);
    assert!(one.2.len() > 2, "{:?}", one.2);
    assert_eq!(one.3.len(), one.2.len());
    assert!(one.3.iter().any(|c| c.1.0.count() > 0 && c.1.1.count() > 0));
    assert!(one.3.iter().any(|c| c.0.3.pops > 0 && c.0.4.pops > 0));
    assert!(one.3.iter().all(|c| c.0.3.pops + c.0.4.pops <= 2 * c.0.1));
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
    // The rows run to the end of the table: the best routes are row 0 with the nets that
    // changed up to the best round replaced.
    let o = DetailedOptions { ..cheap(20) };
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
fn a_net_is_routed_again_up_to_the_limit_of_its_row_and_the_best_state_is_never_worse_than_row_0() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let base = cheap;
    let r = pass(&i, &e, &base(8));
    // The counts the repair reports are those of an engine of its routes.
    assert_eq!(
        r.repair.iterations[r.repair.best as usize].violations,
        rules_of(&t, &i, &r).len() as u64
    );
    // No net is routed more often in a clip than the row allows.
    for it in &r.repair.iterations[1..] {
        let limit = TABLE[it.iteration as usize].maze_end_iter;
        assert!(
            it.most_tries <= limit,
            "row {}: a net was routed {} times of {limit}",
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
    assert!(most > 1, "the queue routes a net again: {most}");
    // The repair keeps its best state, which is at most row 0.
    let first = rules_of(&t, &i, &pass(&i, &e, &base(0))).len() as u64;
    let best = r.repair.iterations[r.repair.best as usize].violations;
    assert!(best <= first, "{best} of {first}");
}

#[test]
fn each_iteration_is_handed_over_when_it_ends_with_the_counts_of_the_report() {
    let (i, t) = scatter();
    let e = store_of(t, Vec::new());
    let o = DetailedOptions { ..cheap(8) };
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
            r[l].spacing.push(craft_db::library::Spacing {
                min: 100,
                rule: craft_db::library::SpacingRule::Plain,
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
        wrong_way_factor: 12,
        access_points: true,
        access_cost: 0,
        repair_access: true,
        ..options()
    }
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

#[test]
fn row_0_routes_the_scatter_without_an_open_net() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let r = pass(&i, &e, &cheap(0));
    assert_eq!(r.opens, Vec::<u32>::new());
    let n = rules_of(&t, &i, &r).len();
    assert!(n < 700, "row 0 leaves {n} violations");
}

#[test]
fn row_0_is_the_same_at_any_thread_count() {
    let (i, t) = scatter();
    let e = store_of(t, Vec::new());
    let o = DetailedOptions {
        wrong_way_factor: 3,
        ..cheap(0)
    };
    let at = |threads| {
        craft_kernel::run_at(threads, || {
            let x = pass(&i, &e, &o);
            (x.routes, x.opens)
        })
        .unwrap()
    };
    let one = at(1);
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}

fn end_rule() -> craft_db::library::EolSpacing {
    craft_db::library::EolSpacing {
        space: 100,
        eol_width: 150,
        exact_width: false,
        wrong_dir_space: None,
        opposite_width: None,
        within: 50,
        wrong_dir_within: None,
        same_mask: false,
        end_prl: None,
        end_to_end: Some(craft_db::library::EolEndToEnd {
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
            r[0].spacing.push(craft_db::library::Spacing {
                min: 100,
                rule: craft_db::library::SpacingRule::Plain,
            });
            if on {
                r[0].rect_only = Some(craft_db::library::RectOnly {
                    except_non_core_pins: false,
                });
            }
        })
    };
    let o = DetailedOptions {
        wrong_way_factor: 3,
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
        r[0].width_tables.push(craft_db::library::WidthTable {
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
        r[0].width_tables.push(craft_db::library::WidthTable {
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
        r[0].rect_only = Some(craft_db::library::RectOnly {
            except_non_core_pins: false,
        });
        r[0].wrong_direction_spacing = true;
        r[2].eol_spacing.push(end_rule());
        r[2].rect_only = Some(craft_db::library::RectOnly {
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
        pin_metal: Vec::new(),
        wires: Vec::new(),
        vias: Vec::new(),
        class: sc_route::detailed::NetClass::default(),
        via_only: Vec::new(),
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
                    mask: None,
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
fn two_pins_never_take_points_whose_access_vias_clash() {
    // The cuts of the two points on rows 900 and 1100 in one column are closer than the cut
    // spacing. Each point is clean alone; only one of the two nets may take its point.
    let cut_spacing = |r: &mut [LayerRules]| {
        r[1].spacing.push(craft_db::library::Spacing {
            min: 300,
            rule: craft_db::library::SpacingRule::Cut {
                center_to_center: false,
                same_net: false,
                kind: craft_db::library::CutSpacing::Plain,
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
}

#[test]
fn two_neighbouring_pins_that_clash_on_the_layer_below_take_points_that_do_not() {
    // Spacing 150 on `li`: pads 100 apart clash. Each pin's other point clashes with the
    // preferred point of the other pin, and only the two other points are clean together. A
    // search that bans a point against the via the other pin is at has none left.
    let li_spacing = |r: &mut [LayerRules]| {
        r[0].spacing.push(craft_db::library::Spacing {
            min: 150,
            rule: craft_db::library::SpacingRule::Plain,
        });
    };
    let nets = vec![
        pin_net(
            1,
            vec![
                (pad_at(300, 700), vec![pad_at(500, 900)]),
                (pad_at(1500, 700), Vec::new()),
            ],
        ),
        pin_net(
            2,
            vec![
                (pad_at(300, 900), vec![pad_at(300, 500)]),
                (pad_at(1500, 1500), Vec::new()),
            ],
        ),
    ];
    let i = input7(1, nets);
    let t = tech7(li_spacing);
    let e = access_store(&t, &i);
    let o = DetailedOptions {
        iterations: 8,
        ..options()
    };
    let r = pass(&i, &e, &o);
    assert_eq!(r.opens, Vec::<u32>::new());
    let bad: Vec<_> = rules_of(&t, &i, &r)
        .into_iter()
        .filter(|b| b.1 == 0)
        .collect();
    assert_eq!(bad, [], "li spacing: {:?}", r.routes);
    assert!(
        access_vias(&r.routes[0]).contains(&at(500, 900)),
        "{:?}",
        r.routes
    );
    assert!(
        access_vias(&r.routes[1]).contains(&at(300, 500)),
        "{:?}",
        r.routes
    );
}

#[test]
fn the_second_of_two_neighbouring_pins_takes_a_point_that_does_not_clash_with_the_first() {
    // Spacing 150 on `li`: pads 100 apart clash. Pin 1 keeps its point; the preferred point of
    // pin 2 and its point beside the other point of pin 1 clash with it, its far point does not.
    let li_spacing = |r: &mut [LayerRules]| {
        r[0].spacing.push(craft_db::library::Spacing {
            min: 150,
            rule: craft_db::library::SpacingRule::Plain,
        });
    };
    let nets = vec![
        pin_net(
            1,
            vec![
                (pad_at(300, 700), vec![pad_at(500, 900)]),
                (pad_at(1500, 700), Vec::new()),
            ],
        ),
        pin_net(
            2,
            vec![
                (pad_at(300, 900), vec![pad_at(700, 900)]),
                (pad_at(1500, 1500), Vec::new()),
            ],
        ),
    ];
    let i = input7(1, nets);
    let t = tech7(li_spacing);
    let e = access_store(&t, &i);
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    let bad: Vec<_> = rules_of(&t, &i, &r)
        .into_iter()
        .filter(|b| b.1 == 0)
        .collect();
    assert!(
        r.repair.search.pin_nodes.sum >= 4,
        "{:?}",
        r.repair.search.pin_nodes
    );
    assert_eq!(bad, [], "li spacing: {:?}", r.routes);
}

#[test]
fn a_point_whose_via_meets_the_metal_of_another_net_is_priced_and_never_banned() {
    // Routed metal of another net on `m1` covers the pads of both points of the pin. A search
    // that bans a point against the shapes around it has no point left; the search that prices
    // the conflict takes the cheaper one, the preferred point, and the pin is not left open.
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 500), vec![pad_at(300, 700)]),
            (pad_at(1500, 500), Vec::new()),
        ],
    )];
    let i = input7(1, nets);
    let t = tech7(|r| {
        r[2].spacing.push(craft_db::library::Spacing {
            min: 100,
            rule: craft_db::library::SpacingRule::Plain,
        });
    });
    let metal = Shape {
        layer: 2,
        owner: Owner::Net(9),
        rect: rect(250, 450, 350, 750),
        class: Class::Routed,
        mask: None,
    };
    let e = access_store_with(&t, &i, vec![metal]);
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new(), "{:?}", r.routes);
    assert!(
        access_vias(&r.routes[0]).contains(&at(300, 500)),
        "{:?}",
        r.routes
    );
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
    let o = DetailedOptions { ..cheap(3) };
    let at = |threads| {
        craft_kernel::run_at(threads, || {
            let x = pass(&i, &e, &o);
            (x.routes, x.opens)
        })
        .unwrap()
    };
    let one = at(1);
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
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
    assert!(
        access_vias(&r.routes[0]).contains(&at(370, 650)),
        "{:?}",
        r.routes
    );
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
        r[2].spacing.push(craft_db::library::Spacing {
            min: 150,
            rule: craft_db::library::SpacingRule::Plain,
        });
    });
    let e = access_store(&t, &i);
    let free = DetailedOptions { ..options() };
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
        mask: None,
    }
}

/// Prices that leave row 0 at the preferred point whatever it meets, and a repair that
/// may choose the points again.
fn repairing(access: bool, iterations: u32) -> DetailedOptions {
    DetailedOptions {
        // A point other than the preferred one costs 10 pitches, so row 0 keeps the
        // preferred points and the repair moves a pin only when the price of the violation at
        // its via has grown past that.
        access_cost: 10,
        repair_access: access,
        ..cheap(iterations)
    }
}

fn moved_pins(r: &DetailedResult) -> u64 {
    r.repair.iterations.iter().skip(1).map(|x| x.moved).sum()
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
    // One point per pin: the short stays, in row 0 and in the repair.
    let one = |n| DetailedOptions {
        access_points: false,
        ..repairing(false, n)
    };
    let fixed = pass(&i, &e, &one(8));
    let last = fixed.repair.iterations.last().unwrap();
    assert!(last.violations > 0, "{:?}", fixed.repair);
    assert_eq!(access_vias(&fixed.routes[0]), [at(300, 500), at(1500, 500)]);
    assert_eq!(moved_pins(&fixed), 0);
    // The set offered: the queue of row 0 moves the pin (the net owns the short, the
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
    // The pin of net 7 moved in row 0; the repair moves none.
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
            // A fixed shape of an unconnected pin: row 0 prices it as a short, a
            // blockage would be blocked there and row 0 would keep off it.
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
        ..repairing(true, 6)
    };
    let at = |threads| {
        craft_kernel::run_at(threads, || {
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
fn the_rows_that_rip_every_net_are_the_same_at_any_thread_count() {
    let (i, t) = scatter();
    let e = store_of(t.clone(), Vec::new());
    let o = DetailedOptions {
        wrong_way_factor: 3,
        ..cheap(4)
    };
    let at = |threads| {
        craft_kernel::run_at(threads, || {
            let x = pass(&i, &e, &o);
            (x.routes, x.opens, x.repair.iterations)
        })
        .unwrap()
    };
    let one = at(1);
    // Rows 0 to 2 rip every net of every clip, the next two the nets with a violation.
    let modes: Vec<_> = one.2.iter().map(|x| x.mode).collect();
    assert_eq!(
        modes,
        [
            Some(RipUp::All),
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
        mask: None,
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
        craft_kernel::run_at(threads, || {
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
        mask: None,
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
        mask: None,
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
fn the_counters_of_row_0_count_its_searches_and_graph() {
    // One window of 3 layers, 10 tracks of each by 12 coordinates: the straight route of 9 steps
    // pops 10 states, and its box is the whole window.
    let i = input(1, vec![net(7, vec![term(100, 500, 0), term(1900, 500, 0)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    let c = &r.repair.search;
    assert_eq!((c.searches, c.pops, c.pushes), (1, 10, 23));
    assert_eq!(c.pops_per_search.count(), 1);
    assert_eq!((c.pops_per_search.sum(), c.pops_per_search.max()), (10, 10));
    assert_eq!((c.box_states.sum(), c.box_permille.max()), (360, 1000));
    assert_eq!(c.windows, 1);
    assert_eq!(
        (c.nodes.sum, c.track_nodes.sum, c.line_nodes.sum),
        (360, 360, 0)
    );
    assert_eq!((c.states.sum, c.states.max), (360, 360));
    // The marks hold 4 words per node; the records 16 bytes per state.
    assert_eq!(c.marks_bytes.max, 360 * 4 * 4);
    assert_eq!(c.record_bytes.max, 360 * 16);
    assert_eq!((c.refused, c.refused_same), (0, 0));
}

#[test]
fn the_counters_of_row_0_split_the_searches_by_the_class_of_the_net() {
    use sc_route::detailed::NetClass;
    // Three straight nets of one window, one row each, so each pops the 10 states of the earlier
    // test: a clock net, a net with a non-default rule and a plain one.
    let mut clock = net(1, vec![term(100, 500, 0), term(1900, 500, 0)]);
    clock.class = NetClass {
        clock: true,
        ndr: false,
    };
    let mut ndr = net(2, vec![term(100, 1100, 0), term(1900, 1100, 0)]);
    ndr.class = NetClass {
        clock: false,
        ndr: true,
    };
    let plain = net(3, vec![term(100, 1700, 0), term(1900, 1700, 0)]);
    let i = input(1, vec![clock, ndr, plain]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    let c = &r.repair.search;
    assert_eq!((c.searches, c.pops), (3, 30));
    assert_eq!((c.clock.searches, c.clock.pops), (1, 10));
    assert_eq!((c.ndr.searches, c.ndr.pops), (1, 10));
    // The same counters of row 0 alone, and none of the class in a plain run.
    let row0 = &r.repair.row_ctr[0];
    assert_eq!((row0.clock.searches, row0.clock.pops), (1, 10));
    assert_eq!((row0.ndr.searches, row0.ndr.pops), (1, 10));
    let none = pass(
        &input(1, vec![net(7, vec![term(100, 500, 0), term(1900, 500, 0)])]),
        &e,
        &options(),
    );
    assert_eq!(none.repair.search.clock.searches, 0);
    assert_eq!(none.repair.search.ndr.pops, 0);
}

#[test]
fn the_counters_of_a_row_count_the_routes_and_the_searches_of_each() {
    let i = input(1, vec![net(7, vec![term(100, 500, 0), term(1900, 500, 0)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    let row0 = &r.repair.row_ctr[0];
    // One net, routed once with one search, whose 10 pops are far below half the 360 nodes.
    assert_eq!((row0.tries.count(), row0.tries.sum()), (1, 1));
    assert_eq!(
        (
            row0.searches_per_route.count(),
            row0.searches_per_route.sum()
        ),
        (1, 1)
    );
    assert_eq!(row0.wide_searches, 0);
    // Every row has a record and the rows add up to the total, the times apart.
    assert_eq!(r.repair.row_ctr.len(), r.repair.iterations.len());
    let mut sum = sc_route::detailed::counters::Counters::default();
    for c in &r.repair.row_ctr {
        sum.merge(c);
    }
    assert_eq!(sum.without_times(), r.repair.search.without_times());
    // The three parts of the busy time are inside the busy time.
    let t = &r.repair.search;
    assert!(t.search_ns > 0, "{t:?}");
    assert!(t.search_ns + t.marks_ns + t.check_ns <= t.busy_ns, "{t:?}");
}

#[test]
fn a_pin_off_the_tracks_adds_nodes_on_a_line_made_for_it() {
    let i = input(1, vec![net(7, vec![term(300, 550, 0), term(1500, 500, 0)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    let c = &r.repair.search;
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
        mask: None,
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
            ("optimization", 1),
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
        wrong_way_factor: 3,
        ..cheap(12)
    };
    let at = |threads| {
        craft_kernel::run_at(threads, || {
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
    craft_kernel::run_at(threads, || {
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
) -> Result<(Outcome, Vec<u32>), craft_api::diag::Diagnostic> {
    craft_kernel::run_at(threads, || {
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
        (0..=rows).collect::<Vec<_>>(),
        "a file after every row"
    );
    assert_eq!(saving(i, e, o, 16).0, full, "saving at 16 threads");
    for &k in after {
        let file = &files[k as usize].1;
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

/// Two nets that share a pin point in the strip between the die edge and the one fixed shape
/// (a 4 by 4 GCell die; the shape lies in the middle).
fn strip_short() -> (DetailedInput, Tech, Store) {
    let block = Shape {
        layer: 0,
        owner: Owner::Blockage(0),
        rect: rect(6000, 6000, 7000, 7000),
        class: Class::Fixed,
        mask: None,
    };
    let i = input(
        4,
        vec![
            net(1, vec![term(100, 500, 0), term(100, 1500, 0)]),
            net(2, vec![term(100, 900, 0), term(100, 500, 0)]),
        ],
    );
    let t = tech(|_| {});
    let e = Store::build(t.clone(), vec![block], Scope::Routed).unwrap();
    (i, t, e)
}

#[test]
fn the_repair_counts_a_short_in_the_strip_between_the_die_edge_and_the_fixed_shapes() {
    let (i, t, e) = strip_short();
    let r = pass(&i, &e, &cheap(3));
    let block = Shape {
        layer: 0,
        owner: Owner::Blockage(0),
        rect: rect(6000, 6000, 7000, 7000),
        class: Class::Fixed,
        mask: None,
    };
    let first = pass(&i, &e, &cheap(0));
    let checked = rules_with(&t, &i, &first, vec![block]);
    let shorts: Vec<_> = checked.iter().filter(|x| x.0 == Rule::Short).collect();
    assert!(!shorts.is_empty(), "{checked:?}");
    assert!(shorts.iter().all(|x| x.2.hi.x < 1000), "{shorts:?}");
    let row0 = &first.repair.iterations[0];
    assert_eq!(row0.violations, checked.len() as u64, "{:?}", row0.rules);
    let seen = row0.rules.iter().find(|x| x.0 == Rule::Short).map(|x| x.1);
    assert_eq!(seen, Some(shorts.len() as u64), "{:?}", row0.rules);
    // The later rows check the strip too: the count of the state kept is the count of a check.
    let best = &r.repair.iterations[r.repair.best as usize];
    let after = rules_with(&t, &i, &r, vec![block]);
    assert_eq!(best.violations, after.len() as u64);
}

#[test]
fn a_run_resumed_over_a_strip_checks_the_same_tiles_as_the_run_that_saved_it() {
    let (i, _, e) = strip_short();
    let o = cheap(6);
    let (full, files) = saving(&i, &e, &o, 1);
    let rows = full.4.len() as u32 - 1;
    assert!(rows >= 2, "rows: {rows}");
    let counts = |x: &Outcome| {
        x.4.iter()
            .map(|r| (r.violations, r.rules.clone()))
            .collect::<Vec<_>>()
    };
    for k in [0u32, 1] {
        let (got, _) = resumed(&i, &e, &o, &files[k as usize].1, k + 1, 1).unwrap();
        assert_eq!(
            counts(&got)[k as usize + 1..],
            counts(&full)[k as usize + 1..],
            "rows after {k}"
        );
        assert!(
            counts(&got)[k as usize + 1..]
                .iter()
                .all(|c| c.1.iter().any(|x| x.0 == Rule::Short)),
            "the short in the strip stays counted after {k}"
        );
    }
}

#[test]
fn a_run_resumed_from_a_file_with_tiles_that_miss_a_strip_counts_the_strip_short() {
    let (i, _, e) = strip_short();
    let o = cheap(6);
    let (full, files) = saving(&i, &e, &o, 1);
    // The tiles as the code made them from the shapes alone: they stop short of the strip.
    let old = [rect(5000, 5000, 8000, 8000)];
    for k in [0usize, 1] {
        let file = sc_route::detailed::saved::retile(&files[k].1, &i, &old, 0).unwrap();
        let (got, _) = resumed(&i, &e, &o, &file, k as u32 + 1, 1).unwrap();
        let rows = |x: &Outcome| {
            x.4[k + 1..]
                .iter()
                .map(|r| (r.violations, r.rules.clone()))
                .collect::<Vec<_>>()
        };
        assert_eq!(rows(&got), rows(&full), "rows after {k}");
        let short = got.4[k + 1]
            .rules
            .iter()
            .find(|x| x.0 == Rule::Short)
            .map(|x| x.1);
        assert_eq!(short, Some(1), "{:?}", got.4[k + 1].rules);
        // The best state holds the strip short: its count was made again over all the tiles.
        let best = &got.4[got.3 as usize];
        assert_eq!(got.3, full.3, "best row after {k}");
        assert_eq!(best.violations, full.4[full.3 as usize].violations);
        assert!(best.violations >= 1, "{best:?}");
    }
}

#[test]
fn a_stale_best_count_of_a_file_with_missing_tiles_is_counted_again_and_a_better_row_replaces_it() {
    let (i, t) = scatter();
    let e = store_of(t, Vec::new());
    let o = cheap(8);
    let (full, files) = saving(&i, &e, &o, 1);
    let least = full.4.iter().map(|r| r.violations).min().unwrap();
    assert!(full.4[1].violations > least, "a later row must be better");
    // Tiles that stop short of most of the die, and a best count of 0 from them.
    let old = [rect(0, 0, 4000, 4000)];
    let file = sc_route::detailed::saved::retile(&files[1].1, &i, &old, 0).unwrap();
    let (got, _) = resumed(&i, &e, &o, &file, 2, 1).unwrap();
    assert_eq!(got.3, full.3, "best row");
    assert_eq!(got.4[got.3 as usize].violations, least);
    assert_eq!(got.2, full.2, "stop");
}

#[test]
fn a_run_resumed_at_a_row_equals_the_run_that_saved_it() {
    let (i, t) = scatter();
    let e = store_of(t, Vec::new());
    let o = DetailedOptions {
        wrong_way_factor: 3,
        ..cheap(8)
    };
    resume_equals(&i, &e, &o, &[2, 6]);
}

#[test]
fn a_run_resumed_after_the_repair_moved_pins_equals_the_run_that_saved_it() {
    let (i, e) = scatter_blocked();
    let o = DetailedOptions {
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
        mask: None,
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
    let o = DetailedOptions { ..cheap(6) };
    let (_, files) = saving(&i, &e, &o, 1);
    let file = &files[3].1;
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

/// No wire of a net has the origin of one of its vias, or the end of one of its other wires, on
/// its inside.
fn ends_at_every_junction(i: &DetailedInput, r: &RoutedNet) -> Result<(), String> {
    let inside = |w: &RoutedWire, p: Point| {
        let (lo, hi) = (w.a.min(w.b), w.a.max(w.b));
        (w.a.x == w.b.x && p.x == lo.x && lo.y < p.y && p.y < hi.y)
            || (w.a.y == w.b.y && p.y == lo.y && lo.x < p.x && p.x < hi.x)
    };
    let layer_of = |lib: u16| i.layers.iter().position(|l| l.lib == lib);
    for w in &r.wires {
        for v in &r.vias {
            let via = &i.vias[v.via as usize];
            let on = [via.bottom, via.top]
                .iter()
                .any(|&l| layer_of(l) == Some(usize::from(w.layer)));
            if on && inside(w, v.at) {
                return Err(format!("via {:?} inside wire {w:?}", v.at));
            }
        }
        for o in &r.wires {
            if o.layer == w.layer && (inside(w, o.a) || inside(w, o.b)) {
                return Err(format!("end of {o:?} inside wire {w:?}"));
            }
        }
    }
    Ok(())
}

#[test]
fn a_branch_that_leaves_the_middle_of_a_wire_cuts_the_wire_at_the_junction() {
    // Two pins on one track of `m1` and a third on `m2` above the middle: the branch leaves
    // the wire at the via, in the middle of a straight run.
    let i = input(
        1,
        vec![net(
            7,
            vec![term(100, 500, 0), term(1900, 500, 0), term(900, 1500, 1)],
        )],
    );
    let e = store_of(tech(|_| {}), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert!(joined(&i, &r, 0), "{:?}", r.routes[0]);
    assert!(
        r.routes[0]
            .vias
            .iter()
            .any(|v| v.at == Point { x: 900, y: 500 }),
        "{:?}",
        r.routes[0]
    );
    assert_eq!(ends_at_every_junction(&i, &r.routes[0]), Ok(()));
    assert_eq!(length(&r.routes[0]), 1800 + 1000);
}

/// The vias of the route between two pins, on a technology with the minimum area `area` (in
/// square DBU) on `m1` and `m2`, or with none.
fn vias_with_area(a: (i32, i32, u8), b: (i32, i32, u8), area: Option<f64>) -> Vec<(u32, Point)> {
    let i = input(
        1,
        vec![net(7, vec![term(a.0, a.1, a.2), term(b.0, b.1, b.2)])],
    );
    let t = tech(|r| {
        for k in [0, 2] {
            r[k].area_um2 = area.map(|a| a / 1e6);
        }
    });
    let r = pass(&i, &store_of(t, Vec::new()), &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    let mut v: Vec<_> = r.routes[0].vias.iter().map(|v| (v.via, v.at)).collect();
    v.sort_by_key(|&(via, at)| (via, at.x, at.y));
    v
}

#[test]
fn the_search_ignores_the_minimum_area_and_the_patch_comes_after_it() {
    // Pins whose paths are as short on either layer pair: with a minimum area the vias are the
    // same as without, as the area is settled after the search by a stub, not priced in it.
    for (a, b) in [
        ((1100, 300, 1), (1300, 1700, 1)),
        ((500, 900, 1), (700, 1700, 1)),
        ((1100, 500, 2), (700, 500, 0)),
        ((300, 1700, 0), (100, 900, 0)),
    ] {
        assert_eq!(
            vias_with_area(a, b, Some(120_000.0)),
            vias_with_area(a, b, None),
            "{a:?} {b:?}"
        );
    }
}

/// The repair of `o`, cancelled from the callback of the end of iteration `after` (row 0 is
/// iteration 0), at `threads` threads.
fn cancelled_after(
    i: &DetailedInput,
    e: &Store,
    o: &DetailedOptions,
    after: u32,
    threads: usize,
) -> Result<DetailedResult, craft_api::diag::Diagnostic> {
    craft_kernel::run_at(threads, || {
        let job = Job::default();
        route_with(
            i,
            e.clone(),
            o,
            &job,
            &Live::none(),
            &crate::common::units(3),
            &mut |d| {
                if d.row == after {
                    job.cancel();
                }
            },
        )
    })
    .unwrap()
}

/// What a stopped repair must give as the run that ends at the same row by its limit gives it:
/// the routes, the opens, the iteration kept, the last iteration and the counts of every
/// iteration.
fn kept(r: &DetailedResult) -> (Vec<RoutedNet>, Vec<u32>, u32, u32, Vec<RepairIter>) {
    (
        r.routes.clone(),
        r.opens.clone(),
        r.repair.best,
        r.repair.stop_iteration,
        r.repair.iterations.clone(),
    )
}

#[test]
fn a_cancel_after_an_iteration_keeps_the_state_of_the_run_that_ends_there_by_its_limit() {
    let (i, t) = scatter();
    let e = store_of(t, Vec::new());
    let (bi, be) = scatter_blocked();
    for (i, e, o) in [(&i, &e, cheap(8)), (&bi, &be, repairing(true, 6))] {
        // Rows the whole run goes past: a cancel after the last row, or after a row that ends
        // clean, is no stop of its own.
        let full = pass(i, e, &o).repair.stop_iteration;
        let rows: Vec<u32> = [1u32, 3].into_iter().filter(|&k| k < full).collect();
        assert!(!rows.is_empty(), "the run ends at row {full}");
        for k in rows {
            let limit = pass(i, e, &DetailedOptions { iterations: k, ..o });
            assert_eq!(limit.repair.stop, RepairStop::Iterations);
            for threads in [1, 8] {
                let stopped = cancelled_after(i, e, &o, k, threads).unwrap();
                assert_eq!(stopped.repair.stop, RepairStop::Cancelled, "row {k}");
                assert_eq!(stopped.repair.stop.name(), "cancelled");
                assert_eq!(kept(&stopped), kept(&limit), "row {k} at {threads} threads");
                // The iteration the cancel stopped leaves nothing in the counters.
                assert_eq!(
                    stopped.repair.search.without_times(),
                    limit.repair.search.without_times(),
                    "row {k}"
                );
                assert_eq!(moved_pins(&stopped), moved_pins(&limit), "row {k}");
            }
        }
    }
}

#[test]
fn a_cancel_before_the_first_iteration_ended_keeps_nothing_and_is_the_cancel() {
    let (i, t) = scatter();
    let e = store_of(t, Vec::new());
    let r = cancelled_after(&i, &e, &cheap(8), u32::MAX, 1);
    assert!(r.is_ok());
    let job = Job::default();
    job.cancel();
    let r = route(
        &i,
        e,
        &cheap(8),
        &job,
        &Live::none(),
        &crate::common::units(3),
    );
    let Err(d) = r else {
        panic!("a cancel before row 0 ended is an error");
    };
    assert_eq!(d.code().as_str(), "KRN0003");
    assert_eq!(d.message, "job cancelled");
}

/// Invented `LEF58_SPACINGTABLE` tables on every routing layer: a parallel run of more than 600
/// needs 150, so two long wires cannot lie on neighbouring tracks (100 apart), and two wires on
/// one track need 150 between their ends.
fn spacing_tables() -> Tech {
    use craft_db::library::{
        RoutingSpacingTable, RoutingTableKind, SpanLengthRow, SpanLengthTable,
    };
    let table = |wrong_direction, kind| RoutingSpacingTable {
        wrong_direction,
        same_mask: false,
        except_eol: None,
        kind,
    };
    let beside = table(
        false,
        RoutingTableKind::ParallelRunLength {
            lengths: vec![0, 600],
            widths: vec![0],
            spacing: vec![100, 150],
            except_within: vec![None],
        },
    );
    let ends = table(
        true,
        RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
            exact_span_lengths: Vec::new(),
            prl: vec![0],
            rows: vec![SpanLengthRow {
                span_length: 0,
                allowance: None,
                exact_self: None,
                eol: None,
                spacing: vec![150],
            }],
        }),
    );
    tech(|r| {
        for l in [0, 2, 4] {
            r[l].routing_spacing_tables = vec![beside.clone(), ends.clone()];
        }
    })
}

/// The violations that the metal on the pins alone has: no route of `i` can have fewer, since each
/// net puts metal of the wire width on its pins.
fn rules_of_the_pins(t: &Tech, i: &DetailedInput) -> Vec<(Rule, u16, Rect)> {
    let pads = i.nets.iter().flat_map(|n| {
        n.terminals.iter().map(|q| {
            let l = &i.layers[usize::from(q.layer)];
            let hw = l.width / 2;
            Shape {
                layer: l.lib,
                owner: Owner::Net(n.id),
                rect: rect(q.at.x - hw, q.at.y - hw, q.at.x + hw, q.at.y + hw),
                class: Class::Routed,
                mask: None,
            }
        })
    });
    let (e, _) = Engine::build(t.clone(), pads.collect(), Scope::Routed).unwrap();
    sc_drc::check_full(&e, Partition::Adaptive)
        .unwrap()
        .into_iter()
        .filter(|v| matches!(v.rule, Rule::Short | Rule::MetalSpacing))
        .map(|v| (v.rule, v.layer, v.rect))
        .collect()
}

/// The pins of nets 14 and 54 are 200 apart on one track, so the metal on them is 100 apart where
/// the tables need 150, and three pairs of nets have a pin at one place. The routes have these
/// violations and no other.
#[test]
fn routing_keeps_the_spacing_tables() {
    let (mut i, _) = scatter();
    i.nets.truncate(60);
    let t = spacing_tables();
    let left = |routed: &Tech| {
        let r = pass(&i, &store_of(routed.clone(), Vec::new()), &cheap(30));
        assert_eq!(r.opens, Vec::<u32>::new());
        let mut v = rules_of(&t, &i, &r);
        v.sort_by_key(|v| format!("{v:?}"));
        v
    };
    let mut least = rules_of_the_pins(&t, &i);
    least.sort_by_key(|v| format!("{v:?}"));
    let spacing = |v: &[(Rule, u16, Rect)]| v.iter().filter(|x| x.0 == Rule::MetalSpacing).count();
    assert_eq!((least.len(), spacing(&least)), (4, 1), "{least:?}");
    assert_eq!(left(&t), least);
    // A router that does not read the tables leaves more violations of them.
    assert!(spacing(&left(&tech(|_| {}))) > 1);
}

/// Plain spacing 100 and the tables `tables` on every routing layer.
fn with_tables(tables: &[craft_db::library::RoutingSpacingTable]) -> Tech {
    use craft_db::library::{Spacing, SpacingRule};
    tech(|r| {
        for l in [0, 2, 4] {
            r[l].spacing.push(Spacing {
                min: 100,
                rule: SpacingRule::Plain,
            });
            r[l].routing_spacing_tables = tables.to_vec();
        }
    })
}

/// Two long nets on neighbouring tracks of `m1`, at y = 500 and y = 700.
fn neighbours() -> DetailedInput {
    let line = |id, y| net(id, vec![term(100, y, 0), term(7900, y, 0)]);
    input(4, vec![line(1, 500), line(2, 700)])
}

/// The nets of `r` as (number of vias, the rows of the wires).
fn rows(r: &DetailedResult) -> Vec<(usize, Vec<(i32, i32)>)> {
    r.routes
        .iter()
        .map(|n| {
            (
                n.vias.len(),
                n.wires.iter().map(|w| (w.a.y, w.b.y)).collect(),
            )
        })
        .collect()
}

#[test]
fn a_large_spacing_along_the_wires_leaves_neighbouring_tracks_to_two_wires() {
    use craft_db::library::{RoutingSpacingTable, RoutingTableKind};
    let t = with_tables(&[RoutingSpacingTable {
        wrong_direction: true,
        same_mask: false,
        except_eol: None,
        kind: RoutingTableKind::ParallelRunLength {
            lengths: vec![0],
            widths: vec![0],
            spacing: vec![350],
            except_within: vec![None],
        },
    }]);
    let i = neighbours();
    let r = pass(&i, &store_of(t.clone(), Vec::new()), &cheap(5));
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(rows(&r), [(0, vec![(500, 500)]), (0, vec![(700, 700)])]);
    assert_eq!(rules_of(&t, &i, &r), []);
}

/// A span length table across the wires: 400 between two wires, or exactly 100, the gap of
/// neighbouring tracks.
fn exact_neighbour() -> craft_db::library::RoutingSpacingTable {
    use craft_db::library::{
        RoutingSpacingTable, RoutingTableKind, SpanAllowance, SpanLengthRow, SpanLengthTable,
    };
    RoutingSpacingTable {
        wrong_direction: false,
        same_mask: false,
        except_eol: None,
        kind: RoutingTableKind::DirectionalSpanLength(SpanLengthTable {
            exact_span_lengths: Vec::new(),
            prl: vec![0],
            rows: vec![SpanLengthRow {
                span_length: 0,
                allowance: Some(SpanAllowance::Exact(100)),
                exact_self: None,
                eol: None,
                spacing: vec![400],
            }],
        }),
    }
}

#[test]
fn an_exact_gap_below_the_largest_spacing_is_used() {
    let t = with_tables(&[exact_neighbour()]);
    let i = neighbours();
    let r = pass(&i, &store_of(t.clone(), Vec::new()), &cheap(5));
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(rows(&r), [(0, vec![(500, 500)]), (0, vec![(700, 700)])]);
    assert_eq!(rules_of(&t, &i, &r), []);
}

/// Nets along `m1`, the length of the die, one for each track of `ys`.
fn bus(ys: &[i32]) -> DetailedInput {
    let nets = (1..)
        .zip(ys)
        .map(|(id, &y)| net(id, vec![term(100, y, 0), term(7900, y, 0)]))
        .collect();
    input(4, nets)
}

#[test]
fn a_bus_on_neighbouring_tracks_stays_straight_under_both_kinds_of_table() {
    use craft_db::library::{RoutingSpacingTable, RoutingTableKind};
    let wrong_way = RoutingSpacingTable {
        wrong_direction: true,
        same_mask: false,
        except_eol: None,
        kind: RoutingTableKind::ParallelRunLength {
            lengths: vec![0],
            widths: vec![0],
            spacing: vec![350],
            except_within: vec![None],
        },
    };
    // 24 neighbouring tracks, and 6 pairs of neighbours 800 apart: the exact gap of 100 is
    // for neighbours only, and every other two wires need 400.
    let dense: Vec<i32> = (0..24).map(|k| 1100 + 200 * k).collect();
    let pairs: Vec<i32> = (0..12)
        .map(|k| 1100 + 800 * (k / 2) + 200 * (k % 2))
        .collect();
    let kinds = [
        ("along", wrong_way, dense),
        ("exact", exact_neighbour(), pairs),
    ];
    let mut all = Vec::new();
    for (name, table, ys) in kinds {
        let t = with_tables(&[table]);
        let i = bus(&ys);
        let r = pass(&i, &store_of(t.clone(), Vec::new()), &cheap(10));
        let found = rules_of(&t, &i, &r);
        let count = |rule| found.iter().filter(|v| v.0 == rule).count();
        let vias: usize = r.routes.iter().map(|n| n.vias.len()).sum();
        println!(
            "{name}: {} spacing, {} shorts, {} violations, {vias} vias, {} opens",
            count(Rule::MetalSpacing),
            count(Rule::Short),
            found.len(),
            r.opens.len()
        );
        let straight: Vec<_> = ys.iter().map(|&y| (0, vec![(y, y)])).collect();
        all.push((name, r.opens.clone(), found, rows(&r), straight));
    }
    for (name, opens, found, rows, straight) in all {
        assert_eq!(opens, Vec::<u32>::new(), "{name}");
        assert_eq!(found, [], "{name}");
        assert_eq!(rows, straight, "{name}");
    }
}

#[test]
fn a_via_stacked_on_a_via_gets_a_patch_for_the_area_rules_of_the_property() {
    // `m1` to `m3` along one row: `m2` holds the two pads of the stacked vias and no wire. Its
    // area is given by `LEF58_AREA` only.
    let i = input(1, vec![net(1, vec![term(900, 500, 0), term(1900, 500, 2)])]);
    let e = store_of(tech(|_| {}), Vec::new());
    let bare = pass(&i, &e, &options());
    let vias = &bare.routes[0].vias;
    assert_eq!(vias.len(), 2, "{vias:?}");
    assert_eq!(vias[0].at, vias[1].at, "{vias:?}");
    assert!(bare.routes[0].wires.iter().all(|w| w.layer != 1));
    let t = tech(|r| {
        r[2].area_rules.push(craft_db::library::AreaRule {
            area_um2: 0.05,
            mask: None,
            except_min_width: None,
            except_edge_length: Some(craft_db::library::AreaEdgeLength {
                min: None,
                max: 1000,
            }),
            except_min_size: Vec::new(),
            except_step: None,
            rect_width: None,
            except_rectangle: false,
        });
    });
    // The route without the rule breaks it.
    assert!(rules_of(&t, &i, &bare).iter().any(|v| v.0 == Rule::MinArea));
    let e = store_of(t.clone(), Vec::new());
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(rules_of(&t, &i, &r), [], "{:?}", r.routes[0]);
}

#[test]
fn a_via_up_from_a_small_cell_pin_gets_a_patch_for_the_minimum_area() {
    // The cell pin on `m1` is 40 by 40 and the other pin is on `m2` above: the path leaves the
    // planar terminal by a via at once, so the pin and the pad are all the metal of `m1`.
    let small = rect(880, 480, 920, 520);
    let mut n = net(1, vec![term(900, 500, 0), term(900, 1500, 1)]);
    n.pin_metal = vec![(0, small)];
    let i = input(1, vec![n]);
    let t = tech(|r| r[0].area_um2 = Some(120_000.0 / 1e6));
    let pin = Shape {
        layer: 0,
        owner: Owner::Net(1),
        rect: small,
        class: Class::Fixed,
        mask: None,
    };
    let e = store_of(t.clone(), vec![pin]);
    let r = pass(&i, &e, &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    let route = &r.routes[0];
    assert!(route.wires.iter().any(|w| w.layer == 0), "{route:?}");
    assert_eq!(rules_with(&t, &i, &r, vec![pin]), [], "{route:?}");
}

/// `ENCLOSURESPACING 0 0.05` for line ends under 0.12: a cut has 50 past it at a line end. The
/// pads of the vias give 20.
fn line_end_rule() -> craft_db::library::EolEnclosure {
    craft_db::library::EolEnclosure {
        eol_width: 120,
        mask: None,
        cut_within: None,
        except_no_cut: None,
        cut_class: None,
        side: None,
        need: craft_db::library::EolEnclosureNeed::Spacings(vec![(0, 50)]),
    }
}

/// Routes `i` without and with the rule of `t`: the first breaks it and the second is clean.
fn line_ends_met(
    i: &DetailedInput,
    plain: &Tech,
    t: &Tech,
    store: impl Fn(&Tech) -> Store,
) -> DetailedResult {
    let bare = pass(i, &store(plain), &options());
    assert!(
        rules_of(t, i, &bare)
            .iter()
            .any(|v| v.0 == Rule::LineEndEnclosure),
        "{:?}",
        bare.routes
    );
    let r = pass(i, &store(t), &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(rules_of(t, i, &r), [], "{:?}", r.routes);
    for route in &r.routes {
        assert_eq!(ends_at_every_junction(i, route), Ok(()));
    }
    r
}

#[test]
fn a_wire_that_ends_at_a_via_goes_on_past_the_cut() {
    let i = input(1, vec![net(7, vec![term(100, 500, 0), term(900, 1500, 1)])]);
    let plain = tech(|_| {});
    let t = tech(|r| r[2].eol_enclosures.push(line_end_rule()));
    let r = line_ends_met(&i, &plain, &t, |t| store_of(t.clone(), Vec::new()));
    // The wire of `m2` starts at the via at 500 and now reaches 30 below it: 30 past the via,
    // 50 for its cap, 30 of it the cut.
    let low = r.routes[0]
        .wires
        .iter()
        .filter(|w| w.layer == 1)
        .map(|w| w.a.y.min(w.b.y))
        .min();
    assert_eq!(low, Some(500 - 30), "{:?}", r.routes[0]);
}

#[test]
fn a_wire_that_starts_at_an_access_via_goes_on_past_the_cut() {
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 700), Vec::new()),
            (pad_at(1500, 700), Vec::new()),
        ],
    )];
    let i = input7(1, nets);
    let plain = tech7(|_| {});
    let t = tech7(|r| r[2].eol_enclosures.push(line_end_rule()));
    let r = line_ends_met(&i, &plain, &t, |t| access_store(t, &i));
    let xs: Vec<i32> = r.routes[0]
        .wires
        .iter()
        .flat_map(|w| [w.a.x, w.b.x])
        .collect();
    assert_eq!(
        (xs.iter().min(), xs.iter().max()),
        (Some(&270), Some(&1530)),
        "{:?}",
        r.routes[0]
    );
}

#[test]
fn a_via_stacked_on_a_via_gets_metal_past_both_cuts() {
    // `m1` to `m3` along one row: `m2` holds the two pads of the stacked vias and no wire.
    let i = input(1, vec![net(1, vec![term(900, 500, 0), term(1900, 500, 2)])]);
    let plain = tech(|_| {});
    let t = tech(|r| r[2].eol_enclosures.push(line_end_rule()));
    let r = line_ends_met(&i, &plain, &t, |t| store_of(t.clone(), Vec::new()));
    let m2: Vec<(i32, i32)> = r.routes[0]
        .wires
        .iter()
        .filter(|w| w.layer == 1)
        .map(|w| (w.a.y.min(w.b.y), w.a.y.max(w.b.y)))
        .collect();
    assert_eq!(m2.iter().map(|w| w.0).min(), Some(470), "{m2:?}");
    assert_eq!(m2.iter().map(|w| w.1).max(), Some(530), "{m2:?}");
}

/// A keep-out of `m1` with the clauses `clauses`: 10 beside a line end, `forward` beyond it.
fn keep_out(
    forward: i32,
    corner_only: bool,
    clauses: craft_db::library::KeepOutClauses,
) -> craft_db::library::EolKeepOut {
    craft_db::library::EolKeepOut {
        eol_width: 120,
        backward: 0,
        side: 10,
        forward,
        except_within: None,
        corner_only,
        mask: None,
        clauses,
    }
}

/// A net from `m2` above to `m1` beside the right end at 950 of a fixed wire of `m1`: without
/// `rule` it comes down at once and ends 100 from that end. With `rule` the route holds its own
/// end away, without a repair pass.
fn line_end_held_away(rule: craft_db::library::EolKeepOut) {
    let i = input(
        1,
        vec![net(1, vec![term(1100, 900, 1), term(1900, 500, 0)])],
    );
    let fixed = vec![Shape {
        layer: 0,
        owner: Owner::Net(99),
        rect: rect(500, 450, 950, 550),
        class: Class::Fixed,
        mask: None,
    }];
    let t = tech(|r| r[0].eol_keepout.push(rule));
    let broken = |r: &DetailedResult| {
        rules_with(&t, &i, r, fixed.clone())
            .iter()
            .filter(|v| v.0 == Rule::EolKeepOut)
            .count()
    };
    let bare = pass(&i, &store_of(tech(|_| {}), fixed.clone()), &options());
    assert!(broken(&bare) > 0, "{:?}", bare.routes);
    let r = pass(&i, &store_of(t.clone(), fixed.clone()), &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(broken(&r), 0, "{:?}", r.routes);
}

#[test]
fn a_route_holds_its_line_end_out_of_a_keep_out_with_clauses() {
    line_end_held_away(keep_out(
        150,
        false,
        craft_db::library::KeepOutClauses {
            except_same_metal: true,
            ..craft_db::library::KeepOutClauses::default()
        },
    ));
}

#[test]
fn a_route_holds_its_line_end_the_exact_extension_from_an_aligned_one() {
    // The forward extension of 90 is met by the gap of 100; the exact one of 150 is not.
    line_end_held_away(keep_out(
        90,
        true,
        craft_db::library::KeepOutClauses {
            except_from: Some(craft_db::library::KeepOutEdge::Back),
            exact_aligned: Some(150),
            ..craft_db::library::KeepOutClauses::default()
        },
    ));
}

/// `SPACINGTABLE [SAMENET] LAYER below CUTCLASS ALL ALL spacing spacing ;` for two cut layers
/// without classes, `below` the lower one of library layer `lower`.
fn between_cuts(
    lower: u32,
    spacing: i32,
    same: Option<craft_db::library::CutSameKind>,
) -> craft_db::library::CutSpacingTable {
    use craft_db::library::{CutClassRef, CutTableEntry, CutTableLayer};
    let all = CutClassRef {
        class: CutClassRef::ALL,
        edge: None,
    };
    craft_db::library::CutSpacingTable {
        default: None,
        same,
        same_mask: false,
        layer: Some(CutTableLayer {
            layer: craft_core::id::LayerId::new(lower),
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
            spacing1: Some(spacing),
            spacing2: Some(spacing),
        }],
    }
}

/// The violations between two cut layers among those of the routes over `fixed` under `t`.
fn pairs_broken(t: &Tech, i: &DetailedInput, r: &DetailedResult, fixed: &[Shape]) -> usize {
    rules_with(t, i, r, fixed.to_vec())
        .iter()
        .filter(|v| v.0 == Rule::CutLayerSpacing)
        .count()
}

/// Routes `i` over `fixed` without and with the table of `t`: the first breaks it and the second
/// is clean.
fn cut_layers_met(
    i: &DetailedInput,
    plain: &Tech,
    t: &Tech,
    store: impl Fn(&Tech) -> Store,
    fixed: &[Shape],
    o: &DetailedOptions,
) -> DetailedResult {
    let bare = pass(i, &store(plain), o);
    assert!(pairs_broken(t, i, &bare, fixed) > 0, "{:?}", bare.routes);
    let r = pass(i, &store(t), o);
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(rules_with(t, i, &r, fixed.to_vec()), [], "{:?}", r.routes);
    r
}

/// A cut of another net on cut layer `layer` about (`x`, `y`), 60 by 60.
fn other_cut(layer: u16, x: i32, y: i32) -> Shape {
    Shape {
        layer,
        owner: Owner::Net(99),
        rect: rect(x - 30, y - 30, x + 30, y + 30),
        class: Class::Fixed,
        mask: None,
    }
}

#[test]
fn a_via_keeps_off_a_cut_of_another_net_on_the_cut_layer_below_or_above() {
    // `m2` from (900, 100) up and `m3` from there to (1900, 500): the via `v2` of the direct
    // route is over the `v1` cut of the other net, and the other way round.
    let up = input(1, vec![net(7, vec![term(900, 100, 1), term(1900, 500, 2)])]);
    let down = input(1, vec![net(7, vec![term(100, 500, 0), term(900, 1900, 1)])]);
    let plain = tech(|_| {});
    let t = tech(|r| r[3].cut_spacing_tables.push(between_cuts(1, 100, None)));
    for (i, fixed) in [(up, other_cut(1, 900, 500)), (down, other_cut(3, 900, 500))] {
        let fixed = vec![fixed];
        cut_layers_met(
            &i,
            &plain,
            &t,
            |t| store_of(t.clone(), fixed.clone()),
            &fixed,
            &options(),
        );
    }
}

#[test]
fn a_via_keeps_off_a_cut_below_with_an_enclosure_clause_that_its_metal_can_meet() {
    // The pad of the via gives 20 past its cut, and a wire on from it more: the marks take the
    // clauses as met.
    let up = input(1, vec![net(7, vec![term(900, 100, 1), term(1900, 500, 2)])]);
    let plain = tech(|_| {});
    for except in [None, Some(10)] {
        let t = tech(|r| {
            let mut table = between_cuts(1, 100, None);
            let l = table.layer.as_mut().unwrap();
            l.non_zero_enclosure = except.is_none();
            l.except_enclosure = except.map(|enclosure| craft_db::library::CutExceptEnclosure {
                enclosure,
                side: None,
            });
            r[3].cut_spacing_tables.push(table);
        });
        // Beside the site of the direct route, with a parallel overlap.
        let fixed = vec![other_cut(1, 1000, 500)];
        cut_layers_met(
            &up,
            &plain,
            &t,
            |t| store_of(t.clone(), fixed.clone()),
            &fixed,
            &options(),
        );
    }
}

#[test]
fn a_via_keeps_off_a_cut_of_a_layer_below_the_range() {
    // The range is `m2` and `m3`; the cut of the other net is on `v1`, below it.
    let mut i = input(1, vec![net(7, vec![term(900, 100, 0), term(1900, 500, 1)])]);
    i.layers.remove(0);
    i.vias.remove(0);
    let plain = tech(|_| {});
    let t = tech(|r| r[3].cut_spacing_tables.push(between_cuts(1, 100, None)));
    let fixed = vec![other_cut(1, 900, 500)];
    cut_layers_met(
        &i,
        &plain,
        &t,
        |t| store_of(t.clone(), fixed.clone()),
        &fixed,
        &options(),
    );
}

#[test]
fn a_branch_keeps_its_cut_apart_from_one_of_its_tree_on_the_other_cut_layer() {
    // `m2` from (900, 100) up, `m3` from there to (1900, 500): the tree has a `v2` cut at
    // (900, 500). The branch from `m1` at (100, 700) turns up onto `m2` 200 above it.
    let i = input(
        1,
        vec![net(
            7,
            vec![term(900, 100, 1), term(1900, 500, 2), term(100, 700, 0)],
        )],
    );
    let plain = tech(|_| {});
    let same = Some(craft_db::library::CutSameKind::Net);
    let t = tech(|r| r[3].cut_spacing_tables.push(between_cuts(1, 200, same)));
    cut_layers_met(
        &i,
        &plain,
        &t,
        |t| store_of(t.clone(), Vec::new()),
        &[],
        &cheap(10),
    );
}

#[test]
fn a_via_keeps_its_own_cut_apart_from_that_of_the_access_via() {
    // Two pins one track of `m1` apart in x: the via `v1` belongs at the column of one of them,
    // 200 from the access cut of the other if it is in the same row.
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 500), Vec::new()),
            (pad_at(500, 1500), Vec::new()),
        ],
    )];
    let i = input7(1, nets);
    let plain = tech7(|_| {});
    let same = Some(craft_db::library::CutSameKind::Net);
    let t = tech7(|r| r[3].cut_spacing_tables.push(between_cuts(1, 200, same)));
    cut_layers_met(&i, &plain, &t, |t| access_store(t, &i), &[], &cheap(10));
}

#[test]
fn a_pin_takes_the_point_whose_access_cut_keeps_off_the_vias_of_the_path() {
    // The first point of the second pin is one track of `m1` from where the path turns down.
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 500), Vec::new()),
            (pad_at(500, 1500), vec![pad_at(900, 1500)]),
        ],
    )];
    let i = input7(1, nets);
    let plain = tech7(|_| {});
    let same = Some(craft_db::library::CutSameKind::Net);
    let t = tech7(|r| r[3].cut_spacing_tables.push(between_cuts(1, 200, same)));
    let r = cut_layers_met(&i, &plain, &t, |t| access_store(t, &i), &[], &options());
    assert!(
        access_vias(&r.routes[0]).contains(&at(900, 1500)),
        "{:?}",
        r.routes[0]
    );
}

#[test]
fn a_pin_takes_the_point_whose_access_cut_keeps_off_a_cut_of_the_layer_above() {
    // The preferred point of the first pin is under a `v1` cut of the wiring of another net,
    // with `m2` 20 past it. (Against fixed shapes the access analysis checks the points.)
    // Without a clause and with one that asks for that metal.
    let nets = vec![pin_net(
        7,
        vec![
            (pad_at(300, 500), vec![pad_at(300, 900)]),
            (pad_at(1500, 700), Vec::new()),
        ],
    )];
    let i = input7(1, nets);
    let plain = tech7(|_| {});
    for non_zero in [false, true] {
        let t = tech7(|r| {
            let mut table = between_cuts(1, 100, None);
            table.layer.as_mut().unwrap().non_zero_enclosure = non_zero;
            r[3].cut_spacing_tables.push(table);
        });
        let cut = Shape {
            class: Class::Routed,
            ..other_cut(3, 300, 500)
        };
        let metal = Shape {
            layer: 4,
            rect: rect(250, 450, 350, 550),
            ..cut
        };
        let fixed = vec![cut, metal];
        let r = cut_layers_met(
            &i,
            &plain,
            &t,
            |t| access_store_with(t, &i, fixed.clone()),
            &fixed,
            &options(),
        );
        assert!(
            access_vias(&r.routes[0]).contains(&at(300, 900)),
            "{:?}",
            r.routes[0]
        );
    }
}

#[test]
fn the_repair_counts_violations_between_cut_layers_as_a_full_check_does() {
    let (i, _) = scatter();
    let same = Some(craft_db::library::CutSameKind::Net);
    let t = tech(|r| {
        r[3].cut_spacing_tables.push(between_cuts(1, 250, None));
        r[3].cut_spacing_tables.push(between_cuts(1, 150, same));
    });
    let e = store_of(t.clone(), Vec::new());
    let first = pass(&i, &e, &cheap(0));
    let left = rules_of(&t, &i, &first);
    assert_eq!(first.repair.iterations[0].violations, left.len() as u64);
    let r = pass(&i, &e, &cheap(6));
    let after = rules_of(&t, &i, &r);
    let best = r
        .repair
        .iterations
        .iter()
        .find(|x| x.iteration == r.repair.best)
        .unwrap();
    assert_eq!(best.violations, after.len() as u64);
    // The routes of a technology without the table break it.
    let (_, plain) = scatter();
    let bare = pass(&i, &store_of(plain, Vec::new()), &cheap(6));
    assert!(
        pairs_broken(&t, &i, &bare, &[]) > 2 * pairs_broken(&t, &i, &r, &[]),
        "{} {}",
        pairs_broken(&t, &i, &bare, &[]),
        pairs_broken(&t, &i, &r, &[])
    );
}

/// An `ADJACENTCUTS 2` rule on `v2` with spacing 100 within `within`, and `ENCLOSURE enclosure`.
fn adjacent(within: i32, enclosure: Option<i32>) -> Tech {
    use craft_db::library::{AdjacentCuts, AdjacentEnclosure};
    tech(|r| {
        r[3].adjacent_cuts.push(AdjacentCuts {
            spacing: 100,
            center_to_center: false,
            cuts: 2,
            within,
            except_same_pg: false,
            enclosure: enclosure.map(|enclosure| AdjacentEnclosure {
                side: None,
                enclosure,
                any_cut: false,
                except_same_metal: false,
                mask: None,
                width: None,
            }),
            cut_class: None,
            to_all: false,
            prl: None,
        });
    })
}

/// `m2` from (900, 100) up and `m3` from there to (1900, 500): the direct route has its via
/// `v2` at (900, 500).
fn bend() -> DetailedInput {
    input(1, vec![net(7, vec![term(900, 100, 1), term(1900, 500, 2)])])
}

/// The result of `bend` over `fixed` under `t`, clean, after a route without the rule that
/// breaks it.
fn adjacent_met(t: &Tech, fixed: &[Shape]) -> DetailedResult {
    let i = bend();
    let bare = pass(&i, &store_of(tech(|_| {}), fixed.to_vec()), &options());
    assert!(
        rules_with(t, &i, &bare, fixed.to_vec())
            .iter()
            .any(|v| v.0 == Rule::AdjacentCutSpacing),
        "{:?}",
        bare.routes
    );
    let r = pass(&i, &store_of(t.clone(), fixed.to_vec()), &options());
    assert_eq!(r.opens, Vec::<u32>::new());
    assert_eq!(rules_with(t, &i, &r, fixed.to_vec()), [], "{:?}", r.routes);
    r
}

#[test]
fn a_via_keeps_off_a_fixed_cut_that_has_its_adjacent_cuts() {
    // Three cuts of other nets in a column beside the via of the direct route, 40 apart: the
    // middle one has two adjacent cuts and asks 100 of the via, 80 away.
    let fixed: Vec<Shape> = [400, 500, 600]
        .into_iter()
        .zip(97..)
        .map(|(y, n)| Shape {
            owner: Owner::Net(n),
            ..other_cut(3, 1040, y)
        })
        .collect();
    adjacent_met(&adjacent(50, None), &fixed);
}

#[test]
fn a_via_between_two_cuts_keeps_its_place_with_a_longer_enclosure() {
    // A cut of another net on either side, 80 away: the via has two adjacent cuts, unless its
    // metal reaches 60 past it, which its pads of 20 do not.
    let fixed: Vec<Shape> = [(760, 98), (1040, 99)]
        .into_iter()
        .map(|(x, n)| Shape {
            owner: Owner::Net(n),
            ..other_cut(3, x, 500)
        })
        .collect();
    let r = adjacent_met(&adjacent(100, Some(60)), &fixed);
    let route = &r.routes[0];
    assert!(
        route
            .vias
            .iter()
            .any(|v| v.via == 1 && v.at == at(900, 500)),
        "{route:?}"
    );
    // `m3` reaches 60 past the cut on its left, `m2` above it.
    let past = |layer, p: Point| {
        route
            .wires
            .iter()
            .any(|w| w.layer == layer && (w.a == p || w.b == p))
    };
    assert!(past(2, at(860, 500)) && past(1, at(900, 540)), "{route:?}");
}

#[test]
fn a_via_that_breaks_an_adjacent_cut_rule_by_itself_goes_after_one_that_does_not() {
    let mut i = input(1, vec![net(7, vec![term(100, 500, 0), term(900, 1500, 1)])]);
    let mut array = via("array", 0, 1, 2);
    array.pieces = [-100, 0, 100]
        .into_iter()
        .map(|x| Piece {
            layer: 1,
            rect: rect(x - 30, -30, x + 30, 30),
        })
        .collect();
    for layer in [0, 2] {
        array.pieces.push(Piece {
            layer,
            rect: rect(-150, -50, 150, 50),
        });
    }
    let mut single = via("single", 0, 1, 2);
    single.default = false;
    i.vias.retain(|v| v.name != "v12");
    i.vias.insert(0, array);
    i.vias.insert(1, single);
    let t = tech(|r| {
        r[1].adjacent_cuts.push(craft_db::library::AdjacentCuts {
            spacing: 100,
            center_to_center: false,
            cuts: 2,
            within: 50,
            except_same_pg: false,
            enclosure: None,
            cut_class: None,
            to_all: false,
            prl: None,
        });
    });
    let r = pass(&i, &store_of(t.clone(), Vec::new()), &options());
    assert_eq!(r.routes[0].vias[0].via, 1, "{:?}", r.routes[0].vias);
    assert_eq!(rules_of(&t, &i, &r), []);
}
