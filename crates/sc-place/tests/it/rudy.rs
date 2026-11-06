//! RUDY wire demand: hand-computed nets, the tile grid, the statistics and thread invariance.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::unnecessary_wraps,
    clippy::float_cmp,
    reason = "tests; densities are compared bit for bit on purpose"
)]

use crate::common;

use common::{Parts, design, model, nets as nets_text, nodes, obj, pl, scl, synthetic};
use sc_core::geom::{Point, Rect};
use sc_kernel::determinism_check;
use sc_place::rudy::{DEMAND_FRAC_BITS, NetBox, demand_stats, rudy, rudy_boxes};
use sc_place::tiles::{MAX_TILES, TileGrid};

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
}

/// A net box in DBU, doubled as `NetBox` keeps it.
fn bx(x0: i64, y0: i64, x1: i64, y1: i64) -> Option<NetBox> {
    Some(NetBox {
        lo2: [2 * x0, 2 * y0],
        hi2: [2 * x1, 2 * y1],
    })
}

/// One DBU of wire in fixed point.
const ONE: i64 = 1 << DEMAND_FRAC_BITS;

fn grid(x1: i32, y1: i32, tile: i32) -> TileGrid {
    TileGrid::new(rect(0, 0, x1, y1), tile, tile).unwrap()
}

#[test]
fn grid_counts_and_clips_the_last_tiles() {
    let g = grid(25, 20, 10);
    assert_eq!((g.nx(), g.ny(), g.len()), (3, 2, 6));
    assert_eq!(g.tile(0, 0), rect(0, 0, 10, 10));
    assert_eq!(g.tile(2, 1), rect(20, 10, 25, 20));
    assert_eq!(g.index(2, 1), 5);
    let off = TileGrid::new(rect(-7, 3, 13, 9), 10, 4).unwrap();
    assert_eq!((off.nx(), off.ny()), (2, 2));
    assert_eq!(off.tile(1, 1), rect(3, 7, 13, 9));
}

#[test]
fn grid_refuses_bad_sizes() {
    let e = TileGrid::new(rect(0, 0, 10, 10), 0, 5).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0902");
    assert!(e.message.contains("0 by 5"), "{}", e.message);
    let e = TileGrid::new(rect(0, 0, 10, 10), 5, -1).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0902");
    let e = TileGrid::new(rect(0, 0, 0, 10), 5, 5).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0901");
    // 4097 by 4096 tiles is one column above the cap of 2^24.
    let side = 4096 * 4;
    let e = TileGrid::new(rect(0, 0, side + 1, side), 4, 4).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0903");
    assert!(e.message.contains("4097 by 4096"), "{}", e.message);
    assert_eq!(MAX_TILES, 1 << 24);
    assert!(TileGrid::new(rect(0, 0, side, side), 4, 4).is_ok());
}

#[test]
fn a_box_over_four_tiles_splits_by_area() {
    // Width 10, height 10, length 20; a quarter of the box in each of four tiles.
    let m = rudy_boxes(&grid(30, 20, 10), &[bx(5, 5, 15, 15)]).unwrap();
    assert_eq!(m.demand, [5 * ONE, 5 * ONE, 0, 5 * ONE, 5 * ONE, 0]);
}

#[test]
fn the_whole_die_spreads_evenly_and_rounds_half_to_even() {
    // Length 50 over six tiles of the same area: 50 / 6 DBU, 546133.33 in fixed point.
    let m = rudy_boxes(&grid(30, 20, 10), &[bx(0, 0, 30, 20)]).unwrap();
    assert_eq!(m.demand, [546_133; 6]);
    // Length 100 over six tiles of 20 by 20: 1092266.67 rounds up.
    let m = rudy_boxes(&grid(60, 40, 20), &[bx(0, 0, 60, 40)]).unwrap();
    assert_eq!(m.demand, [1_092_267; 6]);
    // A line of length 3 over three tiles of width 1: one DBU each.
    let g = grid(3, 1, 1);
    let m = rudy_boxes(&g, &[bx(0, 0, 3, 0)]).unwrap();
    assert_eq!(m.demand, [ONE, ONE, ONE]);
    let m = rudy_boxes(
        &g,
        &[Some(NetBox {
            lo2: [0, 0],
            hi2: [3, 0],
        })],
    )
    .unwrap();
    // A line from 0 to 1.5 DBU (doubled 0 to 3): tile 0 holds 2 of the 3 doubled units of its
    // 1.5 DBU, tile 1 the third.
    assert_eq!(m.demand, [ONE, ONE / 2, 0]);
}

#[test]
fn the_middle_tiles_and_a_narrow_last_tile() {
    // Width 25 over tiles of 10, 10 and 5; height 10 in the lower row. Length 35:
    // 35 * 10 / 25 = 14, 14 and 35 * 5 / 25 = 7.
    let m = rudy_boxes(&grid(25, 20, 10), &[bx(0, 0, 25, 10)]).unwrap();
    assert_eq!(m.demand, [14 * ONE, 14 * ONE, 7 * ONE, 0, 0, 0]);
    // Four columns with two in the middle: width 35 from 2 to 37 on tiles of 10: 8, 10, 10, 7.
    let m = rudy_boxes(&grid(40, 10, 10), &[bx(2, 0, 37, 10)]).unwrap();
    // Length 45: 45 * 8 / 35, 45 * 10 / 35 (twice), 45 * 7 / 35 = 9.
    let want = |num: i64| (2 * 45 * num * ONE + 35) / 70;
    assert_eq!(m.demand, [want(8), want(10), want(10), 9 * ONE]);
}

#[test]
fn a_box_ending_on_a_tile_edge_leaves_the_next_tile() {
    let m = rudy_boxes(&grid(30, 20, 10), &[bx(0, 0, 20, 10)]).unwrap();
    assert_eq!(m.demand, [15 * ONE, 15 * ONE, 0, 0, 0, 0]);
}

#[test]
fn a_flat_box_is_a_line_in_the_upper_tile() {
    // A horizontal line on the row edge y = 10 belongs to the upper row: 5, 10 and 5.
    let g = grid(30, 20, 10);
    let m = rudy_boxes(&g, &[bx(5, 10, 25, 10)]).unwrap();
    assert_eq!(m.demand, [0, 0, 0, 5 * ONE, 10 * ONE, 5 * ONE]);
    // On the top edge of the die it belongs to the top row.
    let m = rudy_boxes(&g, &[bx(0, 20, 10, 20)]).unwrap();
    assert_eq!(m.demand, [0, 0, 0, 10 * ONE, 0, 0]);
    // A vertical line on x = 30, the right edge, belongs to the last column.
    let m = rudy_boxes(&g, &[bx(30, 5, 30, 15)]).unwrap();
    assert_eq!(m.demand, [0, 0, 5 * ONE, 0, 0, 5 * ONE]);
    // A point and a missing box give nothing.
    let m = rudy_boxes(&g, &[bx(7, 7, 7, 7), None]).unwrap();
    assert_eq!(m.demand, [0; 6]);
}

#[test]
fn nets_add_up() {
    let m = rudy_boxes(
        &grid(30, 20, 10),
        &[bx(5, 5, 15, 15), bx(0, 0, 20, 10), bx(5, 10, 25, 10)],
    )
    .unwrap();
    assert_eq!(
        m.demand,
        [20 * ONE, 20 * ONE, 0, 10 * ONE, 15 * ONE, 5 * ONE]
    );
    assert_eq!(m.total_dbu(), 70.0);
}

#[test]
fn a_box_outside_the_grid_is_an_error() {
    let e = rudy_boxes(&grid(30, 20, 10), &[bx(0, 0, 5, 5), bx(0, 0, 31, 5)]).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0904");
    assert!(e.message.starts_with("1 net with"), "{}", e.message);
    assert!(e.message.contains("first: net 1;"), "{}", e.message);
    let e = rudy_boxes(&grid(30, 20, 10), &[bx(0, 0, 5, 21), bx(-1, 0, 5, 5)]).unwrap_err();
    assert!(e.message.starts_with("2 nets with"), "{}", e.message);
    assert!(e.message.contains("first: net 0;"), "{}", e.message);
    let e = rudy_boxes(&grid(30, 20, 10), &[bx(-1, 0, 5, 5)]).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0904");
}

#[test]
fn statistics_take_the_densest_tiles() {
    // 20 by 10 tiles of 1000, one line of length k + 1 inside tile k (row-major), so tile k
    // holds k + 1 DBU of wire over 10^6 square DBU.
    let g = grid(20_000, 10_000, 1000);
    let boxes: Vec<Option<NetBox>> = (0..200_i64)
        .map(|k| {
            let (x, y) = (1000 * (k % 20), 1000 * (k / 20));
            bx(x + 1, y + 1, x + 2 + k, y + 1)
        })
        .collect();
    let m = rudy_boxes(&g, &boxes).unwrap();
    // One DBU per micron: density in um of wire per square um.
    let s = demand_stats(&m, 1);
    assert_eq!(s.peak, 200.0 / 1e6);
    assert_eq!(s.peak_tile, (19, 9));
    assert_eq!(s.tiles, 200);
    // ACE-style averages of the top 0.5, 1, 2 and 5 percent: 1, 2, 4 and 10 tiles.
    let mean = |k: i64| (0..k).map(|i| (200 - i) as f64 / 1e6).sum::<f64>() / k as f64;
    let got: Vec<(f64, usize, f64)> = s.top.iter().map(|t| (t.percent, t.tiles, t.mean)).collect();
    assert_eq!(
        got,
        [
            (0.5, 1, mean(1)),
            (1.0, 2, mean(2)),
            (2.0, 4, mean(4)),
            (5.0, 10, mean(10)),
        ]
    );
    // With 1000 DBU per micron the same wire is 0.2 um over one square um.
    assert_eq!(demand_stats(&m, 1000).peak, 0.2);
}

#[test]
fn a_narrow_tile_is_denser() {
    // The same 5 DBU of wire in a full tile and in the last tile of width 5: the last tile has
    // twice the density and is the peak.
    let g = grid(25, 10, 10);
    let m = rudy_boxes(&g, &[bx(1, 1, 6, 1), bx(20, 1, 25, 1)]).unwrap();
    let s = demand_stats(&m, 1);
    assert_eq!(s.peak_tile, (2, 0));
    assert_eq!(s.peak, 5.0 / 50.0);
    // Three tiles: every share is one tile.
    assert!(s.top.iter().all(|t| t.tiles == 1 && t.mean == s.peak));
}

#[test]
fn ties_take_the_first_tile() {
    let s = demand_stats(&rudy_boxes(&grid(30, 20, 10), &[]).unwrap(), 1);
    assert_eq!((s.peak, s.peak_tile), (0.0, (0, 0)));
}

fn two_cells() -> Parts {
    Parts {
        nodes: nodes(&[("a", 2, 2, false), ("b", 2, 2, false)]),
        nets: nets_text(&[&[("a", 0.0, 0.0), ("b", 0.0, 0.0)]]),
        pl: pl(&[("a", 0, 0, false), ("b", 10, 4, false)]),
        scl: scl(&[(0, 2, 1, 0, 40)]),
    }
}

#[test]
fn the_model_puts_pins_at_their_centres() {
    let db = design(&two_cells());
    let (m, _) = model(&db);
    // Pins at (1, 1) and (11, 5): width 10, height 4, length 14, all in the one tile.
    let g = TileGrid::new(rect(0, 0, 40, 40), 40, 40).unwrap();
    let map = rudy(&m, &m.objs.at, &m.objs.orient, &g).unwrap();
    assert_eq!(map.demand, [14 * ONE]);
    // Two columns of 6: 5 of the 10 DBU of width left of x = 6, the rest right.
    let g = TileGrid::new(rect(0, 0, 12, 12), 6, 12).unwrap();
    let map = rudy(&m, &m.objs.at, &m.objs.orient, &g).unwrap();
    assert_eq!(map.demand, [7 * ONE, 7 * ONE]);
}

#[test]
fn a_pin_outside_the_die_names_its_object() {
    let db = design(&two_cells());
    let (m, _) = model(&db);
    let mut pos = m.objs.at.clone();
    pos[obj(&m, "b")] = Point { x: 50, y: 4 };
    let g = TileGrid::new(rect(0, 0, 40, 40), 10, 10).unwrap();
    let e = rudy(&m, &pos, &m.objs.orient, &g).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0904");
    assert!(e.message.contains("1 net"), "{}", e.message);
    assert!(e.message.contains("pin of b at (51, 5)"), "{}", e.message);
}

#[test]
fn rudy_is_thread_invariant_and_keeps_the_wirelength() {
    let db = design(&synthetic(20_000, 7));
    let (m, _) = model(&db);
    // Scatter the cells over the region with a fixed sequence.
    let r = m.region;
    let (w, h) = (
        i64::from(r.hi.x - r.lo.x - 8),
        i64::from(r.hi.y - r.lo.y - 8),
    );
    let mut s = 11_u64;
    let pos: Vec<Point> = (0..m.objs.len())
        .map(|i| {
            if !m.objs.movable[i] {
                return m.objs.at[i];
            }
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let x = (s >> 33) as i64 % w;
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let y = (s >> 33) as i64 % h;
            Point {
                x: r.lo.x + x as i32,
                y: r.lo.y + y as i32,
            }
        })
        .collect();
    let g = TileGrid::new(r, 13, 9).unwrap();
    let demand = determinism_check(|| rudy(&m, &pos, &m.objs.orient, &g).unwrap().demand);
    let total: i64 = demand.iter().sum();
    let wire = sc_place::hpwl(&m, &pos, &m.objs.orient).dbu();
    // Every block of every net rounds by at most half a fixed-point unit per tile; on tiles of
    // 13 by 9 that is below 1e-7 of the length here.
    let got = total as f64 / ONE as f64;
    assert!((got - wire).abs() / wire < 1e-6, "{got} against {wire}");
}

#[test]
fn a_tie_rounds_to_even() {
    // A square of 2^16 by 2^16 DBU (doubled 2^17) starting just left of and below the tile
    // edge at 1000. In fixed point a doubled unit square holds 2^18 * 2^15 / 2^34 = 0.5 units,
    // so 1, 3 and 5 doubled units of overlap in x (one in y) give 0.5, 1.5 and 2.5: 0, 2 and 2.
    let g = grid(70_000, 70_000, 1000);
    let side = 1 << 17;
    for (lo2, want) in [(1999, 0), (1997, 2), (1995, 2)] {
        let b = NetBox {
            lo2: [lo2, 1999],
            hi2: [lo2 + side, 1999 + side],
        };
        let m = rudy_boxes(&g, &[Some(b)]).unwrap();
        assert_eq!(m.demand[g.index(0, 0)], want, "from {lo2}");
    }
}
