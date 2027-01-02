#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact float checks; test helpers unwrap"
)]

use craft_rcx_rules::{Expect, Fill, MetalGeom};
use sc_grid::rates::{LayerOcc, LayerRate, RateField};
use sc_grid::tiles::TileGrid;
use sc_route::groute::{Groute, GrouteGrid, GrouteLayer};
use sc_route::wire_model::{NetRc, net_rcs};

const SKY130HD: &[u8] = include_bytes!("../../../craft-rcx-rules/data/sky130hd-rcx_patterns.rules");

/// Metals 1 to 6 of sky130: li1, met1 to met5.
fn expect() -> Expect {
    let (r, _) = craft_rcx_rules::read(SKY130HD, "rcx_patterns.rules").unwrap();
    let g = |w, p, h| MetalGeom {
        width_um: w,
        pitch_um: p,
        horizontal: h,
    };
    Expect::new(
        &r,
        &[
            g(0.17, 0.46, false),
            g(0.14, 0.34, true),
            g(0.14, 0.46, false),
            g(0.30, 0.68, true),
            g(0.30, 0.92, false),
            g(1.6, 3.4, true),
        ],
    )
}

fn grid() -> TileGrid {
    let e: Vec<i32> = (0..=3).map(|i| i * 10_000).collect();
    TileGrid::from_edges(&e, &e).unwrap()
}

/// Two layers: met1 (horizontal, metal 2) and met2 (vertical, metal 3).
fn layers() -> Vec<LayerRate> {
    vec![
        LayerRate {
            metal: 2,
            width_um: 0.14,
            r_kohm_per_um: 0.001,
            via_up_kohm: 0.01,
            via_down_kohm: 0.0,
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
    ]
}

fn occ(tiles: usize, signal: f32, supply: [f32; 2]) -> Vec<LayerOcc> {
    supply
        .iter()
        .map(|&s| LayerOcc {
            signal: vec![signal; tiles],
            supply: vec![s; tiles],
            tracks: vec![10.0; tiles],
        })
        .collect()
}

fn route() -> Groute {
    let grid = GrouteGrid {
        xs: (0..=3).map(|i| i64::from(i) * 10_000).collect(),
        ys: (0..=3).map(|i| i64::from(i) * 10_000).collect(),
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
    };
    let mut g = Groute::new(grid);
    // Net 7: met1 along row 1 from column 0 to 1 (one edge, 10 um), met2 along column 1 from
    // row 0 to 2 (two edges, 20 um) and one via.
    g.push(7, &[(0, 1, 0, 1), (1, 1, 0, 2)], &[(0, 1, 1)], &[]);
    g
}

fn sum(g: &Groute, f: &RateField) -> Vec<NetRc> {
    let rg = g.route_grid(None).unwrap();
    net_rcs(g, &rg, f, &|_, _| {}).unwrap()
}

#[test]
fn a_net_over_two_layers_is_length_times_the_rate_of_each_layer() {
    let e = expect();
    let g = grid();
    // One signal track of ten in use, no supply: the wire is alone (no other track taken).
    let f = RateField::build(&g, &e, &layers(), &occ(g.len(), 1.0, [0.0, 0.0]), &[]);
    let rc = &sum(&route(), &f)[0];
    let fills = |s: f64| {
        let mut v = vec![Fill::default(); 6];
        v[1].signal = s;
        v[2].signal = s;
        v
    };
    let (r1, r2) = (e.rate(2, 0.0, &fills(0.1)), e.rate(3, 0.0, &fills(0.1)));
    assert_eq!(rc.net, 7);
    assert!((rc.c_ff - (10.0 * r1 + 20.0 * r2)).abs() < 1e-9, "{rc:?}");
    assert_eq!(rc.len_um, vec![10.0, 20.0]);
    assert!((rc.r_kohm - (10.0 * 0.001 + 20.0 * 0.002 + 0.01)).abs() < 1e-12);
}

#[test]
fn a_wire_beside_supply_wiring_has_neighbours() {
    let e = expect();
    let g = grid();
    let alone = RateField::build(&g, &e, &layers(), &occ(g.len(), 1.0, [0.0, 0.0]), &[]);
    let beside = RateField::build(&g, &e, &layers(), &occ(g.len(), 1.0, [0.0, 5.0]), &[]);
    let (a, b) = (&sum(&route(), &alone)[0], &sum(&route(), &beside)[0]);
    assert!(b.c_ff > a.c_ff, "{} {}", b.c_ff, a.c_ff);
    // Half of the other nine tracks are supply: the neighbour occupancy is 5 / 9 on layer 2
    // (met2) and the supply covers the layer for the metal across it (met1).
    let mut fills = vec![Fill::default(); 6];
    fills[1].signal = 0.1;
    fills[2] = Fill {
        signal: 0.1,
        supply: 0.5,
    };
    let want = 10.0 * e.rate(2, 0.0, &fills) + 20.0 * e.rate(3, 5.0 / 9.0, &fills);
    assert!((b.c_ff - want).abs() < 1e-9, "{} {want}", b.c_ff);
}

#[test]
fn the_sum_is_the_same_at_one_and_eight_threads() {
    let e = expect();
    let g = grid();
    let f = RateField::build(&g, &e, &layers(), &occ(g.len(), 2.0, [1.0, 3.0]), &[]);
    let mut gr = route();
    for n in 8..700 {
        gr.push(n, &[(0, 1, 0, 2), (1, (n % 3) as u16, 0, 1)], &[], &[]);
    }
    let rg = gr.route_grid(None).unwrap();
    let run = |threads: usize| {
        craft_kernel::pool::run_at(threads, || net_rcs(&gr, &rg, &f, &|_, _| {}).unwrap()).unwrap()
    };
    assert_eq!(run(1), run(8));
}
