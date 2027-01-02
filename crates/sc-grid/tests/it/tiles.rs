//! The tile grid: uniform grids, grids from edges, coarsening and the axis queries.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "tests"
)]

use craft_core::geom::{Point, Rect};
use sc_grid::TileGrid;
use sc_grid::tiles::{MAX_TILES, side_dbu};

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
}

#[test]
fn grid_counts_and_clips_the_last_tiles() {
    let g = TileGrid::new(rect(0, 0, 25, 20), 10, 10).unwrap();
    assert_eq!((g.nx(), g.ny(), g.len()), (3, 2, 6));
    assert_eq!(g.tile(0, 0), rect(0, 0, 10, 10));
    assert_eq!(g.tile(2, 1), rect(20, 10, 25, 20));
    assert_eq!(g.index(2, 1), 5);
    assert_eq!(g.coords(5), (2, 1));
    assert_eq!(g.tile_area(2), 50);
    assert_eq!(g.pitch(), Some((10, 10)));
    let off = TileGrid::new(rect(-7, 3, 13, 9), 10, 4).unwrap();
    assert_eq!((off.nx(), off.ny()), (2, 2));
    assert_eq!(off.tile(1, 1), rect(3, 7, 13, 9));
}

#[test]
fn grid_refuses_bad_sizes() {
    let e = TileGrid::new(rect(0, 0, 10, 10), 0, 5).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0002");
    assert!(e.message.contains("0 by 5"), "{}", e.message);
    let e = TileGrid::new(rect(0, 0, 10, 10), 5, -1).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0002");
    let e = TileGrid::new(rect(0, 0, 0, 10), 5, 5).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0001");
    // 4097 by 4096 tiles is one column above the cap of 2^24.
    let side = 4096 * 4;
    let e = TileGrid::new(rect(0, 0, side + 1, side), 4, 4).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0003");
    assert!(e.message.contains("4097 by 4096"), "{}", e.message);
    assert_eq!(MAX_TILES, 1 << 24);
    assert!(TileGrid::new(rect(0, 0, side, side), 4, 4).is_ok());
}

#[test]
fn a_side_in_microns_rounds_half_to_even() {
    assert_eq!(side_dbu(6.9, 1000).unwrap(), 6900);
    assert_eq!(side_dbu(0.0025, 1000).unwrap(), 2);
    assert_eq!(side_dbu(0.0035, 1000).unwrap(), 4);
    let e = side_dbu(0.0004, 1000).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0002");
    assert!(e.message.contains("rounds to 0 DBU"), "{}", e.message);
    assert_eq!(
        side_dbu(f64::NAN, 1000).unwrap_err().code().as_str(),
        "GRD0002"
    );
    let g = TileGrid::square_um(rect(0, 0, 13_800, 6_900), 6.9, 1000).unwrap();
    assert_eq!((g.nx(), g.ny()), (2, 1));
}

#[test]
fn a_grid_from_edges_finds_tiles_by_search() {
    let g = TileGrid::from_edges(&[0, 4, 10, 11], &[-5, 5]).unwrap();
    assert_eq!((g.nx(), g.ny()), (3, 1));
    assert_eq!(g.pitch(), None);
    assert_eq!(g.tile(1, 0), rect(4, -5, 10, 5));
    let [x, _] = g.axis();
    assert_eq!(x.edges(), [0, 4, 10, 11]);
    // Half-open, the upper edge in the last tile.
    assert_eq!(
        [x.at(0), x.at(3), x.at(4), x.at(10), x.at(11)],
        [0, 0, 1, 2, 2]
    );
    // The last tile a span ending at v overlaps.
    assert_eq!([x.last(4), x.last(5), x.last(10), x.last(11)], [0, 1, 1, 2]);
    assert_eq!([x.len(0), x.len(1), x.len(2)], [4, 6, 1]);
    // Edges that do not increase.
    for bad in [&[0, 4, 4][..], &[3][..], &[5, 1][..]] {
        let e = TileGrid::from_edges(bad, &[0, 1]).unwrap_err();
        assert_eq!(e.code().as_str(), "GRD0002");
        assert!(e.message.contains("x tile edges"), "{}", e.message);
    }
    // Uniform edges with a narrow last tile keep a pitch.
    let u = TileGrid::from_edges(&[0, 5, 10, 12], &[0, 3, 6]).unwrap();
    assert_eq!(u.pitch(), Some((5, 3)));
}

#[test]
fn the_axes_of_a_uniform_grid_match_the_search() {
    // The arithmetic of the uniform axis and the binary search of the edges agree everywhere.
    let g = TileGrid::new(rect(-3, 0, 44, 7), 5, 7).unwrap();
    let [x, _] = g.axis();
    let edges: Vec<i32> = x.edges().iter().map(|&e| e as i32).collect();
    let s = TileGrid::from_edges(&edges, &[0, 7]).unwrap();
    let [sx, _] = s.axis();
    assert_eq!(sx.pitch(), Some(5));
    // Make the searched axis non-uniform in its pitch field only by checking the scaled copy.
    for v in -3..=44 {
        assert_eq!(x.at(v), sx.at(v), "at {v}");
        if v > -3 {
            assert_eq!(x.last(v), sx.last(v), "last {v}");
        }
    }
    let doubled = g.axes(2);
    assert_eq!(doubled[0].edges()[1], 4);
    assert_eq!(doubled[0].pitch(), Some(10));
}

#[test]
fn coarsening_merges_whole_groups_and_the_rest() {
    let g = TileGrid::new(rect(0, 0, 25, 20), 5, 5).unwrap();
    assert_eq!((g.nx(), g.ny()), (5, 4));
    let c = g.coarsen(2, 3);
    assert_eq!((c.nx(), c.ny()), (3, 2));
    let [x, y] = c.axis();
    assert_eq!(x.edges(), [0, 10, 20, 25]);
    assert_eq!(y.edges(), [0, 15, 20]);
    assert_eq!(c.pitch(), Some((10, 15)));
    assert_eq!(g.coarsen(1, 1), g);
    assert_eq!(g.coarsen(0, 0), g);
    let all = g.coarsen(9, 9);
    assert_eq!((all.nx(), all.ny()), (1, 1));
    // A grid from edges coarsens by its edges.
    let e = TileGrid::from_edges(&[0, 1, 3, 6, 10], &[0, 1]).unwrap();
    let ec = e.coarsen(3, 1);
    let [ex, _] = ec.axis();
    assert_eq!(ex.edges(), [0, 6, 10]);
}
