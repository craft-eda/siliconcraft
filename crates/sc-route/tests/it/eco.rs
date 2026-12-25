//! ECO routing: the repair started from routed metal in which some nets changed.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "small numbers in test code"
)]

use sc_api::live::Live;
use sc_core::geom::Point;
use sc_drc::shape::rect;
use sc_drc::{Class, Owner, Shape};
use sc_kernel::Job;
use sc_route::detailed::eco::{EcoResult, Why, route_eco};
use sc_route::detailed::{
    DetailedInput, DetailedOptions, DetailedResult, RoutedNet, RoutedWire, route,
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
    route_eco(
        i,
        store_of(tech(|_| {}), fixed),
        metal,
        &options(),
        &Job::default(),
        &Live::none(),
        &crate::common::units(3),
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
    assert_eq!(e.report.changed, [(3, Why::OpenPin)]);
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
    assert_eq!(
        violations(&j, &e.result, vec![pin_shape(3, 3500, 3900)]),
        0
    );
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
    assert_eq!(e.report.changed, [(5, Why::OpenPin)]);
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
    assert_eq!(e.report.changed, [(2, Why::OpenPin)]);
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
        sc_kernel::run_at(threads, || {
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
fn a_violation_the_input_already_had_is_left_where_it_is() {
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
    let e = eco(&j, vec![pin_shape(3, 3500, 3900)], &metal);
    assert_eq!(e.report.changed, [(3, Why::OpenPin)]);
    assert_eq!(e.report.rerouted, [3]);
    assert!(e.result.routes[9].wires.contains(&metal[9].wires[metal[9].wires.len() - 1]));
    assert_eq!(e.result.routes[10], metal[10]);
    // The input has the short and the output still has it, and only it.
    assert_eq!(violations(&j, &e.result, vec![pin_shape(3, 3500, 3900)]), 1);
}

#[test]
fn a_net_left_with_one_pin_loses_its_wires() {
    let i = rows();
    let r0 = full(&i);
    let mut j = i.clone();
    j.nets[4].terminals.pop();
    let e = eco(&j, Vec::new(), &r0.routes);
    assert_eq!(e.report.changed, [(4, Why::Dangling)]);
    assert_eq!(e.result.routes[4], RoutedNet::default());
    assert_eq!(e.report.rerouted, [4]);
    for k in (0..12).filter(|&k| k != 4) {
        assert_eq!(e.result.routes[k], r0.routes[k], "net {k}");
    }
}
