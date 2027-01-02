//! The mean density of a RUDY map over a box (`DensityIndex`).

#![allow(clippy::unwrap_used, reason = "tests")]

use craft_core::geom::{Point, Rect};
use sc_grid::TileGrid;
use sc_grid::rudy::{NetBox, rudy_boxes};

fn grid() -> TileGrid {
    TileGrid::new(
        Rect::new(Point { x: 0, y: 0 }, Point { x: 40, y: 20 }),
        10,
        10,
    )
    .unwrap()
}

/// The box `(x0, y0)` to `(x1, y1)` in whole database units, as a net box of doubled ones.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the boxes of `rudy_boxes` are options"
)]
fn net(x0: i64, y0: i64, x1: i64, y1: i64) -> Option<NetBox> {
    Some(NetBox {
        lo2: [2 * x0, 2 * y0],
        hi2: [2 * x1, 2 * y1],
    })
}

fn near(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} against {b}");
}

#[test]
fn a_box_over_the_whole_wire_of_a_net_has_its_half_perimeter_over_its_area() {
    let m = rudy_boxes(&grid(), &[net(0, 0, 40, 20)]).unwrap();
    let ix = m.density_index(1.0).unwrap();
    near(ix.mean_um([0, 0], [40, 20]), 60.0 / 800.0);
    // Any part of a box of constant density has that density, tile edges or not.
    near(ix.mean_um([3, 4], [27, 13]), 60.0 / 800.0);
    // The rate is um of wire per square um: twice the units per um, twice the wire per um.
    let ix2 = m.density_index(2.0).unwrap();
    near(ix2.mean_um([3, 4], [27, 13]), 2.0 * 60.0 / 800.0);
}

#[test]
fn a_box_half_over_a_dense_region_has_half_its_density() {
    // The box (0, 0) to (20, 20): 40 DBU of wire over 400 square DBU.
    let m = rudy_boxes(&grid(), &[net(0, 0, 20, 20)]).unwrap();
    let ix = m.density_index(1.0).unwrap();
    near(ix.mean_um([0, 0], [20, 20]), 0.1);
    near(ix.mean_um([10, 0], [30, 20]), 0.05);
    near(ix.mean_um([15, 0], [25, 20]), 0.05);
    near(ix.mean_um([20, 0], [40, 20]), 0.0);
    // A quarter of the box in the dense tile column: 5 of 20 wide.
    near(ix.mean_um([15, 0], [35, 20]), 0.1 * 5.0 / 20.0);
}

#[test]
fn a_box_without_width_or_height_reads_the_tile_that_holds_it() {
    let m = rudy_boxes(&grid(), &[net(0, 0, 20, 20)]).unwrap();
    let ix = m.density_index(1.0).unwrap();
    near(ix.mean_um([5, 5], [5, 5]), 0.1);
    near(ix.mean_um([5, 0], [5, 20]), 0.1);
    near(ix.mean_um([30, 5], [30, 5]), 0.0);
    // The upper edge of the die is in the last tile.
    near(ix.mean_um([40, 20], [40, 20]), 0.0);
}

#[test]
fn a_box_outside_the_grid_is_clamped_to_it() {
    let m = rudy_boxes(&grid(), &[net(0, 0, 20, 20)]).unwrap();
    let ix = m.density_index(1.0).unwrap();
    near(ix.mean_um([-50, -50], [-40, -40]), 0.1);
    near(ix.mean_um([100, 100], [200, 200]), 0.0);
    // Corners in any order.
    near(ix.mean_um([20, 20], [0, 0]), 0.1);
}

#[test]
fn the_edge_tiles_that_are_narrower_weigh_by_their_own_area() {
    // A die of 25 by 10 with tiles of 10: the last column is 5 wide.
    let g = TileGrid::new(
        Rect::new(Point { x: 0, y: 0 }, Point { x: 25, y: 10 }),
        10,
        10,
    )
    .unwrap();
    let m = rudy_boxes(&g, &[net(0, 0, 25, 10)]).unwrap();
    let ix = m.density_index(1.0).unwrap();
    near(ix.mean_um([0, 0], [25, 10]), 35.0 / 250.0);
    near(ix.mean_um([20, 0], [25, 10]), 35.0 / 250.0);
    near(ix.mean_um([15, 2], [24, 9]), 35.0 / 250.0);
}

#[test]
fn the_digest_follows_the_content_of_the_index() {
    let of = |boxes: &[Option<NetBox>], dbu: f64| {
        rudy_boxes(&grid(), boxes)
            .unwrap()
            .density_index(dbu)
            .unwrap()
            .digest()
    };
    let base = of(&[net(0, 0, 20, 20)], 1.0);
    assert_eq!(base, of(&[net(0, 0, 20, 20)], 1.0));
    assert_ne!(base, of(&[net(0, 0, 20, 10)], 1.0));
    assert_ne!(base, of(&[net(0, 0, 20, 20)], 2.0));
    assert_ne!(base, of(&[net(0, 0, 20, 20), net(30, 0, 40, 20)], 1.0));
}
