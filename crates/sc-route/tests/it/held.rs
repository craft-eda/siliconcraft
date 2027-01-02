//! Held metal in the ECO route: a hop that the antenna repair made stays while the net around it
//! and the neighbours are routed again.
//!
//! Layers: `m1` (0, horizontal), `m2` (1, vertical) and `m3` (2, horizontal) of the router, GCells
//! of 2000 DBU, wires 100 wide. Net 0 is a vertical wire on `m2` at x = 1100 from y = 500 to
//! y = 6500 with a hop to `m3` between y = 3100 and y = 3500 (two `v23` vias and an `m3` wire).

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "small numbers in test code"
)]

use craft_api::live::Live;
use craft_core::geom::{Point, Rect};
use craft_kernel::Job;
use sc_drc::shape::rect;
use sc_route::detailed::eco::{EcoResult, Why, route_eco};
use sc_route::detailed::held::{Held, HeldNet};
use sc_route::detailed::{
    DetailedInput, RoutedNet, RoutedVia, RoutedWire, Terminal, independent_cycles,
};

use crate::detailed::{cheap, input, net, rules_with, store_of, tech, term};

const X: i32 = 1100;
const LOW: i32 = 3100;
const HIGH: i32 = 3500;

fn pt(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn wire(layer: u8, a: Point, b: Point) -> RoutedWire {
    RoutedWire { layer, a, b }
}

fn via23(at: Point) -> RoutedVia {
    RoutedVia { via: 1, at }
}

/// The hop of net 0: the `m3` wire and the two vias.
fn hop() -> RoutedNet {
    RoutedNet {
        wires: vec![wire(2, pt(X, LOW), pt(X, HIGH))],
        vias: vec![via23(pt(X, LOW)), via23(pt(X, HIGH))],
    }
}

/// The shapes of the hop by library layer (`m2` is 2, `v2` 3, `m3` 4): the wire and the vias.
fn hop_shapes() -> Vec<(u16, Rect)> {
    let mut s = vec![(4, rect(X - 50, LOW - 50, X + 50, HIGH + 50))];
    for y in [LOW, HIGH] {
        s.push((2, rect(X - 50, y - 50, X + 50, y + 50)));
        s.push((3, rect(X - 30, y - 30, X + 30, y + 30)));
        s.push((4, rect(X - 50, y - 50, X + 50, y + 50)));
    }
    s
}

fn held_net0() -> Held {
    Held::new(vec![HeldNet {
        net: 0,
        route: hop(),
        shapes: hop_shapes(),
    }])
}

/// Net 0 in one piece: `m2` below and above the hop, and the hop.
fn net0_metal() -> RoutedNet {
    let mut r = hop();
    r.wires.push(wire(1, pt(X, 500), pt(X, LOW)));
    r.wires.push(wire(1, pt(X, HIGH), pt(X, 6500)));
    r.wires.sort_unstable();
    r.vias.sort_unstable();
    r
}

/// Net 1 crosses the hop: a wire on `m3` along y = 3300 from x = 500 to x = 2500.
fn neighbour_metal() -> RoutedNet {
    RoutedNet {
        wires: vec![wire(2, pt(500, 3300), pt(2500, 3300))],
        vias: Vec::new(),
    }
}

fn design() -> DetailedInput {
    let mut n0 = net(0, vec![term(X, 500, 1), term(X, 6500, 1)]);
    n0.wires.push((1, 0, 0, 3));
    n0.vias.push((1, 0, 1));
    let mut n1 = net(1, vec![term(500, 3300, 2), term(2500, 3300, 2)]);
    n1.wires.push((2, 1, 0, 1));
    let mut n2 = net(2, vec![term(X, 4900, 1), term(X, 5500, 1)]);
    n2.wires.push((1, 0, 2, 2));
    input(8, vec![n0, n1, n2])
}

fn run_eco(i: &DetailedInput, metal: &[RoutedNet]) -> EcoResult {
    route_eco(
        i,
        store_of(tech(|_| {}), Vec::new()),
        metal,
        0,
        &sc_route::detailed::RunEnv {
            options: &cheap(8),
            job: &Job::default(),
            live: &Live::none(),
            rows: &crate::common::units(3),
        },
        &mut |_| {},
    )
    .unwrap()
}

fn with_held(held: Held) -> DetailedInput {
    DetailedInput { held, ..design() }
}

/// The wire of `r` that contains `w` on its layer and line.
fn holds_wire(r: &RoutedNet, w: &RoutedWire) -> bool {
    r.wires.iter().any(|x| {
        x.layer == w.layer
            && x.a.x.min(x.b.x) <= w.a.x.min(w.b.x)
            && x.a.x.max(x.b.x) >= w.a.x.max(w.b.x)
            && x.a.y.min(x.b.y) <= w.a.y.min(w.b.y)
            && x.a.y.max(x.b.y) >= w.a.y.max(w.b.y)
    })
}

fn holds_hop(r: &RoutedNet) -> bool {
    let h = hop();
    h.wires.iter().all(|w| holds_wire(r, w)) && h.vias.iter().all(|v| r.vias.contains(v))
}

fn violations(i: &DetailedInput, e: &EcoResult) -> usize {
    rules_with(&tech(|_| {}), i, &e.result, Vec::new()).len()
}

/// Net 2 lies on the wire of net 0 above the hop: the two short there, so the repair rips net 0
/// in a clip that holds the hop.
fn sharing_metal() -> RoutedNet {
    RoutedNet {
        wires: vec![wire(1, pt(X, 4900), pt(X, 5500))],
        vias: Vec::new(),
    }
}

fn metal() -> Vec<RoutedNet> {
    vec![net0_metal(), neighbour_metal(), sharing_metal()]
}

#[test]
fn the_metal_of_the_fixture_is_a_short_the_eco_has_to_clear() {
    let i = design();
    // The neighbour runs over the hop: the two nets short.
    let e = EcoResult {
        result: sc_route::detailed::DetailedResult {
            routes: metal(),
            ..Default::default()
        },
        report: sc_route::detailed::eco::EcoReport::default(),
    };
    assert!(violations(&i, &e) > 0);
}

#[test]
fn a_held_hop_stays_and_the_neighbour_over_it_is_moved() {
    let i = with_held(held_net0());
    let e = run_eco(&i, &metal());
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert!(holds_hop(&e.result.routes[0]), "{:?}", e.result.routes[0]);
    assert_ne!(e.result.routes[1], neighbour_metal());
    assert_eq!(violations(&i, &e), 0);
    // Net 0 is ripped for its short with net 2, and keeps the hop.
    assert!(e.report.rerouted.contains(&0), "{:?}", e.report.rerouted);
    assert!(e.report.rerouted.contains(&1), "{:?}", e.report.rerouted);
    assert_eq!(e.report.held_open, Vec::<u32>::new());
}

#[test]
fn without_the_hold_the_repair_that_rips_the_net_takes_the_hop_with_it() {
    // The same input with no held metal: net 2 shorts with net 0 above the hop, the repair rips
    // net 0 in a clip that holds the hop and routes it straight.
    let i = design();
    let e = run_eco(&i, &metal());
    assert_eq!(violations(&i, &e), 0);
    assert!(!holds_hop(&e.result.routes[0]), "{:?}", e.result.routes[0]);
}

#[test]
fn a_net_that_is_routed_from_nothing_at_the_start_keeps_its_held_hop() {
    // Net 0 has only its hop: its pins are not reached, so the net starts again (row 0).
    let i = with_held(held_net0());
    let m = [hop(), RoutedNet::default()];
    let mut j = i.clone();
    // Net 1 is no part of this case.
    j.nets.truncate(1);
    let e = route_eco(
        &j,
        store_of(tech(|_| {}), Vec::new()),
        &m[..1],
        0,
        &sc_route::detailed::RunEnv {
            options: &cheap(8),
            job: &Job::default(),
            live: &Live::none(),
            rows: &crate::common::units(3),
        },
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(e.report.changed, [(0, Why::OpenPin)]);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert!(holds_hop(&e.result.routes[0]), "{:?}", e.result.routes[0]);
}

#[test]
fn a_hold_that_the_result_does_not_keep_whole_is_reported_open() {
    // The held metal names a via the metal does not have: the hold cannot be whole.
    let mut h = held_net0();
    let mut n = h.nets()[0].clone();
    n.route.vias.push(via23(pt(X, 5500)));
    h = Held::new(vec![n]);
    let i = with_held(h);
    let e = run_eco(&i, &metal());
    assert_eq!(e.report.held_open, [0]);
}

#[test]
fn the_held_eco_is_the_same_at_any_thread_count() {
    let i = with_held(held_net0());
    let at = |threads| {
        craft_kernel::run_at(threads, || {
            let e = run_eco(&i, &metal());
            (e.result.routes, e.report.rerouted, e.report.held_open)
        })
        .unwrap()
    };
    let one = at(1);
    assert_eq!(one, at(2));
    assert_eq!(one, at(8));
}

fn run_eco_rules(
    i: &DetailedInput,
    metal: &[RoutedNet],
    rules: impl Fn(&mut [craft_db::library::LayerRules]) + Copy,
) -> EcoResult {
    route_eco(
        i,
        store_of(tech(rules), Vec::new()),
        metal,
        0,
        &sc_route::detailed::RunEnv {
            options: &cheap(8),
            job: &Job::default(),
            live: &Live::none(),
            rows: &crate::common::units(3),
        },
        &mut |_| {},
    )
    .unwrap()
}

/// A minimum area of 0.03 square microns on `m2`: a lone `v23` pad of 0.01 breaks it.
fn m2_area(rules: &mut [craft_db::library::LayerRules]) {
    rules[2].area_um2 = Some(0.03);
}

#[test]
fn a_hop_end_with_no_metal_of_the_net_below_it_is_joined_by_the_eco_and_breaks_no_minimum_area() {
    // Net 0 has its pin at y = 3900 above the hop and no `m2` there: the far via of the hop
    // has only its own pad on `m2`. The pin is open, the metal below stays, and the window
    // of the open pin joins it to the hop end.
    let mut n0 = net(0, vec![term(X, 500, 1), term(X, 3900, 1)]);
    n0.wires.push((1, 0, 0, 1));
    n0.vias.push((1, 0, 1));
    let i = DetailedInput {
        held: held_net0(),
        ..input(8, vec![n0])
    };
    let mut m = hop();
    m.wires.push(wire(1, pt(X, 500), pt(X, LOW)));
    m.wires.sort_unstable();
    let e = run_eco_rules(&i, &[m], m2_area);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert!(holds_hop(&e.result.routes[0]), "{:?}", e.result.routes[0]);
    assert_eq!(e.report.held_open, Vec::<u32>::new());
    let v = rules_with(&tech(m2_area), &i, &e.result, Vec::new());
    assert_eq!(v, vec![], "{:?}", e.result.routes[0]);
}

#[test]
fn a_lone_hop_pad_is_a_minimum_area_violation_that_the_hold_check_reports() {
    // The result a router could leave without the check: the hop with its far end alone.
    let i = DetailedInput {
        held: held_net0(),
        ..input(8, vec![net(0, vec![term(X, 500, 1), term(X, 3100, 1)])])
    };
    let mut m = hop();
    m.wires.push(wire(1, pt(X, 500), pt(X, LOW)));
    m.wires.sort_unstable();
    let e = run_eco_rules(&i, &[m], m2_area);
    // The pins are joined without the far end of the hop, which is a stub.
    assert_eq!(e.report.held_open, [0]);
    let v = rules_with(&tech(m2_area), &i, &e.result, Vec::new());
    assert!(v.iter().any(|x| x.0 == sc_drc::Rule::MinArea), "{v:?}");
    // Released, the same net is repaired as any other: the stub goes.
    let released = DetailedInput {
        held: i.held.without(&[0]),
        ..i.clone()
    };
    let mut m = hop();
    m.wires.push(wire(1, pt(X, 500), pt(X, LOW)));
    m.wires.sort_unstable();
    let e = run_eco_rules(&released, &[m], m2_area);
    let v = rules_with(&tech(m2_area), &released, &e.result, Vec::new());
    assert_eq!(v, vec![], "{:?}", e.result.routes[0]);
    assert_eq!(e.report.held_open, Vec::<u32>::new());
}

/// A tall design: net 0 is a vertical wire on `m2` from y = 500 to y = 28500 with a hop to `m3`
/// across the clip edge at y = 14000 (the first row cuts the die in clips of 14000 DBU): the near
/// end of the hop is in the clip that rips the net, the far end is not. Net 1 lies on the wire
/// of net 0 at y = 11900 to 12300, so the clip rips net 0 below the hop.
fn tall() -> (DetailedInput, Vec<RoutedNet>) {
    let (a, b) = (13_700, 14_300);
    let mut n0 = net(0, vec![term(X, 500, 1), term(X, 28_500, 1)]);
    n0.wires.push((1, 0, 0, 14));
    let mut n1 = net(1, vec![term(X, 11_900, 1), term(X, 12_300, 1)]);
    n1.wires.push((1, 0, 5, 6));
    let hop = RoutedNet {
        wires: vec![wire(2, pt(X, a), pt(X, b))],
        vias: vec![via23(pt(X, a)), via23(pt(X, b))],
    };
    let held = Held::new(vec![HeldNet {
        net: 0,
        route: hop.clone(),
        shapes: Vec::new(),
    }]);
    let mut m0 = hop;
    m0.wires.push(wire(1, pt(X, 500), pt(X, a)));
    m0.wires.push(wire(1, pt(X, b), pt(X, 28_500)));
    m0.wires.sort_unstable();
    let m1 = RoutedNet {
        wires: vec![wire(1, pt(X, 11_900), pt(X, 12_300))],
        vias: Vec::new(),
    };
    (
        DetailedInput {
            held,
            ..input(15, vec![n0, n1])
        },
        vec![m0, m1],
    )
}

#[test]
fn a_hop_whose_near_end_is_ripped_with_its_net_is_joined_at_that_end() {
    let (i, m) = tall();
    let e = run_eco_rules(&i, &m, m2_area);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert!(e.report.rerouted.contains(&0), "{:?}", e.report.rerouted);
    let r = &e.result.routes[0];

    // The wire that joined the near end of the hop to the rest of the net is rebuilt: the
    // pad of the hop via is not alone on `m2`.
    assert_eq!(e.report.held_open, Vec::<u32>::new(), "{r:?}");
    let v = rules_with(&tech(m2_area), &i, &e.result, Vec::new());
    assert_eq!(v, vec![], "{r:?}");
}

/// The wires of `r` on `m2` (layer 1) at x = `X` that span part of the open interval between the
/// ends of the hop: the metal that would join them below the hop.
fn lower_between_ends(r: &RoutedNet) -> Vec<RoutedWire> {
    r.wires
        .iter()
        .filter(|w| {
            w.layer == 1
                && w.a.x == X
                && w.b.x == X
                && w.a.y.min(w.b.y) < HIGH
                && w.a.y.max(w.b.y) > LOW
        })
        .copied()
        .collect()
}

/// Net 0 with only its hop as metal and two nets that short elsewhere, so the repair goes on
/// after row 0 and rows 1 and 2 start net 0 again.
fn changed_with_a_short_elsewhere() -> (DetailedInput, Vec<RoutedNet>) {
    let mut n0 = net(0, vec![term(X, 500, 1), term(X, 6500, 1)]);
    n0.wires.push((1, 0, 0, 3));
    let mut n1 = net(1, vec![term(3100, 500, 1), term(3100, 1500, 1)]);
    n1.wires.push((1, 1, 0, 0));
    let mut n2 = net(2, vec![term(3100, 900, 1), term(3100, 1500, 1)]);
    n2.wires.push((1, 1, 0, 0));
    let wire_of = |a, b| RoutedNet {
        wires: vec![wire(1, pt(3100, a), pt(3100, b))],
        vias: Vec::new(),
    };
    (
        DetailedInput {
            held: held_net0(),
            ..input(8, vec![n0, n1, n2])
        },
        vec![hop(), wire_of(500, 1500), wire_of(900, 1500)],
    )
}

#[test]
fn a_changed_net_keeps_its_hop_through_rows_1_and_2_and_the_metal_below_it_is_cut_between_its_ends()
{
    let (i, m) = changed_with_a_short_elsewhere();
    let e = run_eco(&i, &m);
    // The short elsewhere keeps the repair going: row 0 and the rows after it ran.
    assert!(
        e.result.repair.iterations.len() > 2,
        "{}",
        e.result.repair.iterations.len()
    );
    assert_eq!(e.result.opens, Vec::<u32>::new());
    let r = &e.result.routes[0];
    assert!(holds_hop(r), "{r:?}");
    assert_eq!(lower_between_ends(r), vec![], "{r:?}");
    assert_eq!(e.report.held_open, Vec::<u32>::new());
    assert_eq!(
        independent_cycles(&i, &tech(|_| {}), &cheap(8), 0, r).unwrap(),
        0,
        "{r:?}"
    );
}

#[test]
fn a_hop_the_net_routes_straight_under_is_cut_between_its_ends_at_the_start_too() {
    let i = with_held(held_net0());
    let m = [hop(), RoutedNet::default(), RoutedNet::default()];
    let mut j = i.clone();
    j.nets.truncate(1);
    let e = run_eco(&j, &m[..1]);
    let r = &e.result.routes[0];
    assert!(holds_hop(r), "{r:?}");
    assert_eq!(lower_between_ends(r), vec![], "{r:?}");
    assert_eq!(e.report.held_open, Vec::<u32>::new());
}

#[test]
fn a_hop_with_a_pin_on_the_metal_below_it_keeps_the_pin_on_one_end_and_loses_the_other_side() {
    // A pin of the net lies between the ends of the hop: the metal below joins it, and taking
    // all the metal below out would open the net. The metal between the pin and one end goes,
    // so the pin hangs on the other end, the hop bypasses nothing and the net has no loop.
    let mut n0 = net(0, vec![term(X, 500, 1), term(X, 3300, 1), term(X, 6500, 1)]);
    n0.wires.push((1, 0, 0, 3));
    let i = DetailedInput {
        held: held_net0(),
        ..input(8, vec![n0])
    };
    let e = run_eco(&i, &[hop()]);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    let r = &e.result.routes[0];
    assert!(holds_hop(r), "{r:?}");
    assert_eq!(e.report.held_open, Vec::<u32>::new());
    assert_eq!(
        independent_cycles(&i, &tech(|_| {}), &cheap(8), 0, r).unwrap(),
        0,
        "{r:?}"
    );
}

#[test]
fn a_held_wire_with_no_via_at_an_end_is_reported_even_when_it_is_whole() {
    // The held metal names the wire of the hop and not its vias, and the net starts again: the
    // vias go with the old metal and the wire floats over nothing.
    let held = Held::new(vec![HeldNet {
        net: 0,
        route: RoutedNet {
            wires: hop().wires,
            vias: Vec::new(),
        },
        shapes: hop_shapes(),
    }]);
    let i = with_held(held);
    let mut j = i.clone();
    j.nets.truncate(1);
    let e = run_eco(&j, &[hop()]);
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert!(
        !e.result.routes[0].vias.iter().any(|v| v.via == 1),
        "{:?}",
        e.result.routes[0]
    );
    assert_eq!(e.report.held_open, [0]);
}

/// Net 0 as a repair can leave it after a reroute: the pins are joined by `m2`, a jog on `m1`
/// at the lower end A of the hop (x = X, y = LOW) and `m2` again; the hop between A and B and
/// the `m2` wire it bypasses hang on A and lead nowhere. `pin_on_hop` puts a third pin on the
/// hop wire, which then is on a path between pins.
fn dead_hop_net(pin_on_hop: bool) -> (DetailedInput, RoutedNet) {
    let via12 = |at| RoutedVia { via: 0, at };
    let east = 2300;
    let mut r = hop();
    r.wires.push(wire(1, pt(X, 500), pt(X, LOW)));
    r.wires.push(wire(1, pt(X, LOW), pt(X, HIGH)));
    r.wires.push(wire(0, pt(X, LOW), pt(east, LOW)));
    r.wires.push(wire(1, pt(east, LOW), pt(east, 6500)));
    r.vias.push(via12(pt(X, LOW)));
    r.vias.push(via12(pt(east, LOW)));
    r.wires.sort_unstable();
    r.vias.sort_unstable();
    let mut pins = vec![term(X, 500, 1), term(east, 6500, 1)];
    if pin_on_hop {
        pins.push(term(X, 3300, 2));
    }
    let n0 = net(0, pins);
    let i = DetailedInput {
        held: held_net0(),
        ..input(8, vec![n0])
    };
    (i, r)
}

#[test]
fn a_dead_hop_that_closes_a_loop_is_released_as_a_whole_and_no_stub_is_left() {
    let (i, m) = dead_hop_net(false);
    let t = tech(|_| {});
    assert_eq!(independent_cycles(&i, &t, &cheap(8), 0, &m).unwrap(), 1);
    let e = run_eco(&i, &[m]);
    let r = &e.result.routes[0];
    assert_eq!(
        e.report
            .held_released
            .iter()
            .map(|x| x.0)
            .collect::<Vec<_>>(),
        [0]
    );
    assert_eq!(e.result.loops_left, Vec::<u32>::new());
    assert_eq!(e.report.held_open, Vec::<u32>::new());
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert_eq!(e.result.loops_left, Vec::<u32>::new());
    // Neither the wire of the hop nor one of its vias is left.
    assert!(!r.wires.iter().any(|w| w.layer == 2), "{r:?}");
    assert!(!r.vias.iter().any(|v| v.via == 1), "{r:?}");
    // The `m2` wire that bypassed it is a branch that ends in no pin now: it goes too.
    assert!(!holds_wire(r, &wire(1, pt(X, LOW), pt(X, HIGH))), "{r:?}");
    assert_eq!(independent_cycles(&i, &t, &cheap(8), 0, r).unwrap(), 0);
}

#[test]
fn a_hop_that_a_pin_path_needs_is_never_released() {
    // The pin on the hop wire is reached over the hop: the hop is no dead hop. Its hold fails
    // (the part of the ring beyond the pin goes with the loop removal the failed hold gets, which
    // the ECO that follows would not do), the pin stays joined, and no loop is left.
    let (i, m) = dead_hop_net(true);
    let e = run_eco(&i, &[m]);
    let r = &e.result.routes[0];
    assert_eq!(e.report.held_released, Vec::<(u32, RoutedNet)>::new());
    assert_eq!(e.report.held_open, [0]);
    assert!(holds_wire(r, &wire(2, pt(X, LOW), pt(X, 3300))), "{r:?}");
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert_eq!(e.result.loops_left, Vec::<u32>::new());
}

/// A trunk of net 0 on `m3` with the pins at its ends, and the hop of `held_net0` that hangs on
/// it at (X, LOW) with the `m2` wire it bypasses: the hop is on a loop and no pin path needs it,
/// and the `m2` wire has no other via.
fn trunk_with_dead_hop() -> (DetailedInput, RoutedNet) {
    let mut r = hop();
    r.wires.push(wire(1, pt(X, LOW), pt(X, HIGH)));
    r.wires.push(wire(2, pt(500, LOW), pt(2900, LOW)));
    // A branch that hangs on the far end of the hop and joins no pin.
    r.wires.push(wire(2, pt(X, HIGH), pt(1900, HIGH)));
    r.wires.sort_unstable();
    let n0 = net(0, vec![term(500, LOW, 2), term(2900, LOW, 2)]);
    let i = DetailedInput {
        held: held_net0(),
        ..input(8, vec![n0])
    };
    (i, r)
}

#[test]
fn the_metal_that_hung_on_a_released_hop_alone_goes_with_it() {
    let (i, m) = trunk_with_dead_hop();
    let e = run_eco(&i, &[m]);
    let r = &e.result.routes[0];
    let released: Vec<u32> = e.report.held_released.iter().map(|x| x.0).collect();
    assert_eq!(released, [0]);
    // The `m2` wire and the branch have no via and no pin once the hop is gone: they go too.
    assert!(
        r.wires
            .iter()
            .all(|w| w.layer == 2 && w.a.y == LOW && w.b.y == LOW),
        "{r:?}"
    );
    assert!(r.vias.is_empty(), "{r:?}");
    assert_eq!(e.result.loops_left, Vec::<u32>::new());
    assert_eq!(e.result.opens, Vec::<u32>::new());
}

#[test]
fn a_hop_released_with_a_second_hop_keeps_the_second_one_held_and_judged() {
    // A second hop on the same net, far from the first, that lost its wire and kept its vias.
    let (mut i, m) = trunk_with_dead_hop();
    let second = |at: Point| RoutedVia { via: 1, at };
    let mut h = held_net0();
    let mut held = h.nets()[0].clone();
    held.route.vias.push(second(pt(2500, LOW)));
    held.route.vias.sort_unstable();
    h = Held::new(vec![held]);
    i.held = h;
    let mut m = m;
    m.vias.push(second(pt(2500, LOW)));
    m.vias.sort_unstable();
    let e = run_eco(&i, &[m]);
    let kept: Vec<_> = e
        .report
        .held_released
        .iter()
        .map(|x| x.1.vias.clone())
        .collect();
    assert_eq!(kept, [vec![second(pt(2500, LOW))]]);
}

#[test]
fn two_held_hops_in_series_on_a_detour_beside_a_direct_wire_leave_no_loop() {
    let via = |at| RoutedVia { via: 1, at };
    let (a, d) = (pt(X, 1500), pt(X, 5500));
    let h1 = wire(2, a, pt(X, 2500));
    let h2 = wire(2, pt(X, 4500), d);
    let mut r = RoutedNet {
        wires: vec![
            wire(1, pt(X, 500), pt(X, 6500)),
            h1,
            wire(2, pt(X, 2500), pt(X, 4500)),
            h2,
        ],
        vias: vec![via(a), via(d)],
    };
    r.wires.sort_unstable();
    r.vias.sort_unstable();
    let held = Held::new(vec![HeldNet {
        net: 0,
        route: RoutedNet {
            wires: vec![h1, h2],
            vias: vec![via(a), via(d)],
        },
        shapes: Vec::new(),
    }]);
    let n0 = net(0, vec![term(X, 500, 1), term(X, 6500, 1)]);
    let i = DetailedInput {
        held,
        ..input(8, vec![n0])
    };
    let t = tech(|_| {});
    assert_eq!(independent_cycles(&i, &t, &cheap(8), 0, &r).unwrap(), 1);
    let e = run_eco(&i, &[r]);
    assert_eq!(e.result.loops_left, Vec::<u32>::new());
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert_eq!(
        independent_cycles(&i, &t, &cheap(8), 0, &e.result.routes[0]).unwrap(),
        0
    );
}

#[test]
fn a_whole_hold_with_a_detour_on_its_own_layer_beside_it_loses_the_detour() {
    // The hop is whole and anchored, and an `m3` detour between its ends closes a loop: no
    // metal on the layer below bypasses the hop, so the hold is whole and the ring stays unless
    // a whole hold goes through the loop removal too.
    let jog = [
        wire(2, pt(X, LOW), pt(1500, LOW)),
        wire(2, pt(1500, LOW), pt(1500, HIGH)),
        wire(2, pt(1500, HIGH), pt(X, HIGH)),
    ];
    let mut r = hop();
    r.wires.extend(jog);
    r.wires.push(wire(1, pt(X, 500), pt(X, LOW)));
    r.wires.push(wire(1, pt(X, HIGH), pt(X, 6500)));
    r.wires.sort_unstable();
    r.vias.sort_unstable();
    let n0 = net(0, vec![term(X, 500, 1), term(X, 6500, 1)]);
    let i = DetailedInput {
        held: held_net0(),
        ..input(8, vec![n0])
    };
    let t = tech(|_| {});
    assert_eq!(independent_cycles(&i, &t, &cheap(8), 0, &r).unwrap(), 1);
    let e = run_eco(&i, &[r]);
    let out = &e.result.routes[0];
    assert!(holds_hop(out), "{out:?}");
    assert!(!holds_wire(out, &jog[1]), "{out:?}");
    assert_eq!(e.report.held_open, Vec::<u32>::new());
    assert_eq!(e.result.loops_left, Vec::<u32>::new());
}

/// The metal of two nets of `cva6.default` after the first round of the antenna repair, around
/// the hop whose end via sits on a loop: the layers `met3` and `met4` are `m2` and `m3` here, the
/// via `M3M4` is the via 1, and the coordinates are moved to the origin of the harness. Every
/// wire, via, hop and pin of the part that joins the pins is kept as the run held it.
/// A wire as (layer, a.x, a.y, b.x, b.y) and a via as (x, y), in the coordinates of the run.
type Wires = [(u8, i32, i32, i32, i32)];

struct Cva6Net {
    pins: Vec<Terminal>,
    metal: RoutedNet,
    held: RoutedNet,
    /// The wires the loop is made of, which a cut may take.
    ring: Vec<RoutedWire>,
}

fn cva6_net(
    (dx, dy): (i32, i32),
    wires: &Wires,
    vias: &[(i32, i32)],
    pins: &[(u8, i32, i32)],
    held: (&Wires, &[(i32, i32)]),
    ring: &Wires,
) -> Cva6Net {
    let w = |&(l, ax, ay, bx, by): &(u8, i32, i32, i32, i32)| {
        wire(l - 2, pt(ax - dx, ay - dy), pt(bx - dx, by - dy))
    };
    let v = |&(x, y): &(i32, i32)| via23(pt(x - dx, y - dy));
    let sorted = |mut r: RoutedNet| {
        r.wires.sort_unstable();
        r.vias.sort_unstable();
        r
    };
    Cva6Net {
        pins: pins
            .iter()
            .map(|&(l, x, y)| term(x - dx, y - dy, l - 2))
            .collect(),
        metal: sorted(RoutedNet {
            wires: wires.iter().map(w).collect(),
            vias: vias.iter().map(v).collect(),
        }),
        held: sorted(RoutedNet {
            wires: held.0.iter().map(w).collect(),
            vias: held.1.iter().map(v).collect(),
        }),
        ring: ring.iter().map(w).collect(),
    }
}

/// `sc_hfn79814`: the left `met3` wire reaches the hop over its via at the left end, the hop ends
/// at a via on the `met4` line that runs down and up, and the loop is that line between two vias
/// beside a `met3` piece. The `met3` piece is the only metal under the end via of the hop.
fn sc_hfn79814() -> Cva6Net {
    cva6_net(
        (2_173_000, 2_615_000),
        &[
            (3, 2_174_420, 2_625_140, 2_186_620, 2_625_140),
            (3, 2_187_300, 2_624_460, 2_187_300, 2_625_140),
            (3, 2_187_300, 2_627_180, 2_194_890, 2_627_180),
            (4, 2_186_620, 2_625_140, 2_187_300, 2_625_140),
            (4, 2_187_300, 2_616_300, 2_187_300, 2_624_460),
            (4, 2_187_300, 2_624_460, 2_187_300, 2_625_140),
            (4, 2_187_300, 2_625_140, 2_187_300, 2_627_180),
        ],
        &[
            (2_186_620, 2_625_140),
            (2_187_300, 2_624_460),
            (2_187_300, 2_625_140),
            (2_187_300, 2_627_180),
        ],
        &[
            (3, 2_174_420, 2_625_140),
            (4, 2_187_300, 2_616_300),
            (3, 2_194_890, 2_627_180),
        ],
        (
            &[(4, 2_186_620, 2_625_140, 2_187_300, 2_625_140)],
            &[(2_186_620, 2_625_140), (2_187_300, 2_625_140)],
        ),
        &[(4, 2_187_300, 2_624_460, 2_187_300, 2_625_140)],
    )
}

/// `sc_hfn79891`: the loop hangs on the end via of a hop; no pin path uses it.
fn sc_hfn79891() -> Cva6Net {
    cva6_net(
        (1_875_000, 3_733_000),
        &[
            (3, 1_876_800, 3_735_580, 1_892_670, 3_735_580),
            (3, 1_892_900, 3_734_220, 1_892_900, 3_734_900),
            (3, 1_893_580, 3_734_900, 1_893_580, 3_735_580),
            (3, 1_893_580, 3_735_580, 1_893_820, 3_735_580),
            (4, 1_892_670, 3_734_900, 1_892_670, 3_735_580),
            (4, 1_892_670, 3_734_900, 1_892_900, 3_734_900),
            (4, 1_892_900, 3_734_220, 1_892_900, 3_734_900),
            (4, 1_892_900, 3_734_900, 1_893_580, 3_734_900),
            (4, 1_893_820, 3_735_580, 1_893_820, 3_739_660),
        ],
        &[
            (1_892_670, 3_735_580),
            (1_892_900, 3_734_220),
            (1_892_900, 3_734_900),
            (1_893_580, 3_734_900),
            (1_893_820, 3_735_580),
        ],
        &[(3, 1_876_800, 3_735_580), (4, 1_893_820, 3_739_660)],
        (
            &[(4, 1_892_900, 3_734_900, 1_893_580, 3_734_900)],
            &[(1_892_900, 3_734_900), (1_893_580, 3_734_900)],
        ),
        &[(4, 1_892_900, 3_734_220, 1_892_900, 3_734_900)],
    )
}

/// The ECO of `n` with its hop held: no loop, no open net, the hop and the metal under its end
/// via still there.
fn check_cva6_net(n: &Cva6Net) {
    let i = DetailedInput {
        held: Held::new(vec![HeldNet {
            net: 0,
            route: n.held.clone(),
            shapes: Vec::new(),
        }]),
        ..input(12, vec![net(0, n.pins.clone())])
    };
    let t = tech(|_| {});
    assert_eq!(
        independent_cycles(&i, &t, &cheap(8), 0, &n.metal).unwrap(),
        1
    );
    let e = run_eco(&i, std::slice::from_ref(&n.metal));
    let out = &e.result.routes[0];
    assert_eq!(e.result.loops_left, Vec::<u32>::new(), "{out:?}");
    assert_eq!(e.result.opens, Vec::<u32>::new());
    assert_eq!(e.report.held_open, Vec::<u32>::new());
    assert_eq!(e.report.held_released, Vec::<(u32, RoutedNet)>::new());
    assert!(n.held.wires.iter().all(|w| holds_wire(out, w)), "{out:?}");
    assert!(n.held.vias.iter().all(|v| out.vias.contains(v)), "{out:?}");
    // The metal under the end via of the hop is the `m2` piece of the loop: it stays, and the
    // `m3` wire of the loop goes.
    assert!(n.ring.iter().all(|w| !holds_wire(out, w)), "{out:?}");
}

#[test]
fn a_loop_on_the_end_via_of_a_hop_with_a_line_on_the_layer_of_the_hop_loses_that_line() {
    check_cva6_net(&sc_hfn79814());
}

#[test]
fn a_loop_that_hangs_on_the_end_via_of_a_hop_loses_the_wire_on_the_layer_of_the_hop() {
    check_cva6_net(&sc_hfn79891());
}
