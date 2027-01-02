//! ECO routing: the repair started from routed metal in which some nets changed.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "small numbers in test code"
)]

use craft_api::live::Live;
use craft_core::geom::Point;
use craft_kernel::Job;
use sc_drc::shape::rect;
use sc_drc::{Class, Owner, Shape};
use sc_route::detailed::eco::{EcoResult, Why, route_eco};
use sc_route::detailed::repair::RepairStop;
use sc_route::detailed::{
    DetailedInput, DetailedOptions, DetailedResult, RoutedNet, RoutedVia, RoutedWire,
    independent_cycles, route, without_loops,
};

use crate::detailed::{cheap, input, net, rules_with, store_of, tech, term};

/// Twelve two-pin nets on rows 1000 apart, each from x = 500 to x = 6500 on the first layer.
fn rows() -> DetailedInput {
    let nets = (0..12)
        .map(|k| {
            let y = 500 + 1000 * k;
            let mut n = net(k as u32, vec![term(500, y, 0), term(6500, y, 0)]);
            n.wires.push((0, (y / 2000) as u16, 0, 3));
            n
        })
        .collect();
    input(8, nets)
}

fn options() -> DetailedOptions {
    cheap(8)
}

fn full(i: &DetailedInput) -> DetailedResult {
    route(
        i,
        store_of(tech(|_| {}), Vec::new()),
        &options(),
        &Job::default(),
        &Live::none(),
        &crate::common::units(3),
    )
    .unwrap()
}

fn eco(i: &DetailedInput, fixed: Vec<Shape>, metal: &[RoutedNet]) -> EcoResult {
    eco_allowing(i, fixed, metal, 0)
}

fn eco_allowing(
    i: &DetailedInput,
    fixed: Vec<Shape>,
    metal: &[RoutedNet],
    allowed: u64,
) -> EcoResult {
    route_eco(
        i,
        store_of(tech(|_| {}), fixed),
        metal,
        allowed,
        &sc_route::detailed::RunEnv {
            options: &options(),
            job: &Job::default(),
            live: &Live::none(),
            rows: &crate::common::units(3),
        },
        &mut |_| {},
    )
    .unwrap()
}

fn violations(i: &DetailedInput, r: &DetailedResult, fixed: Vec<Shape>) -> usize {
    rules_with(&tech(|_| {}), i, r, fixed).len()
}

fn pin_shape(owner: u32, x: i32, y: i32) -> Shape {
    Shape {
        layer: 0,
        owner: Owner::Net(owner),
        rect: rect(x - 50, y - 50, x + 50, y + 50),
        class: Class::Fixed,
        mask: None,
    }
}

#[test]
fn a_design_with_no_change_comes_back_as_it_went_in() {
    let i = rows();
    let r0 = full(&i);
    assert_eq!(r0.opens, Vec::<u32>::new());
    assert_eq!(violations(&i, &r0, Vec::new()), 0);
    let e = eco(&i, Vec::new(), &r0.routes);
    assert_eq!(e.report.changed, []);
    assert_eq!(e.report.rerouted, Vec::<u32>::new());
    assert_eq!(e.result.routes, r0.routes);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    // No clip ran in row 0.
    assert_eq!(e.result.repair.iterations[0].clips_run, 0);
}

#[test]
fn a_net_with_an_added_pin_is_routed_again_and_no_other_net_changes() {
    let i = rows();
    let r0 = full(&i);
    let mut j = i.clone();
    j.nets[3].terminals.push(term(3500, 3900, 0));
    j.nets[3].wires.push((1, 1, 1, 1));
    let e = eco(&j, vec![pin_shape(3, 3500, 3900)], &r0.routes);
    assert_eq!(e.report.changed, [(3, Why::NewPin)]);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert_eq!(e.report.rerouted, [3]);
    for k in (0..12).filter(|&k| k != 3) {
        assert_eq!(e.result.routes[k], r0.routes[k], "net {k}");
    }
    assert!(
        e.result.routes[3]
            .wires
            .iter()
            .any(|w| w.a.y == 3900 || w.b.y == 3900 || w.a == Point { x: 3500, y: 3900 })
    );
    assert_eq!(violations(&j, &e.result, vec![pin_shape(3, 3500, 3900)]), 0);
}

#[test]
fn a_net_with_a_moved_pin_is_found_and_joined() {
    let i = rows();
    let r0 = full(&i);
    let mut j = i.clone();
    // The second pin moved up by two tracks; the metal still ends at the old point.
    j.nets[5].terminals[1] = term(6500, 5900, 0);
    j.nets[5].wires.push((1, 3, 2, 2));
    let e = eco(&j, vec![pin_shape(5, 6500, 5900)], &r0.routes);
    assert_eq!(e.report.changed, [(5, Why::NewPin)]);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    for k in (0..12).filter(|&k| k != 5) {
        assert_eq!(e.result.routes[k], r0.routes[k], "net {k}");
    }
    assert_ne!(e.result.routes[5], r0.routes[5]);
}

#[test]
fn a_net_with_a_stub_that_joins_no_pin_is_routed_again_without_it() {
    let i = rows();
    let r0 = full(&i);
    let mut metal = r0.routes.clone();
    // A pin was dropped from net 7 and a wire of it stayed.
    metal[7].wires.push(RoutedWire {
        layer: 0,
        a: Point { x: 4300, y: 7700 },
        b: Point { x: 4900, y: 7700 },
    });
    let e = eco(&i, Vec::new(), &metal);
    assert_eq!(e.report.changed, [(7, Why::Dangling)]);
    assert_eq!(e.result.routes[7], r0.routes[7]);
    assert_eq!(e.report.rerouted, [7]);
}

#[test]
fn a_net_that_is_gone_leaves_the_others_as_they_were() {
    let i = rows();
    let r0 = full(&i);
    let mut j = i.clone();
    j.nets.remove(4);
    let mut metal = r0.routes.clone();
    metal.remove(4);
    let e = eco(&j, Vec::new(), &metal);
    assert_eq!(e.report.changed, []);
    assert_eq!(e.result.routes, metal);
}

#[test]
fn a_net_with_no_metal_is_new_and_gets_routed() {
    let i = rows();
    let r0 = full(&i);
    let mut j = i.clone();
    let n = net(40, vec![term(900, 11900, 0), term(5900, 11900, 0)]);
    j.nets.push(n);
    let mut metal = r0.routes.clone();
    metal.push(RoutedNet::default());
    let e = eco(&j, Vec::new(), &metal);
    assert_eq!(e.report.changed, [(12, Why::New)]);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert_eq!(&e.result.routes[..12], &r0.routes[..]);
    assert_ne!(e.result.routes[12], RoutedNet::default());
}

#[test]
fn a_changed_net_that_lands_on_the_metal_of_another_rips_that_net_up() {
    let i = rows();
    let r0 = full(&i);
    let mut j = i.clone();
    // A pin of net 2 on the wire of net 5.
    j.nets[2].terminals.push(term(3500, 5500, 0));
    j.nets[2].wires.push((1, 1, 1, 2));
    let fixed = vec![pin_shape(2, 3500, 5500)];
    let e = eco(&j, fixed.clone(), &r0.routes);
    assert_eq!(e.report.changed, [(2, Why::NewPin)]);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert!(
        e.report.rerouted.contains(&2) && e.report.rerouted.contains(&5),
        "{:?}",
        e.report.rerouted
    );
    assert_eq!(violations(&j, &e.result, fixed), 0);
    for k in (0..12).filter(|k| ![2, 5].contains(k)) {
        assert_eq!(e.result.routes[k], r0.routes[k], "net {k}");
    }
}

#[test]
fn the_eco_is_the_same_at_any_thread_count() {
    let i = rows();
    let r0 = full(&i);
    let mut j = i.clone();
    j.nets[2].terminals.push(term(3500, 5500, 0));
    j.nets[2].wires.push((1, 1, 1, 2));
    j.nets[8].terminals[1] = term(6500, 8900, 0);
    j.nets[8].wires.push((1, 3, 4, 4));
    let fixed = vec![pin_shape(2, 3500, 5500), pin_shape(8, 6500, 8900)];
    let at = |threads| {
        craft_kernel::run_at(threads, || {
            let e = eco(&j, fixed.clone(), &r0.routes);
            (e.result.routes, e.report.changed, e.report.rerouted)
        })
        .unwrap()
    };
    let one = at(1);
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}

#[test]
fn a_violation_the_input_already_had_is_repaired_with_the_rest() {
    let i = rows();
    let r0 = full(&i);
    let mut metal = r0.routes.clone();
    // A stub of net 9 that ends on the wire of net 10: a short the ECO did not make.
    metal[9].wires.push(RoutedWire {
        layer: 0,
        a: Point { x: 4100, y: 9500 },
        b: Point { x: 4100, y: 10500 },
    });
    let mut j = i.clone();
    j.nets[3].terminals.push(term(3500, 3900, 0));
    j.nets[3].wires.push((1, 1, 1, 1));
    let fixed = vec![pin_shape(3, 3500, 3900)];
    let e = eco(&j, fixed.clone(), &metal);
    assert_eq!(e.report.changed, [(3, Why::NewPin)]);
    assert!(
        e.report.rerouted.contains(&9) || e.report.rerouted.contains(&10),
        "{:?}",
        e.report.rerouted
    );
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert_eq!(violations(&j, &e.result, fixed), 0);
}

/// Net 50: two pins on either side of the clip edge at y = 14000, joined by a step of the first
/// layer against its direction, and a third pin the metal does not reach.
fn stepped() -> (DetailedInput, Vec<RoutedNet>, Vec<Shape>) {
    let i = rows();
    let r0 = full(&i);
    let mut j = i.clone();
    j.nets.push(net(
        50,
        vec![
            term(500, 13500, 0),
            term(500, 14500, 0),
            term(3500, 14500, 0),
        ],
    ));
    let mut metal = r0.routes.clone();
    metal.push(RoutedNet {
        wires: vec![RoutedWire {
            layer: 0,
            a: Point { x: 500, y: 13500 },
            b: Point { x: 500, y: 14500 },
        }],
        vias: Vec::new(),
    });
    let fixed = vec![
        pin_shape(50, 500, 13500),
        pin_shape(50, 500, 14500),
        pin_shape(50, 3500, 14500),
    ];
    (j, metal, fixed)
}

#[test]
fn a_step_against_the_direction_of_a_layer_in_the_old_metal_guides_a_route_across_a_clip_edge() {
    let (j, metal, fixed) = stepped();
    let e = eco(&j, fixed.clone(), &metal);
    assert_eq!(e.report.changed, [(12, Why::NewPin)]);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert_eq!(violations(&j, &e.result, fixed), 0);
}

#[test]
fn rows_1_and_2_route_the_changed_nets_again_while_the_edit_has_violations() {
    let i = rows();
    let r0 = full(&i);
    let mut j = i.clone();
    // Net 2 has no metal and a pin on the wire of net 5: row 0 cannot join it without a short.
    let mut metal = r0.routes.clone();
    metal[2] = RoutedNet::default();
    j.nets[2].terminals.push(term(3500, 5500, 0));
    j.nets[2].wires.push((1, 1, 1, 2));
    let fixed = vec![pin_shape(2, 3500, 5500)];
    let e = eco(&j, fixed, &metal);
    let it = &e.result.repair.iterations;
    assert!(it[0].violations > 0, "row 0 {:?}", it[0]);
    assert!(it[1].clips_run > 0 && it[1].ripped > 0, "row 1 {:?}", it[1]);
    assert!(it[2].clips_run > 0 && it[2].ripped > 0, "row 2 {:?}", it[2]);
}

/// A die of 24 GCells with one net of two pins 44000 apart on the first layer, routed.
fn long_net() -> (DetailedInput, Vec<RoutedNet>) {
    let mut i = input(
        24,
        vec![net(0, vec![term(500, 500, 0), term(44500, 500, 0)])],
    );
    i.nets[0].wires.push((0, 0, 0, 22));
    let r = route(
        &i,
        store_of(tech(|_| {}), Vec::new()),
        &options(),
        &Job::default(),
        &Live::none(),
        &crate::common::units(3),
    )
    .unwrap();
    assert_eq!(r.opens, Vec::<u32>::new());
    (i, r.routes)
}

/// True when the wires of `r` on `layer` along `y` cover `x0` to `x1` without a gap.
fn covers(r: &RoutedNet, layer: u8, y: i32, x0: i32, x1: i32) -> bool {
    let mut spans: Vec<(i32, i32)> = r
        .wires
        .iter()
        .filter(|w| w.layer == layer && w.a.y == y && w.b.y == y)
        .map(|w| (w.a.x.min(w.b.x), w.a.x.max(w.b.x)))
        .collect();
    spans.sort_unstable();
    let mut at = x0;
    for (lo, hi) in spans {
        if lo <= at {
            at = at.max(hi);
        }
    }
    at >= x1
}

#[test]
fn a_net_with_a_new_pin_keeps_every_old_shape_outside_the_window_and_the_stub_joins() {
    let (i, metal) = long_net();
    let mut j = i.clone();
    j.nets[0].terminals.push(term(22500, 1100, 0));
    j.nets[0].wires.push((1, 11, 0, 0));
    let fixed = vec![pin_shape(0, 22500, 1100)];
    let e = eco(&j, fixed.clone(), &metal);
    assert_eq!(e.report.changed, [(0, Why::NewPin)]);
    assert_eq!(e.report.fell_back, Vec::<u32>::new());
    assert_eq!(e.result.opens, Vec::<u32>::new());
    // The clips are 7 GCells (14000 DBU) wide: the ends of the net are far outside the window.
    assert!(covers(&e.result.routes[0], 0, 500, 500, 8000));
    assert!(covers(&e.result.routes[0], 0, 500, 38000, 44500));
    // The new pin is on the metal of the net.
    assert!(
        e.result.routes[0]
            .wires
            .iter()
            .any(|w| w.a.y == 1100 || w.b.y == 1100 || w.a.x == 22500 || w.b.x == 22500),
        "{:?}",
        e.result.routes[0]
    );
    assert_eq!(violations(&j, &e.result, fixed), 0);
}

#[test]
fn two_new_pins_on_one_net_are_both_joined_to_its_metal() {
    let (i, metal) = long_net();
    let mut j = i.clone();
    j.nets[0].terminals.push(term(22500, 1100, 0));
    j.nets[0].terminals.push(term(30500, 900, 0));
    j.nets[0].wires.push((1, 11, 0, 0));
    j.nets[0].wires.push((1, 15, 0, 0));
    let fixed = vec![pin_shape(0, 22500, 1100), pin_shape(0, 30500, 900)];
    let e = eco(&j, fixed.clone(), &metal);
    assert_eq!(e.report.changed, [(0, Why::NewPin)]);
    assert_eq!(e.report.fell_back, Vec::<u32>::new());
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert!(covers(&e.result.routes[0], 0, 500, 500, 8000));
    assert!(covers(&e.result.routes[0], 0, 500, 38000, 44500));
    assert_eq!(violations(&j, &e.result, fixed), 0);
}

#[test]
fn a_new_pin_just_across_a_clip_edge_from_its_metal_is_joined_in_the_next_row_and_keeps_its_metal()
{
    // The wire runs along y = 13900, the clips of row 0 end at y = 14000 and the new pin is above.
    let mut i = input(
        24,
        vec![net(0, vec![term(500, 13900, 0), term(44500, 13900, 0)])],
    );
    i.nets[0].wires.push((0, 6, 0, 22));
    let r = route(
        &i,
        store_of(tech(|_| {}), Vec::new()),
        &options(),
        &Job::default(),
        &Live::none(),
        &crate::common::units(3),
    )
    .unwrap();
    assert_eq!(r.opens, Vec::<u32>::new());
    let mut j = i.clone();
    j.nets[0].terminals.push(term(22500, 14500, 0));
    j.nets[0].wires.push((1, 11, 6, 7));
    let fixed = vec![pin_shape(0, 22500, 14500)];
    let e = eco(&j, fixed.clone(), &r.routes);
    assert_eq!(e.report.changed, [(0, Why::NewPin)]);
    assert_eq!(e.report.fell_back, Vec::<u32>::new());
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert!(covers(&e.result.routes[0], 0, 13900, 500, 8000));
    assert!(covers(&e.result.routes[0], 0, 13900, 38000, 44500));
    assert_eq!(violations(&j, &e.result, fixed), 0);
}

#[test]
fn a_new_pin_with_no_metal_of_its_net_in_its_window_falls_back_to_a_full_route() {
    let (i, metal) = long_net();
    let mut j = i.clone();
    // Far from the wire: the clips of the pin hold no metal of the net.
    j.nets[0].terminals.push(term(22500, 40100, 0));
    j.nets[0].wires.push((1, 11, 0, 20));
    let fixed = vec![pin_shape(0, 22500, 40100)];
    let e = eco(&j, fixed.clone(), &metal);
    assert_eq!(e.report.changed, [(0, Why::NewPin)]);
    assert_eq!(e.report.fell_back, [0]);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert_eq!(violations(&j, &e.result, fixed), 0);
}

#[test]
fn a_net_with_a_new_pin_is_the_same_at_one_and_eight_threads() {
    let (i, metal) = long_net();
    let mut j = i.clone();
    j.nets[0].terminals.push(term(22500, 1100, 0));
    j.nets[0].wires.push((1, 11, 0, 0));
    let fixed = vec![pin_shape(0, 22500, 1100)];
    let at = |threads| {
        craft_kernel::run_at(threads, || {
            let e = eco(&j, fixed.clone(), &metal);
            (e.result.routes, e.report.changed, e.report.fell_back)
        })
        .unwrap()
    };
    assert_eq!(at(1), at(8));
}

#[test]
fn the_eco_ends_when_no_changed_net_is_open_and_the_violations_are_no_more_than_allowed() {
    let i = rows();
    let r0 = full(&i);
    let mut j = i.clone();
    // Net 2 has no metal and a pin on the wire of net 5: row 0 leaves violations.
    let mut metal = r0.routes.clone();
    metal[2] = RoutedNet::default();
    j.nets[2].terminals.push(term(3500, 5500, 0));
    j.nets[2].wires.push((1, 1, 1, 2));
    let fixed = vec![pin_shape(2, 3500, 5500)];
    let all = eco(&j, fixed.clone(), &metal);
    assert_eq!(all.result.repair.stop, RepairStop::Clean);
    assert!(all.result.repair.iterations.len() > 1);
    let first = all.result.repair.iterations[0].violations;
    assert!(first > 0);
    let some = eco_allowing(&j, fixed, &metal, first as u64);
    assert_eq!(some.result.repair.stop, RepairStop::Settled);
    assert_eq!(some.result.repair.iterations.len(), 1);
    assert_eq!(some.result.opens, Vec::<u32>::new());
}

/// Four long nets, from x = 500 to x = 58500 on a die of 30 `GCell`s, so a clip holds a part of
/// a net only.
fn wide() -> DetailedInput {
    let nets = (0..4)
        .map(|k| {
            let y = 500 + 1000 * k;
            let mut n = net(k as u32, vec![term(500, y, 0), term(58500, y, 0)]);
            n.wires.push((0, (y / 2000) as u16, 0, 29));
            n
        })
        .collect();
    input(30, nets)
}

#[test]
fn a_net_that_keeps_its_metal_leaves_the_eco_without_the_loop_it_had() {
    let i = wide();
    let r0 = full(&i);
    assert_eq!(r0.opens, Vec::<u32>::new());
    let mut j = i.clone();
    j.nets[1].terminals.push(term(3500, 1900, 0));
    j.nets[1].wires.push((1, 1, 0, 0));
    // The old metal of net 1 holds a loop far from the new pin: a detour round the wire.
    let mut metal = r0.routes.clone();
    for (a, b) in [
        ((50500, 1500), (50500, 1700)),
        ((50500, 1700), (52500, 1700)),
        ((52500, 1500), (52500, 1700)),
    ] {
        metal[1].wires.push(RoutedWire {
            layer: 0,
            a: Point { x: a.0, y: a.1 },
            b: Point { x: b.0, y: b.1 },
        });
    }
    metal[1].wires.sort_unstable();
    let t = tech(|_| {});
    assert_eq!(
        independent_cycles(&j, &t, &options(), 1, &metal[1]).unwrap(),
        1
    );
    let e = eco(&j, vec![pin_shape(1, 3500, 1900)], &metal);
    assert_eq!(e.report.changed, [(1, Why::NewPin)]);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    for (k, r) in e.result.routes.iter().enumerate() {
        assert_eq!(
            independent_cycles(&j, &t, &options(), k, r).unwrap(),
            0,
            "net {k}"
        );
    }
    let far = |r: &RoutedNet| r.wires.iter().any(|w| w.a.x >= 50500 && w.a.y != 1500);
    assert!(!far(&e.result.routes[1]), "the loop is gone");
}

/// The ECO of `i` with `o` and the technology `t`.
fn eco_in(
    i: &DetailedInput,
    t: sc_drc::Tech,
    fixed: Vec<Shape>,
    metal: &[RoutedNet],
    o: &DetailedOptions,
) -> EcoResult {
    route_eco(
        i,
        store_of(t, fixed),
        metal,
        0,
        &sc_route::detailed::RunEnv {
            options: o,
            job: &Job::default(),
            live: &Live::none(),
            rows: &crate::common::units(3),
        },
        &mut |_| {},
    )
    .unwrap()
}

fn wire(layer: u8, a: (i32, i32), b: (i32, i32)) -> RoutedWire {
    RoutedWire {
        layer,
        a: Point { x: a.0, y: a.1 },
        b: Point { x: b.0, y: b.1 },
    }
}

#[test]
fn a_net_the_check_cannot_judge_keeps_its_metal_and_is_counted_as_holding_a_loop() {
    let i = wide();
    let r0 = full(&i);
    let mut j = i.clone();
    j.nets[1].terminals.push(term(3500, 1900, 0));
    j.nets[1].wires.push((1, 1, 0, 0));
    // A pin on a stub that lies 20 DBU above the wire, over a detour of the wire: the stub joins
    // the net by its shape only, so the graph of points cannot join that pin, and the loop of the
    // detour stays.
    j.nets[1].terminals.push(term(51400, 1520, 0));
    let mut metal = r0.routes.clone();
    let far = [
        wire(0, (50500, 1500), (50500, 1700)),
        wire(0, (50500, 1700), (52500, 1700)),
        wire(0, (52500, 1500), (52500, 1700)),
        wire(0, (51000, 1520), (51400, 1520)),
    ];
    metal[1].wires.extend(far);
    metal[1].wires.sort_unstable();
    let t = tech(|_| {});
    assert_eq!(
        independent_cycles(&j, &t, &options(), 1, &metal[1]).unwrap(),
        1
    );
    let e = eco(&j, vec![pin_shape(1, 3500, 1900)], &metal);
    assert_eq!(e.report.changed, [(1, Why::NewPin)]);
    assert_eq!(e.result.loops_left, [1]);
    let kept: u64 = e
        .result
        .repair
        .iterations
        .iter()
        .map(|i| i.loops_kept)
        .sum();
    assert!(kept >= 1, "the net is counted by the repair");
    for w in far {
        assert!(e.result.routes[1].wires.contains(&w), "{w:?} is kept");
    }
}

#[test]
fn a_removal_that_leaves_more_violations_in_the_last_iteration_is_taken_back() {
    let i = wide();
    let r0 = full(&i);
    let mut j = i.clone();
    j.nets[1].terminals.push(term(3500, 1900, 0));
    j.nets[1].wires.push((1, 1, 0, 0));
    // A pin in the middle of the short side of a ring on the second layer, which hangs on the
    // wire by two vias. The ring is a loop; without it the half of the short side that the pin
    // needs is under the minimum area of the layer, which the ring met.
    j.nets[1].terminals.push(term(50600, 1500, 1));
    let via = |x| RoutedVia {
        via: 0,
        at: Point { x, y: 1500 },
    };
    let mut metal = r0.routes.clone();
    metal[1].wires.extend([
        wire(1, (50500, 1500), (50600, 1500)),
        wire(1, (50600, 1500), (50700, 1500)),
        wire(1, (50500, 1500), (50500, 3500)),
        wire(1, (50500, 3500), (50700, 3500)),
        wire(1, (50700, 1500), (50700, 3500)),
    ]);
    metal[1].vias.extend([via(50500), via(50700)]);
    metal[1].wires.sort_unstable();
    metal[1].vias.sort_unstable();
    let area = |rules: &mut [craft_db::library::LayerRules]| rules[2].area_um2 = Some(0.15);
    let t = tech(area);
    let last = DetailedOptions {
        iterations: 0,
        ..options()
    };
    let pin = vec![pin_shape(1, 3500, 1900)];
    let e = eco_in(&j, tech(area), pin.clone(), &metal, &last);
    let r = &e.result;
    assert_eq!(r.loops_left, [1], "{:?}", r.routes[1]);
    // The ring is in the routes, and the violations the repair counted are those of the routes.
    let ring = |r: &RoutedNet| {
        r.wires
            .iter()
            .filter(|w| w.layer == 1 && w.a.x >= 50500)
            .count()
    };
    assert_eq!(ring(&r.routes[1]), 5);
    let kept = rules_with(&t, &j, r, pin.clone()).len();
    assert_eq!(
        r.repair.iterations.last().unwrap().violations as usize,
        kept
    );
    // The totals of the iteration are those of the routes with the ring.
    let totals = |r: &DetailedResult| {
        let wire: i64 = r
            .routes
            .iter()
            .flat_map(|n| &n.wires)
            .map(|w| i64::from((w.a.x - w.b.x).abs() + (w.a.y - w.b.y).abs()))
            .sum();
        let vias: usize = r.routes.iter().map(|n| n.vias.len()).sum();
        (wire as u64, vias as u64)
    };
    let last_it = r.repair.iterations.last().unwrap();
    assert_eq!(totals(r), (last_it.wire_dbu, last_it.vias));
    // The same routes without the loop have more.
    let mut cut = r.clone();
    cut.routes[1] = without_loops(&j, &t, &options(), 1, &r.routes[1]).unwrap();
    assert_eq!(
        independent_cycles(&j, &t, &options(), 1, &cut.routes[1]).unwrap(),
        0
    );
    assert!(totals(&cut).0 < totals(r).0 && totals(&cut).1 < totals(r).1);
    let worse = rules_with(&t, &j, &cut, pin).len();
    assert!(worse > kept, "{worse} against {kept}");
    assert_eq!(
        r.repair.iterations.last().unwrap().loops_kept,
        1,
        "the net is counted"
    );
}

#[test]
fn an_eco_checks_again_only_the_tiles_around_the_metal_it_changed() {
    // A die of 40 by 40 `GCell`s: a clip of the repair is a small part of it.
    let mut i = rows();
    let wide = input(40, std::mem::take(&mut i.nets));
    let i = wide;
    let r0 = full(&i);
    let mut j = i.clone();
    j.nets[3].terminals.push(term(3500, 3900, 0));
    j.nets[3].wires.push((1, 1, 1, 1));
    // Obstructions on the top layer, all over the die, give the check many small tiles (a tile
    // holds a few thousand shapes).
    let mut fixed = vec![pin_shape(3, 3500, 3900)];
    for x in (100..79900).step_by(250) {
        for y in (200..79800).step_by(250) {
            fixed.push(Shape {
                layer: 4,
                owner: Owner::Obstruction(0),
                rect: rect(x, y, x + 40, y + 40),
                class: Class::Fixed,
                mask: None,
            });
        }
    }
    let e = eco(&j, fixed.clone(), &r0.routes);
    let r = &e.result.repair;
    assert_eq!(e.report.rerouted, [3]);
    assert!(r.tiles >= 16, "tiles: {}", r.tiles);
    // Only the tiles around the shapes the edits removed and added are checked again, not the
    // clips of the colour: one net changes, a small part of the die is checked.
    assert!(r.rechecked_tiles > 0, "an edit checks the tiles it touched");
    let rows = r.iterations.len() as u64;
    assert!(
        r.rechecked_tiles * 4 < r.tiles * rows,
        "rechecked {} tiles of {} in {} rows",
        r.rechecked_tiles,
        r.tiles,
        rows
    );
    // What the narrow check leaves is the answer of a full one.
    assert_eq!(violations(&j, &e.result, fixed), 0);
}

/// The wires of `r` on layer 0 along x = `x` (a vertical branch).
fn vertical_at(r: &RoutedNet, x: i32) -> Vec<RoutedWire> {
    r.wires
        .iter()
        .filter(|w| w.layer == 0 && w.a.x == x && w.b.x == x && w.a.y != w.b.y)
        .copied()
        .collect()
}

/// The long net with `branch` added to its metal: the input and the metal.
fn with_branch(branch: &[RoutedWire]) -> (DetailedInput, Vec<RoutedNet>) {
    let (i, mut metal) = long_net();
    metal[0].wires.extend_from_slice(branch);
    (i, metal)
}

/// `i` with a pin added to net 0 at (5500, 1100), which its metal does not reach and which is
/// far from the branches of the tests.
fn new_pin(i: &DetailedInput) -> DetailedInput {
    let mut j = i.clone();
    j.nets[0].terminals.push(term(5500, 1100, 0));
    j.nets[0].wires.push((1, 2, 0, 0));
    j
}

#[test]
fn a_changed_net_loses_a_branch_in_the_middle_that_ends_in_no_pin() {
    let (i, metal) = with_branch(&[wire(0, (30500, 500), (30500, 900))]);
    let j = new_pin(&i);
    let fixed = vec![pin_shape(0, 5500, 1100)];
    let e = eco(&j, fixed, &metal);
    assert_eq!(e.report.changed, [(0, Why::NewPin)]);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert_eq!(vertical_at(&e.result.routes[0], 30500), Vec::new());
    assert!(
        covers(&e.result.routes[0], 0, 500, 5500, 44500),
        "{:?}",
        e.result.routes[0]
    );
}

#[test]
fn a_branch_that_leaves_a_crossing_of_two_wires_goes_in_both_directions() {
    // The wire along y crosses the wire along x inside both: each half is a branch.
    let (i, metal) = with_branch(&[wire(0, (30500, 100), (30500, 900))]);
    let j = new_pin(&i);
    let fixed = vec![pin_shape(0, 5500, 1100)];
    let e = eco(&j, fixed, &metal);
    assert_eq!(e.report.changed, [(0, Why::NewPin)]);
    assert_eq!(vertical_at(&e.result.routes[0], 30500), Vec::new());
    assert!(covers(&e.result.routes[0], 0, 500, 5500, 44500));
}

#[test]
fn a_net_next_to_its_driver_with_a_new_pin_loses_the_old_long_wire() {
    let (i, metal) = long_net();
    let mut j = i.clone();
    // The sink at the far end is gone; a new pin sits a few GCells from the driver, off the wire.
    j.nets[0].terminals = vec![term(500, 500, 0), term(2500, 1100, 0)];
    j.nets[0].wires.push((1, 1, 0, 0));
    let fixed = vec![pin_shape(0, 2500, 1100)];
    let e = eco(&j, fixed.clone(), &metal);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    let far = e.result.routes[0]
        .wires
        .iter()
        .map(|w| w.a.x.max(w.b.x))
        .max()
        .unwrap();
    assert!(far < 10000, "the old wire is left up to x = {far}");
    assert_eq!(violations(&j, &e.result, fixed), 0);
}

#[test]
fn a_net_the_eco_does_not_change_keeps_its_dead_end_shape_by_shape() {
    let branch = wire(0, (30500, 500), (30500, 900));
    let (i, metal) = with_branch(&[branch]);
    let e = eco(&i, Vec::new(), &metal);
    assert_eq!(e.report.changed, []);
    assert_eq!(e.report.rerouted, Vec::<u32>::new());
    assert_eq!(vertical_at(&e.result.routes[0], 30500), [branch]);
    assert!(covers(&e.result.routes[0], 0, 500, 500, 44500));
}

#[test]
fn a_held_branch_of_a_changed_net_stays() {
    let branch = wire(0, (30500, 500), (30500, 900));
    let (i, metal) = with_branch(&[branch]);
    let mut j = new_pin(&i);
    j.held = sc_route::detailed::held::Held::new(vec![sc_route::detailed::held::HeldNet {
        net: 0,
        route: RoutedNet {
            wires: vec![branch],
            vias: Vec::new(),
        },
        shapes: Vec::new(),
    }]);
    let fixed = vec![pin_shape(0, 5500, 1100)];
    let e = eco(&j, fixed, &metal);
    assert!(
        !vertical_at(&e.result.routes[0], 30500).is_empty(),
        "{:?}",
        e.result.routes[0]
    );
}

#[test]
fn a_far_pin_that_moved_a_little_keeps_the_trunk_that_leads_to_it() {
    let (i, metal) = long_net();
    let mut j = i.clone();
    // The sink at the far end moved up by a track pitch; the metal still ends at the old point.
    j.nets[0].terminals[1] = term(44500, 1100, 0);
    j.nets[0].wires.push((1, 22, 0, 0));
    let fixed = vec![pin_shape(0, 44500, 1100)];
    let e = eco(&j, fixed.clone(), &metal);
    assert_eq!(e.report.changed, [(0, Why::NewPin)]);
    assert_eq!(e.report.fell_back, Vec::<u32>::new());
    assert_eq!(e.result.opens, Vec::<u32>::new());
    // The trunk is the metal it was, up to the clips that join the pin.
    assert!(
        covers(&e.result.routes[0], 0, 500, 500, 40000),
        "{:?}",
        e.result.routes[0]
    );
    assert_eq!(violations(&j, &e.result, fixed), 0);
}
