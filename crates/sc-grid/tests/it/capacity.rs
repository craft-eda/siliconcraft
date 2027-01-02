//! Routing capacity: track counting, blockage deduction, merging, the transpose of vertical
//! layers, overflow, and thread invariance against a brute-force count.

#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "tests; values are compared exactly on purpose"
)]

use craft_core::geom::{Point, Rect};
use craft_core::id::LayerId;
use craft_kernel::determinism_check;
use sc_grid::TileGrid;
use sc_grid::capacity::{
    CapacityMap, Demand, LayerInput, MAX_TRACKS, RATIO_ONE, TRACK_FRAC_BITS, TrackLayer,
    TrackPattern, coarsen_sum, layer_free, layer_use, overflow_map, overflow_stats,
    track_positions,
};

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
}

fn grid(x1: i32, y1: i32, tile: i32) -> TileGrid {
    TileGrid::new(rect(0, 0, x1, y1), tile, tile).unwrap()
}

fn pat(start: i32, count: u32, step: i32) -> TrackPattern {
    TrackPattern {
        start,
        count,
        step,
        mask: None,
    }
}

fn horizontal(patterns: Vec<TrackPattern>, bloat: i32) -> TrackLayer {
    TrackLayer {
        horizontal: true,
        patterns,
        bloat,
    }
}

/// One DBU of demand in the fixed point of the tests.
const FRAC: u32 = 16;
const ONE: i64 = 1 << FRAC;
/// One track of capacity.
const TRACK: u32 = 1 << TRACK_FRAC_BITS;

#[test]
fn tracks_are_clipped_to_the_die_and_counted_once() {
    // 0, 4, ..., 36 clipped to [3, 20]: 4, 8, 12, 16, 20; the second pattern (3, 8, 13)
    // repeats 8 and adds 3 (on the lower edge) and 13, the third repeats 16.
    let t = track_positions(3, 20, &[pat(0, 10, 4), pat(3, 3, 5), pat(16, 1, 0)]).unwrap();
    assert_eq!(t, [3, 4, 8, 12, 13, 16, 20]);
    // A pattern entirely outside, one ending below the span, an empty one.
    assert_eq!(
        track_positions(3, 20, &[pat(21, 4, 1), pat(-9, 3, 4), pat(5, 0, 0)]).unwrap(),
        Vec::<i32>::new()
    );
    // A negative start is counted from its first track inside.
    assert_eq!(track_positions(0, 10, &[pat(-7, 5, 5)]).unwrap(), [3, 8]);
}

#[test]
fn bad_patterns_and_too_many_tracks_are_errors() {
    let e = track_positions(0, 10, &[pat(1, 2, 0)]).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0004");
    assert!(
        e.message.contains("2 tracks from 1 has the step 0"),
        "{}",
        e.message
    );
    let n = MAX_TRACKS as i32;
    assert_eq!(MAX_TRACKS, 1 << 23);
    let e = track_positions(0, n, &[pat(0, u32::MAX, 1)]).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0005");
    assert_eq!(
        track_positions(0, n - 1, &[pat(0, u32::MAX, 1)])
            .unwrap()
            .len(),
        MAX_TRACKS
    );
}

#[test]
fn free_tracks_fill_each_tile_by_its_length() {
    // Die 25 by 20, tiles of 10: columns 10, 10, 5. Tracks at y 5 and 15, and one on the upper
    // edge, which belongs to the last row.
    let g = grid(25, 20, 10);
    let c = layer_free(
        &g,
        &horizontal(vec![pat(5, 2, 10), pat(20, 1, 0)], 0),
        &[],
        &[],
    )
    .unwrap();
    assert_eq!(c.free, [10, 10, 5, 20, 20, 10]);
    assert_eq!((c.tracks, c.total, c.blocked), (3, 75, 0));
    // A track on a tile edge belongs to the tile above it.
    let c = layer_free(&g, &horizontal(vec![pat(10, 1, 0)], 0), &[], &[]).unwrap();
    assert_eq!(c.free, [0, 0, 0, 10, 10, 5]);
}

#[test]
fn a_shape_blocks_the_tracks_inside_it_grown_by_the_bloat() {
    let g = grid(25, 20, 10);
    let layer = |bloat| horizontal(vec![pat(5, 2, 10)], bloat);
    // Across the track at y 5 from x 2 to 7.
    let c = layer_free(&g, &layer(0), &[rect(2, 4, 7, 6)], &[]).unwrap();
    assert_eq!(c.free, [5, 10, 5, 10, 10, 5]);
    assert_eq!(c.blocked, 5);
    // A shape whose edge lies on the track does not block it; grown by 1 it does, along the
    // track too (1 to 8).
    let edge = rect(2, 5, 7, 8);
    let c = layer_free(&g, &layer(0), &[edge], &[]).unwrap();
    assert_eq!(c.free[0], 10);
    let c = layer_free(&g, &layer(1), &[edge], &[]).unwrap();
    assert_eq!(c.free[0], 3);
    // A shape exactly the bloat away stays clear: y 7 to 9 with bloat 2 is 2 from the track.
    let c = layer_free(&g, &layer(2), &[rect(2, 7, 7, 9)], &[]).unwrap();
    assert_eq!(c.free[0], 10);
    // With bloat 3 it blocks x -1 to 10, clipped to the die: the whole first tile.
    let c = layer_free(&g, &layer(3), &[rect(2, 7, 7, 9)], &[]).unwrap();
    assert_eq!(c.free[..2], [0, 10]);
}

#[test]
fn a_pad_takes_the_track_whole_in_each_tile_it_reaches() {
    // Tracks at y 5 and 15, tiles of 10 along x (4 tiles) and across (2 rows), bloat 2.
    let g = grid(40, 20, 10);
    let layer = horizontal(vec![pat(5, 2, 10)], 2);
    let pad = rect(12, 4, 14, 6);
    // As a shape the 2 wide pad grown by the bloat takes 6 of 10 of tile 1 on the track at 5.
    let c = layer_free(&g, &layer, &[pad], &[]).unwrap();
    assert_eq!(c.free, [10, 4, 10, 10, 10, 10, 10, 10]);
    // As a pad it takes the track over the whole tile; the track at 15 and the rest stay.
    let c = layer_free(&g, &layer, &[], &[pad]).unwrap();
    assert_eq!(c.free, [10, 0, 10, 10, 10, 10, 10, 10]);
    assert_eq!(c.blocked, 10);
}

#[test]
fn a_pad_within_the_spacing_blocks_and_one_at_the_spacing_does_not() {
    let g = grid(40, 20, 10);
    let layer = horizontal(vec![pat(5, 2, 10)], 2);
    // 1 above the track at 5: closer than the bloat of 2.
    let c = layer_free(&g, &layer, &[], &[rect(12, 6, 14, 8)]).unwrap();
    assert_eq!(c.free[1], 0);
    // 2 above it: exactly the spacing, the track stays free.
    let c = layer_free(&g, &layer, &[], &[rect(12, 7, 14, 9)]).unwrap();
    assert_eq!(c.free[1], 10);
    assert_eq!(c.blocked, 0);
}

#[test]
fn a_pad_reaching_across_a_tile_edge_blocks_both_tiles() {
    let g = grid(40, 20, 10);
    let layer = horizontal(vec![pat(5, 2, 10)], 2);
    // Grown by 2 it ends exactly on the edge at 10: only tile 0.
    let c = layer_free(&g, &layer, &[], &[rect(2, 4, 8, 6)]).unwrap();
    assert_eq!(c.free[..3], [0, 10, 10]);
    // Grown to 11: tile 1 as well, though the pad itself lies in tile 0.
    let c = layer_free(&g, &layer, &[], &[rect(2, 4, 9, 6)]).unwrap();
    assert_eq!(c.free[..3], [0, 0, 10]);
}

#[test]
fn a_wide_pad_blocks_the_neighbouring_tracks() {
    // Tracks at 5, 15, 25, bloat 4: a pad from y 8 to 22 grown to 4..26 holds all three.
    let g = grid(30, 30, 10);
    let layer = horizontal(vec![pat(5, 3, 10)], 4);
    let c = layer_free(&g, &layer, &[], &[rect(12, 8, 14, 22)]).unwrap();
    let blocked: Vec<usize> = (0..9).filter(|&i| c.free[i] == 0).collect();
    // Along the tracks it reaches 8..18: columns 0 and 1.
    assert_eq!(blocked, [0, 1, 3, 4, 6, 7]);
    // With bloat 3 it is 5..25: the tracks at 5 and 25 lie on the edge and stay free.
    let layer = horizontal(vec![pat(5, 3, 10)], 3);
    let c = layer_free(&g, &layer, &[], &[rect(12, 8, 14, 22)]).unwrap();
    let blocked: Vec<usize> = (0..9).filter(|&i| c.free[i] == 0).collect();
    assert_eq!(blocked, [3, 4]);
}

#[test]
fn pads_on_vertical_tracks_block_whole_tiles_along_y() {
    let g = grid(20, 40, 10);
    let layer = TrackLayer {
        horizontal: false,
        ..horizontal(vec![pat(5, 2, 10)], 2)
    };
    let c = layer_free(&g, &layer, &[], &[rect(4, 12, 6, 14)]).unwrap();
    // Tile order is row-major by y: the pad is in the second row, first column.
    assert_eq!(c.free, [10, 10, 0, 10, 10, 10, 10, 10]);
}

#[test]
fn long_shapes_cross_whole_tiles_and_the_narrow_last_one() {
    let g = grid(45, 10, 10);
    let layer = horizontal(vec![pat(5, 1, 0)], 0);
    // x 3 to 44: 7 of the first tile, all of the next three, 4 of the last (5 wide).
    let c = layer_free(&g, &layer, &[rect(3, 0, 44, 10)], &[]).unwrap();
    assert_eq!(c.free, [3, 0, 0, 0, 1]);
    // A shape beyond the die is clipped to it.
    let c = layer_free(&g, &layer, &[rect(-50, 0, 12, 10)], &[]).unwrap();
    assert_eq!(c.free, [0, 8, 10, 10, 5]);
    // A shape ending on a tile edge leaves the next tile whole.
    let c = layer_free(&g, &layer, &[rect(10, 0, 30, 10)], &[]).unwrap();
    assert_eq!(c.free, [10, 0, 0, 10, 5]);
}

#[test]
fn overlapping_shapes_block_a_track_once() {
    let g = grid(25, 10, 10);
    let layer = horizontal(vec![pat(5, 1, 0)], 0);
    // Pieces 2..7, 5..12, 6..6.5 (inside), touching 12..14, and apart 20..22: union 2..14 and
    // 20..22.
    let shapes = [
        rect(2, 0, 7, 10),
        rect(5, 0, 12, 10),
        rect(6, 4, 7, 6),
        rect(12, 0, 14, 10),
        rect(20, 0, 22, 10),
    ];
    let c = layer_free(&g, &layer, &shapes, &[]).unwrap();
    assert_eq!(c.free, [2, 6, 3]);
    assert_eq!(c.blocked, 14);
}

#[test]
fn vertical_tracks_fill_tile_columns() {
    // Die 30 by 25, tiles of 10: 3 columns, 3 rows (10, 10, 5). Vertical tracks at x 2 and 4
    // (column 0) and 25 (column 2).
    let g = grid(30, 25, 10);
    let layer = TrackLayer {
        horizontal: false,
        patterns: vec![pat(2, 2, 2), pat(25, 1, 0)],
        bloat: 0,
    };
    let c = layer_free(&g, &layer, &[], &[]).unwrap();
    assert_eq!(c.free, [20, 0, 10, 20, 0, 10, 10, 0, 5]);
    // A shape over x 3 to 5 from y 8 to 12 blocks the track at 4 there: 2 of row 0, 2 of row 1.
    let c = layer_free(&g, &layer, &[rect(3, 8, 5, 12)], &[]).unwrap();
    assert_eq!(c.free, [18, 0, 10, 18, 0, 10, 10, 0, 5]);
}

/// Two layers on 3 by 2 tiles of 10: a horizontal track at y 5 with tile (1, 0) blocked, and a
/// vertical track at x 15 with tile (1, 0) blocked.
fn two_layers() -> CapacityMap {
    let g = grid(30, 20, 10);
    let h = horizontal(vec![pat(5, 1, 0)], 0);
    let v = TrackLayer {
        horizontal: false,
        patterns: vec![pat(15, 1, 0)],
        bloat: 0,
    };
    let (sh, sv) = ([rect(10, 0, 20, 10)], [rect(14, 0, 16, 10)]);
    CapacityMap::build(
        &g,
        &[
            LayerInput {
                id: LayerId::new(2),
                tracks: &h,
                shapes: &sh,
                pads: &[],
            },
            LayerInput {
                id: LayerId::new(4),
                tracks: &v,
                shapes: &sv,
                pads: &[],
            },
        ],
    )
    .unwrap()
}

#[test]
fn the_map_counts_free_tracks_per_layer() {
    let c = two_layers();
    assert_eq!(c.layers().len(), 2);
    assert_eq!(c.layers()[0].id, LayerId::new(2));
    assert_eq!(c.layers()[0].tracks, [TRACK, 0, TRACK, 0, 0, 0]);
    assert_eq!(c.layers()[1].tracks, [0, 0, 0, 0, TRACK, 0]);
    assert_eq!(
        (c.layers()[0].total_dbu, c.layers()[0].blocked_dbu),
        (30, 10)
    );
    assert_eq!(
        (c.layers()[1].total_dbu, c.layers()[1].blocked_dbu),
        (20, 10)
    );
    assert_eq!(c.tracks(1, 4), TRACK);
    // Along the tracks: tile width on the horizontal layer, tile height on the vertical one.
    let g = TileGrid::new(rect(0, 0, 30, 25), 10, 10).unwrap();
    let h = horizontal(vec![pat(22, 1, 0)], 0);
    let v = TrackLayer {
        horizontal: false,
        patterns: vec![pat(5, 1, 0)],
        bloat: 0,
    };
    let c = CapacityMap::build(
        &g,
        &[
            LayerInput {
                id: LayerId::new(0),
                tracks: &h,
                shapes: &[],
                pads: &[],
            },
            LayerInput {
                id: LayerId::new(1),
                tracks: &v,
                shapes: &[],
                pads: &[],
            },
        ],
    )
    .unwrap();
    assert_eq!(c.along(0, 6), 10);
    assert_eq!(c.along(1, 6), 5);
    assert_eq!(c.length(1, 6), 5 * i64::from(TRACK));
    assert_eq!(c.lengths()[6], 15 * i64::from(TRACK));
    // A partly blocked tile counts the free fraction, rounded down to 1/256 track.
    let g = grid(40, 10, 10);
    let c = CapacityMap::build(
        &g,
        &[LayerInput {
            id: LayerId::new(0),
            tracks: &horizontal(vec![pat(5, 1, 0)], 0),
            shapes: &[rect(0, 0, 3, 10)],
            pads: &[],
        }],
    )
    .unwrap();
    assert_eq!(c.layers()[0].tracks, [179, TRACK, TRACK, TRACK]);
}

#[test]
fn coarse_views_keep_the_free_length() {
    let g = grid(40, 10, 10);
    let c = CapacityMap::build(
        &g,
        &[LayerInput {
            id: LayerId::new(0),
            tracks: &horizontal(vec![pat(5, 1, 0)], 0),
            shapes: &[rect(0, 0, 3, 10)],
            pads: &[],
        }],
    )
    .unwrap();
    let k = c.coarsen(2, 1);
    assert_eq!((k.grid().nx(), k.grid().ny()), (2, 1));
    // (179 * 10 + 256 * 10) / 20 = 217.5, rounded down.
    assert_eq!(k.layers()[0].tracks, [217, TRACK]);
    assert_eq!(c.coarsen(1, 1), c);
    // Merging rows runs along the vertical tracks: the column of tiles (1, 0) and (1, 1) is
    // one tile of height 20 with half its track free. Across the horizontal tracks the free
    // tracks add: one track at y 5 in a tile of 20 rows.
    let t = two_layers().coarsen(1, 2);
    assert_eq!(t.layers()[1].tracks, [0, TRACK / 2, 0]);
    assert_eq!(t.layers()[0].tracks, [TRACK, 0, TRACK]);
    // Demand adds.
    let d = coarsen_sum(&grid(30, 20, 10), &[1, 2, 3, 4, 5, 6], 2, 2);
    assert_eq!(d, [12, 9]);
}

#[test]
fn overflow_is_demand_above_the_free_length() {
    let c = two_layers();
    // Demand: (0, 0) 10, (1, 0) 5, (2, 0) 3, (1, 1) 12.
    let values = [10 * ONE, 5 * ONE, 3 * ONE, 0, 12 * ONE, 0];
    let d = Demand {
        values: &values,
        frac_bits: FRAC,
    };
    assert_eq!(
        overflow_map(d, &c.lengths()),
        [0, 5 * ONE, 0, 0, 2 * ONE, 0]
    );
    let s = overflow_stats(&c, d, 1);
    assert_eq!(s.tiles, 6);
    assert_eq!((s.capacity_um, s.demand_um), (30.0, 30.0));
    assert_eq!((s.overflow_um, s.overflow_tiles), (7.0, 2));
    assert_eq!((s.peak_overflow_um, s.peak_overflow_tile), (5.0, (1, 0)));
    // Utilisation of the tiles with capacity: 1, 0.3 and 1.2; tile (1, 0) has demand and no
    // capacity; the two tiles with neither are left out.
    assert_eq!((s.peak_utilisation, s.peak_utilisation_tile), (1.2, (1, 1)));
    assert_eq!(s.blocked_with_demand, 1);
    assert_eq!((s.top[0].tiles, s.top[0].mean), (1, 1.2));
    // In DBU of 2 per um the lengths halve, the ratios stay.
    let h = overflow_stats(&c, d, 2);
    assert_eq!((h.overflow_um, h.peak_utilisation), (3.5, 1.2));
}

#[test]
fn ties_of_overflow_and_utilisation_take_the_first_tile() {
    let g = grid(30, 10, 10);
    let c = CapacityMap::build(
        &g,
        &[LayerInput {
            id: LayerId::new(0),
            tracks: &horizontal(vec![pat(5, 1, 0)], 0),
            shapes: &[],
            pads: &[],
        }],
    )
    .unwrap();
    let values = [20 * ONE; 3];
    let d = Demand {
        values: &values,
        frac_bits: FRAC,
    };
    let s = overflow_stats(&c, d, 1);
    assert_eq!((s.peak_overflow_um, s.peak_overflow_tile), (10.0, (0, 0)));
    assert_eq!((s.peak_utilisation, s.peak_utilisation_tile), (2.0, (0, 0)));
}

/// The capacity by brute force: every unit of every track against every grown shape, and
/// against every grown pad over the whole tiles its grown extent reaches.
fn brute(g: &TileGrid, tracks: &[i32], bloat: i32, shapes: &[Rect], pads: &[Rect]) -> Vec<i64> {
    let a = g.area();
    let mut out = vec![0_i64; g.len()];
    for &t in tracks {
        let j = g.axis()[1].at(i64::from(t));
        for x in a.lo.x..a.hi.x {
            let i = g.axis()[0].at(i64::from(x));
            let by_shape = shapes.iter().any(|r| {
                t > r.lo.y - bloat
                    && t < r.hi.y + bloat
                    && x >= r.lo.x - bloat
                    && x < r.hi.x + bloat
            });
            // A pad takes the track in every tile column that its grown span, clipped to the
            // die, touches.
            let by_pad = pads.iter().any(|r| {
                let (lo, hi) = (
                    i64::from(r.lo.x - bloat).max(i64::from(a.lo.x)),
                    i64::from(r.hi.x + bloat).min(i64::from(a.hi.x)),
                );
                t > r.lo.y - bloat
                    && t < r.hi.y + bloat
                    && lo < hi
                    && i >= g.axis()[0].at(lo)
                    && i <= g.axis()[0].last(hi)
            });
            if !by_shape && !by_pad {
                out[g.index(i, j)] += 1;
            }
        }
    }
    out
}

#[test]
fn capacity_matches_a_brute_force_count_at_any_thread_count() {
    // Fixed pseudo-random shapes (SplitMix64, seed 7) on a die of 503 by 211 with tiles of
    // 17 by 13 and tracks every 3 from 1, with a bloat of 2.
    let mut s = 7_u64;
    let mut next = |m: u64| {
        s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % m) as i32
    };
    let die = rect(0, 0, 503, 211);
    let g = TileGrid::new(die, 17, 13).unwrap();
    let shapes: Vec<Rect> = (0..3000)
        .map(|_| {
            let (x, y) = (next(520) - 8, next(230) - 8);
            rect(x, y, x + next(60) + 1, y + next(8) + 1)
        })
        .collect();
    let layer = horizontal(vec![pat(1, 70, 3), pat(4, 30, 6)], 2);
    let tracks = track_positions(0, 211, &layer.patterns).unwrap();
    let want = brute(&g, &tracks, 2, &shapes, &[]);
    let got = determinism_check(|| layer_free(&g, &layer, &shapes, &[]).unwrap());
    assert_eq!(got.free, want);
    assert_eq!(got.total - got.blocked, want.iter().sum::<i64>());
    // The same shapes with pads among them: pads clipped at every die edge, a pad that lies on
    // a shape and on another pad, and many small ones. The pads are the same at any thread
    // count and the free length is the brute-force count.
    let mut pads: Vec<Rect> = (0..400)
        .map(|_| {
            let (x, y) = (next(520) - 8, next(230) - 8);
            rect(x, y, x + next(6) + 1, y + next(14) + 1)
        })
        .collect();
    pads.extend([
        rect(-6, 20, 3, 30),
        rect(500, 100, 512, 104),
        rect(200, -5, 204, 3),
        rect(300, 208, 305, 220),
        // On a shape and on the pad below.
        shapes[0],
        rect(
            shapes[0].lo.x,
            shapes[0].lo.y,
            shapes[0].lo.x + 2,
            shapes[0].hi.y + 5,
        ),
        rect(
            shapes[0].lo.x + 1,
            shapes[0].lo.y - 1,
            shapes[0].hi.x + 1,
            shapes[0].hi.y,
        ),
    ]);
    let want_p = brute(&g, &tracks, 2, &shapes, &pads);
    let got_p = determinism_check(|| layer_free(&g, &layer, &shapes, &pads).unwrap());
    assert_eq!(got_p.free, want_p);
    assert_eq!(got_p.total - got_p.blocked, want_p.iter().sum::<i64>());
    assert!(
        got_p.blocked > got.blocked,
        "the pads block more than the shapes alone"
    );
    // The same shapes mirrored across the diagonal on vertical tracks give the transposed map.
    let gt = TileGrid::new(rect(0, 0, 211, 503), 13, 17).unwrap();
    let mirrored: Vec<Rect> = shapes
        .iter()
        .map(|r| rect(r.lo.y, r.lo.x, r.hi.y, r.hi.x))
        .collect();
    let v = TrackLayer {
        horizontal: false,
        ..layer
    };
    let got_v = determinism_check(|| layer_free(&gt, &v, &mirrored, &[]).unwrap());
    let mirrored_pads: Vec<Rect> = pads
        .iter()
        .map(|r| rect(r.lo.y, r.lo.x, r.hi.y, r.hi.x))
        .collect();
    let got_mirrored_pads =
        determinism_check(|| layer_free(&gt, &v, &mirrored, &mirrored_pads).unwrap());
    for i in 0..g.nx() {
        for j in 0..g.ny() {
            assert_eq!(
                got_v.free[gt.index(j, i)],
                want[g.index(i, j)],
                "({i}, {j})"
            );
            assert_eq!(
                got_mirrored_pads.free[gt.index(j, i)],
                want_p[g.index(i, j)],
                "pads ({i}, {j})"
            );
        }
    }
}

/// Two layers on a 3 by 2 grid of tiles of 10: layer 0 has two tracks per tile (y 3, 7, 11, 15),
/// layer 1 one vertical track per tile; nothing is blocked.
fn open_layers() -> CapacityMap {
    let h = horizontal(vec![pat(3, 4, 4)], 0);
    let v = TrackLayer {
        horizontal: false,
        patterns: vec![pat(5, 3, 10)],
        bloat: 0,
    };
    CapacityMap::build(
        &grid(30, 20, 10),
        &[
            LayerInput {
                id: LayerId::new(2),
                tracks: &h,
                shapes: &[],
                pads: &[],
            },
            LayerInput {
                id: LayerId::new(4),
                tracks: &v,
                shapes: &[],
                pads: &[],
            },
        ],
    )
    .unwrap()
}

#[test]
fn a_ratio_keeps_that_share_of_the_free_tracks_of_a_tile() {
    let base = open_layers();
    let mut c = base.clone();
    let n = c.grid().len();
    assert_eq!(base.layers()[0].tracks[0], 2 * TRACK);
    // Tile 0 keeps all, tile 1 keeps 3/4, tile 2 keeps nothing, the rest 1/2.
    let mut r = vec![RATIO_ONE / 2; n];
    r[0] = RATIO_ONE;
    r[1] = RATIO_ONE * 3 / 4;
    r[2] = 0;
    c.derate(0, &r);
    assert_eq!(
        c.layers()[0].tracks,
        [2 * TRACK, 3 * TRACK / 2, 0, TRACK, TRACK, TRACK]
    );
    // Other layers, the track counts and the blocked length are untouched.
    assert_eq!(c.layers()[1], base.layers()[1]);
    assert_eq!(c.layers()[0].track_count, base.layers()[0].track_count);
    assert_eq!(c.layers()[0].blocked_dbu, base.layers()[0].blocked_dbu);
    // A ratio above one is one: it never adds capacity.
    let mut d = base.clone();
    d.derate(0, &vec![RATIO_ONE * 3; n]);
    assert_eq!(d, base);
    // Rounded down.
    let mut e = base.clone();
    e.derate(1, &vec![RATIO_ONE / 3; n]);
    assert_eq!(e.layers()[1].tracks[0], TRACK * (RATIO_ONE / 3) / RATIO_ONE);
}

#[test]
#[should_panic(expected = "one ratio per tile")]
fn a_ratio_map_has_one_value_per_tile() {
    let mut c = open_layers();
    c.derate(0, &[RATIO_ONE]);
}

#[test]
fn from_layers_refuses_a_layer_of_the_wrong_size() {
    use sc_grid::capacity::LayerMap;
    let g = grid(30, 20, 10); // 3 x 2 tiles
    let layer = |n: usize| LayerMap {
        id: LayerId::new(0),
        horizontal: true,
        tracks: vec![0; n],
        track_count: 0,
        total_dbu: 0,
        blocked_dbu: 0,
    };
    assert_eq!(
        CapacityMap::from_layers(g.clone(), vec![layer(6), layer(6)])
            .unwrap()
            .layers()
            .len(),
        2
    );
    let e = CapacityMap::from_layers(g, vec![layer(6), layer(5)]).unwrap_err();
    assert_eq!(e.code().as_str(), "GRD0007");
    assert_eq!(e.message, "a layer has 5 values for a grid of 6 tiles");
}

#[test]
fn an_edge_holds_the_smaller_free_tracks_of_its_two_tiles() {
    // Layer 0 runs along x: the edge of tile i is the one from tile i - 1; a row has no
    // edge before its first tile. Layer 1 runs along y: the edge of tile (i, j) comes from
    // tile (i, j - 1).
    let mut c = open_layers();
    c.derate(
        0,
        &[
            RATIO_ONE,
            RATIO_ONE / 2,
            RATIO_ONE,
            RATIO_ONE,
            RATIO_ONE,
            RATIO_ONE / 4,
        ],
    );
    let e = c.edges();
    // Tiles per row: 3. Row 0: 2, 1, 2 tracks; row 1: 2, 2, 0.5.
    assert_eq!(
        e.layers()[0].tracks,
        [0, TRACK, TRACK, 0, 2 * TRACK, TRACK / 2]
    );
    // One vertical track per tile: the first row has no edge, the second has one track.
    assert_eq!(e.layers()[1].tracks, [0, 0, 0, TRACK, TRACK, TRACK]);
    assert_eq!(e.grid().len(), c.grid().len());
    assert_eq!(e.layers()[0].track_count, c.layers()[0].track_count);
    // Thread invariance.
    determinism_check(|| c.edges());
}

#[test]
fn layer_use_is_the_percentile_and_the_peak_over_the_tiles_with_capacity() {
    // 20 tiles of 10 DBU with one track each; the first is blocked by a shape.
    let g = grid(200, 10, 10);
    let c = CapacityMap::build(
        &g,
        &[LayerInput {
            id: LayerId::new(0),
            tracks: &horizontal(vec![pat(5, 1, 0)], 0),
            shapes: &[rect(0, 0, 10, 10)],
            pads: &[],
        }],
    )
    .unwrap();
    // Tile k carries k + 1 DBU of wire over 10 DBU of track: 0.1 to 2.0; the blocked tile 0
    // (0.1) has no capacity and is left out.
    let demand: Vec<u32> = (1..=20).collect();
    let u = layer_use(&c, 0, &demand);
    assert_eq!(u.tiles, 19);
    assert_eq!(u.peak, 2.0);
    // 19 values 0.2 to 2.0: at least 95 percent (19 of 19) lie at or below the largest.
    assert_eq!(u.p95, 2.0);
    // 100 tiles: the 95th percentile is the 95th smallest value.
    let g = grid(1000, 10, 10);
    let c = CapacityMap::build(
        &g,
        &[LayerInput {
            id: LayerId::new(0),
            tracks: &horizontal(vec![pat(5, 1, 0)], 0),
            shapes: &[],
            pads: &[],
        }],
    )
    .unwrap();
    let demand: Vec<u32> = (1..=100).collect();
    let u = layer_use(&c, 0, &demand);
    assert_eq!((u.tiles, u.p95, u.peak), (100, 9.5, 10.0));
    for threads in [1, 8] {
        let t = craft_kernel::run_at(threads, || layer_use(&c, 0, &demand)).unwrap();
        assert_eq!(t, u);
    }
}
