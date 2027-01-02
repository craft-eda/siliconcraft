#![allow(clippy::unwrap_used, reason = "test code")]

use craft_core::id::LayerId;

use super::*;

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
    Rect {
        lo: p(x0, y0),
        hi: p(x1, y1),
    }
}

/// Pitch 10 from offset 0, width 4, no keep-out.
fn plain(pitch: i64, keepout: i64) -> EdgeLayer {
    EdgeLayer {
        layer: LayerId::new(0),
        pitch,
        offset: 0,
        count: 1_000_000,
        width: 4,
        depth: 4,
        min_area: None,
        keepout,
    }
}

fn rules(min_tracks: i64, keepout: i64) -> SlotRules {
    SlotRules {
        vertical: vec![plain(10, keepout)],
        horizontal: vec![plain(20, keepout)],
        min_tracks,
    }
}

fn all(boundary: Rect, r: &SlotRules) -> Vec<(Point, Edge)> {
    let g = SlotGrid::new(boundary, r);
    let got: Vec<(Point, Edge)> = g.iter().map(|s| (s.at, s.edge)).collect();
    assert_eq!(u64::try_from(got.len()).unwrap(), g.len());
    for (k, s) in g.iter().enumerate() {
        assert_eq!(s.index, u64::try_from(k).unwrap());
    }
    got
}

fn slot_counts(boundary: Rect, r: &SlotRules) -> [u64; 4] {
    let g = SlotGrid::new(boundary, r);
    Edge::ALL.map(|e| g.count(e))
}

fn slot(boundary: Rect, r: &SlotRules, index: u64) -> Option<Slot> {
    SlotGrid::new(boundary, r).get(index)
}

fn spread(boundary: Rect, r: &SlotRules, n: usize) -> Option<Vec<Slot>> {
    SlotGrid::new(boundary, r).spread(n)
}

#[test]
fn slots_go_counter_clockwise_on_tracks_inside_the_edge() {
    // 0..60 by 0..80, one track spacing, no keep-out. Width 4: half 2, so x = 0 and x = 60 are
    // out (the shape would leave the edge); x on 10, 20, ..., 50 and y on 20, 40, 60.
    let b = rect(0, 0, 60, 80);
    let got = all(b, &rules(1, 0));
    let (bo, ri, to, le) = (Edge::Bottom, Edge::Right, Edge::Top, Edge::Left);
    let want = [
        (p(10, 0), bo),
        (p(20, 0), bo),
        (p(30, 0), bo),
        (p(40, 0), bo),
        (p(50, 0), bo),
        (p(60, 20), ri),
        (p(60, 40), ri),
        (p(60, 60), ri),
        (p(50, 80), to),
        (p(40, 80), to),
        (p(30, 80), to),
        (p(20, 80), to),
        (p(10, 80), to),
        (p(0, 60), le),
        (p(0, 40), le),
        (p(0, 20), le),
    ];
    assert_eq!(got, want);
    assert_eq!(slot(b, &rules(1, 0), 16), None);
}

#[test]
fn min_spacing_counts_tracks_from_the_first_track() {
    // Two tracks: x on 20, 40 (every other track from offset 0), y on 40 (step 40).
    let b = rect(0, 0, 60, 80);
    let got: Vec<Point> = all(b, &rules(2, 0)).into_iter().map(|s| s.0).collect();
    assert_eq!(
        got,
        [
            p(20, 0),
            p(40, 0),
            p(60, 40),
            p(40, 80),
            p(20, 80),
            p(0, 40)
        ]
    );
}

#[test]
fn the_corner_keep_out_drops_whole_slots_at_each_end() {
    // Keep-out 15 DBU at step 10 is 2 slots at each end: x on 30 only; y (step 20) drops 1
    // slot at each end: 40 only.
    let b = rect(0, 0, 60, 80);
    let got: Vec<Point> = all(b, &rules(1, 15)).into_iter().map(|s| s.0).collect();
    assert_eq!(got, [p(30, 0), p(60, 40), p(30, 80), p(0, 40)]);
}

#[test]
fn a_track_offset_moves_every_slot() {
    let mut r = rules(1, 0);
    r.vertical[0].offset = 5;
    let b = rect(0, 0, 30, 40);
    let bottom: Vec<Point> = all(b, &r)
        .into_iter()
        .filter(|s| s.1 == Edge::Bottom)
        .map(|s| s.0)
        .collect();
    assert_eq!(bottom, [p(5, 0), p(15, 0), p(25, 0)]);
}

/// The slot grid on the `serial_link` sky130 die of the reference flow (0..496795 square): met2
/// pitch 460 from 230, width 140; met3 pitch 680 from 340, width 300; two tracks and a corner
/// keep-out of 1000 DBU. The first and last slots are those of the reference pins in that
/// DEF: bottom from x = 2070, top up to x = 494270, right and left from y = 1700 to 494020.
#[test]
fn the_sky130_die_gives_the_reference_end_slots() {
    let r = SlotRules {
        vertical: vec![EdgeLayer {
            layer: LayerId::new(0),
            pitch: 460,
            offset: 230,
            count: 1080,
            width: 140,
            depth: 140,
            min_area: None,
            keepout: 1000,
        }],
        horizontal: vec![EdgeLayer {
            layer: LayerId::new(1),
            pitch: 680,
            offset: 340,
            count: 730,
            width: 300,
            depth: 300,
            min_area: None,
            keepout: 1000,
        }],
        min_tracks: 2,
    };
    let b = rect(0, 0, 496_795, 496_795);
    let counts = slot_counts(b, &r);
    // Bottom: index 2 to 537 of step 920; right: index 1 to 363 of step 1360.
    assert_eq!(counts, [536, 363, 536, 363]);
    assert_eq!(slot(b, &r, 0).unwrap().at, p(2070, 0));
    assert_eq!(slot(b, &r, 535).unwrap().at, p(494_270, 0));
    assert_eq!(slot(b, &r, 536).unwrap().at, p(496_795, 1700));
    assert_eq!(slot(b, &r, 536 + 362).unwrap().at, p(496_795, 494_020));
    assert_eq!(slot(b, &r, 899).unwrap().at, p(494_270, 496_795));
    assert_eq!(slot(b, &r, 2 * 536 + 363).unwrap().at, p(0, 494_020));
    assert_eq!(slot(b, &r, 2 * 536 + 2 * 363 - 1).unwrap().at, p(0, 1700));
}

#[test]
fn pins_spread_evenly_over_the_slots_in_order() {
    // 16 slots, 4 pins: slots 2, 6, 10, 14.
    let b = rect(0, 0, 60, 80);
    let got: Vec<Point> = spread(b, &rules(1, 0), 4)
        .unwrap()
        .into_iter()
        .map(|s| s.at)
        .collect();
    assert_eq!(got, [p(30, 0), p(60, 40), p(30, 80), p(0, 40)]);
    // As many pins as slots take every slot; one more does not fit.
    assert_eq!(spread(b, &rules(1, 0), 16).unwrap().len(), 16);
    assert_eq!(spread(b, &rules(1, 0), 17), None);
}

#[test]
fn an_edge_too_short_for_a_slot_has_none() {
    // A 30 by 30 boundary with keep-out 20 on step 10: index 1 + 2 = 3 to 2 - 2 = 0, none.
    let b = rect(0, 0, 30, 30);
    let r = SlotRules {
        vertical: vec![plain(10, 20)],
        horizontal: vec![plain(10, 20)],
        min_tracks: 1,
    };
    assert_eq!(slot_counts(b, &r), [0, 0, 0, 0]);
    assert_eq!(spread(b, &r, 1), None);
    assert_eq!(spread(b, &r, 0), Some(Vec::new()));
}

#[test]
fn an_odd_width_rounds_the_half_width_up() {
    // Width 21: half 11, as the reference rounds it. x from ceil(11 / 10) = 2 to
    // floor((60 - 11) / 10) = 4.
    let r = SlotRules {
        vertical: vec![EdgeLayer {
            layer: LayerId::new(0),
            pitch: 10,
            offset: 0,
            count: 1_000_000,
            width: 21,
            depth: 21,
            min_area: None,
            keepout: 0,
        }],
        horizontal: vec![plain(20, 0)],
        min_tracks: 1,
    };
    let b = rect(0, 0, 60, 80);
    let bottom: Vec<Point> = all(b, &r)
        .into_iter()
        .filter(|s| s.1 == Edge::Bottom)
        .map(|s| s.0)
        .collect();
    assert_eq!(bottom, [p(20, 0), p(30, 0), p(40, 0)]);
}

#[test]
fn pin_shapes_reach_into_the_boundary() {
    assert_eq!(pin_rect(Edge::Bottom, 5, 5), rect(-2, 0, 3, 5));
    assert_eq!(pin_rect(Edge::Top, 5, 5), rect(-2, -5, 3, 0));
    assert_eq!(pin_rect(Edge::Left, 5, 5), rect(0, -2, 5, 3));
    assert_eq!(pin_rect(Edge::Right, 5, 5), rect(-5, -2, 0, 3));
}

#[test]
fn a_pin_is_as_deep_as_its_area_needs() {
    // sky130 `met2`: 67600 / 140 is 482.9, up to 483, up to the grid of 5.
    assert_eq!(pin_depth(140, Some(67_600), 5), 485);
    // sky130 `met3`: 240000 / 300 is exactly 800, on the grid.
    assert_eq!(pin_depth(300, Some(240_000), 5), 800);
    // ASAP7 `M4`: 2000 / 24 is 83.3, up to 84, grid of 1.
    assert_eq!(pin_depth(24, Some(2000), 1), 84);
    // No grid and a grid of one are the same.
    assert_eq!(pin_depth(24, Some(2000), 0), 84);
    // An area the square meets, and no area: the square, on the grid.
    assert_eq!(pin_depth(100, Some(10), 1), 100);
    assert_eq!(pin_depth(100, None, 1), 100);
    assert_eq!(pin_depth(102, None, 5), 105);
    // No width: no depth, never a division by 0.
    assert_eq!(pin_depth(0, Some(100), 5), 0);
    // One DBU short of the area needs one more unit.
    assert_eq!(pin_depth(10, Some(101), 1), 11);
    assert_eq!(pin_depth(10, Some(100), 1), 10);
}

#[test]
fn a_pin_rect_has_its_size_along_the_edge_and_its_depth_inward() {
    assert_eq!(pin_rect(Edge::Bottom, 5, 8), rect(-2, 0, 3, 8));
    assert_eq!(pin_rect(Edge::Top, 5, 8), rect(-2, -8, 3, 0));
    assert_eq!(pin_rect(Edge::Left, 5, 8), rect(0, -2, 8, 3));
    assert_eq!(pin_rect(Edge::Right, 5, 8), rect(-8, -2, 0, 3));
}

#[test]
fn spread_among_spreads_over_the_free_slots_only() {
    let b = rect(0, 0, 60, 80);
    let g = SlotGrid::new(b, &rules(1, 0));
    // Over every slot it is the even spread.
    let every: Vec<u64> = (0..g.len()).collect();
    assert_eq!(g.spread_among(&every, 4), g.spread(4));
    // Over slots 8 to 15 (top and left edges): 4 pins take 9, 11, 13, 15.
    let free: Vec<u64> = (8..16).collect();
    let got: Vec<u64> = g
        .spread_among(&free, 4)
        .unwrap()
        .iter()
        .map(|s| s.index)
        .collect();
    assert_eq!(got, [9, 11, 13, 15]);
    assert_eq!(g.spread_among(&free, 9), None);
    assert_eq!(g.spread_among(&[99], 1), None);
}

#[test]
fn edge_of_finds_the_edge_of_a_point_and_refuses_corners() {
    let b = rect(0, 0, 60, 80);
    assert_eq!(edge_of(b, p(30, 0)), Some(Edge::Bottom));
    assert_eq!(edge_of(b, p(60, 30)), Some(Edge::Right));
    assert_eq!(edge_of(b, p(30, 80)), Some(Edge::Top));
    assert_eq!(edge_of(b, p(0, 30)), Some(Edge::Left));
    for off in [
        p(0, 0),
        p(60, 80),
        p(0, 80),
        p(60, 0),
        p(30, 30),
        p(30, -1),
        p(61, 30),
    ] {
        assert_eq!(edge_of(b, off), None, "{off:?}");
    }
    assert_eq!(along(Edge::Bottom, p(30, 0)), 30);
    assert_eq!(along(Edge::Left, p(0, 30)), 30);
}

fn on(layer: u32, pitch: i64, offset: i64) -> EdgeLayer {
    EdgeLayer {
        layer: LayerId::new(layer),
        pitch,
        offset,
        count: 1_000_000,
        width: 4,
        depth: 4,
        min_area: None,
        keepout: 0,
    }
}

#[test]
fn an_edge_takes_the_union_of_its_layers_each_slot_with_its_layer() {
    // Bottom and top: layer 1 on 10, 20, 30, 40, 50 and layer 3 (pitch 20 from 5) on 5, 25 and
    // 45. Left and right: layer 0 only, y on 20, 40, 60.
    let r = SlotRules {
        vertical: vec![on(1, 10, 0), on(3, 20, 5)],
        horizontal: vec![on(0, 20, 0)],
        min_tracks: 1,
    };
    let g = SlotGrid::new(rect(0, 0, 60, 80), &r);
    let bottom: Vec<(i32, u32)> = g
        .iter()
        .filter(|s| s.edge == Edge::Bottom)
        .map(|s| (s.at.x, s.layer.raw()))
        .collect();
    assert_eq!(
        bottom,
        [
            (5, 3),
            (10, 1),
            (20, 1),
            (25, 3),
            (30, 1),
            (40, 1),
            (45, 3),
            (50, 1)
        ]
    );
    // The top edge runs the other way over the same positions.
    let top: Vec<(i32, u32)> = g
        .iter()
        .filter(|s| s.edge == Edge::Top)
        .map(|s| (s.at.x, s.layer.raw()))
        .collect();
    let mut back = bottom.clone();
    back.reverse();
    assert_eq!(top, back);
    assert_eq!(
        (g.count(Edge::Bottom), g.count(Edge::Right), g.len()),
        (8, 3, 22)
    );
    assert!(
        g.iter()
            .filter(|s| !s.edge.along_x())
            .all(|s| s.layer.raw() == 0)
    );
}

#[test]
fn two_layers_may_share_a_position_and_the_list_order_breaks_the_tie() {
    // Both layers have a track at 20 and 40: each keeps its slot, the first listed first. The
    // spacing holds per layer: layer 2 with two tracks of 10 has 20 and 40 only.
    let r = SlotRules {
        vertical: vec![on(2, 10, 0), on(1, 10, 0)],
        horizontal: vec![on(0, 20, 0)],
        min_tracks: 2,
    };
    let g = SlotGrid::new(rect(0, 0, 60, 80), &r);
    let bottom: Vec<(i32, u32)> = g
        .iter()
        .filter(|s| s.edge == Edge::Bottom)
        .map(|s| (s.at.x, s.layer.raw()))
        .collect();
    assert_eq!(bottom, [(20, 2), (20, 1), (40, 2), (40, 1)]);
}

#[test]
fn each_layer_has_its_own_keep_out() {
    // Layer 1 keeps 15 DBU (2 slots of 10) off each corner, layer 3 none.
    let mut a = on(1, 10, 0);
    a.keepout = 15;
    let r = SlotRules {
        vertical: vec![a, on(3, 10, 5)],
        horizontal: vec![on(0, 20, 0)],
        min_tracks: 1,
    };
    let g = SlotGrid::new(rect(0, 0, 60, 80), &r);
    let bottom: Vec<(i32, u32)> = g
        .iter()
        .filter(|s| s.edge == Edge::Bottom)
        .map(|s| (s.at.x, s.layer.raw()))
        .collect();
    assert_eq!(
        bottom,
        [(5, 3), (15, 3), (25, 3), (30, 1), (35, 3), (45, 3), (55, 3)]
    );
}

#[test]
fn the_last_slot_is_on_a_track_of_the_pattern() {
    // Pitch 10 from 0, five tracks (0 to 40), on an edge to 100: with one track of spacing the
    // slots stop at 40, with two at 40 (k = 2), with three at 30 (k = 1, 3 * 2 > 4).
    let r = |min_tracks| SlotRules {
        vertical: vec![EdgeLayer {
            count: 5,
            ..plain(10, 0)
        }],
        horizontal: vec![plain(20, 0)],
        min_tracks,
    };
    let bottom = |min_tracks| -> Vec<Point> {
        all(rect(0, 0, 100, 100), &r(min_tracks))
            .into_iter()
            .filter(|s| s.1 == Edge::Bottom)
            .map(|s| s.0)
            .collect()
    };
    assert_eq!(bottom(1), [p(10, 0), p(20, 0), p(30, 0), p(40, 0)]);
    assert_eq!(bottom(2), [p(20, 0), p(40, 0)]);
    assert_eq!(bottom(3), [p(30, 0)]);
}

#[test]
fn the_mirror_of_a_slot_is_across_the_boundary_at_the_same_position() {
    // Different counts on the two edge pairs, so a mix-up of the counts shows.
    let g = SlotGrid::new(rect(0, 0, 60, 80), &rules(1, 0));
    for s in g.iter() {
        let m = g.get(g.mirror(s.index).unwrap()).unwrap();
        let opposite = match s.edge {
            Edge::Bottom => Edge::Top,
            Edge::Top => Edge::Bottom,
            Edge::Left => Edge::Right,
            Edge::Right => Edge::Left,
        };
        assert_eq!(m.edge, opposite, "{s:?}");
        assert_eq!(SlotGrid::along(&m), SlotGrid::along(&s), "{s:?}");
        assert_eq!(m.layer, s.layer);
        assert_eq!(g.mirror(m.index), Some(s.index));
    }
    assert_eq!(g.mirror(g.len()), None);
}

#[test]
fn slot_count_matches_grid_len_without_allocating_a_grid() {
    let cases = [
        (rect(0, 0, 60, 80), rules(1, 0)),
        (rect(0, 0, 60, 80), rules(2, 15)),
        (rect(0, 0, 30, 30), rules(1, 20)),
        (rect(-50, -30, 120, 90), rules(2, 10)),
        (
            rect(0, 0, 496_795, 496_795),
            SlotRules {
                vertical: vec![
                    EdgeLayer {
                        layer: LayerId::new(0),
                        pitch: 460,
                        offset: 230,
                        count: 1080,
                        width: 140,
                        depth: 485,
                        min_area: Some(67_600),
                        keepout: 1000,
                    },
                    EdgeLayer {
                        layer: LayerId::new(2),
                        pitch: 920,
                        offset: 460,
                        count: 540,
                        width: 300,
                        depth: 800,
                        min_area: Some(240_000),
                        keepout: 1000,
                    },
                ],
                horizontal: vec![EdgeLayer {
                    layer: LayerId::new(1),
                    pitch: 680,
                    offset: 340,
                    count: 730,
                    width: 300,
                    depth: 800,
                    min_area: Some(240_000),
                    keepout: 1000,
                }],
                min_tracks: 2,
            },
        ),
        (
            rect(0, 0, 100, 100),
            SlotRules {
                vertical: vec![EdgeLayer {
                    count: 5,
                    ..plain(10, 0)
                }],
                horizontal: vec![EdgeLayer {
                    count: 3,
                    ..plain(20, 5)
                }],
                min_tracks: 3,
            },
        ),
    ];
    for (b, r) in &cases {
        let g = SlotGrid::new(*b, r);
        assert_eq!(r.slot_count(*b), g.len(), "{b:?} {r:?}");
        for edge in Edge::ALL {
            assert_eq!(r.edge_count(*b, edge), g.count(edge), "{b:?} {edge:?}");
        }
    }
}

#[test]
fn slot_count_handles_edge_cases_and_matches_grid() {
    let near_max = rect(i32::MAX - 1_000, i32::MAX - 1_000, i32::MAX, i32::MAX);
    let edge_cases = [
        // Negative offset clamps first slot at >= start; offset past end gives 0 slots.
        (
            rect(0, 0, 100, 100),
            SlotRules {
                vertical: vec![EdgeLayer {
                    offset: -30,
                    ..plain(20, 0)
                }],
                horizontal: vec![EdgeLayer {
                    offset: 500,
                    ..plain(20, 0)
                }],
                min_tracks: 1,
            },
        ),
        // Non-positive pitch, min_tracks or count yields 0 without panic/overflow.
        (
            rect(0, 0, 100, 100),
            SlotRules {
                vertical: vec![
                    EdgeLayer {
                        pitch: 0,
                        ..plain(10, 0)
                    },
                    EdgeLayer {
                        pitch: -5,
                        ..plain(10, 0)
                    },
                    EdgeLayer {
                        count: 0,
                        ..plain(10, 0)
                    },
                ],
                horizontal: vec![EdgeLayer {
                    width: i64::MAX,
                    ..plain(20, 0)
                }],
                min_tracks: 0,
            },
        ),
        // Width i64::MAX on valid edge does not overflow `l.width + 1`.
        (
            rect(0, 0, 100, 100),
            SlotRules {
                vertical: vec![EdgeLayer {
                    width: i64::MAX,
                    ..plain(10, 0)
                }],
                horizontal: vec![EdgeLayer {
                    offset: 10,
                    ..plain(20, 0)
                }],
                min_tracks: 1,
            },
        ),
        // Near i32::MAX boundary coordinates match SlotGrid without overflow.
        (
            near_max,
            SlotRules {
                vertical: vec![EdgeLayer {
                    offset: i64::from(i32::MAX - 950),
                    count: 100,
                    ..plain(10, 0)
                }],
                horizontal: vec![EdgeLayer {
                    offset: i64::from(i32::MAX - 900),
                    count: 80,
                    ..plain(15, 0)
                }],
                min_tracks: 2,
            },
        ),
    ];
    for (b, r) in &edge_cases {
        let g = SlotGrid::new(*b, r);
        assert_eq!(r.slot_count(*b), g.len(), "{b:?} {r:?}");
        for edge in Edge::ALL {
            assert_eq!(r.edge_count(*b, edge), g.count(edge), "{b:?} {edge:?}");
        }
    }
}
