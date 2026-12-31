#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact float checks; test helpers unwrap"
)]

use sc_grid::rates::{LayerOcc, LayerRate, RateField};
use sc_grid::tiles::TileGrid;
use sc_rcx_rules::{Expect, MetalGeom};
use sc_route::groute::{Groute, GrouteGrid, GrouteLayer};
use sc_route::wire_geom::net_rcs_pins;
use sc_route::wire_model::NetRc;

const SKY130HD: &[u8] = include_bytes!("../../../sc-rcx-rules/data/sky130hd-rcx_patterns.rules");

fn field() -> (TileGrid, RateField) {
    let (r, _) = sc_rcx_rules::read(SKY130HD, "rcx_patterns.rules").unwrap();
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
        },
        LayerRate {
            metal: 3,
            width_um: 0.14,
            r_kohm_per_um: 0.002,
            via_up_kohm: 0.0,
            via_down_kohm: 0.0,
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
        sc_kernel::pool::run_at(t, || net_rcs_pins(&g, &rg, &f, &pins).unwrap()).unwrap()
    };
    assert_eq!(run(1), run(8));
}
