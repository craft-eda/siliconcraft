//! Abacus legalisation: hand-computed clusters, segments, orientation, scopes, errors and a
//! property test against the checker.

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

use common::{Parts, design, model, nets as nets_text, nodes, obj, pl, scl};
use craft_core::geom::{Orient, Point};
use craft_db::Db;
use craft_kernel::Job;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use sc_place::{LG_CHARGE_BATCH, PlaceModel, Scope, check, legalize, legalize_weighted};

/// A net through every node, so the design is a design.
fn net_of(names: &[&str]) -> String {
    let pins: Vec<(&str, f64, f64)> = names.iter().map(|&n| (n, 0.0, 0.0)).collect();
    nets_text(&[&pins])
}

/// Movable cells `(name, width, x, y)`, 4 high, and fixed blocks `(name, width, height, x, y)`
/// on rows `rows`.
fn parts(
    cells: &[(&str, i32, i32, i32)],
    fixed: &[(&str, i32, i32, i32, i32)],
    rows: &[(i32, u32)],
) -> Parts {
    let mut n: Vec<(&str, i32, i32, bool)> = cells.iter().map(|c| (c.0, c.1, 4, false)).collect();
    n.extend(fixed.iter().map(|f| (f.0, f.1, f.2, true)));
    let mut p: Vec<(&str, i32, i32, bool)> = cells.iter().map(|c| (c.0, c.2, c.3, false)).collect();
    p.extend(fixed.iter().map(|f| (f.0, f.3, f.4, true)));
    let names: Vec<&str> = n.iter().map(|x| x.0).collect();
    Parts {
        nodes: nodes(&n),
        nets: net_of(&names),
        pl: pl(&p),
        scl: scl(&rows
            .iter()
            .map(|&(y, k)| (y, 4, 1, 0, k))
            .collect::<Vec<_>>()),
    }
}

fn run(m: &PlaceModel, scope: Scope) -> (Vec<Point>, Vec<Orient>, sc_place::LgStats) {
    legalize(m, &m.objs.at, scope, &Job::new(None)).unwrap_or_else(|e| panic!("{e:?}"))
}

fn at(m: &PlaceModel, pos: &[Point], name: &str) -> (i32, i32) {
    let p = pos[obj(m, name)];
    (p.x, p.y)
}

fn assert_legal(m: &PlaceModel, pos: &[Point], orient: &[Orient]) {
    let r = check(m, pos, orient);
    assert!(r.is_legal(), "{r:?}");
}

#[test]
fn a_heavier_cell_moves_less_in_its_cluster() {
    // One row of 40 sites. a and b are 8 wide at x' = 10 and 12; they overlap and form one
    // cluster (Abacus08 Eqs. 3 to 5): q = e_a 10 + e_b (12 - 8), x = q / (e_a + e_b).
    //   weights 1 and 1:  x = 14 / 2 = 7         a 7, b 15 (each moves 3)
    //   weights 2 and 1:  x = 24 / 3 = 8         a 8, b 16 (a moves 2, b 4)
    // The weights are in any unit: 2048 and 1024 give the same.
    let p = parts(&[("a", 8, 10, 0), ("b", 8, 12, 0)], &[], &[(0, 40)]);
    let (m, _) = common::model(&design(&p));
    let (pos, _, _) = run(&m, Scope::All);
    assert_eq!((at(&m, &pos, "a"), at(&m, &pos, "b")), ((7, 0), (15, 0)));
    let mut w = vec![1024_i64; m.objs.len()];
    w[obj(&m, "a")] = 2048;
    let (pos, orient, _) =
        legalize_weighted(&m, &m.objs.at, Scope::All, Some(&w), &Job::new(None)).unwrap();
    assert_eq!((at(&m, &pos, "a"), at(&m, &pos, "b")), ((8, 0), (16, 0)));
    assert_legal(&m, &pos, &orient);
    // Every weight equal is the unweighted run.
    let same = vec![3_i64; m.objs.len()];
    let (pos, _, _) =
        legalize_weighted(&m, &m.objs.at, Scope::All, Some(&same), &Job::new(None)).unwrap();
    assert_eq!((at(&m, &pos, "a"), at(&m, &pos, "b")), ((7, 0), (15, 0)));
}

#[test]
fn abacus_hand_example() {
    // One row of 20 sites. Cells a, b, c, d of widths 4, 2, 4, 2 at x' = 5, 7, 8, 11, all
    // weight 1. Eq. (3) to (5) of Abacus08 by hand, with the cluster position rounded to the
    // nearest site:
    //   a: e=1, q=5, w=4                          x = 5
    //   b: overlaps, q=5+(7-4)=8, e=2, w=6        x = 4      (a 4, b 8)
    //   c: overlaps, q=8+(8-6)=10, e=3, w=10      x = 10/3 -> 3
    //   d: overlaps, q=10+(11-10)=11, e=4, w=12   x = 11/4 -> 3
    // so a=3, b=7, c=9, d=13.
    let p = parts(
        &[
            ("a", 4, 5, 0),
            ("b", 2, 7, 0),
            ("c", 4, 8, 0),
            ("d", 2, 11, 0),
        ],
        &[],
        &[(0, 20)],
    );
    let (m, _) = model(&design(&p));
    let (pos, orient, stats) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (3, 0));
    assert_eq!(at(&m, &pos, "b"), (7, 0));
    assert_eq!(at(&m, &pos, "c"), (9, 0));
    assert_eq!(at(&m, &pos, "d"), (13, 0));
    // Movements 2, 0, 1, 2.
    assert_eq!(stats.cells, 4);
    assert_eq!(stats.moved, 3, "b stays");
    assert_eq!(stats.max_disp, 2.0);
    assert_eq!(stats.mean_disp, 1.25);
    assert_legal(&m, &pos, &orient);
}

#[test]
fn cluster_merge_moves_left() {
    // a is placed first at its own x' = 10. b at the same x' joins its cluster:
    // q = 10 + (10 - 4) = 16, e = 2, x = 8. a moves left from 10 to 8, which a Tetris-like
    // greedy that never moves a placed cell would not do.
    let p = parts(&[("a", 4, 10, 0), ("b", 4, 10, 0)], &[], &[(0, 30)]);
    let (m, _) = model(&design(&p));
    let (pos, orient, stats) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (8, 0));
    assert_eq!(at(&m, &pos, "b"), (12, 0));
    assert_eq!((stats.max_disp, stats.mean_disp), (2.0, 2.0));
    assert_eq!(stats.moved, 2);
    assert_legal(&m, &pos, &orient);
}

#[test]
fn clusters_are_clamped_to_the_segment_ends() {
    // A new cluster at x' = 19 would end at 23 in a row that ends at 20; and a cluster that
    // wants x < 0 is held at 0.
    let p = parts(
        &[("a", 4, 19, 0), ("b", 4, -3, 4)],
        &[],
        &[(0, 20), (4, 20)],
    );
    let (m, _) = model(&design(&p));
    let (pos, orient, _) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (16, 0));
    assert_eq!(at(&m, &pos, "b"), (0, 4));
    assert_legal(&m, &pos, &orient);
}

#[test]
fn segment_split_by_macro() {
    // A fixed block covers x 8 to 12 of the row. a at x' = 9: right of the block at 12 costs
    // 3^2, left at 4 costs 5^2. b then wants the same place: its cost beside a is
    // (16 - 9)^2 = 49 on the right, 5^2 = 25 on the left.
    let p = parts(
        &[("a", 4, 9, 0), ("b", 4, 9, 0)],
        &[("fx", 4, 4, 8, 0)],
        &[(0, 20)],
    );
    let (m, _) = model(&design(&p));
    assert_eq!(m.rows.segments.len(), 2);
    let (pos, orient, _) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (12, 0));
    assert_eq!(at(&m, &pos, "b"), (4, 0));
    assert_eq!(at(&m, &pos, "fx"), (8, 0));
    assert_legal(&m, &pos, &orient);
}

/// `parts` with the rows turned to the orientations `orients` from the bottom.
fn turned(p: &Parts, ys: &[i32], orients: &[Orient], count: u32) -> Db {
    turned_with(p, ys, orients, count, 1, 0)
}

/// [`turned`] with another site pitch and row origin.
fn turned_with(p: &Parts, ys: &[i32], orients: &[Orient], count: u32, pitch: i32, x0: i32) -> Db {
    turn_rows(design(p), ys, orients, count, pitch, x0)
}

/// `db` with its rows (one per entry of `ys`) replaced by rows of the orientations `orients`.
fn turn_rows(mut db: Db, ys: &[i32], orients: &[Orient], count: u32, pitch: i32, x0: i32) -> Db {
    let mut t = db.begin();
    for (i, &o) in orients.iter().enumerate() {
        t.delete_row(craft_core::id::RowId::new(u32::try_from(i).unwrap()))
            .unwrap();
        t.add_row(
            &format!("r{i}"),
            "core",
            Point { x: x0, y: ys[i] },
            o,
            count,
            Point { x: pitch, y: 0 },
        );
    }
    let _ = t.commit("rows");
    db
}

#[test]
fn orientation_follows_row() {
    let p = parts(
        &[("a", 4, 0, 0), ("b", 4, 0, 4), ("c", 4, 10, 4)],
        &[],
        &[(0, 20), (4, 20)],
    );
    let db = turned(&p, &[0, 4], &[Orient::N, Orient::FS], 20);
    let (m, _) = model(&db);
    // The snapshot has every cell north, so b and c are wrong for their row.
    assert!(!check(&m, &m.objs.at, &m.objs.orient).is_legal());
    let (pos, orient, _) = run(&m, Scope::All);
    assert_eq!(orient[obj(&m, "a")], Orient::N);
    assert_eq!(orient[obj(&m, "b")], Orient::FS);
    assert_eq!(orient[obj(&m, "c")], Orient::FS);
    assert_legal(&m, &pos, &orient);
}

#[test]
fn illegal_scope_keeps_cells_that_pass_check() {
    // z is legal far away. a is legal at 5 and d (x' = 6) overlaps it: check flags the pair, so
    // both are placed again, to the same result as Scope::All (q = 5 + (6 - 4) = 7, e = 2,
    // x = 3.5 -> 4). z stays.
    let p = parts(
        &[("a", 4, 5, 0), ("d", 4, 6, 0), ("z", 4, 20, 0)],
        &[],
        &[(0, 30)],
    );
    let (m, _) = model(&design(&p));
    assert!(!check(&m, &m.objs.at, &m.objs.orient).is_legal());
    let (pos, orient, stats) = run(&m, Scope::Illegal);
    assert_eq!(at(&m, &pos, "a"), (4, 0));
    assert_eq!(at(&m, &pos, "d"), (8, 0));
    assert_eq!(at(&m, &pos, "z"), (20, 0));
    assert_eq!(stats.cells, 2);
    assert_eq!(stats.moved, 2);
    assert_eq!((stats.max_disp, stats.mean_disp), (2.0, 1.5));
    assert_legal(&m, &pos, &orient);

    // Scope::All places z as well (it stays where it is, being legal and alone).
    let (pos, _, stats) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (4, 0));
    assert_eq!(at(&m, &pos, "d"), (8, 0));
    assert_eq!(stats.cells, 3);
}

#[test]
fn illegal_scope_moves_cells_that_are_off_the_row_and_the_legal_cells_they_overlap() {
    // a is half a cell above the row, so illegal. c is legal at (0, 0) but a overlaps it, so
    // check flags it too. b is legal and alone.
    let p = parts(
        &[("a", 4, 0, 2), ("b", 4, 20, 0), ("c", 4, 0, 0)],
        &[],
        &[(0, 30)],
    );
    let (m, _) = model(&design(&p));
    let (pos, orient, stats) = run(&m, Scope::Illegal);
    assert_eq!(at(&m, &pos, "b"), (20, 0));
    assert_eq!(stats.cells, 2);
    assert_legal(&m, &pos, &orient);
    // a and c end side by side at the left end.
    let (xa, xc) = (at(&m, &pos, "a").0, at(&m, &pos, "c").0);
    assert_eq!(xa.min(xc), 0);
    assert_eq!(xa.max(xc), 4);
}

#[test]
fn only_scope_moves_the_named_cells_and_no_other() {
    // New cell d lands on the legal cell a, which Scope::Illegal would place again. With
    // Scope::Only the cell a stays at 5 and d takes the nearest free run: left of a there are 5
    // sites and d is 4 wide, so x = 1, 5 away; right of a it would be x = 9, 3 away, and b
    // stays at 13, so d fits [9, 13).
    let p = parts(
        &[("a", 4, 5, 0), ("b", 4, 13, 0), ("d", 4, 6, 0)],
        &[],
        &[(0, 30)],
    );
    let (m, _) = model(&design(&p));
    let mut only = vec![false; m.objs.len()];
    only[obj(&m, "d")] = true;
    let (pos, orient, stats) = run(&m, Scope::Only(&only));
    assert_eq!(at(&m, &pos, "a"), (5, 0));
    assert_eq!(at(&m, &pos, "b"), (13, 0));
    assert_eq!(at(&m, &pos, "d"), (9, 0));
    assert_eq!(stats.cells, 1);
    assert_eq!(stats.moved, 1);
    assert_eq!(stats.max_disp, 3.0);
    assert_legal(&m, &pos, &orient);
    // The same input under Scope::Illegal moves the legal a.
    let (pos, ..) = run(&m, Scope::Illegal);
    assert_ne!(at(&m, &pos, "a"), (5, 0));
}

#[test]
fn over_scope_places_the_named_cells_over_the_cells_not_kept() {
    // d is planned at 2 on top of a at 1. With Scope::Over a is not seen, so d stays at 2.
    // The kept cell k at [20, 24) is an obstacle, so e, planned at 21, goes to the nearest free
    // place: 24 (3 away) rather than 16 (5 away).
    let p = parts(
        &[
            ("a", 4, 1, 0),
            ("k", 4, 20, 0),
            ("d", 4, 2, 0),
            ("e", 4, 21, 0),
        ],
        &[],
        &[(0, 30)],
    );
    let (m, _) = model(&design(&p));
    let mut cells = vec![false; m.objs.len()];
    cells[obj(&m, "d")] = true;
    cells[obj(&m, "e")] = true;
    let mut kept = vec![false; m.objs.len()];
    kept[obj(&m, "k")] = true;
    let (pos, orient, stats) = run(
        &m,
        Scope::Over {
            cells: &cells,
            kept: &kept,
        },
    );
    assert_eq!(at(&m, &pos, "d"), (2, 0));
    assert_eq!(at(&m, &pos, "e"), (24, 0));
    // The cells that are not kept and not placed stay where they are, under d.
    assert_eq!(at(&m, &pos, "a"), (1, 0));
    assert_eq!(at(&m, &pos, "k"), (20, 0));
    assert_eq!(stats.cells, 2);
    // The result overlaps a until the caller places a again.
    assert!(!check(&m, &pos, &orient).is_legal());
    // Scope::Only keeps a and pushes d off it, to 5.
    let (pos, ..) = run(&m, Scope::Only(&cells));
    assert_eq!(at(&m, &pos, "d"), (5, 0));
}

#[test]
fn only_scope_goes_to_another_row_when_the_row_is_full() {
    // Row 0 is full around d, so d goes one row up, directly above its place.
    let p = parts(
        &[
            ("a", 4, 0, 0),
            ("b", 4, 4, 0),
            ("c", 4, 8, 0),
            ("d", 4, 4, 1),
        ],
        &[],
        &[(0, 12), (4, 12)],
    );
    let (m, _) = model(&design(&p));
    let mut only = vec![false; m.objs.len()];
    only[obj(&m, "d")] = true;
    let (pos, orient, _) = run(&m, Scope::Only(&only));
    assert_eq!(at(&m, &pos, "a"), (0, 0));
    assert_eq!(at(&m, &pos, "b"), (4, 0));
    assert_eq!(at(&m, &pos, "c"), (8, 0));
    assert_eq!(at(&m, &pos, "d"), (4, 4));
    assert_legal(&m, &pos, &orient);
}

#[test]
fn only_scope_with_no_room_names_the_cell() {
    let p = parts(
        &[("a", 4, 0, 0), ("b", 4, 4, 0), ("d", 4, 2, 0)],
        &[],
        &[(0, 8)],
    );
    let (m, _) = model(&design(&p));
    let mut only = vec![false; m.objs.len()];
    only[obj(&m, "d")] = true;
    let e = legalize(&m, &m.objs.at, Scope::Only(&only), &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0601");
    assert!(e.message.contains("cell `d` of width 4"), "{}", e.message);
}

#[test]
fn nearest_row_is_chosen_and_full_rows_are_skipped() {
    let rows = [(0, 20), (4, 20), (8, 20)];
    // x' = 3, y' = 5: row 4 is nearest (dy 1).
    let p = parts(&[("a", 4, 3, 5)], &[], &rows);
    let (m, _) = model(&design(&p));
    let (pos, ..) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (3, 4));
    // A block fills row 4. Going up costs dy 3, going down dy 5: up wins.
    let p = parts(&[("a", 4, 3, 5)], &[("fx", 20, 4, 0, 4)], &rows);
    let (m, _) = model(&design(&p));
    let (pos, ..) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (3, 8));
    // At y' = 3 going down (dy 3) beats going up (dy 5).
    let p = parts(&[("a", 4, 3, 3)], &[("fx", 20, 4, 0, 4)], &rows);
    let (m, _) = model(&design(&p));
    let (pos, ..) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (3, 0));
}

#[test]
fn a_farther_row_wins_when_the_nearest_row_is_far_in_x() {
    // Row 0 is free only from x = 16: for a at (2, 1) that costs 14^2 + 1^2 = 197. Row 4 costs
    // 0 + 3^2 = 9, and row 8 costs 0 + 7^2 = 49. The search must go past the nearest row.
    let p = parts(
        &[("a", 4, 2, 1)],
        &[("fx", 16, 4, 0, 0)],
        &[(0, 20), (4, 20), (8, 20)],
    );
    let (m, _) = model(&design(&p));
    let (pos, orient, _) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (2, 4));
    assert_legal(&m, &pos, &orient);
}

#[test]
fn the_row_stop_bound_is_the_vertical_distance_squared() {
    // Row 0 is free from x = 6: for a at (2, 1) it costs 4^2 + 1^2 = 17. Row 4 has dy = 3, so
    // its bound is 9 and its cost 9; the stop rule must not cut it off. A bound four times too
    // large (36 >= 17) would stop the search at row 0.
    let p = parts(
        &[("a", 4, 2, 1)],
        &[("fx", 6, 4, 0, 0)],
        &[(0, 20), (4, 20), (8, 20)],
    );
    let (m, _) = model(&design(&p));
    let (pos, orient, _) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (2, 4));
    assert_legal(&m, &pos, &orient);
}

#[test]
fn an_over_full_segment_beside_an_obstacle_column_is_not_emptied_to_one_side() {
    // Three rows of 84 sites. A fixed block at x 40 to 44 cuts the middle row into the segments
    // 0 to 40 and 44 to 84. Fifteen cells of width 4 (60 sites) want x' = 12, 14, ..., 40 in the
    // middle row: the left segment is 1.5 times full at its right end, the right segment and the
    // rows above and below are empty. A row above or below costs 4^2 = 16.
    //
    // Priced by its own movement alone, a cell joins the left segment at almost no cost while
    // the cells before it are pushed left for nothing: the first cell ends 12 sites from its
    // place and the movements sum to 72. Priced by the growth of Eq. 1 over the row, a cell
    // leaves for another row or the right segment once the push costs more than that: no cell
    // moves more than 5 sites and the sum is 48: eight cells stay in the left segment at 7 to
    // 35, the last cell crosses the block to 44 and six go to the rows above and below.
    let names: Vec<String> = (0..15).map(|k| format!("c{k:02}")).collect();
    let cells: Vec<(&str, i32, i32, i32)> = names
        .iter()
        .enumerate()
        .map(|(k, n)| (n.as_str(), 4, 12 + 2 * k as i32, 4))
        .collect();
    let p = parts(
        &cells,
        &[("tap", 4, 4, 40, 4)],
        &[(0, 84), (4, 84), (8, 84)],
    );
    let (m, _) = model(&design(&p));
    assert_eq!(m.rows.segments.len(), 4);
    let (pos, orient, stats) = run(&m, Scope::All);
    assert_legal(&m, &pos, &orient);
    assert_eq!(stats.cells, 15);
    let total = stats.mean_disp * 15.0;
    assert_eq!(
        (stats.max_disp, total),
        (5.0, 48.0),
        "largest and total movement"
    );
    // The first cell is not pushed to the row start, and the last takes the right segment.
    assert_eq!(at(&m, &pos, "c00"), (7, 4));
    assert_eq!(at(&m, &pos, "c14"), (44, 4));
    let left = names
        .iter()
        .filter(|n| {
            let (x, y) = at(&m, &pos, n);
            y == 4 && x < 40
        })
        .count();
    assert_eq!(left, 8, "cells left in the over-full segment");
}

/// A tall block `m` of two rows of 4 and a cell `s`.
fn tall_design(m_at: (i32, i32)) -> Parts {
    Parts {
        nodes: nodes(&[("m", 4, 8, false), ("s", 4, 4, false), ("t", 4, 4, false)]),
        nets: net_of(&["m", "s", "t"]),
        pl: pl(&[
            ("m", m_at.0, m_at.1, false),
            ("s", 9, 0, false),
            ("t", 9, 4, false),
        ]),
        scl: scl(&[(0, 4, 1, 0, 30), (4, 4, 1, 0, 30)]),
    }
}

#[test]
fn legal_multi_row_is_obstacle() {
    let (m, _) = model(&design(&tall_design((8, 0))));
    assert!(m.objs.multi_row[obj(&m, "m")]);
    let (pos, orient, stats) = run(&m, Scope::All);
    // The block stays where it is; each cell goes to the nearer side of it (right: 12).
    assert_eq!(at(&m, &pos, "m"), (8, 0));
    assert_eq!(orient[obj(&m, "m")], m.objs.orient[obj(&m, "m")]);
    assert_eq!(at(&m, &pos, "s"), (12, 0));
    assert_eq!(at(&m, &pos, "t"), (12, 4));
    assert_eq!(stats.cells, 2);
    assert_legal(&m, &pos, &orient);
}

#[test]
fn a_tall_object_that_ends_inside_a_row_is_an_obstacle_of_that_row() {
    // 6 tall on rows of 4 at (8, 0): it covers both rows, so a cell of either row goes round it.
    let mut p = tall_design((8, 0));
    p.nodes = nodes(&[("m", 4, 6, false), ("s", 4, 4, false), ("t", 4, 4, false)]);
    let (m, _) = model(&design(&p));
    assert!(m.objs.multi_row[obj(&m, "m")]);
    let (pos, orient, _) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "m"), (8, 0));
    assert_eq!(at(&m, &pos, "s"), (12, 0));
    assert_eq!(at(&m, &pos, "t"), (12, 4));
    assert_legal(&m, &pos, &orient);
}

#[test]
fn unlegalised_multi_row_is_plc0602() {
    // Off the row boundary.
    let (m, _) = model(&design(&tall_design((3, 2))));
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0602");
    assert!(e.message.contains("`m`"), "{}", e.message);
    assert!(e.message.contains("(3, 2)"), "{}", e.message);
    // On a row and a site but over a fixed block.
    let mut p = tall_design((8, 0));
    p.nodes = nodes(&[
        ("m", 4, 8, false),
        ("s", 4, 4, false),
        ("t", 4, 4, false),
        ("fx", 4, 4, true),
    ]);
    p.nets = net_of(&["m", "s", "t", "fx"]);
    p.pl = pl(&[
        ("m", 8, 0, false),
        ("s", 9, 0, false),
        ("t", 9, 4, false),
        ("fx", 10, 4, true),
    ]);
    let (m, _) = model(&design(&p));
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0602");
    assert!(e.message.contains("`m`"), "{}", e.message);
}

#[test]
fn cell_fits_no_segment_is_plc0601() {
    // Wider than the row.
    let p = parts(&[("big", 30, 0, 0)], &[], &[(0, 20)]);
    let (m, _) = model(&design(&p));
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0601");
    assert!(e.message.contains("`big`"), "{}", e.message);
    assert!(e.message.contains("width 30"), "{}", e.message);

    // Room for one of two cells of 12 in a row of 20: the second, in order, has none.
    let p = parts(&[("a", 12, 0, 0), ("b", 12, 5, 0)], &[], &[(0, 20)]);
    let (m, _) = model(&design(&p));
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0601");
    assert!(e.message.contains("`b`"), "{}", e.message);
    assert!(e.message.contains("width 12"), "{}", e.message);
}

#[test]
fn wide_cells_take_whole_sites() {
    // Sites of 4: a cell 6 wide takes 8, so three of them need 24 and fit in 6 sites, not in 5.
    let mk = |sites: u32| Parts {
        nodes: nodes(&[("a", 6, 4, false), ("b", 6, 4, false), ("c", 6, 4, false)]),
        nets: net_of(&["a", "b", "c"]),
        pl: pl(&[("a", 0, 0, false), ("b", 0, 0, false), ("c", 0, 0, false)]),
        scl: scl(&[(0, 4, 4, 0, sites)]),
    };
    let (m, _) = model(&design(&mk(6)));
    let (pos, orient, _) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (0, 0));
    assert_eq!(at(&m, &pos, "b"), (8, 0));
    assert_eq!(at(&m, &pos, "c"), (16, 0));
    assert_legal(&m, &pos, &orient);
    let (m, _) = model(&design(&mk(5)));
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0601");
}

/// `n` legal cells of width 2 on 100 rows of 200 sites.
fn many(n: usize) -> Db {
    let names: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
    let cells: Vec<(&str, i32, i32, i32)> = names
        .iter()
        .enumerate()
        .map(|(i, s)| (s.as_str(), 2, (i % 100) as i32 * 2, (i / 100) as i32 * 4))
        .collect();
    let rows: Vec<(i32, u32)> = (0..100).map(|r| (r * 4, 200)).collect();
    design(&parts(&cells, &[], &rows))
}

/// Legalises with a budget and returns the error code (or "ok") and the units charged.
fn charged(db: &Db, budget: u64) -> (String, u64) {
    let (m, _) = model(db);
    let job = Job::new(Some(budget));
    let r = legalize(&m, &m.objs.at, Scope::All, &job);
    let code = r.map_or_else(|e| e.code().as_str().to_owned(), |_| "ok".to_owned());
    (code, job.progress().done)
}

#[test]
fn work_is_charged_in_batches() {
    assert_eq!(LG_CHARGE_BATCH, 4096);
    // A charge adds its units before it is refused, so the units charged show where the first
    // refused charge was. 5000 cells: the first charge is at cell 4096.
    assert_eq!(charged(&many(5000), 100), ("KRN0002".to_owned(), 4096));
    // Fewer cells than a batch: one charge at the end.
    assert_eq!(charged(&many(4095), 100), ("KRN0002".to_owned(), 4095));
    // 10000 cells: charges of 4096, 4096 and 1808. A budget of two batches refuses the third.
    assert_eq!(charged(&many(10000), 8192), ("KRN0002".to_owned(), 10000));
    // Two whole batches and no rest: exactly two charges, none for an empty remainder.
    assert_eq!(charged(&many(8192), 8192), ("ok".to_owned(), 8192));
    assert_eq!(charged(&many(8193), 8192), ("KRN0002".to_owned(), 8193));
    // A cancelled job stops it.
    let (m, _) = model(&many(10));
    let job = Job::new(None);
    job.cancel();
    let e = legalize(&m, &m.objs.at, Scope::All, &job).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0003");
}

#[test]
fn overlapping_or_unstacked_rows_are_plc0603() {
    let two = |rows: &[(i32, i32, i32, i32, u32)]| Parts {
        nodes: nodes(&[("a", 4, 4, false), ("b", 4, 4, false)]),
        nets: net_of(&["a", "b"]),
        pl: pl(&[("a", 60, 0, false), ("b", 60, 0, false)]),
        scl: scl(rows),
    };
    // Two rows at one y that share x 50 to 100.
    let (m, _) = model(&design(&two(&[(0, 4, 1, 0, 100), (0, 4, 1, 50, 100)])));
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0603");
    assert!(e.message.contains("y 0, x [0, 100)"), "{}", e.message);
    assert!(e.message.contains("y 0, x [50, 150)"), "{}", e.message);
    // Rows less than a row height apart that share x.
    let (m, _) = model(&design(&two(&[(0, 4, 1, 0, 100), (2, 4, 1, 10, 20)])));
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0603");
    assert!(e.message.contains("y 0, x [0, 100)"), "{}", e.message);
    assert!(e.message.contains("y 2, x [10, 30)"), "{}", e.message);
    // Rows side by side at one y, and rows a whole height apart, are fine.
    let (m, _) = model(&design(&two(&[
        (0, 4, 1, 0, 50),
        (0, 4, 1, 50, 50),
        (4, 4, 1, 0, 100),
    ])));
    let (pos, orient, _) = run(&m, Scope::All);
    assert_legal(&m, &pos, &orient);
}

#[test]
fn a_result_that_is_not_legal_is_plc0604() {
    let p = parts(&[("a", 4, 0, 0), ("b", 4, 2, 0)], &[], &[(0, 30)]);
    let (m, _) = model(&design(&p));
    let (pos, orient, _) = run(&m, Scope::All);
    sc_place::lg::verify(&m, &pos, &orient).unwrap();
    // b moved onto a: one overlap.
    let mut bad = pos.clone();
    bad[obj(&m, "b")] = bad[obj(&m, "a")];
    let e = sc_place::lg::verify(&m, &bad, &orient).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0604");
    assert!(e.message.contains("overlap 1"), "{}", e.message);
    assert!(e.message.contains("a and b"), "{}", e.message);
}

#[test]
fn height_is_decided_from_the_row_orientation() {
    // w is 8 wide and 4 tall in the north orientation. Placed east it is 4 wide and 8 tall,
    // which the model calls multi-row; legalisation turns it north in a row, where it is one row
    // tall, so it is a cell and not an obstacle.
    let mk = |w: i32, h: i32| {
        let p = Parts {
            nodes: nodes(&[("w", w, h, false), ("s", 4, 4, false)]),
            nets: net_of(&["w", "s"]),
            pl: pl(&[("w", 0, 0, false), ("s", 20, 0, false)]),
            scl: scl(&[(0, 4, 1, 0, 40), (4, 4, 1, 0, 40), (8, 4, 1, 0, 40)]),
        };
        let mut db = design(&p);
        let w = common::inst(&db, "w");
        let mut t = db.begin();
        t.place(
            w,
            Point { x: 0, y: 0 },
            Orient::E,
            craft_db::PlaceStatus::Placed,
        )
        .unwrap();
        let _ = t.commit("turn");
        model(&db).0
    };
    let m = mk(8, 4);
    assert!(m.objs.multi_row[obj(&m, "w")]);
    let (pos, orient, stats) = run(&m, Scope::All);
    assert_eq!(orient[obj(&m, "w")], Orient::N);
    assert_eq!(stats.cells, 2);
    assert_legal(&m, &pos, &orient);

    // v is 4 wide and 8 tall north, so two rows tall; placed east it is 8 wide and 4 tall and
    // the model calls it one row tall. It cannot be a cell, and east is not the orientation of
    // its row, so it is not a legal obstacle.
    let m = mk(4, 8);
    assert!(!m.objs.multi_row[obj(&m, "w")]);
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0602");
    assert!(e.message.contains("`w`"), "{}", e.message);
}

/// A random design, as numbers.
#[derive(Debug)]
struct Spec {
    pitch: i32,
    x0: i32,
    sites: u32,
    /// The orientation of the bottom row is `FS`; the rows alternate.
    first_fs: bool,
    /// `(width / 2, tall, x, row)` of each fixed block.
    blocks: Vec<(i32, bool, i32, i32)>,
    /// `(width / 2, x, y)` of each movable cell.
    cells: Vec<(i32, i32, i32)>,
    /// A legal tall movable object: the choice of row and site.
    tall: Option<(bool, i32)>,
}

fn random_spec() -> impl Strategy<Value = Spec> {
    (
        2..5i32,
        0..3i32,
        30..45u32,
        prop::bool::ANY,
        prop::option::of((prop::bool::ANY, 0..4i32)),
    )
        .prop_flat_map(|(pitch, x0, sites, first_fs, tall)| {
            let lo = if tall.is_some() { 30 } else { 0 };
            (
                prop::collection::vec((1..5i32, prop::bool::ANY, lo..70i32, 0..4i32), 0..4),
                prop::collection::vec((1..4i32, -5..90i32, -3..20i32), 1..17),
            )
                .prop_map(move |(blocks, cells)| Spec {
                    pitch,
                    x0: x0 * 2 + 1,
                    sites,
                    first_fs,
                    blocks,
                    cells,
                    tall,
                })
        })
}

/// The database of a spec: rows of pitch `pitch` that start at an odd x, alternate `N` and
/// `FS`, fixed blocks at odd places, cells at random places and perhaps a legal tall object.
fn build(sp: &Spec) -> Db {
    let names: Vec<String> = (0..sp.cells.len()).map(|i| format!("c{i}")).collect();
    let bnames: Vec<String> = (0..sp.blocks.len()).map(|i| format!("f{i}")).collect();
    let mut n: Vec<(&str, i32, i32, bool)> = Vec::new();
    let mut p: Vec<(&str, i32, i32, bool)> = Vec::new();
    for (name, &(w, x, y)) in names.iter().zip(&sp.cells) {
        n.push((name, w * 2, 4, false));
        p.push((name, x, y, false));
    }
    for (name, &(w, tall, x, r)) in bnames.iter().zip(&sp.blocks) {
        let (h, r) = if tall { (8, r.min(2)) } else { (4, r) };
        n.push((name, w * 2, h, true));
        p.push((name, x, r * 4, true));
    }
    // The bottom row of the tall object is a north row with a row above it.
    let tall_row = sp.tall.map(|(upper, _)| {
        if sp.first_fs {
            1
        } else if upper {
            2
        } else {
            0
        }
    });
    if let Some((row, (_, k))) = tall_row.zip(sp.tall) {
        n.push(("m", 4, 8, false));
        p.push(("m", sp.x0 + k * sp.pitch, row * 4, false));
    }
    let all: Vec<&str> = n.iter().map(|t| t.0).collect();
    let parts = Parts {
        nodes: nodes(&n),
        nets: net_of(&all),
        pl: pl(&p),
        scl: scl(&(0..4)
            .map(|r| (r * 4, 4, sp.pitch, sp.x0, sp.sites))
            .collect::<Vec<_>>()),
    };
    let orients: Vec<Orient> = (0..4)
        .map(|r| {
            if (r % 2 == 1) ^ sp.first_fs {
                Orient::FS
            } else {
                Orient::N
            }
        })
        .collect();
    turned_with(&parts, &[0, 4, 8, 12], &orients, sp.sites, sp.pitch, sp.x0)
}

#[test]
fn result_passes_checker() {
    let config = Config {
        cases: 64,
        ..Config::default()
    };
    let mut runner =
        TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let tall_seen = std::cell::Cell::new(0_u32);
    runner
        .run(&random_spec(), |sp| {
            let db = build(&sp);
            let (m, _) = model(&db);
            tall_seen.set(tall_seen.get() + u32::from(sp.tall.is_some()));
            // The window scope on a legal placement (committed to a database, so the cells
            // that stay have the orientation of their rows) with a named set that moved.
            let (legal, lorient, _) = legalize(&m, &m.objs.at, Scope::All, &Job::new(None))
                .map_err(|e| TestCaseError::fail(format!("{e:?}")))?;
            let mut db2 = build(&sp);
            let mut t = db2.begin();
            for i in 0..m.objs.len() {
                if let (sc_place::ObjSrc::Inst(id), true) = (m.objs.src[i], m.objs.movable[i]) {
                    t.place(id, legal[i], lorient[i], craft_db::PlaceStatus::Placed)
                        .map_err(|e| TestCaseError::fail(format!("{e:?}")))?;
                }
            }
            let _ = t.commit("legal");
            let (m2, _) = model(&db2);
            let mut start = m2.objs.at.clone();
            let mut named = vec![false; m2.objs.len()];
            for (k, c) in sp.cells.iter().enumerate() {
                let i = obj(&m2, &format!("c{k}"));
                if (c.0 + c.1 + c.2).rem_euclid(3) == 0 {
                    named[i] = true;
                    start[i].x += c.1 % 7 - 3;
                    start[i].y += (c.2 % 3 - 1) * 4;
                }
            }
            let held = vec![false; m2.objs.len()];
            let w = legalize(
                &m2,
                &start,
                Scope::Window {
                    changed: &named,
                    held: &held,
                    window: win(24, 1, 4, 48),
                },
                &Job::new(None),
            )
            .map_err(|e| TestCaseError::fail(format!("window: {e:?}")))?;
            let r = check(&m2, &w.0, &w.1);
            prop_assert!(r.is_legal(), "window: {r:?}");
            for scope in [Scope::All, Scope::Illegal] {
                let (pos, orient, stats) = legalize(&m, &m.objs.at, scope, &Job::new(None))
                    .map_err(|e| TestCaseError::fail(format!("{e:?}")))?;
                let r = check(&m, &pos, &orient);
                prop_assert!(r.is_legal(), "{scope:?}: {r:?}");
                prop_assert!(stats.cells <= m.objs.movable.iter().filter(|&&b| b).count() as u64);
                // Serial and deterministic: the same input gives the same bits.
                let again = legalize(&m, &m.objs.at, scope, &Job::new(None)).unwrap();
                prop_assert_eq!(&again.0, &pos);
                prop_assert_eq!(&again.1, &orient);
            }
            Ok(())
        })
        .unwrap();
    // The generator must reach the tall object, or the case proves little.
    assert!(tall_seen.get() >= 10, "{}", tall_seen.get());
}

#[test]
fn violating_objects_marks_every_movable_cell_at_the_pair_cap() {
    // a, b and c lie on one spot: three overlapping pairs. z is legal and alone.
    let p = parts(
        &[
            ("a", 4, 0, 0),
            ("b", 4, 0, 0),
            ("c", 4, 0, 0),
            ("z", 4, 20, 0),
        ],
        &[],
        &[(0, 30)],
    );
    let (m, _) = model(&design(&p));
    let z = obj(&m, "z");
    let flags = |cap| sc_place::violating_objects_capped(&m, &m.objs.at, &m.objs.orient, cap);
    // Exactly the cap is not truncated: the pairs are known, z is not part of one.
    for cap in [3, 4, 100] {
        let f = flags(cap);
        assert_eq!(
            [f[obj(&m, "a")], f[obj(&m, "b")], f[obj(&m, "c")], f[z]],
            [true, true, true, false],
            "cap {cap}"
        );
    }
    // Below it the search stops with a pair unseen, so every movable cell is marked.
    for cap in [1, 2] {
        assert!(flags(cap).iter().all(|&f| f), "cap {cap}");
    }
}

fn win(width: i32, rows: u32, weight: u32, limit: i32) -> sc_place::Window {
    sc_place::Window {
        width,
        rows,
        weight,
        limit,
    }
}

fn none(m: &PlaceModel) -> Vec<bool> {
    vec![false; m.objs.len()]
}

fn flags(m: &PlaceModel, names: &[&str]) -> Vec<bool> {
    let mut f = vec![false; m.objs.len()];
    for n in names {
        f[obj(m, n)] = true;
    }
    f
}

/// The placement of a cell that has priority: `Over` puts d on the site of its point on top of
/// the legal b, then the window with d held moves b and its neighbours, and d stays where it
/// was planned. The window without d held would move d instead.
#[test]
fn a_cell_placed_over_and_held_keeps_its_point_and_the_cell_under_it_moves() {
    let p = parts(
        &[
            ("a", 4, 4, 0),
            ("b", 4, 8, 0),
            ("c", 4, 12, 0),
            ("d", 4, 9, 0),
        ],
        &[],
        &[(0, 24)],
    );
    let (m, _) = model(&design(&p));
    let only = flags(&m, &["d"]);
    let (pos, orient, _) = run(
        &m,
        Scope::Over {
            cells: &only,
            kept: &none(&m),
        },
    );
    assert_eq!(at(&m, &pos, "d"), (9, 0));
    // The cells d lands on are the changed cells of the window; d is held.
    let over = sc_place::violating_objects(&m, &pos, &orient);
    let changed: Vec<bool> = (0..m.objs.len()).map(|i| over[i] && !only[i]).collect();
    assert_eq!(
        (0..m.objs.len())
            .filter(|&i| changed[i])
            .map(|i| m.objs.name[i].to_string())
            .collect::<Vec<_>>(),
        ["b", "c"]
    );
    let (pos, orient, _) = legalize(
        &m,
        &pos,
        Scope::Window {
            changed: &changed,
            held: &only,
            window: win(12, 0, 4, 12),
        },
        &Job::new(None),
    )
    .unwrap();
    assert_eq!(at(&m, &pos, "d"), (9, 0));
    assert_ne!(at(&m, &pos, "b"), (8, 0));
    assert_legal(&m, &pos, &orient);
    // Without d held, d is a cell of the window around b and gives way itself.
    let (pos, ..) = legalize(
        &m,
        &m.objs.at,
        Scope::Window {
            changed: &only,
            held: &none(&m),
            window: win(12, 0, 4, 12),
        },
        &Job::new(None),
    )
    .unwrap();
    assert_ne!(at(&m, &pos, "d"), (9, 0));
}

#[test]
fn window_scope_neighbours_give_way_so_a_grown_cell_stays_near_its_spot() {
    // Legal cells a, b, c of width 4 at 4, 8, 12 in a row of 24 sites; the changed cell d (width
    // 4) lands on b at 8. `Only` sends d to the nearest free run, at least 6 away. The window
    // shifts the neighbours and d stays within 2 of 8.
    let p = parts(
        &[
            ("a", 4, 4, 0),
            ("b", 4, 8, 0),
            ("c", 4, 12, 0),
            ("d", 4, 8, 0),
        ],
        &[],
        &[(0, 24)],
    );
    let (m, _) = model(&design(&p));
    let only = flags(&m, &["d"]);
    // `d` and `b` are at 8; `b` is legal because `d` is the one flagged.
    let (pos, ..) = run(&m, Scope::Only(&only));
    let d_only = (at(&m, &pos, "d").0 - 8).abs();
    assert!(d_only >= 6, "{d_only}");
    let (pos, orient, stats) = run(
        &m,
        Scope::Window {
            changed: &only,
            held: &none(&m),
            window: win(12, 0, 4, 12),
        },
    );
    assert!(
        (at(&m, &pos, "d").0 - 8).abs() <= 2,
        "{:?}",
        at(&m, &pos, "d")
    );
    assert_eq!((stats.grown, stats.fallbacks), (0, 0));
    assert!(stats.cells >= 3);
    // The cells that moved are those whose place differs from the start: d and the neighbours
    // that gave way.
    let differ = (0..m.objs.len())
        .filter(|&i| pos[i] != m.objs.at[i])
        .count();
    assert!(differ >= 2, "{differ}");
    assert_eq!(stats.moved, differ as u64);
    assert_legal(&m, &pos, &orient);
}

#[test]
fn window_scope_moves_nothing_outside_the_windows() {
    // The changed cell d is at 10. A cell far in x (x = 60), and a cell in the next row when the
    // window has no rows, stay where they are.
    let p = parts(
        &[
            ("a", 4, 6, 0),
            ("b", 4, 14, 0),
            ("far", 4, 60, 0),
            ("up", 4, 10, 4),
            ("d", 4, 10, 0),
        ],
        &[],
        &[(0, 80), (4, 80)],
    );
    let (m, _) = model(&design(&p));
    let only = flags(&m, &["d"]);
    let (pos, orient, _) = run(
        &m,
        Scope::Window {
            changed: &only,
            held: &none(&m),
            window: win(8, 0, 4, 40),
        },
    );
    assert_eq!(at(&m, &pos, "far"), (60, 0));
    assert_eq!(at(&m, &pos, "up"), (10, 4));
    assert_legal(&m, &pos, &orient);
}

#[test]
fn window_scope_grows_once_then_falls_back_to_the_nearest_free_site() {
    // Row 0 is full (0 to 16) and the changed cell d overlaps it. With no rows of reach the
    // window has no room for d: it grows, still has none, and goes to row 4, which is free.
    let p = parts(
        &[
            ("a", 4, 0, 0),
            ("b", 4, 4, 0),
            ("c", 4, 8, 0),
            ("e", 4, 12, 0),
            ("d", 4, 6, 0),
        ],
        &[],
        &[(0, 16), (4, 16)],
    );
    let (m, _) = model(&design(&p));
    let only = flags(&m, &["d"]);
    let (pos, orient, stats) = run(
        &m,
        Scope::Window {
            changed: &only,
            held: &none(&m),
            window: win(8, 0, 4, 8),
        },
    );
    assert_eq!((stats.grown, stats.fallbacks), (1, 1));
    assert_eq!(at(&m, &pos, "d").1, 4);
    for n in ["a", "b", "c", "e"] {
        assert_eq!(at(&m, &pos, n).1, 0, "{n}");
    }
    assert_legal(&m, &pos, &orient);
    // With a row of reach the window holds it: no growth, no fallback.
    let (pos, orient, stats) = run(
        &m,
        Scope::Window {
            changed: &only,
            held: &none(&m),
            window: win(8, 1, 4, 8),
        },
    );
    assert_eq!((stats.grown, stats.fallbacks), (0, 0));
    assert_legal(&m, &pos, &orient);
}

#[test]
fn window_scope_a_neighbour_never_leaves_its_window_for_the_room_of_another_window() {
    // Row 0 holds legal cells of width 4 at 0 to 32 and the changed d (width 4) lands on the
    // one at 4. Even the grown window around d (width 16, widest cell 4) ends at 30, too short
    // for its seven cells and d. A second changed cell g sits 270 sites away with free room
    // around it. Without a bound on the neighbours, a cell of the first window goes to the free
    // room of the second window, because it is the only place left in the tile; with it the
    // neighbour stays inside the extent of its window, d gives up its place and takes the
    // nearest free site (`Only`).
    let names = ["a", "b", "c", "e", "f", "h", "i", "j"];
    let mut cells: Vec<(&str, i32, i32, i32)> = names
        .iter()
        .enumerate()
        .map(|(k, n)| (*n, 4, 4 * k as i32, 0))
        .collect();
    cells.push(("d", 4, 4, 0));
    cells.push(("g", 4, 300, 0));
    let p = parts(&cells, &[], &[(0, 400)]);
    let (m, _) = model(&design(&p));
    let only = flags(&m, &["d", "g"]);
    let (pos, orient, stats) = run(
        &m,
        Scope::Window {
            changed: &only,
            held: &none(&m),
            window: win(8, 0, 4, 8),
        },
    );
    assert_legal(&m, &pos, &orient);
    for n in names {
        let (x, y) = at(&m, &pos, n);
        let (x0, y0) = at(&m, &m.objs.at, n);
        // Twice the grown width plus the widest cell, and no row.
        assert!(
            (x - x0).abs() + (y - y0).abs() <= 2 * (16 + 4),
            "{n} moved from {x0} to {x}"
        );
    }
    assert_eq!(stats.fallbacks, 1);
    assert_eq!(at(&m, &pos, "g"), (300, 0));
}

#[test]
fn window_scope_more_window_cells_without_room_than_changed_cells_runs_again() {
    // Row 0 is full of four cells of width 4 and the one changed cell d, of width 8, lands on
    // two of them. With d in the row two window cells have no room. d gives up its place, the
    // tile runs again without it and the four cells stay; d goes to row 4.
    let p = parts(
        &[
            ("d", 8, 0, 0),
            ("a", 4, 0, 0),
            ("b", 4, 4, 0),
            ("c", 4, 8, 0),
            ("e", 4, 12, 0),
        ],
        &[],
        &[(0, 16), (4, 16)],
    );
    let (m, _) = model(&design(&p));
    let only = flags(&m, &["d"]);
    let (pos, orient, stats) = run(
        &m,
        Scope::Window {
            changed: &only,
            held: &none(&m),
            window: win(16, 0, 4, 16),
        },
    );
    assert_eq!(stats.fallbacks, 1);
    assert_eq!(at(&m, &pos, "d").1, 4);
    for (n, x) in [("a", 0), ("b", 4), ("c", 8), ("e", 12)] {
        assert_eq!(at(&m, &pos, n), (x, 0), "{n}");
    }
    assert_legal(&m, &pos, &orient);
}

#[test]
fn window_scope_result_is_legal_and_the_same_at_1_8_and_16_threads() {
    let p = common::synthetic(3000, 5);
    let (m, _) = model(&design(&p));
    let (legal, ..) = run(&m, Scope::All);
    // Every seventh cell is changed: moved by 5 sites, onto its neighbours.
    let mut start = legal.clone();
    let mut changed = vec![false; m.objs.len()];
    for i in 0..m.objs.len() {
        if m.objs.movable[i] && i % 7 == 0 {
            changed[i] = true;
            start[i].x += 5;
        }
    }
    let w = win(12, 1, 4, 24);
    let go = |threads: usize| {
        craft_kernel::run_at(threads, || {
            legalize(
                &m,
                &start,
                Scope::Window {
                    changed: &changed,
                    held: &none(&m),
                    window: w,
                },
                &Job::new(None),
            )
            .unwrap()
        })
        .unwrap()
    };
    let one = go(1);
    assert!(one.2.cells > 400, "{}", one.2.cells);
    assert_legal(&m, &one.0, &one.1);
    for t in [8, 16] {
        let r = go(t);
        assert!(r.0 == one.0 && r.1 == one.1, "{t} threads");
        assert!(r.2 == one.2, "{t} threads");
    }
}

#[test]
fn window_scope_a_packed_run_gives_way_inside_the_grown_window_and_no_further() {
    // Cells of width 4 packed from 24 to 64 (11 cells); the changed cell d (width 4) overlaps the
    // one at 40. The first window ([32, 52)) is 4 sites short; the grown one has room by moving
    // the run left by 4 into the free sites. The cell at 64 is outside the window.
    let mut cells: Vec<(String, i32)> = (0..11).map(|k| (format!("p{k}"), 24 + 4 * k)).collect();
    cells.push(("d".to_owned(), 40));
    let spec: Vec<(&str, i32, i32, i32)> =
        cells.iter().map(|(n, x)| (n.as_str(), 4, *x, 0)).collect();
    let p = parts(&spec, &[], &[(0, 100)]);
    let (m, _) = model(&design(&p));
    let only = flags(&m, &["d"]);
    let (pos, orient, stats) = run(
        &m,
        Scope::Window {
            changed: &only,
            held: &none(&m),
            window: win(8, 0, 4, 40),
        },
    );
    assert_eq!((stats.grown, stats.fallbacks), (1, 0));
    assert_eq!(at(&m, &pos, "p10"), (64, 0));
    assert_eq!(at(&m, &pos, "p0"), (20, 0));
    assert_legal(&m, &pos, &orient);
}

#[test]
fn window_scope_a_changed_cell_with_more_weight_is_held_nearer_its_spot() {
    // Legal a at 8 and b at 12; the changed d (taken after b: same x, later object) at 12. By
    // Eqs. 3 to 5 of Abacus08 with the cluster rounded to a site: weight 1 gives
    // q = 8 + 8 + 4 = 20, e = 3, x = 7 so d lands at 15 (3 away); weight 4 gives
    // q = 8 + 8 + 16 = 32, e = 6, x = 5 so d lands at 13 (1 away).
    let p = parts(
        &[("a", 4, 8, 0), ("b", 4, 12, 0), ("d", 4, 12, 0)],
        &[],
        &[(0, 40)],
    );
    let (m, _) = model(&design(&p));
    let only = flags(&m, &["d"]);
    let d_at = |weight| {
        let (pos, orient, _) = run(
            &m,
            Scope::Window {
                changed: &only,
                held: &none(&m),
                window: win(12, 0, weight, 12),
            },
        );
        assert_legal(&m, &pos, &orient);
        at(&m, &pos, "d").0
    };
    assert_eq!(d_at(1), 15);
    assert_eq!(d_at(4), 13);
}

fn window_run(
    m: &PlaceModel,
    start: &[Point],
    changed: &[bool],
    held: &[bool],
    w: sc_place::Window,
) -> (Vec<Point>, Vec<Orient>, sc_place::LgStats) {
    legalize(
        m,
        start,
        Scope::Window {
            changed,
            held,
            window: w,
        },
        &Job::new(None),
    )
    .unwrap_or_else(|e| panic!("{e:?}"))
}

#[test]
fn window_scope_holds_a_held_cell_unless_it_is_named() {
    // Legal a at 4, h at 8, c at 12 (width 4); the changed d lands on h at 8. With no held cell
    // the neighbours give way; with h held, h is an obstacle and never moves.
    let p = parts(
        &[
            ("a", 4, 4, 0),
            ("h", 4, 8, 0),
            ("c", 4, 12, 0),
            ("d", 4, 8, 0),
        ],
        &[],
        &[(0, 40)],
    );
    let (m, _) = model(&design(&p));
    let only = flags(&m, &["d"]);
    let w = win(12, 0, 4, 40);
    let (pos, ..) = window_run(&m, &m.objs.at, &only, &none(&m), w);
    assert_ne!(at(&m, &pos, "h"), (8, 0), "a control: h gives way");
    let held = flags(&m, &["h"]);
    let (pos, orient, _) = window_run(&m, &m.objs.at, &only, &held, w);
    assert_eq!(at(&m, &pos, "h"), (8, 0));
    assert_legal(&m, &pos, &orient);
    // A held cell that is named moves like any changed cell.
    let both = flags(&m, &["h", "d"]);
    let (pos, orient, _) = window_run(&m, &m.objs.at, &both, &held, w);
    assert_legal(&m, &pos, &orient);
    assert_ne!(
        (at(&m, &pos, "h"), at(&m, &pos, "d")),
        ((8, 0), (8, 0)),
        "named cells are placed"
    );
}

#[test]
fn window_scope_one_cell_without_room_does_not_send_its_tile_mates_to_the_fallback() {
    // Row 0 is cut by fixed blocks into runs of 8 (0 to 8), 10 (30 to 40) and the rest beyond
    // 100. The changed d1 is 12 wide and fits no run; the changed d2 (4 wide) fits the run at 30.
    // Both lie in one tile, but only d1 grows and falls back, to the free row above.
    let p = parts(
        &[("d1", 12, 2, 0), ("d2", 4, 32, 0)],
        &[("fa", 22, 4, 8, 0), ("fb", 60, 4, 40, 0)],
        &[(0, 100), (4, 100)],
    );
    let (m, _) = model(&design(&p));
    let only = flags(&m, &["d1", "d2"]);
    let (pos, orient, stats) = window_run(&m, &m.objs.at, &only, &none(&m), win(8, 0, 4, 8));
    assert_eq!(stats.tiles, 1);
    assert_eq!((stats.grown, stats.fallbacks), (1, 1), "{stats:?}");
    assert_eq!(at(&m, &pos, "d1").1, 4);
    assert_eq!(at(&m, &pos, "d2"), (32, 0));
    assert_legal(&m, &pos, &orient);
}

#[test]
fn window_scope_an_unnamed_cell_off_the_rows_is_a_block_at_its_place() {
    // o sits between the rows (y 2), over row 0 and row 4 at x 10 to 14. The changed d at 10
    // would land on it; d must end clear of o, and o stays.
    let p = parts(
        &[("o", 4, 10, 2), ("d", 4, 10, 0), ("z", 4, 30, 0)],
        &[],
        &[(0, 40), (4, 40)],
    );
    let (m, _) = model(&design(&p));
    let only = flags(&m, &["d"]);
    let (pos, ..) = window_run(&m, &m.objs.at, &only, &none(&m), win(12, 1, 4, 40));
    assert_eq!(at(&m, &pos, "o"), (10, 2));
    let d = at(&m, &pos, "d");
    assert!(d.0 + 4 <= 10 || d.0 >= 14, "d at {d:?} overlaps o");
}

#[test]
fn window_scope_rejects_sizes_out_of_range() {
    let p = parts(&[("a", 4, 4, 0), ("d", 4, 4, 0)], &[], &[(0, 40)]);
    let (m, _) = model(&design(&p));
    let only = flags(&m, &["d"]);
    for w in [
        win(-1, 1, 4, 8),
        win(8, 1, 4, -1),
        win(8, 1, 0, 8),
        win(8, sc_place::lg::MAX_ROWS + 1, 4, 8),
    ] {
        let e = legalize(
            &m,
            &m.objs.at,
            Scope::Window {
                changed: &only,
                held: &none(&m),
                window: w,
            },
            &Job::new(None),
        )
        .unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0607", "{w:?}: {}", e.message);
    }
}

/// A legal design of `n` cells with every `step`th cell moved by `shift` sites onto its
/// neighbours: `(model, start, changed)`.
fn disturbed(db: &Db, step: usize, shift: i32) -> (PlaceModel, Vec<Point>, Vec<bool>) {
    let (m, _) = model(db);
    let (legal, ..) = run(&m, Scope::All);
    let mut start = legal;
    let mut changed = vec![false; m.objs.len()];
    for i in 0..m.objs.len() {
        if m.objs.movable[i] && !m.objs.multi_row[i] && i % step == 0 {
            changed[i] = true;
            start[i].x += shift;
        }
    }
    (m, start, changed)
}

fn same_at_threads(m: &PlaceModel, start: &[Point], changed: &[bool], w: sc_place::Window) {
    let held = none(m);
    let go =
        |t: usize| craft_kernel::run_at(t, || window_run(m, start, changed, &held, w)).unwrap();
    let one = go(1);
    assert_legal(m, &one.0, &one.1);
    for t in [8, 16] {
        let r = go(t);
        assert!(r.0 == one.0 && r.1 == one.1 && r.2 == one.2, "{t} threads");
    }
}

#[test]
fn window_scope_fixed_blocks_blockages_and_a_tall_obstacle_over_a_tile_edge() {
    use craft_db::BlockageKind;
    // Four rows of 300 sites with a fixed block, a legal movable tall cell and a blockage, all
    // at x 96, 144 and 192, which are tile edges (48 wide) at the window below; many cells, every second
    // one changed. The result is legal, the tall cell stays and the result is the same at any
    // thread count.
    let names: Vec<String> = (0..260).map(|i| format!("c{i}")).collect();
    let cells: Vec<(&str, i32, i32, i32)> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), 4, 6 * (i as i32 % 65), 4 * (i as i32 / 65)))
        .collect();
    let mut n: Vec<(&str, i32, i32, bool)> = cells.iter().map(|c| (c.0, c.1, 4, false)).collect();
    let mut pl_at: Vec<(&str, i32, i32, bool)> =
        cells.iter().map(|c| (c.0, c.2, c.3, false)).collect();
    // `m` is two rows tall and `fx` is fixed.
    n.push(("m", 4, 8, false));
    pl_at.push(("m", 144, 0, false));
    n.push(("fx", 6, 4, true));
    pl_at.push(("fx", 96, 8, true));
    let all: Vec<&str> = n.iter().map(|t| t.0).collect();
    let p = Parts {
        nodes: nodes(&n),
        nets: net_of(&all),
        pl: pl(&pl_at),
        scl: scl(&(0..4).map(|r| (r * 4, 4, 1, 0, 400)).collect::<Vec<_>>()),
    };
    let mut db = design(&p);
    let mut t = db.begin();
    t.add_blockage(
        BlockageKind::Placement,
        craft_core::geom::Rect {
            lo: Point { x: 192, y: 0 },
            hi: Point { x: 198, y: 8 },
        },
        0.0,
        None,
    )
    .unwrap();
    let _ = t.commit("blockage");
    let (m, _) = model(&db);
    assert!(m.objs.multi_row[obj(&m, "m")]);
    let (m, start, changed) = disturbed(&db, 2, 3);
    let held = none(&m);
    let w = win(12, 1, 4, 24);
    let (pos, orient, stats) = window_run(&m, &start, &changed, &held, w);
    assert_eq!(at(&m, &pos, "m"), (144, 0));
    assert!(stats.tiles > 4, "{stats:?}");
    assert_legal(&m, &pos, &orient);
    same_at_threads(&m, &start, &changed, w);
}

#[test]
fn window_scope_runs_more_than_four_tiles() {
    let p = common::synthetic(3000, 5);
    let (m, start, changed) = disturbed(&design(&p), 7, 5);
    let (_, _, stats) = window_run(&m, &start, &changed, &none(&m), win(12, 1, 4, 24));
    assert!(stats.tiles > 4, "{stats:?}");
}

#[test]
fn window_scope_site_pitch_and_north_south_rows() {
    let rows = [Orient::N, Orient::FS, Orient::N, Orient::FS];
    let names: Vec<String> = (0..120).map(|i| format!("c{i}")).collect();
    let cells: Vec<(&str, i32, i32, i32)> = names
        .iter()
        .enumerate()
        .map(|(i, n)| (n.as_str(), 4, 6 * (i as i32 % 30) + 1, 4 * (i as i32 / 30)))
        .collect();
    let p = parts(&cells, &[], &[(0, 90), (4, 90), (8, 90), (12, 90)]);
    for (pitch, x0) in [(2, 1), (3, 5)] {
        let db = turned_with(&p, &[0, 4, 8, 12], &rows, 90, pitch, x0);
        let (m, start, changed) = disturbed(&db, 4, 2 * pitch);
        let w = win(30, 1, 4, 60);
        let (pos, orient, _) = window_run(&m, &start, &changed, &none(&m), w);
        assert_legal(&m, &pos, &orient);
        for i in 0..m.objs.len() {
            if changed[i] {
                assert_eq!(
                    orient[i],
                    if (pos[i].y / 4) % 2 == 1 {
                        Orient::FS
                    } else {
                        Orient::N
                    },
                    "pitch {pitch}"
                );
                assert_eq!((pos[i].x - x0).rem_euclid(pitch), 0, "pitch {pitch}");
            }
        }
        same_at_threads(&m, &start, &changed, w);
    }
}

/// A design of standard cells of mixed heights: the nodes `(name, width, height, x, y)` on
/// `rows` rows of height 4 and `sites` sites of pitch 1 from x 0, north and flipped south in
/// turn from the bottom. Every master has supply rails (`common::rails`); a cell of two rows
/// of width 6 has power at its lower edge (it fits the flipped rows), any other ground.
fn mixed(cells: &[(&str, i32, i32, i32, i32)], rows: i32, sites: u32) -> Db {
    mixed_with(cells, rows, sites, |lib| {
        common::rails(lib, 4, &|w| w == 6);
    })
}

/// Three nets through every node: the pin `p0` of a design net and the two pins that
/// `common::rails` makes the supply pins.
fn three_nets(names: &[&str]) -> String {
    let pins: Vec<(&str, f64, f64)> = names.iter().map(|&n| (n, 0.0, 0.0)).collect();
    nets_text(&[&pins, &pins, &pins])
}

/// [`mixed`] with another edit of the library.
fn mixed_with(
    cells: &[(&str, i32, i32, i32, i32)],
    rows: i32,
    sites: u32,
    tweak: impl FnOnce(&mut craft_db::library::model::Library),
) -> Db {
    let n: Vec<(&str, i32, i32, bool)> = cells.iter().map(|c| (c.0, c.1, c.2, false)).collect();
    let p: Vec<(&str, i32, i32, bool)> = cells.iter().map(|c| (c.0, c.3, c.4, false)).collect();
    let names: Vec<&str> = cells.iter().map(|c| c.0).collect();
    let parts = Parts {
        nodes: nodes(&n),
        nets: three_nets(&names),
        pl: pl(&p),
        scl: scl(&(0..rows)
            .map(|r| (r * 4, 4, 1, 0, sites))
            .collect::<Vec<_>>()),
    };
    let db = common::load_db(&parts, tweak);
    let ys: Vec<i32> = (0..rows).map(|r| r * 4).collect();
    let orients: Vec<Orient> = (0..rows)
        .map(|r| if r % 2 == 1 { Orient::FS } else { Orient::N })
        .collect();
    turn_rows(db, &ys, &orients, sites, 1, 0)
}

/// `db` with the movable objects of `m` committed at `pos` and `orient`.
fn committed(mut db: Db, m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> Db {
    let mut t = db.begin();
    for i in 0..m.objs.len() {
        if let (sc_place::ObjSrc::Inst(id), true) = (m.objs.src[i], m.objs.movable[i]) {
            t.place(id, pos[i], orient[i], craft_db::PlaceStatus::Placed)
                .unwrap();
        }
    }
    let _ = t.commit("placed");
    db
}

/// Every cell of several rows of `m` starts on a row its rails fit and has its orientation.
fn assert_rails(m: &PlaceModel, pos: &[Point], orient: &[Orient]) {
    for i in 0..m.objs.len() {
        if !m.objs.movable[i] || m.objs.h[i] <= 4 {
            continue;
        }
        let flipped = (pos[i].y / 4) % 2 == 1;
        assert_eq!(pos[i].y % 4, 0, "{}", m.objs.name[i]);
        assert_eq!(
            orient[i],
            if flipped { Orient::FS } else { Orient::N },
            "{}",
            m.objs.name[i]
        );
        match m.objs.fit[i] {
            sc_place::RowFit::Plain => assert!(!flipped, "{}", m.objs.name[i]),
            sc_place::RowFit::Flipped => assert!(flipped, "{}", m.objs.name[i]),
            sc_place::RowFit::Any => {}
            f => panic!("{} has fit {f:?}", m.objs.name[i]),
        }
    }
}

#[test]
fn the_rows_of_a_cell_of_several_rows_come_from_its_supply_rails() {
    use sc_place::RowFit;
    let db = mixed(
        &[
            ("s", 4, 4, 0, 0),
            ("d", 4, 8, 0, 0),
            ("e", 6, 8, 0, 0),
            ("t", 4, 12, 0, 0),
        ],
        4,
        30,
    );
    let (m, _) = model(&db);
    assert_eq!(m.rows.rail, Some(craft_db::library::model::PinUse::Ground));
    assert_eq!(m.objs.fit[obj(&m, "s")], RowFit::Any);
    assert_eq!(m.objs.fit[obj(&m, "d")], RowFit::Plain);
    assert_eq!(m.objs.fit[obj(&m, "e")], RowFit::Flipped);
    assert_eq!(
        m.objs.fit[obj(&m, "t")],
        RowFit::Any,
        "three rows: flipped with its row"
    );
    assert!(RowFit::Plain.allows(Orient::N) && !RowFit::Plain.allows(Orient::FS));
    assert!(RowFit::Flipped.allows(Orient::FS) && !RowFit::Flipped.allows(Orient::N));
    // Power and ground on one edge: a cell of the rows whose rows cannot be read, never a
    // block (a block would stay where it is without a word).
    let both = |lib: &mut craft_db::library::model::Library| {
        common::rails(lib, 4, &|w| w == 6);
        for m in lib.masters.iter_mut().filter(|m| m.size.y == 8) {
            let ground = m.pins.iter().find(|p| p.name == "p2").unwrap().shapes[0];
            let power = m.pins.iter_mut().find(|p| p.name == "p1").unwrap();
            power.shapes.push(ground);
        }
    };
    let (m, _) = model(&mixed_with(
        &[("s", 4, 4, 0, 0), ("d", 4, 8, 0, 0)],
        4,
        30,
        both,
    ));
    assert_eq!(m.objs.fit[obj(&m, "d")], RowFit::Unknown);
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0610");
    assert!(
        e.message.contains("power and ground on one edge"),
        "{}",
        e.message
    );
    // A tall master without supply pins is not a cell of the rows (a Bookshelf macro), and
    // without supply pins on the cells of one row the rail of the rows is not known.
    let (m, _) = model(&design(&tall_design((8, 0))));
    assert_eq!(m.rows.rail, None);
    assert_eq!(m.objs.fit[obj(&m, "m")], RowFit::NotCell);
    assert_eq!(m.objs.fit[obj(&m, "s")], RowFit::Any);
}

#[test]
fn a_cell_of_two_rows_takes_rows_of_its_rail_and_the_cells_before_it_give_way() {
    // Four rows (N, FS, N, FS) of 30 sites, cells in the order of x': the pass in increasing
    // order alone (the fault `lg.one_direction`), which the hand example follows.
    // `a` (one row) at x' = 8 in row 0 is placed first, at 8.
    // `d` (4 by 8, ground at its lower edge) wants (9, 3). Row 1 is nearest but flipped, so it
    // starts on row 0 (dy 3) or row 2 (dy 5). Rows 2 and 3 are empty: x = 9, cost 5^2 = 25.
    // On rows 0 and 1 the wall at x ends row 0 there and `a` gives way to x - 4:
    //   x = 9: 0 + 9 for `d`, (5 - 8)^2 = 9 for `a`: 18
    //   x = 10: 1 + 9, (6 - 8)^2 = 4: 14      x = 11: 4 + 9, 1: 14      x = 12: 9 + 9, 0: 18
    // The first of the two least wins: `d` at (10, 0) and `a` at 6.
    // `b` (one row) wants (13, 4), under `d`: the wall ended its segment at 10 and started one
    // at 14, where it lands (cost 1, against 7^2 left of the wall).
    // `e` (6 by 8, power at its lower edge) wants (14, 9): only row 1 fits it with a row above
    // it (row 3 is the last). In row 1 right of `d` the cell `b` cannot give way (its segment
    // starts at 14), so `e` is at 18: cost 4^2 + 5^2.
    let db = mixed(
        &[
            ("a", 4, 4, 8, 0),
            ("d", 4, 8, 9, 3),
            ("b", 4, 4, 13, 4),
            ("e", 6, 8, 14, 9),
        ],
        4,
        30,
    );
    let (m, _) = model(&db);
    let (pos, orient, stats) = one_direction(&m);
    assert_eq!(at(&m, &pos, "a"), (6, 0));
    assert_eq!(at(&m, &pos, "d"), (10, 0));
    assert_eq!(at(&m, &pos, "b"), (14, 4));
    assert_eq!(at(&m, &pos, "e"), (18, 4));
    assert_eq!(orient[obj(&m, "d")], Orient::N);
    assert_eq!(orient[obj(&m, "e")], Orient::FS);
    assert_eq!(stats.cells, 4);
    assert_legal(&m, &pos, &orient);
    assert_rails(&m, &pos, &orient);
}

#[test]
fn a_cell_of_three_rows_takes_any_row_and_the_orientation_of_its_lower_row() {
    // `t` is 4 by 12 at (5, 5): row 1 (y 4, flipped) is nearest and rows 1 to 3 are free.
    let db = mixed(&[("t", 4, 12, 5, 5), ("s", 4, 4, 5, 4)], 4, 30);
    let (m, _) = model(&db);
    let (pos, orient, _) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "t"), (5, 4));
    assert_eq!(orient[obj(&m, "t")], Orient::FS);
    // `s` has the same x' and the higher index: the wall is placed first and cuts row 1 into
    // [0, 5) and [9, 30). Both sides cost 4^2; the right one is tried first and kept.
    assert_eq!(at(&m, &pos, "s"), (9, 4));
    assert_legal(&m, &pos, &orient);
    assert_rails(&m, &pos, &orient);
}

#[test]
fn every_scope_places_cells_of_several_rows() {
    // A legal start, committed: two rows of cells of one row around `d`, `e` and `t`.
    let mut cells: Vec<(String, i32, i32, i32, i32)> = (0..24)
        .map(|i| (format!("c{i}"), 4, 4, 5 * (i % 6) + 2, 4 * (i / 6)))
        .collect();
    cells.push(("d".to_owned(), 4, 8, 11, 0));
    cells.push(("e".to_owned(), 6, 8, 20, 4));
    cells.push(("t".to_owned(), 4, 12, 3, 4));
    let named: Vec<(&str, i32, i32, i32, i32)> = cells
        .iter()
        .map(|c| (c.0.as_str(), c.1, c.2, c.3, c.4))
        .collect();
    let db = mixed(&named, 4, 40);
    let (m0, _) = model(&db);
    let (pos, orient, stats) = run(&m0, Scope::All);
    assert_eq!(stats.cells, 27);
    assert_legal(&m0, &pos, &orient);
    assert_rails(&m0, &pos, &orient);
    let (m, _) = model(&committed(mixed(&named, 4, 40), &m0, &pos, &orient));
    assert_legal(&m, &m.objs.at, &m.objs.orient);
    let (d, e) = (obj(&m, "d"), obj(&m, "e"));

    // `illegal`: nothing is reported, so nothing moves.
    let (p, _, st) = run(&m, Scope::Illegal);
    assert_eq!((p == m.objs.at, st.cells), (true, 0));
    // `illegal` with `d` moved off its row and onto `e`: both are placed, the others stay.
    let mut start = m.objs.at.clone();
    start[d] = Point {
        x: start[e].x + 1,
        y: start[e].y + 1,
    };
    let (p, o, st) = legalize(&m, &start, Scope::Illegal, &Job::new(None)).unwrap();
    assert_legal(&m, &p, &o);
    assert_rails(&m, &p, &o);
    assert!(st.cells >= 2, "{st:?}");
    // `Only`: `d` alone is placed from a place on other cells, and no other cell moves.
    let mut only = none(&m);
    only[d] = true;
    let mut start = m.objs.at.clone();
    start[d].x += 3;
    start[d].y += 5;
    let (p, o, st) = legalize(&m, &start, Scope::Only(&only), &Job::new(None)).unwrap();
    assert_eq!(st.cells, 1);
    for (i, (now, before)) in p.iter().zip(&m.objs.at).enumerate() {
        assert!(i == d || now == before, "{}", m.objs.name[i]);
    }
    assert_legal(&m, &p, &o);
    assert_rails(&m, &p, &o);
    // The window: `d` and `e` are named and moved onto cells of one row; they take the
    // nearest sites of their rails and the cells under them give way.
    let mut changed = none(&m);
    changed[d] = true;
    changed[e] = true;
    let mut start = m.objs.at.clone();
    start[d].x += 2;
    start[e].x -= 3;
    let w = win(12, 1, 4, 24);
    let (p, o, st) = window_run(&m, &start, &changed, &none(&m), w);
    assert_legal(&m, &p, &o);
    assert_rails(&m, &p, &o);
    assert!(
        st.cells > 2,
        "the cells under the walls are placed too: {st:?}"
    );
    assert!(
        (p[d].x - start[d].x).abs() <= 4 && p[d].y == start[d].y,
        "{:?}",
        p[d]
    );
    same_at_threads(&m, &start, &changed, w);
    // A held cell under a named cell of two rows stays, and the named cell goes beside it.
    let under = (0..m.objs.len())
        .filter(|&i| m.objs.movable[i] && m.objs.h[i] == 4 && m.objs.at[i].y == m.objs.at[d].y)
        .min_by_key(|&i| ((m.objs.at[i].x - m.objs.at[d].x).abs(), i))
        .unwrap();
    let mut held = none(&m);
    held[under] = true;
    let mut one = none(&m);
    one[d] = true;
    let mut from = m.objs.at.clone();
    from[d].x = m.objs.at[under].x;
    let (p, o, _) = window_run(&m, &from, &one, &held, w);
    assert_eq!(p[under], m.objs.at[under]);
    assert_ne!(p[d], from[d]);
    assert_legal(&m, &p, &o);
    assert_rails(&m, &p, &o);
}

#[test]
fn cells_of_several_rows_without_room_are_plc0611() {
    // Two rows of 14 sites hold three cells of 4 by 8, not four (`s` gives the library its
    // cell of one row and is last in the order).
    let db = mixed(
        &[
            ("d0", 4, 8, 0, 0),
            ("d1", 4, 8, 1, 0),
            ("d2", 4, 8, 2, 0),
            ("d3", 4, 8, 2, 0),
            ("s", 4, 4, 3, 4),
        ],
        2,
        14,
    );
    let (m, _) = model(&db);
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0611");
    assert!(
        e.message.contains("`d3` of width 4 and 2 rows"),
        "{}",
        e.message
    );
    // A cell of two rows with power at its lower edge has no row on two rows (N, FS): the
    // flipped row is the last.
    let db = mixed(&[("e", 6, 8, 0, 0), ("s", 4, 4, 0, 0)], 2, 10);
    let (m, _) = model(&db);
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0611");
    assert!(
        e.message.contains("`e` of width 6 and 2 rows"),
        "{}",
        e.message
    );
}

#[test]
fn rails_that_do_not_give_the_rows_are_plc0610_and_a_master_without_rails_stays_plc0602() {
    // Every master has supply rails but the cells of one row, so the rail of the rows is not
    // known and the rows of the cell of two rows cannot be derived.
    let strip = |lib: &mut craft_db::library::model::Library| {
        common::rails(lib, 4, &|_| false);
        for m in lib.masters.iter_mut().filter(|m| m.size.y == 4) {
            for p in &mut m.pins {
                p.use_ = craft_db::library::model::PinUse::Signal;
            }
        }
    };
    let cells = |m_at: (i32, i32)| {
        [
            ("m", 4, 8, m_at.0, m_at.1),
            ("s", 4, 4, 9, 0),
            ("t", 4, 4, 9, 4),
        ]
    };
    let (m, _) = model(&mixed_with(&cells((3, 2)), 2, 30, strip));
    assert_eq!(m.rows.rail, None);
    assert_eq!(m.objs.fit[obj(&m, "m")], sc_place::RowFit::Unknown);
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0610");
    assert!(e.message.contains("`m` is 2 rows tall"), "{}", e.message);
    assert!(
        e.message.contains("do not give the rail of the rows"),
        "{}",
        e.message
    );
    // Legal where it is and not named: it is an obstacle, and its rows are not asked for.
    let (m, _) = model(&mixed_with(&cells((8, 0)), 2, 30, strip));
    let mut only = none(&m);
    only[obj(&m, "s")] = true;
    let (pos, ..) = legalize(&m, &m.objs.at, Scope::Only(&only), &Job::new(None)).unwrap();
    assert_eq!(at(&m, &pos, "m"), (8, 0));
    assert_eq!(at(&m, &pos, "s"), (12, 0));
    // The same master without supply pins is not a cell of the rows: no scope places it.
    let (m, _) = model(&mixed_with(&cells((3, 2)), 2, 30, |_| {}));
    assert_eq!(m.objs.fit[obj(&m, "m")], sc_place::RowFit::NotCell);
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0602");
    assert!(!sc_place::lg::places(&m, obj(&m, "m")) && sc_place::lg::places(&m, obj(&m, "s")));
}

/// `common::rails`, then the master of one row and width `width` gets the supply pin shapes
/// `power` and `ground` (y ranges over the whole width).
fn one_row_rails(
    lib: &mut craft_db::library::model::Library,
    width: i32,
    power: (i32, i32),
    ground: (i32, i32),
) {
    common::rails(lib, 4, &|w| w == 6);
    let mut seen = false;
    for m in lib
        .masters
        .iter_mut()
        .filter(|m| m.size.x == width && m.size.y == 4)
    {
        seen = true;
        for (name, y) in [("p1", power), ("p2", ground)] {
            let pin = m.pins.iter_mut().find(|p| p.name == name).unwrap();
            let mut shape = pin.shapes[0];
            shape.rect =
                craft_core::geom::Rect::new(Point { x: 0, y: y.0 }, Point { x: width, y: y.1 });
            pin.shapes = vec![shape];
        }
    }
    assert!(seen, "no master of one row and width {width}");
}

#[test]
fn a_cell_of_one_row_with_one_supply_on_both_edges_gives_no_vote_for_the_rail_of_the_rows() {
    use craft_db::library::model::PinUse;
    let cells = [
        ("s", 4, 4, 9, 0),
        ("b", 2, 4, 0, 0),
        ("c", 8, 4, 20, 4),
        ("d", 4, 8, 9, 3),
        ("e", 6, 8, 15, 2),
    ];
    // The master of `b` has power over its whole height (a cell that only ends a row) and
    // ground on no edge: it says nothing on the rail of the rows. The other cells of one row
    // have ground at the lower edge, so the cells of two rows are placed on rows of their rail.
    let (m, _) = model(&mixed_with(&cells, 4, 30, |lib| {
        one_row_rails(lib, 2, (0, 4), (1, 3));
    }));
    assert_eq!(m.rows.rail, Some(PinUse::Ground));
    assert_eq!(m.objs.fit[obj(&m, "d")], sc_place::RowFit::Plain);
    assert_eq!(m.objs.fit[obj(&m, "e")], sc_place::RowFit::Flipped);
    let (pos, orient, _) = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap();
    assert_rails(&m, &pos, &orient);
    assert_eq!(at(&m, &pos, "d").1 % 8, 0, "ground at the lower edge");
    assert_eq!(at(&m, &pos, "e").1 % 8, 4, "power at the lower edge");
    // The same with ground on both edges, and with power and ground on each edge.
    for (power, ground) in [((1, 3), (0, 4)), ((0, 4), (0, 4))] {
        let (m, _) = model(&mixed_with(&cells, 4, 30, |lib| {
            one_row_rails(lib, 2, power, ground);
        }));
        assert_eq!(m.rows.rail, Some(PinUse::Ground), "{power:?} {ground:?}");
    }
    // Two masters with one rail on each edge that disagree: no rail, no majority (`s` and `c`
    // have ground at the lower edge, `b` power).
    let (m, _) = model(&mixed_with(&cells, 4, 30, |lib| {
        one_row_rails(lib, 2, (-1, 1), (3, 5));
    }));
    assert_eq!(m.rows.rail, None);
    assert_eq!(m.objs.fit[obj(&m, "d")], sc_place::RowFit::Unknown);
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0610");
    assert!(e.message.contains("`d` is 2 rows tall"), "{}", e.message);
    assert!(
        e.message.contains("do not give the rail of the rows")
            && e.message.contains("2 such cells in all"),
        "{}",
        e.message
    );
    // No cell of one row with one rail on each edge: nothing gives the rail.
    let (m, _) = model(&mixed_with(
        &[("b", 2, 4, 0, 0), ("d", 4, 8, 9, 3)],
        4,
        30,
        |lib| one_row_rails(lib, 2, (0, 4), (1, 3)),
    ));
    assert_eq!(m.rows.rail, None);
    let e = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0610");
    assert!(
        e.message.contains("do not give the rail of the rows"),
        "{}",
        e.message
    );
}

#[test]
fn mixed_heights_are_legal_in_every_scope_and_the_same_on_a_second_run() {
    let config = Config {
        cases: 48,
        ..Config::default()
    };
    let mut runner =
        TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let strategy = (
        prop::collection::vec((1..4i32, -4..70i32, -3..30i32), 4..40),
        prop::collection::vec((0..3usize, -4..70i32, -3..30i32), 1..9),
    );
    let walls = std::cell::Cell::new(0_usize);
    runner
        .run(&strategy, |(singles, talls)| {
            let names: Vec<String> = (0..singles.len())
                .map(|i| format!("c{i}"))
                .chain((0..talls.len()).map(|i| format!("w{i}")))
                .collect();
            let mut cells: Vec<(&str, i32, i32, i32, i32)> = Vec::new();
            for (k, &(w, x, y)) in singles.iter().enumerate() {
                cells.push((names[k].as_str(), 2 * w, 4, x, y));
            }
            for (k, &(kind, x, y)) in talls.iter().enumerate() {
                let (w, h) = [(4, 8), (6, 8), (4, 12)][kind];
                cells.push((names[singles.len() + k].as_str(), w, h, x, y));
            }
            let fail = |e: craft_api::diag::Diagnostic| TestCaseError::fail(format!("{e:?}"));
            let (m, _) = model(&mixed(&cells, 8, 70));
            walls.set(walls.get() + talls.len());
            let (pos, orient, stats) =
                legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).map_err(fail)?;
            prop_assert!(check(&m, &pos, &orient).is_legal());
            prop_assert_eq!(stats.cells as usize, cells.len());
            assert_rails(&m, &pos, &orient);
            let again = legalize(&m, &m.objs.at, Scope::All, &Job::new(None)).map_err(fail)?;
            prop_assert!(again.0 == pos && again.1 == orient);
            let (pi, oi, _) =
                legalize(&m, &m.objs.at, Scope::Illegal, &Job::new(None)).map_err(fail)?;
            prop_assert!(check(&m, &pi, &oi).is_legal());
            // From the legal placement: every third cell picked and moved, cells of several
            // rows among them, with the window and with `Only`.
            let (m2, _) = model(&committed(mixed(&cells, 8, 70), &m, &pos, &orient));
            let mut start = m2.objs.at.clone();
            let mut picked = vec![false; m2.objs.len()];
            for i in (0..m2.objs.len()).filter(|i| m2.objs.movable[*i] && i % 3 == 0) {
                picked[i] = true;
                start[i].x += (i as i32 * 5) % 9 - 4;
                start[i].y += ((i as i32) % 3 - 1) * 4;
            }
            let held = vec![false; m2.objs.len()];
            for scope in [
                Scope::Window {
                    changed: &picked,
                    held: &held,
                    window: win(24, 1, 4, 48),
                },
                Scope::Only(&picked),
            ] {
                let (p, o, _) = legalize(&m2, &start, scope, &Job::new(None)).map_err(fail)?;
                let r = check(&m2, &p, &o);
                prop_assert!(r.is_legal(), "{scope:?}: {r:?}");
                assert_rails(&m2, &p, &o);
            }
            Ok(())
        })
        .unwrap();
    assert!(walls.get() > 100, "{}", walls.get());
}

#[test]
fn a_cell_of_two_rows_on_a_row_of_the_other_rail_is_plc0116() {
    // `d` has ground at its lower edge and starts on row 1 (flipped: power at its lower edge).
    let db = mixed(&[("d", 4, 8, 4, 4), ("s", 4, 4, 0, 0)], 4, 30);
    let (m, _) = model(&db);
    let d = obj(&m, "d");
    let (mut pos, mut orient) = common::start(&m);
    orient[d] = Orient::FS;
    let r = check(&m, &pos, &orient);
    let codes: Vec<&str> = r.violations.iter().map(|v| v.code.as_str()).collect();
    assert_eq!(codes, ["PLC0116"]);
    assert!(
        r.violations[0].first[0].contains("d starts on the row at y 4 (FS)"),
        "{:?}",
        r.violations[0].first
    );
    assert!(sc_place::check::violating_objects(&m, &pos, &orient)[d]);
    // One row up its rails fit.
    pos[d].y = 8;
    orient[d] = Orient::N;
    assert_legal(&m, &pos, &orient);
}

/// A design of `n` cells spread at random over `rows` rows of `sites` sites: every seventh
/// cell is 4 by 8 (ground or, every second of them of width 6, power at its lower edge), the
/// others are one row tall and 2, 4 or 6 wide. A fixed sequence (a linear congruential
/// generator), so the design is the same on every run.
fn spread(n: usize, rows: i32, sites: u32) -> Db {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |below: u32| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 33) % u64::from(below)) as i32
    };
    let names: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
    let cells: Vec<(&str, i32, i32, i32, i32)> = names
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let (w, h) = match i % 14 {
                0 => (4, 8),
                7 => (6, 8),
                _ => (2 + 2 * next(3), 4),
            };
            (name.as_str(), w, h, next(sites), next(rows as u32 * 4))
        })
        .collect();
    mixed(&cells, rows, sites)
}

#[test]
fn a_seventh_of_the_cells_two_rows_tall_stay_near_their_places() {
    // 20 000 cells at 77 % of 100 rows of 1200 sites, 2857 of them two rows tall.
    let (m, _) = model(&spread(20_000, 100, 1200));
    let (pos, orient, stats) = run(&m, Scope::All);
    assert_legal(&m, &pos, &orient);
    assert_rails(&m, &pos, &orient);
    assert_eq!(stats.cells, 20_000);
    // The decreasing order has the lower score by more than the margin and is kept.
    assert!(stats.leftward);
    // The mean movement in row heights: 0.817 for the cells of one row and 1.316 for the
    // cells of two rows (largest 11.8); the bounds leave a fifth.
    let mean = |tall: bool| {
        let d: Vec<f64> = (0..m.objs.len())
            .filter(|&i| m.objs.movable[i] && (m.objs.h[i] > 4) == tall)
            .map(|i| {
                let dx = f64::from(pos[i].x - m.objs.at[i].x);
                let dy = f64::from(pos[i].y - m.objs.at[i].y);
                dx.hypot(dy) / 4.0
            })
            .collect();
        d.iter().sum::<f64>() / d.len() as f64
    };
    let (one, two) = (mean(false), mean(true));
    assert!(
        one < 1.0 && two < 1.6,
        "mean movement {one:.3} rows (one row), {two:.3} rows (two rows), largest {:.1} rows",
        stats.max_disp / 4.0
    );
    // The same bits on a second run.
    let again = run(&m, Scope::All);
    assert!(again.0 == pos && again.1 == orient);
}

/// A placement as a global placement leaves it, on `rows` rows (an even number) of `sites`
/// sites: each pair of rows is filled from the left with columns, a cell of 4 by 8 (`tall` in
/// a hundred columns) or 6 sites of cells of one row in each row (widths 2, 4 and 6), with 0 to
/// `gap` free sites before a column; then every cell is moved by up to `jitter` sites in x and
/// 2 units in y, so the cells overlap. A fixed sequence (a linear congruential generator).
fn crowded(rows: i32, sites: i32, tall: u32, gap: u32, jitter: u32) -> Db {
    crowded_with(rows, sites, tall, gap, jitter, |x, _| x)
}

/// [`crowded`] with the x of every cell taken through `warp(x, y)` before it is moved, which
/// makes a part of the rows over-full.
fn crowded_with(
    rows: i32,
    sites: i32,
    tall: u32,
    gap: u32,
    jitter: u32,
    warp: impl Fn(i32, i32) -> i32,
) -> Db {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |below: u32| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((state >> 33) % u64::from(below)) as i32
    };
    let mut cells: Vec<(String, i32, i32, i32, i32)> = Vec::new();
    for pair in 0..rows / 2 {
        let y = pair * 8;
        let mut x = 0;
        loop {
            x += next(gap + 1);
            if x + 6 > sites {
                break;
            }
            if next(100) < tall as i32 {
                cells.push((String::new(), 4, 8, x, y));
                x += 4;
            } else {
                for row in 0..2 {
                    let mut at = x;
                    for w in [[6, 0, 0], [4, 2, 0], [2, 4, 0], [2, 2, 2]][next(4) as usize] {
                        if w > 0 {
                            cells.push((String::new(), w, 4, at, y + 4 * row));
                            at += w;
                        }
                    }
                }
                x += 6;
            }
        }
    }
    let spread = 2 * jitter + 1;
    for (i, c) in cells.iter_mut().enumerate() {
        c.0 = format!("c{i}");
        c.3 = (warp(c.3, c.4) + next(spread) - jitter as i32).clamp(0, sites - c.1);
        c.4 = (c.4 + next(5) - 2).clamp(0, rows * 4 - c.2);
    }
    let named: Vec<(&str, i32, i32, i32, i32)> = cells
        .iter()
        .map(|c| (c.0.as_str(), c.1, c.2, c.3, c.4))
        .collect();
    mixed(&named, rows, sites as u32)
}

/// The movement of the cells of one row (`tall` false) or of two rows, in sites: the mean and
/// the number of cells that moved more than 16 and more than 100 sites.
fn movement(m: &PlaceModel, pos: &[Point], tall: bool) -> (f64, usize, usize) {
    let d: Vec<f64> = (0..m.objs.len())
        .filter(|&i| m.objs.movable[i] && (m.objs.h[i] > 4) == tall)
        .map(|i| f64::from(pos[i].x - m.objs.at[i].x).hypot(f64::from(pos[i].y - m.objs.at[i].y)))
        .collect();
    (
        d.iter().sum::<f64>() / d.len() as f64,
        d.iter().filter(|&&v| v > 16.0).count(),
        d.iter().filter(|&&v| v > 100.0).count(),
    )
}

/// `Scope::All` with one pass in increasing order of x only (the fault `lg.one_direction`).
fn one_direction(m: &PlaceModel) -> (Vec<Point>, Vec<Orient>, sc_place::LgStats) {
    let _armed = sc_place::lg::hooks::arm_one_direction();
    run(m, Scope::All)
}

#[test]
fn the_pass_runs_in_both_orders_of_x_and_the_better_result_is_kept() {
    // One row of 20 sites with a fixed block at 8 to 12: the segments [0, 8) and [12, 20).
    // Increasing order: `a` (x' = 9) goes right of the block to 12 (3^2, against 5^2 at 4). `b`
    // (10) beside it pushes nothing (the segment starts at 12) and lands at 16: 6^2 = 36, the
    // same as 4 left of the block; the right side is tried first and kept. `c` (11) finds the
    // right segment full and goes to 4. Movements 3, 6 and 7.
    // Decreasing order: `c` goes to 12 (1^2, against 7^2 at 4). `b` beside it on the left has
    // no room there; in the left segment it is at 4 (6^2 = 36). In the right segment `c` gives
    // way to 16 and `b` takes 12: (16 - 11)^2 - 1 + 2^2 = 28, which wins. `a` finds the right
    // segment full and goes to 4. Movements 5, 2 and 5.
    // The score (100 row heights of 4, plus the largest movement, times the sum): 407 times 16
    // against 405 times 12, so the decreasing order is kept.
    let p = parts(
        &[("a", 4, 9, 0), ("b", 4, 10, 0), ("c", 4, 11, 0)],
        &[("fx", 4, 4, 8, 0)],
        &[(0, 20)],
    );
    let (m, _) = model(&design(&p));
    let (pos, orient, stats) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (4, 0));
    assert_eq!(at(&m, &pos, "b"), (12, 0));
    assert_eq!(at(&m, &pos, "c"), (16, 0));
    assert!(stats.leftward);
    assert_legal(&m, &pos, &orient);
    let (pos, _, stats) = one_direction(&m);
    assert_eq!(at(&m, &pos, "a"), (12, 0));
    assert_eq!(at(&m, &pos, "b"), (16, 0));
    assert_eq!(at(&m, &pos, "c"), (4, 0));
    assert!(!stats.leftward);
    // The same cells mirrored in x: the increasing order is the better one and is kept.
    let p = parts(
        &[("a", 4, 5, 0), ("b", 4, 6, 0), ("c", 4, 7, 0)],
        &[("fx", 4, 4, 8, 0)],
        &[(0, 20)],
    );
    let (m, _) = model(&design(&p));
    let (pos, _, stats) = run(&m, Scope::All);
    assert_eq!(at(&m, &pos, "a"), (0, 0));
    assert_eq!(at(&m, &pos, "b"), (4, 0));
    assert_eq!(at(&m, &pos, "c"), (12, 0));
    assert!(!stats.leftward);
    assert_eq!(one_direction(&m).0, pos);
}

#[test]
fn an_over_full_block_is_emptied_towards_the_free_room() {
    // 60 rows of 1200 sites, 83 % full. In the lower 40 rows the cells are moved together in
    // x: the left quarter of the cells is spread over 45 % of the row and the rest is pressed
    // into the next 52 %, which is 1.19 times full there, with 3 % free at the right edge; the
    // upper 20 rows stay even. The free room is on the left of the block.
    let (rows, sites) = (60, 1200);
    let press = |x: i32, y: i32| {
        if y >= 40 * 4 {
            return x;
        }
        let (cut, to, end) = (sites * 25 / 100, sites * 45 / 100, sites * 97 / 100);
        if x < cut {
            x * to / cut
        } else {
            to + (x - cut) * (end - to) / (sites - cut)
        }
    };
    let mirrored = |x: i32, y: i32| sites - press(sites - x, y);
    // `tall` in a hundred columns are cells of two rows: 60 (half of the cell area, 13 760
    // cells, 3685 of two rows) and 0 (20 657 cells of one row).
    for tall in [60, 0] {
        // The block at the right edge. One pass in increasing order throws its last cells
        // back across the block: the largest movement is 715.5 sites (329 cells of one row
        // and 134 of two rows over 100 sites, mean 37.5 and 40.9) with cells of two rows, and
        // 157.5 sites (18 cells over 100, mean 20.3) without.
        let (m, _) = model(&crowded_with(rows, sites, tall, 2, 3, press));
        let (pos, _, stats) = one_direction(&m);
        let far = movement(&m, &pos, false).2 + movement(&m, &pos, true).2;
        if tall > 0 {
            assert!(stats.max_disp > 600.0 && far > 400, "{stats:?} {far}");
        } else {
            assert!(stats.max_disp > 140.0 && far == 18, "{stats:?} {far}");
        }
        // Both orders: the decreasing one is kept, and no cell moves 100 sites. The largest
        // movement is 72.8 sites (mean 24.5 and 25.1) and 72.0 sites (mean 21.1).
        let (pos, orient, stats) = run(&m, Scope::All);
        assert_legal(&m, &pos, &orient);
        assert_rails(&m, &pos, &orient);
        let (one, two) = (movement(&m, &pos, false), movement(&m, &pos, true));
        assert!(stats.leftward && stats.max_disp < 80.0, "{stats:?}");
        assert!(one.0 < 26.0 && one.2 == 0 && two.2 == 0, "{one:?} {two:?}");
        assert!(tall == 0 || two.0 < 27.0, "{two:?}");
        // The same at 1, 8 and 16 threads.
        for t in [1, 8, 16] {
            let r = craft_kernel::run_at(t, || run(&m, Scope::All)).unwrap();
            assert!(r.0 == pos && r.1 == orient && r.2 == stats, "{t} threads");
        }

        // The same rows mirrored in x, the free room on the right: the increasing order is
        // kept, with the largest movement 72.7 and 71.1 sites.
        let (m, _) = model(&crowded_with(rows, sites, tall, 2, 3, mirrored));
        let (pos, orient, stats) = run(&m, Scope::All);
        assert_legal(&m, &pos, &orient);
        assert!(!stats.leftward && stats.max_disp < 80.0, "{stats:?}");
        assert_eq!(one_direction(&m).0, pos);
    }
    // Even rows: the increasing order is kept.
    let (m, _) = model(&crowded(rows, sites, 60, 2, 3));
    let (pos, _, stats) = run(&m, Scope::All);
    assert!(!stats.leftward && stats.max_disp < 16.0, "{stats:?}");
    assert_eq!(one_direction(&m).0, pos);
}
