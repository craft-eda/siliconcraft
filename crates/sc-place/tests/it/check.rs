//! The legality checker: each kind, multi-row objects, folding and the overlap sweep.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    reason = "tests"
)]

use crate::common;

use common::{Parts, design, model, nets as nets_text, nodes, obj, pl, scl, start};
use craft_core::geom::{Orient, Point, Rect};
use craft_db::BlockageKind;
use craft_db::Db;
use sc_place::codes::{FIXED_MOVED, OFF_GRID, ORIENTATION, OUTSIDE_ROWS, OVERLAP};
use sc_place::{CheckReport, PlaceModel, check, check_capped};

/// Four cells and a fixed block, all 4 by 4, on three rows of 20 sites of width 2, legal.
fn base() -> Parts {
    Parts {
        nodes: nodes(&[
            ("a", 4, 4, false),
            ("b", 4, 4, false),
            ("c", 4, 4, false),
            ("d", 4, 4, false),
            ("fx", 4, 4, true),
        ]),
        nets: nets_text(&[&[
            ("a", 0.0, 0.0),
            ("b", 0.0, 0.0),
            ("c", 0.0, 0.0),
            ("d", 0.0, 0.0),
            ("fx", 0.0, 0.0),
        ]]),
        pl: pl(&[
            ("a", 0, 0, false),
            ("b", 4, 0, false),
            ("c", 0, 4, false),
            ("d", 8, 4, false),
            ("fx", 20, 0, true),
        ]),
        scl: scl(&[(0, 4, 2, 0, 20), (4, 4, 2, 0, 20), (8, 4, 2, 0, 20)]),
    }
}

fn run(m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> CheckReport {
    check(m, pos, orient)
}

fn codes_of(r: &CheckReport) -> Vec<&str> {
    r.violations.iter().map(|v| v.code.as_str()).collect()
}

#[test]
fn legal_placement_has_no_violations() {
    let (m, _) = model(&design(&base()));
    let (pos, orient) = start(&m);
    let r = run(&m, &pos, &orient);
    assert!(r.is_legal(), "{r:?}");
}

#[test]
fn check_reports_each_kind() {
    let (m, _) = model(&design(&base()));
    let (pos0, orient0) = start(&m);
    let at = |name: &str| obj(&m, name);

    // PLC0101: the fixed block moved, in the position array.
    let mut pos = pos0.clone();
    pos[at("fx")] = Point { x: 22, y: 0 };
    let r = run(&m, &pos, &orient0);
    assert_eq!(codes_of(&r), [FIXED_MOVED.as_str()]);
    let v = &r.violations[0];
    assert_eq!(v.count, 1);
    assert!(
        v.first[0].starts_with("fx moved from (20, 0)"),
        "{:?}",
        v.first
    );
    assert!(v.first[0].contains("to (22, 0)"), "{:?}", v.first);

    // A fixed block that only turned has moved too.
    let mut orient = orient0.clone();
    orient[at("fx")] = Orient::S;
    let r = run(&m, &pos0, &orient);
    assert_eq!(codes_of(&r), [FIXED_MOVED.as_str()]);

    // PLC0102: past the right end of the row, and above the top row.
    let mut pos = pos0.clone();
    pos[at("b")] = Point { x: 38, y: 0 };
    pos[at("c")] = Point { x: 0, y: 12 };
    let r = run(&m, &pos, &orient0);
    assert_eq!(codes_of(&r), [OUTSIDE_ROWS.as_str()]);
    let v = &r.violations[0];
    assert_eq!(v.count, 2);
    assert!(v.first[0].starts_with("b at (38, 0)"), "{:?}", v.first);
    assert!(v.first[1].starts_with("c at (0, 12)"), "{:?}", v.first);

    // PLC0103: between rows, and on a row but not on a site.
    let mut pos = pos0.clone();
    pos[at("c")] = Point { x: 0, y: 5 };
    pos[at("d")] = Point { x: 9, y: 4 };
    let r = run(&m, &pos, &orient0);
    assert_eq!(codes_of(&r), [OFF_GRID.as_str()]);
    let v = &r.violations[0];
    assert_eq!(v.count, 2);
    assert!(
        v.first[0].contains("c at (0, 5) is not on a row boundary"),
        "{:?}",
        v.first
    );
    assert!(
        v.first[1].contains("d at (9, 4) is not on a site"),
        "{:?}",
        v.first
    );

    // PLC0104: two cells, and a cell on the fixed block.
    let mut pos = pos0.clone();
    pos[at("b")] = Point { x: 2, y: 0 };
    pos[at("d")] = Point { x: 20, y: 0 };
    let r = run(&m, &pos, &orient0);
    assert_eq!(codes_of(&r), [OVERLAP.as_str()]);
    let v = &r.violations[0];
    assert_eq!(v.count, 2);
    assert!(!v.truncated);
    assert_eq!(v.first, ["a and b", "d and fx"]);

    // PLC0105: a mirrored cell in a north row.
    let mut orient = orient0.clone();
    orient[at("a")] = Orient::FS;
    let r = run(&m, &pos0, &orient);
    assert_eq!(codes_of(&r), [ORIENTATION.as_str()]);
    let v = &r.violations[0];
    assert_eq!(v.count, 1);
    assert!(
        v.first[0].contains("a is FS, the row at y 0 is N"),
        "{:?}",
        v.first
    );
}

#[test]
fn kinds_come_in_the_order_of_the_codes() {
    let (m, _) = model(&design(&base()));
    let (mut pos, mut orient) = start(&m);
    pos[obj(&m, "fx")] = Point { x: 22, y: 0 };
    pos[obj(&m, "b")] = Point { x: 38, y: 0 };
    pos[obj(&m, "c")] = Point { x: 0, y: 5 };
    pos[obj(&m, "d")] = Point { x: 0, y: 4 };
    orient[obj(&m, "a")] = Orient::S;
    let r = run(&m, &pos, &orient);
    assert_eq!(
        codes_of(&r),
        [
            FIXED_MOVED.as_str(),
            OUTSIDE_ROWS.as_str(),
            OFF_GRID.as_str(),
            OVERLAP.as_str(),
            ORIENTATION.as_str()
        ]
    );
}

#[test]
fn adjacent_objects_do_not_overlap() {
    // a [0,4) and b [4,8) share an edge; a and c share the edge y = 4; fx starts at 20.
    let (m, _) = model(&design(&base()));
    let (pos, orient) = start(&m);
    assert!(run(&m, &pos, &orient).get(&OVERLAP).is_none());
}

#[test]
fn overlap_with_a_hard_blockage_names_it() {
    let mut db = design(&base());
    let mut t = db.begin();
    t.add_blockage(
        BlockageKind::Placement,
        Rect {
            lo: Point { x: 12, y: 8 },
            hi: Point { x: 16, y: 12 },
        },
        0.0,
        None,
    )
    .unwrap();
    let _ = t.commit("blockage");
    let (m, _) = model(&db);
    let (mut pos, orient) = start(&m);
    assert!(run(&m, &pos, &orient).is_legal());
    pos[obj(&m, "d")] = Point { x: 12, y: 8 };
    let r = run(&m, &pos, &orient);
    assert_eq!(codes_of(&r), [OVERLAP.as_str()]);
    assert_eq!(
        r.violations[0].first,
        ["d and a placement blockage at (12, 8)"]
    );
}

#[test]
fn sideways_orientation_swaps_the_size_in_the_overlap_test() {
    // d is 4 wide and 4 tall; make a 8 by 2 cell and turn it: it then covers 2 by 8.
    let parts = Parts {
        nodes: nodes(&[("w", 8, 2, false), ("v", 2, 2, false)]),
        nets: nets_text(&[&[("w", 0.0, 0.0), ("v", 0.0, 0.0)]]),
        pl: pl(&[("w", 0, 0, false), ("v", 4, 4, false)]),
        scl: scl(&[
            (0, 2, 2, 0, 20),
            (2, 2, 2, 0, 20),
            (4, 2, 2, 0, 20),
            (6, 2, 2, 0, 20),
        ]),
    };
    let (m, _) = model(&design(&parts));
    let (pos, mut orient) = start(&m);
    // w is 8 by 2 at (0,0): x 0..8, y 0..2. v at (4,4): no overlap.
    assert!(run(&m, &pos, &orient).get(&OVERLAP).is_none());
    // Turned east, w covers x 0..2, y 0..8: still clear of v at x 4..6.
    orient[obj(&m, "w")] = Orient::E;
    assert!(run(&m, &pos, &orient).get(&OVERLAP).is_none());
    // Move v under the turned cell.
    let mut pos = pos;
    pos[obj(&m, "v")] = Point { x: 0, y: 4 };
    assert_eq!(
        run(&m, &pos, &orient).get(&OVERLAP).unwrap().first,
        ["w and v"]
    );
    // Unturned, w only covers y 0..2, so v at y 4 is clear.
    orient[obj(&m, "w")] = Orient::N;
    assert!(run(&m, &pos, &orient).get(&OVERLAP).is_none());
}

#[test]
fn folds_count_and_the_first_ten() {
    let names: Vec<String> = (0..12).map(|i| format!("c{i}")).collect();
    let spec: Vec<(&str, i32, i32, bool)> =
        names.iter().map(|s| (s.as_str(), 2, 4, false)).collect();
    let at: Vec<(&str, i32, i32, bool)> = names
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), i as i32 * 4, 0, false))
        .collect();
    let pins: Vec<(&str, f64, f64)> = names.iter().map(|s| (s.as_str(), 0.0, 0.0)).collect();
    let parts = Parts {
        nodes: nodes(&spec),
        nets: nets_text(&[&pins]),
        pl: pl(&at),
        scl: scl(&[(0, 4, 2, 0, 40)]),
    };
    let (m, _) = model(&design(&parts));
    let (mut pos, orient) = start(&m);
    for p in &mut pos {
        p.x += 1; // off the site grid
    }
    let r = run(&m, &pos, &orient);
    assert_eq!(codes_of(&r), [OFF_GRID.as_str()]);
    let v = &r.violations[0];
    assert_eq!(v.count, 12);
    assert_eq!(v.first.len(), 10);
    assert!(v.first[0].starts_with("c0 "), "{:?}", v.first);
    assert!(v.first[9].starts_with("c9 "), "{:?}", v.first);
}

/// A tall block of `h` rows of 4 and a movable cell, on `rows` row ys.
fn tall(rows: &[i32], block_h: i32, orients: &[Orient]) -> (Db, PlaceModel) {
    let parts = Parts {
        nodes: nodes(&[("m", 4, block_h, false), ("s", 2, 4, false)]),
        nets: nets_text(&[&[("m", 0.0, 0.0), ("s", 0.0, 0.0)]]),
        pl: pl(&[("m", 0, 0, false), ("s", 20, 0, false)]),
        scl: scl(&rows.iter().map(|&y| (y, 4, 1, 0, 40)).collect::<Vec<_>>()),
    };
    let mut db = design(&parts);
    if !orients.is_empty() {
        let mut t = db.begin();
        for (i, &o) in orients.iter().enumerate() {
            t.delete_row(craft_core::id::RowId::new(u32::try_from(i).unwrap()))
                .unwrap();
            t.add_row(
                &format!("r{i}"),
                "core",
                Point { x: 0, y: rows[i] },
                o,
                40,
                Point { x: 1, y: 0 },
            );
        }
        let _ = t.commit("rows");
    }
    let (m, _) = model(&db);
    (db, m)
}

#[test]
fn multi_row_object_rules() {
    let rows = [0, 4, 8, 12];
    let (_, m) = tall(&rows, 8, &[]);
    let i = obj(&m, "m");
    assert!(m.objs.multi_row[i]);
    assert!(!m.objs.multi_row[obj(&m, "s")]);
    let (pos0, orient0) = start(&m);
    let with = |p: Point| {
        let mut pos = pos0.clone();
        pos[i] = p;
        run(&m, &pos, &orient0)
    };

    // On a row boundary, covering rows 0 and 4: legal. So is the top pair.
    assert!(with(Point { x: 0, y: 0 }).is_legal());
    assert!(with(Point { x: 3, y: 8 }).is_legal());
    // Starting inside a row: it is not on a row boundary.
    let r = with(Point { x: 0, y: 2 });
    assert_eq!(codes_of(&r), [OFF_GRID.as_str()]);
    assert!(r.violations[0].first[0].contains("not on a row boundary"));
    // Sticking out of the top: the row at y 16 does not exist.
    let r = with(Point { x: 0, y: 12 });
    assert_eq!(codes_of(&r), [OUTSIDE_ROWS.as_str()]);
    // Sticking out of the right end of the rows.
    let r = with(Point { x: 38, y: 0 });
    assert_eq!(codes_of(&r), [OUTSIDE_ROWS.as_str()]);
}

#[test]
fn multi_row_object_needs_every_row_it_covers() {
    // Rows at y 0 and 8 only: the block at y 0 reaches y 8 and the row at 4 is missing.
    let (_, m) = tall(&[0, 8], 8, &[]);
    let (pos, orient) = start(&m);
    let r = run(&m, &pos, &orient);
    assert_eq!(codes_of(&r), [OUTSIDE_ROWS.as_str()]);
    assert!(r.violations[0].first[0].starts_with("m at (0, 0)"));
}

#[test]
fn multi_row_object_that_is_not_a_whole_number_of_rows() {
    // 6 tall on rows of 4: both rows exist and hold it and its top edge is inside the second row,
    // as a macro of a kit may have. It is legal, and it takes that row.
    let (_, m) = tall(&[0, 4], 6, &[]);
    let i = obj(&m, "m");
    assert!(m.objs.multi_row[i]);
    let (mut pos, orient) = start(&m);
    pos[i] = Point { x: 0, y: 0 };
    pos[obj(&m, "s")] = Point { x: 6, y: 4 };
    assert!(run(&m, &pos, &orient).is_legal());
    // A cell in the row it ends in overlaps it.
    pos[obj(&m, "s")] = Point { x: 0, y: 4 };
    let r = run(&m, &pos, &orient);
    assert_eq!(codes_of(&r), [OVERLAP.as_str()]);
    assert!(
        r.violations[0].first[0].contains('m'),
        "{:?}",
        r.violations[0].first
    );
}

#[test]
fn multi_row_object_of_whole_rows_stays_legal() {
    // Rows of 12 and a macro of 24, like bigblue3: whole rows, legal.
    let parts = Parts {
        nodes: nodes(&[("big", 4, 24, false), ("s", 2, 12, false)]),
        nets: nets_text(&[&[("big", 0.0, 0.0), ("s", 0.0, 0.0)]]),
        pl: pl(&[("big", 0, 0, false), ("s", 20, 0, false)]),
        scl: scl(&[(0, 12, 1, 0, 40), (12, 12, 1, 0, 40)]),
    };
    let (m, _) = model(&design(&parts));
    assert!(m.objs.multi_row[obj(&m, "big")]);
    let (pos, orient) = start(&m);
    assert!(run(&m, &pos, &orient).is_legal());
}

#[test]
fn multi_row_object_takes_the_orientation_of_its_bottom_row() {
    let (_, m) = tall(&[0, 4], 8, &[Orient::FS, Orient::N]);
    let i = obj(&m, "m");
    let (pos, mut orient) = start(&m);
    // The snapshot has the object north, but its bottom row is flipped south.
    let r = run(&m, &pos, &orient);
    assert_eq!(codes_of(&r), [ORIENTATION.as_str()]);
    assert!(r.violations[0].first[0].contains("m is N, the row at y 0 is FS"));
    // Taking the bottom row's orientation makes it legal, whatever the top row says.
    orient[i] = Orient::FS;
    orient[obj(&m, "s")] = Orient::FS;
    assert!(run(&m, &pos, &orient).is_legal());
}

#[test]
fn tall_object_overlap_is_found_both_ways() {
    // T is 4 by 20 on five rows. A small cell that starts before it in x and one that starts
    // after it are both found, so the search works from both sides of the tall list.
    let parts = Parts {
        nodes: nodes(&[
            ("t", 4, 20, false),
            ("l", 4, 4, false),
            ("r", 4, 4, false),
            ("z", 4, 4, false),
        ]),
        nets: nets_text(&[&[
            ("t", 0.0, 0.0),
            ("l", 0.0, 0.0),
            ("r", 0.0, 0.0),
            ("z", 0.0, 0.0),
        ]]),
        pl: pl(&[
            ("t", 10, 0, false),
            ("l", 8, 8, false),
            ("r", 12, 12, false),
            ("z", 20, 12, false),
        ]),
        scl: scl(&(0..5).map(|k| (k * 4, 4, 1, 0, 40)).collect::<Vec<_>>()),
    };
    let (m, _) = model(&design(&parts));
    let (pos, orient) = start(&m);
    let r = run(&m, &pos, &orient);
    assert_eq!(codes_of(&r), [OVERLAP.as_str()]);
    let v = &r.violations[0];
    assert_eq!(v.count, 2);
    let mut found = v.first.clone();
    found.sort();
    assert_eq!(found, ["l and t", "t and r"]);
}

/// A reference for the sweep: all pairs, in `O(n^2)`.
fn brute_overlaps(m: &PlaceModel, pos: &[Point]) -> u64 {
    let n = m.objs.len();
    let mut count = 0;
    for i in 0..n {
        for j in i + 1..n {
            let (wi, hi) = (i64::from(m.objs.w[i]), i64::from(m.objs.h[i]));
            let (wj, hj) = (i64::from(m.objs.w[j]), i64::from(m.objs.h[j]));
            let (xi, yi) = (i64::from(pos[i].x), i64::from(pos[i].y));
            let (xj, yj) = (i64::from(pos[j].x), i64::from(pos[j].y));
            if xi < xj + wj
                && xj < xi + wi
                && yi < yj + hj
                && yj < yi + hi
                && (m.objs.movable[i] || m.objs.movable[j])
            {
                count += 1;
            }
        }
    }
    count
}

#[test]
fn sweep_counts_the_same_pairs_as_brute_force() {
    // 300 objects of random size (some tall, some fixed) at random places on a small area.
    let mut state = 987_654_321_u64;
    let mut next = move |n: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (state >> 33) % n
    };
    let names: Vec<String> = (0..300).map(|i| format!("o{i}")).collect();
    let sizes: Vec<(i32, i32, bool)> = (0..300)
        .map(|_| {
            let tall = next(10) == 0;
            let h = if tall {
                9 + next(20) as i32
            } else {
                1 + next(4) as i32
            };
            (1 + next(6) as i32, h, next(8) == 0)
        })
        .collect();
    let spec: Vec<(&str, i32, i32, bool)> = names
        .iter()
        .zip(&sizes)
        .map(|(n, &(w, h, fixed))| (n.as_str(), w, h, fixed))
        .collect();
    let at: Vec<(&str, i32, i32, bool)> = names
        .iter()
        .zip(&sizes)
        .map(|(n, &(_, _, fixed))| (n.as_str(), next(60) as i32, next(60) as i32, fixed))
        .collect();
    // Even sizes only: a pin at the centre of an odd size is not on a whole unit.
    let spec_even: Vec<(&str, i32, i32, bool)> = spec
        .iter()
        .map(|&(n, w, h, f)| (n, w * 2, h * 2, f))
        .collect();
    let parts = Parts {
        nodes: nodes(&spec_even),
        nets: nets_text(&[&names
            .iter()
            .map(|s| (s.as_str(), 0.0, 0.0))
            .collect::<Vec<_>>()]),
        pl: pl(&at),
        scl: scl(&(0..40).map(|k| (k * 2, 2, 1, 0, 200)).collect::<Vec<_>>()),
    };
    let (m, _) = model(&design(&parts));
    let (pos, orient) = start(&m);
    let want = brute_overlaps(&m, &pos);
    assert!(want > 50, "the fixture must have many overlaps: {want}");
    let got = run(&m, &pos, &orient).get(&OVERLAP).map_or(0, |v| v.count);
    assert_eq!(got, want);
}

/// `n` cells of 2 by 2 stacked on one point, in one row.
fn stacked_cells(n: usize) -> PlaceModel {
    let names: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
    let cells: Vec<(&str, i32, i32, bool)> =
        names.iter().map(|s| (s.as_str(), 2, 2, false)).collect();
    let at: Vec<(&str, i32, i32, bool)> = names.iter().map(|s| (s.as_str(), 0, 0, false)).collect();
    let pins: Vec<(&str, f64, f64)> = names.iter().map(|s| (s.as_str(), 0.0, 0.0)).collect();
    let parts = Parts {
        nodes: nodes(&cells),
        nets: nets_text(&[&pins]),
        pl: pl(&at),
        scl: scl(&[(0, 2, 1, 0, 10)]),
    };
    model(&design(&parts)).0
}

#[test]
fn a_count_exactly_at_the_cap_is_not_truncated() {
    // 10 stacked cells have 45 pairs.
    let m = stacked_cells(10);
    let (pos, orient) = start(&m);
    let at_cap = check_capped(&m, &pos, &orient, 45).0;
    let v = at_cap.get(&OVERLAP).unwrap();
    assert_eq!((v.count, v.truncated), (45, false));
    let below = check_capped(&m, &pos, &orient, 44).0;
    let v = below.get(&OVERLAP).unwrap();
    assert_eq!((v.count, v.truncated), (44, true));
}

#[test]
fn tall_objects_do_not_cost_a_scan_per_query() {
    // 400 tall objects (8 rows each, one above the other) share one x range and are all active
    // while 2000 small cells inside that range are swept. A scan of all tall objects per query
    // would examine 2000 * 400 = 800 000; the classes examine a small multiple of the objects.
    let (tall_n, small_n, rh) = (400_i32, 2000_usize, 2_i32);
    let tall_names: Vec<String> = (0..tall_n).map(|i| format!("t{i}")).collect();
    let small_names: Vec<String> = (0..small_n).map(|i| format!("s{i}")).collect();
    let mut spec: Vec<(&str, i32, i32, bool)> = tall_names
        .iter()
        .map(|s| (s.as_str(), 4, 8 * rh, false))
        .collect();
    spec.extend(small_names.iter().map(|s| (s.as_str(), 2, rh, false)));
    let mut at: Vec<(&str, i32, i32, bool)> = tall_names
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), 0, i32::try_from(i).unwrap() * 8 * rh, false))
        .collect();
    at.extend(small_names.iter().enumerate().map(|(i, s)| {
        let row = i32::try_from(i).unwrap() % (tall_n * 8);
        (s.as_str(), 1, row * rh, false)
    }));
    let all: Vec<&str> = tall_names
        .iter()
        .chain(&small_names)
        .map(String::as_str)
        .collect();
    let pins: Vec<(&str, f64, f64)> = all.iter().map(|s| (*s, 0.0, 0.0)).collect();
    let parts = Parts {
        nodes: nodes(&spec),
        nets: nets_text(&[&pins]),
        pl: pl(&at),
        scl: scl(&(0..tall_n * 8)
            .map(|r| (r * rh, rh, 1, 0, 10))
            .collect::<Vec<_>>()),
    };
    let (m, _) = model(&design(&parts));
    let (pos, orient) = start(&m);
    let (r, reads) = check_capped(&m, &pos, &orient, u64::MAX);
    // Each small cell lies inside exactly one tall object.
    assert_eq!(r.get(&OVERLAP).unwrap().count, small_n as u64);
    let objects = u64::try_from(tall_n).unwrap() + small_n as u64;
    assert!(reads <= 20 * objects, "{reads} reads for {objects} objects");
}
