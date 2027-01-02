#![allow(
    clippy::float_cmp,
    clippy::unwrap_used,
    reason = "exact float checks; test helpers unwrap"
)]

use craft_rcx_rules::{Expect, Fill, MetalGeom};
use sc_grid::rates::{LayerOcc, LayerRate, RateField, WireRates};
use sc_grid::tiles::TileGrid;

const SKY130HD: &[u8] = include_bytes!("../../../craft-rcx-rules/data/sky130hd-rcx_patterns.rules");

/// Two layers on a grid of 3 by 3 tiles of 10 um; tile (1, 0) is crowded, so its rate differs.
fn field() -> RateField {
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
    let crowded = grid.index(1, 0);
    let occ: Vec<LayerOcc> = (0..2)
        .map(|_| LayerOcc {
            signal: (0..tiles)
                .map(|t| if t == crowded { 8.0 } else { 1.0 })
                .collect(),
            supply: vec![0.0; tiles],
            tracks: vec![10.0; tiles],
        })
        .collect();
    RateField::build(&grid, &e, &layers, &occ, &[])
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

#[test]
fn a_wire_in_one_tile_is_its_length_and_its_width_at_the_rate_of_the_tile() {
    let f = field();
    let w = f.wire(0, true, 1_000, (2_000, 6_000), (false, true, true));
    // 4 um of centre line and half the width of 0.14 um at each end.
    assert!(close(w.len_um, 4.14), "{w:?}");
    assert!(close(w.c_ff, 4.14 * f.c_per_um(0, 0)), "{w:?}");
    assert!(close(w.r_kohm, 4.14 * 0.001), "{w:?}");
}

#[test]
fn a_wire_across_a_tile_edge_takes_the_rate_of_each_tile_and_the_ends_the_tile_of_their_end() {
    let f = field();
    let crowded = 1;
    assert!(
        (f.c_per_um(0, 0) - f.c_per_um(0, u32::try_from(crowded).unwrap())).abs() > 1e-6,
        "the two tiles must differ for the test to mean something"
    );
    // From 5 um to 15 um along y = 1 um: 5 um in tile 0 and 5 um in tile 1.
    let w = f.wire(0, true, 1_000, (5_000, 15_000), (false, true, true));
    let (c0, c1) = (f.c_per_um(0, 0), f.c_per_um(0, 1));
    assert!(
        close(w.c_ff, 5.0 * c0 + 5.0 * c1 + 0.07 * c0 + 0.07 * c1),
        "{w:?}"
    );
    // The ends alone: none of the width when `ends` say no.
    let bare = f.wire(0, true, 1_000, (5_000, 15_000), (false, false, false));
    assert!(close(bare.c_ff, 5.0 * c0 + 5.0 * c1), "{bare:?}");
    assert!(close(bare.len_um, 10.0), "{bare:?}");
    // Only the low end: the width half in the tile of the low end.
    let low = f.wire(0, true, 1_000, (5_000, 15_000), (false, true, false));
    assert!(close(low.c_ff, 5.0 * c0 + 5.0 * c1 + 0.07 * c0), "{low:?}");
}

#[test]
fn the_ends_and_the_direction_of_a_wire_may_be_given_either_way_round() {
    let f = field();
    let a = f.wire(1, false, 12_000, (3_000, 18_000), (false, true, true));
    let b = f.wire(1, false, 12_000, (18_000, 3_000), (false, true, true));
    assert_eq!(a, b);
    assert!(a.len_um > 15.0);
}

#[test]
fn the_source_term_is_added_per_tile_only_for_a_long_run() {
    let f = field();
    let plain = f.wire(0, true, 1_000, (5_000, 15_000), (false, false, false));
    let long = f.wire(0, true, 1_000, (5_000, 15_000), (true, false, false));
    let src = 5.0 * f.c_src_per_um(0, 0) + 5.0 * f.c_src_per_um(0, 1);
    assert!(close(long.c_ff - plain.c_ff, src), "{long:?} {plain:?}");
    assert_eq!(long.r_kohm, plain.r_kohm);
}

#[test]
fn a_pad_is_a_length_at_the_rate_of_its_tile_and_stacks_add_their_cuts() {
    let f = field();
    let p = f.pad(1, 1, 0.14);
    assert!(close(p.c_ff, 0.14 * f.c_per_um(1, 1)) && close(p.r_kohm, 0.14 * 0.002));
    assert!(close(f.stack_kohm(0, 1), 0.01) && close(f.stack_kohm(1, 0), 0.01));
    assert_eq!(f.stack_kohm(1, 1), 0.0);
    // The pin stack is the cut below the first layer and the cuts up to the layer.
    assert!(close(f.pin_stack_kohm(0), 0.02) && close(f.pin_stack_kohm(1), 0.03));
}

/// Breaks when a rate that is no number gets into a field without a word.
#[test]
fn a_layer_without_a_rate_is_found() {
    struct Lacks(usize);
    impl WireRates for Lacks {
        fn metal_count(&self) -> usize {
            3
        }
        fn rate(&self, metal: usize, _: f64, _: &[Fill]) -> f64 {
            if metal == self.0 { f64::NAN } else { 0.1 }
        }
    }
    let of = field();
    let occ = vec![
        LayerOcc {
            signal: vec![1.0; of.grid().len()],
            supply: vec![0.0; of.grid().len()],
            tracks: vec![10.0; of.grid().len()],
        };
        2
    ];
    let made = |metal| RateField::build(of.grid(), &Lacks(metal), of.layers(), &occ, &[]);
    assert_eq!(made(1).without_rate(), None);
    assert_eq!(made(3).without_rate(), Some(1));
}
