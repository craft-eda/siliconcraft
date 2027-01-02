#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact float checks; test helpers unwrap"
)]

use craft_rcx_rules::{Expect, MetalGeom};
use sc_grid::rates::{LayerOcc, LayerRate, RateField};
use sc_grid::tiles::TileGrid;
use sc_route::groute::{Groute, GrouteGrid, GrouteLayer};
use sc_route::wire_geom::net_rcs_pins;
use sc_route::wire_model::NetRc;
use sc_route::wire_network::{NetParasitics, Network, net_parasitics_pins};

const SKY130HD: &[u8] = include_bytes!("../../../craft-rcx-rules/data/sky130hd-rcx_patterns.rules");

fn field() -> (TileGrid, RateField) {
    let (r, _) = craft_rcx_rules::read(SKY130HD, "rcx_patterns.rules").unwrap();
    let g = |w, p, h| MetalGeom {
        width_um: w,
        pitch_um: p,
        horizontal: h,
    };
    let e = Expect::new(
        &r,
        &[
            g(0.17, 0.46, false),
            g(0.14, 0.34, true),
            g(0.14, 0.46, false),
            g(0.30, 0.68, true),
            g(0.30, 0.92, false),
            g(1.6, 3.4, true),
        ],
    );
    let edges: Vec<i32> = (0..=3).map(|i| i * 10_000).collect();
    let grid = TileGrid::from_edges(&edges, &edges).unwrap();
    let layers = vec![
        LayerRate {
            metal: 2,
            width_um: 0.14,
            r_kohm_per_um: 0.001,
            via_up_kohm: 0.01,
            via_down_kohm: 0.02,
            via_c: sc_grid::rates::ViaCap::default(),
        },
        LayerRate {
            metal: 3,
            width_um: 0.14,
            r_kohm_per_um: 0.002,
            via_up_kohm: 0.0,
            via_down_kohm: 0.0,
            via_c: sc_grid::rates::ViaCap::default(),
        },
    ];
    let tiles = grid.len();
    let occ: Vec<LayerOcc> = (0..2)
        .map(|_| LayerOcc {
            signal: vec![1.0; tiles],
            supply: vec![0.0; tiles],
            tracks: vec![10.0; tiles],
        })
        .collect();
    let f = RateField::build(&grid, &e, &layers, &occ, &[]);
    (grid, f)
}

fn groute() -> Groute {
    let edges: Vec<i64> = (0..=3).map(|i| i64::from(i) * 10_000).collect();
    Groute::new(GrouteGrid {
        xs: edges.clone(),
        ys: edges,
        layers: vec![
            GrouteLayer {
                name: "met1".into(),
                horizontal: true,
            },
            GrouteLayer {
                name: "met2".into(),
                horizontal: false,
            },
        ],
        pin_layer: -1,
        capacity: None,
    })
}

fn one(g: &Groute, f: &RateField, pins: &[(i64, i64)]) -> NetRc {
    let rg = g.route_grid(None).unwrap();
    let pins = pins.to_vec();
    net_rcs_pins(g, &rg, f, &move |_, out| out.extend_from_slice(&pins))
        .unwrap()
        .remove(0)
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[test]
fn two_pins_across_one_gcell_edge_are_as_far_apart_as_the_pins_are() {
    let (_, f) = field();
    let mut g = groute();
    g.push(3, &[(0, 0, 0, 1)], &[], &[]);
    let rc = one(&g, &f, &[(9_000, 5_000), (11_000, 5_000)]);
    // 2 um between the pins and the width of the wire, not the 10 um between the centres.
    assert!(close(rc.len_um[0], 2.14), "{:?}", rc.len_um);
    assert!(close(rc.c_ff, rc.len_um[0] * f.c_per_um(0, 0)), "{rc:?}");
}

#[test]
fn an_l_over_two_layers_is_as_long_as_the_distance_between_its_pins() {
    let (_, f) = field();
    let mut g = groute();
    g.push(3, &[(0, 0, 0, 2), (1, 2, 0, 1)], &[(0, 2, 0)], &[]);
    let rc = one(&g, &f, &[(5_000, 5_000), (25_000, 15_000)]);
    // 20 um across and 10 um up, two runs of 0.14 um of width, and the pad of the stack of the
    // pin on the second layer on the first layer, 0.14 um.
    let total: f64 = rc.len_um.iter().sum();
    assert!(close(total, 30.42), "{:?}", rc.len_um);
    // The stack of the bend (0.01), the pin on the first layer (0.02 below it) and the pin on
    // the second (0.02 and the stack between the layers, 0.01).
    assert!(
        close(
            rc.r_kohm,
            rc.len_um[0] * 0.001 + rc.len_um[1] * 0.002 + 0.06
        ),
        "{rc:?}"
    );
}

#[test]
fn a_pin_in_the_middle_of_a_run_adds_nothing_and_a_pin_off_the_run_adds_its_stub() {
    let (_, f) = field();
    let mut g = groute();
    g.push(3, &[(0, 0, 0, 2)], &[], &[]);
    let rc = one(&g, &f, &[(5_000, 5_000), (25_000, 5_000), (15_000, 5_000)]);
    assert!(close(rc.len_um[0], 20.14), "{:?}", rc.len_um);
    // The same with the middle pin 3 um off the line the outer two define: the line goes to the
    // median of the pins (the outer ones at 5 and 5, the middle at 8), so the stub is 3 um.
    let rc = one(&g, &f, &[(5_000, 5_000), (25_000, 5_000), (15_000, 8_000)]);
    assert!(close(rc.len_um[0], 23.14), "{:?}", rc.len_um);
}

#[test]
fn a_net_with_no_stored_wire_is_the_tree_of_its_pins() {
    let (_, f) = field();
    let mut g = groute();
    g.push(3, &[], &[], &[]);
    // Two pins 3 um apart along x, 4 um along y: an L of 7 um on the lowest layers.
    let rc = one(&g, &f, &[(1_000, 1_000), (4_000, 5_000)]);
    assert!(close(rc.len_um[0], 3.0 + 0.14), "{:?}", rc.len_um);
    assert!(close(rc.len_um[1], 4.14), "{:?}", rc.len_um);
}

#[test]
fn the_sum_over_pins_is_the_same_at_one_and_eight_threads() {
    let (_, f) = field();
    let mut g = groute();
    for n in 0..600_u32 {
        g.push(n, &[(0, 0, 0, 2), (1, 2, 0, 1)], &[(0, 2, 0)], &[]);
    }
    let rg = g.route_grid(None).unwrap();
    let pins = |n: u32, out: &mut Vec<(i64, i64)>| {
        out.push((5_000 + i64::from(n % 7) * 100, 5_000));
        out.push((25_000, 15_000 + i64::from(n % 5) * 100));
    };
    let run = |t: usize| {
        craft_kernel::pool::run_at(t, || net_rcs_pins(&g, &rg, &f, &pins).unwrap()).unwrap()
    };
    assert_eq!(run(1), run(8));
}

/// The network of the one net of `g` and its sums.
fn network(g: &Groute, f: &RateField, pins: &[(i64, i64)]) -> NetParasitics {
    let rg = g.route_grid(None).unwrap();
    let pins = pins.to_vec();
    net_parasitics_pins(g, &rg, f, &move |_, out| out.extend_from_slice(&pins))
        .unwrap()
        .remove(0)
}

/// The resistance of the path between nodes `a` and `b` of the network (a tree walk; the
/// network of a net with no loop is a tree).
fn path_kohm(n: &Network, a: usize, b: usize) -> Option<f64> {
    let mut dist = vec![f64::NAN; n.nodes.len()];
    dist[a] = 0.0;
    let mut stack = vec![a];
    while let Some(u) = stack.pop() {
        for &(x, y, r) in &n.res {
            let (x, y) = (x as usize, y as usize);
            let v = if x == u {
                y
            } else if y == u {
                x
            } else {
                continue;
            };
            if dist[v].is_nan() {
                dist[v] = dist[u] + r;
                stack.push(v);
            }
        }
    }
    (!dist[b].is_nan()).then_some(dist[b])
}

/// The sums of the network are those of the net, every pin has one node, and the nodes are
/// joined.
fn assert_network_matches(g: &Groute, f: &RateField, pins: &[(i64, i64)]) -> NetParasitics {
    let np = network(g, f, pins);
    let n = np.network.as_ref().unwrap();
    let sum_c: f64 = n.c_ff.iter().sum();
    let sum_r: f64 = n.res.iter().map(|r| r.2).sum();
    assert!(close(sum_c, np.rc.c_ff), "C {sum_c} against {:?}", np.rc);
    assert!(close(sum_r, np.rc.r_kohm), "R {sum_r} against {:?}", np.rc);
    // The sums are those of the sum-only entry point.
    let plain = one(g, f, pins);
    assert!(close(plain.c_ff, np.rc.c_ff) && close(plain.r_kohm, np.rc.r_kohm));
    assert!(
        plain
            .len_um
            .iter()
            .zip(&np.rc.len_um)
            .all(|(a, b)| close(*a, *b))
    );
    for (k, pin) in pins.iter().enumerate() {
        let at: Vec<usize> = (0..n.nodes.len())
            .filter(|&i| n.nodes[i].pin == Some(k))
            .collect();
        assert_eq!(at.len(), 1, "pin {k} has {at:?}");
        assert_eq!((n.nodes[at[0]].x, n.nodes[at[0]].y), *pin);
        // Every pin is joined to pin 0, by a path that is part of the whole.
        let p0 = (0..n.nodes.len())
            .find(|&i| n.nodes[i].pin == Some(0))
            .unwrap();
        let r = path_kohm(n, p0, at[0]).unwrap_or_else(|| panic!("pin {k} is not joined"));
        assert!(r <= sum_r + 1e-12);
    }
    np
}

#[test]
fn the_network_of_a_run_between_two_pins_has_the_sums_of_the_net_and_joins_the_pins() {
    let (_, f) = field();
    let mut g = groute();
    g.push(3, &[(0, 0, 0, 1)], &[], &[]);
    assert_network_matches(&g, &f, &[(9_000, 5_000), (11_000, 5_000)]);
}

#[test]
fn the_network_of_an_l_has_the_stack_of_the_bend_between_the_pins() {
    let (_, f) = field();
    let mut g = groute();
    g.push(3, &[(0, 0, 0, 2), (1, 2, 0, 1)], &[(0, 2, 0)], &[]);
    let np = assert_network_matches(&g, &f, &[(5_000, 5_000), (25_000, 15_000)]);
    let n = np.network.as_ref().unwrap();
    let p = |k: usize| {
        (0..n.nodes.len())
            .find(|&i| n.nodes[i].pin == Some(k))
            .unwrap()
    };
    // The path from one pin to the other has the resistance of the whole net but the stacks of
    // nothing else: the wire of both runs and the three stacks, 0.06 kOhm, as the sum says.
    let r = path_kohm(n, p(0), p(1)).unwrap();
    assert!(close(r, np.rc.r_kohm), "{r} against {}", np.rc.r_kohm);
}

#[test]
fn a_branch_is_not_on_the_path_of_the_other_pin() {
    let (_, f) = field();
    let mut g = groute();
    g.push(3, &[(0, 0, 0, 2)], &[], &[]);
    // Three pins on one run, the middle one 3 um off it: its stub is a branch.
    let np = assert_network_matches(&g, &f, &[(5_000, 5_000), (25_000, 5_000), (15_000, 8_000)]);
    let n = np.network.as_ref().unwrap();
    let p = |k: usize| {
        (0..n.nodes.len())
            .find(|&i| n.nodes[i].pin == Some(k))
            .unwrap()
    };
    // The resistance between the outer pins leaves out the stub of the middle one, so it is
    // less than the sum of the whole net.
    let outer = path_kohm(n, p(0), p(1)).unwrap();
    assert!(
        outer < np.rc.r_kohm - 1e-6,
        "{outer} against {}",
        np.rc.r_kohm
    );
}

#[test]
fn a_net_with_no_stored_wire_has_the_network_of_its_tree() {
    let (_, f) = field();
    let mut g = groute();
    g.push(3, &[], &[], &[]);
    let np = assert_network_matches(&g, &f, &[(1_000, 1_000), (4_000, 5_000)]);
    // The L has a corner, one node on each of the two layers.
    let n = np.network.as_ref().unwrap();
    assert!(n.nodes.iter().filter(|n| n.pin.is_none()).count() >= 4);
}

#[test]
fn the_networks_are_the_same_at_one_and_eight_threads() {
    let (_, f) = field();
    let mut g = groute();
    for n in 0..300_u32 {
        g.push(n, &[(0, 0, 0, 2), (1, 2, 0, 1)], &[(0, 2, 0)], &[]);
    }
    let rg = g.route_grid(None).unwrap();
    let pins = |n: u32, out: &mut Vec<(i64, i64)>| {
        out.push((5_000 + i64::from(n % 7) * 100, 5_000));
        out.push((25_000, 15_000 + i64::from(n % 5) * 100));
    };
    let run = |t: usize| {
        craft_kernel::pool::run_at(t, || net_parasitics_pins(&g, &rg, &f, &pins).unwrap()).unwrap()
    };
    assert_eq!(run(1), run(8));
}
