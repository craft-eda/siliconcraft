//! Detailed placement: hand cases with exact gains, conflicts between moves, multi-row
//! objects, errors, a property test against the checker and thread invariance.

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
use craft_db::{Db, PlaceStatus};
use craft_kernel::{Job, Rng, TaskKey, run_at};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use sc_place::knobs::DpKnobs;
use sc_place::{
    DpStats, ObjSrc, PlaceModel, Scope, WEIGHT_ONE, check, detailed, detailed_weighted, hpwl,
    hpwl_per_net, legalize,
};

/// A movable cell: name, width, x, y. Height is 4.
type Cell<'a> = (&'a str, i32, i32, i32);
/// A fixed object: name, width, height, x, y.
type Fixed<'a> = (&'a str, i32, i32, i32, i32);

/// A design with `cells`, `fixed` objects, `nets` (names, pins at the node centres) and rows
/// `(y, sites)` of 4 by 1 sites.
fn parts(cells: &[Cell], fixed: &[Fixed], nets: &[&[&str]], rows: &[(i32, u32)]) -> Parts {
    let mut n: Vec<(&str, i32, i32, bool)> = cells.iter().map(|c| (c.0, c.1, 4, false)).collect();
    n.extend(fixed.iter().map(|f| (f.0, f.1, f.2, true)));
    let mut p: Vec<(&str, i32, i32, bool)> = cells.iter().map(|c| (c.0, c.2, c.3, false)).collect();
    p.extend(fixed.iter().map(|f| (f.0, f.3, f.4, true)));
    let pins: Vec<Vec<(&str, f64, f64)>> = nets
        .iter()
        .map(|net| net.iter().map(|&n| (n, 0.0, 0.0)).collect())
        .collect();
    let refs: Vec<&[(&str, f64, f64)]> = pins.iter().map(Vec::as_slice).collect();
    Parts {
        nodes: nodes(&n),
        nets: nets_text(&refs),
        pl: pl(&p),
        scl: scl(&rows
            .iter()
            .map(|&(y, k)| (y, 4, 1, 0, k))
            .collect::<Vec<_>>()),
    }
}

fn knobs(f: impl FnOnce(&mut DpKnobs)) -> DpKnobs {
    let mut k = DpKnobs {
        max_displacement_x: 0,
        max_displacement_y: 0,
        ..DpKnobs::default()
    };
    f(&mut k);
    k
}

fn run(m: &PlaceModel, k: &DpKnobs) -> (Vec<Point>, Vec<Orient>, DpStats) {
    detailed(m, &m.objs.at, k, &Job::new(None)).unwrap_or_else(|e| panic!("{e:?}"))
}

fn at(m: &PlaceModel, pos: &[Point], name: &str) -> (i32, i32) {
    let p = pos[obj(m, name)];
    (p.x, p.y)
}

fn wire(m: &PlaceModel, pos: &[Point], orient: &[Orient]) -> i64 {
    hpwl(m, pos, orient).twice_dbu
}

/// Twice the weighted length: every net times its weight in units of `WEIGHT_ONE`.
fn weighted(m: &PlaceModel, pos: &[Point], orient: &[Orient], w: &[u32]) -> i128 {
    hpwl_per_net(m, pos, orient)
        .iter()
        .zip(w)
        .map(|(&l, &w)| i128::from(l) * i128::from(w))
        .sum()
}

fn run_weighted(m: &PlaceModel, k: &DpKnobs, w: &[u32]) -> (Vec<Point>, Vec<Orient>, DpStats) {
    detailed_weighted(m, &m.objs.at, k, Some(w), &Job::new(None))
        .unwrap_or_else(|e| panic!("{e:?}"))
}

fn assert_legal(m: &PlaceModel, pos: &[Point], orient: &[Orient]) {
    let r = check(m, pos, orient);
    assert!(r.is_legal(), "{r:?}");
}

#[test]
fn swap_hand_case_improves() {
    // One row of 30 sites. a (x 2), c (x 14) and b (x 26) are 2 wide, 4 high. T1 and T2 are
    // fixed 2 by 4 above the rows; a is on net n0 with T1 (centre x 28) and b is on n1 with T2
    // (centre x 2), so each sits at the other's place. c is on n2 with T3 at its own x.
    // Centres: a (3, 2), b (27, 2), c (15, 2); T1 (28, 42), T2 (2, 42), T3 (15, 42).
    //   before: n0 = 25 + 40, n1 = 25 + 40, n2 = 0 + 40, total 170.
    // a's optimal region is the point (28, 42) (the median of one bounding box), so a goes to
    // x 27 in the slot of b, which is [16, 30): centre 28. b goes into the slot of a, [0, 14),
    // at the old x of a, 2: centre 3.
    //   after: n0 = 0 + 40, n1 = 1 + 40, n2 = 40, total 121; gain 49.
    // b proposes the mirror swap (b to x 1, a to x 26) with the same gain; the lower object
    // wins the tie, so a's proposal is the one that commits.
    let p = parts(
        &[("a", 2, 2, 0), ("c", 2, 14, 0), ("b", 2, 26, 0)],
        &[
            ("T1", 2, 4, 27, 40),
            ("T2", 2, 4, 1, 40),
            ("T3", 2, 4, 14, 40),
        ],
        &[&["a", "T1"], &["b", "T2"], &["c", "T3"]],
        &[(0, 30)],
    );
    let (m, _) = model(&design(&p));
    let before = wire(&m, &m.objs.at, &m.objs.orient);
    assert_eq!(before, 2 * 170);
    let k = knobs(|k| {
        k.ism = false;
        k.reorder = false;
        k.rounds = 1;
    });
    let (pos, orient, stats) = run(&m, &k);
    assert_eq!(at(&m, &pos, "a"), (27, 0));
    assert_eq!(at(&m, &pos, "b"), (2, 0));
    assert_eq!(at(&m, &pos, "c"), (14, 0));
    assert_eq!(wire(&m, &pos, &orient), 2 * 121);
    assert_eq!(stats.gain_dbu, 49.0);
    assert_eq!(stats.moves, 2);
    assert_eq!(stats.rounds, 1);
    assert_eq!(stats.round_hpwl_dbu, [121.0]);
    assert_legal(&m, &pos, &orient);
}

/// One row of 40 sites; cell a (2 wide) on two nets to terminals over x 15 (`c1`, `c2`, listed
/// first) and three nets to terminals over x 28 (`n1` to `n3`). The terminals sit in rows of
/// their own above, so only x changes with a move of a. Pins are at the node centres.
fn tug_parts(a_x: i32) -> Parts {
    parts(
        &[("a", 2, a_x, 0)],
        &[
            ("C1", 2, 4, 14, 40),
            ("C2", 2, 4, 14, 50),
            ("N1", 2, 4, 27, 40),
            ("N2", 2, 4, 27, 50),
            ("N3", 2, 4, 27, 60),
        ],
        &[
            &["a", "C1"],
            &["a", "C2"],
            &["a", "N1"],
            &["a", "N2"],
            &["a", "N3"],
        ],
        &[(0, 40)],
    )
}

#[test]
fn a_critical_net_pulls_its_cell_even_when_the_wire_grows() {
    // a at x 27 (centre 28). Unweighted the median of the box ends (15 four times, 28 six
    // times) is 28: a stays, any move makes the wire longer. With c1 and c2 at weight 2 the
    // weighted median is 15 (8 of 14 at 15): a moves to x 14 (centre 15), c1 and c2 get 13
    // shorter each and n1 to n3 13 longer each, so the wire grows by 13 while the weighted
    // length falls by 2 * 2 * 13 - 3 * 13 = 13. The pass is kept: the rollback reads the
    // weighted length (with the plain length it would take the move back).
    let (m, _) = model(&design(&tug_parts(27)));
    let per = hpwl_per_net(&m, &m.objs.at, &m.objs.orient);
    // The nets are in the order of the file: c1 and c2 are 26 + 40 (doubled 2 * (13 + 2 * 20)).
    assert_eq!(per[0], 2 * (13 + 40));
    assert_eq!(per[2], 2 * 40);
    let k = knobs(|_| {});
    let (pos, _, stats) = run(&m, &k);
    assert_eq!(at(&m, &pos, "a"), (27, 0), "unweighted, a stays");
    assert_eq!(stats.moves, 0);
    let w = [
        2 * WEIGHT_ONE,
        2 * WEIGHT_ONE,
        WEIGHT_ONE,
        WEIGHT_ONE,
        WEIGHT_ONE,
    ];
    let (pos, orient, stats) = run_weighted(&m, &k, &w);
    assert_eq!(at(&m, &pos, "a"), (14, 0));
    assert_eq!(stats.gain_dbu, -13.0);
    assert_eq!(stats.weighted_gain_dbu, 13.0);
    assert_eq!(stats.committed_gain_dbu, 13.0);
    assert_eq!(
        weighted(&m, &m.objs.at, &m.objs.orient, &w) - weighted(&m, &pos, &orient, &w),
        i128::from(2 * 13 * WEIGHT_ONE)
    );
    // 266 before (53 + 63 + 40 + 50 + 60), 279 after (40 + 50 + 53 + 63 + 73).
    assert_eq!(*stats.round_hpwl_dbu.last().unwrap(), 279.0);
    assert_legal(&m, &pos, &orient);
}

#[test]
fn a_critical_net_keeps_its_cell_where_the_wire_would_pull_it_away() {
    // a at x 14 (centre 15). Unweighted the region is 28: a moves to x 27 and the wire gets 13
    // shorter (c1, c2 13 longer, n1 to n3 13 shorter). With c1 and c2 at weight 2 every place
    // between 15 and 28 has the weighted length of 15 or more, so a stays.
    let (m, _) = model(&design(&tug_parts(14)));
    let k = knobs(|_| {});
    let (pos, _, stats) = run(&m, &k);
    assert_eq!(at(&m, &pos, "a"), (27, 0), "unweighted, a follows the wire");
    assert_eq!(stats.gain_dbu, 13.0);
    let w = [
        2 * WEIGHT_ONE,
        2 * WEIGHT_ONE,
        WEIGHT_ONE,
        WEIGHT_ONE,
        WEIGHT_ONE,
    ];
    let (pos, _, stats) = run_weighted(&m, &k, &w);
    assert_eq!(at(&m, &pos, "a"), (14, 0), "weighted, a stays");
    assert_eq!(stats.moves, 0);
}

#[test]
fn swap_into_a_slot_that_is_too_small_does_not_happen() {
    // The row is full: a (4 wide) at 0, l at 4, b at 6, r at 8, all others 2 wide. a is on a
    // net with T1 far to the right and b with T2 at the left end, so a and b want each other's
    // place. The slot of b is 2 wide, so a does not fit; no cell has room to shift. l and r
    // swap with no change of length. Nothing moves. (Local re-ordering is off: it could
    // permute a, l and b, which have different widths, and would gain; matching is off for the
    // same reason: l, b and r have one width and would be matched to each other's places.)
    let p = parts(
        &[
            ("a", 4, 0, 0),
            ("l", 2, 4, 0),
            ("b", 2, 6, 0),
            ("r", 2, 8, 0),
        ],
        &[("T1", 4, 4, 28, 40), ("T2", 4, 4, 0, 40)],
        &[&["a", "T1"], &["b", "T2"], &["l", "r"]],
        &[(0, 10)],
    );
    let (m, _) = model(&design(&p));
    let (pos, orient, stats) = run(
        &m,
        &knobs(|k| {
            k.reorder = false;
            k.ism = false;
        }),
    );
    assert_eq!(pos, m.objs.at);
    assert_eq!(stats.moves, 0);
    assert_legal(&m, &pos, &orient);
}

#[test]
fn reorder_three_cells_best_order() {
    // a, b, c are 2 wide at x 10, 12, 14 (centres 11, 13, 15). a is on a net with TR at centre
    // x 61, c with TL at centre x 1, b with TM at centre x 13; the pins are at the centres and
    // y is the same for all, so only x counts.
    //   (a, b, c): 50 + 0 + 14 = 64
    //   (c, b, a): a at 14 (46), b at 12 (0), c at 10 (10) = 56, gain 8
    //   (c, a, b): a at 12 (48), b at 14 (2), c at 10 (10) = 60, gain 4
    //   (b, c, a): a at 14 (46), b at 10 (2), c at 12 (12) = 60, gain 4
    // The group has no free space, so the cells stay abutted in every order. Global swap is off.
    let p = parts(
        &[("a", 2, 10, 0), ("b", 2, 12, 0), ("c", 2, 14, 0)],
        &[
            ("TR", 2, 4, 60, 40),
            ("TL", 2, 4, 0, 40),
            ("TM", 2, 4, 12, 40),
        ],
        &[&["a", "TR"], &["c", "TL"], &["b", "TM"]],
        &[(0, 40)],
    );
    let (m, _) = model(&design(&p));
    let k = knobs(|k| {
        k.swap = false;
        k.rounds = 1;
    });
    let (pos, orient, stats) = run(&m, &k);
    assert_eq!(at(&m, &pos, "c"), (10, 0));
    assert_eq!(at(&m, &pos, "b"), (12, 0));
    assert_eq!(at(&m, &pos, "a"), (14, 0));
    assert_eq!(stats.gain_dbu, 8.0);
    assert_eq!(stats.moves, 2);
    assert_legal(&m, &pos, &orient);
}

#[test]
fn reorder_spreads_the_cells_over_the_free_space_of_the_group() {
    // The group is [10, 20): a, b, c of widths 2, 2, 2 at x 10, 12, 18, so 4 free sites. Any
    // new order keeps the left end of the first cell and the right end of the last and spaces
    // the cells evenly in between: with k = 3 the free space is cut into 2 gaps of 2, so the
    // order (c, b, a) puts c at 10, b at 14 and a at 18. a is pulled right, c left.
    let p = parts(
        &[("a", 2, 10, 0), ("b", 2, 12, 0), ("c", 2, 18, 0)],
        &[("TR", 2, 4, 60, 40), ("TL", 2, 4, 0, 40)],
        &[&["a", "TR"], &["c", "TL"], &["b"]],
        &[(0, 40)],
    );
    let (m, _) = model(&design(&p));
    let k = knobs(|k| {
        k.swap = false;
        k.ism = false;
        k.rounds = 1;
    });
    let (pos, orient, stats) = run(&m, &k);
    // Before: a at centre 11 against 61 (50) and c at 19 against 1 (18), 68 in all. After: a at
    // 18 (centre 19, 42) and c at 10 (centre 11, 10), 52: a gain of 16. b has one pin on its
    // net, which has no length.
    assert_eq!(at(&m, &pos, "c"), (10, 0));
    assert_eq!(at(&m, &pos, "b"), (14, 0));
    assert_eq!(at(&m, &pos, "a"), (18, 0));
    assert_eq!(stats.gain_dbu, 16.0);
    assert_legal(&m, &pos, &orient);
}

#[test]
fn no_move_without_gain() {
    // Each cell is right below its terminal: nothing improves.
    let p = parts(
        &[("a", 2, 4, 0), ("b", 2, 20, 0)],
        &[("T1", 2, 4, 4, 40), ("T2", 2, 4, 20, 40)],
        &[&["a", "T1"], &["b", "T2"]],
        &[(0, 30)],
    );
    let (m, _) = model(&design(&p));
    let (pos, orient, stats) = run(&m, &DpKnobs::default());
    assert_eq!(pos, m.objs.at);
    assert_eq!(orient, m.objs.orient);
    assert_eq!(stats.moves, 0);
    assert_eq!(stats.gain_dbu, 0.0);
    assert_eq!(stats.rounds, 1);
}

#[test]
fn two_moves_sharing_net_do_not_both_win() {
    // a (x 0) and b (x 20) are the two pins of one net, centres 1 and 21: length 20. a proposes
    // to move next to b (x 18, length 2, gain 18) and b proposes to move next to a (x 2, gain
    // 18). The two moves have disjoint sites and objects but share the net, so one wins and
    // the length is 2. Both applied it would be 16 (a at 18 and b at 2 have crossed): the
    // gain of the second is not 18 once the first is made, which is why a net is a resource.
    let p = parts(
        &[("a", 2, 0, 0), ("b", 2, 20, 0)],
        &[],
        &[&["a", "b"]],
        &[(0, 40)],
    );
    let (m, _) = model(&design(&p));
    let k = knobs(|k| {
        k.reorder = false;
        k.rounds = 1;
    });
    let (pos, orient, stats) = run(&m, &k);
    assert_eq!(wire(&m, &m.objs.at, &m.objs.orient), 40);
    assert_eq!(wire(&m, &pos, &orient), 4);
    assert_eq!(stats.gain_dbu, 18.0);
    assert_eq!(stats.moves, 1);
    // The lower object wins the tie on the gain.
    assert_eq!(at(&m, &pos, "a"), (18, 0));
    assert_eq!(at(&m, &pos, "b"), (20, 0));
    assert_legal(&m, &pos, &orient);
    // More rounds find nothing more.
    let (pos2, _, stats2) = run(&m, &knobs(|k| k.reorder = false));
    assert_eq!(pos2, pos);
    assert_eq!(stats2.moves, 1);
}

#[test]
fn multi_row_objects_stay() {
    // Rows at y 0 and 4, 20 sites each. t is a movable object 2 wide and 8 high at (4, 0): two
    // rows tall and legal. It is pulled to T (x 60) and must not move. c (x 10) is pulled to
    // x 4 by T2 but t is in the way. c goes to row 4, which is nearer to T2. There x 2 (left of
    // t) and x 6 (right of t) gain the same, and x 6 is nearer to where c was.
    let mut p = parts(
        &[("c", 2, 10, 0)],
        &[("T", 2, 4, 60, 40), ("T2", 2, 4, 4, 40)],
        &[&["c", "T2"], &["t", "T"]],
        &[(0, 20), (4, 20)],
    );
    p.nodes = nodes(&[
        ("c", 2, 4, false),
        ("t", 2, 8, false),
        ("T", 2, 4, true),
        ("T2", 2, 4, true),
    ]);
    p.pl = pl(&[
        ("c", 10, 0, false),
        ("t", 4, 0, false),
        ("T", 60, 40, true),
        ("T2", 4, 40, true),
    ]);
    let (m, _) = model(&design(&p));
    assert!(m.objs.multi_row[obj(&m, "t")]);
    assert_legal(&m, &m.objs.at, &m.objs.orient);
    let (pos, orient, stats) = run(&m, &DpKnobs::default());
    assert_eq!(at(&m, &pos, "t"), (4, 0));
    assert_eq!(at(&m, &pos, "c"), (6, 4));
    assert!(stats.moves >= 1);
    assert_legal(&m, &pos, &orient);
}

#[test]
fn illegal_input_is_plc0701() {
    // a and b overlap.
    let p = parts(
        &[("a", 4, 0, 0), ("b", 4, 2, 0)],
        &[],
        &[&["a", "b"]],
        &[(0, 20)],
    );
    let (m, _) = model(&design(&p));
    let e = detailed(&m, &m.objs.at, &DpKnobs::default(), &Job::new(None)).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0701");
    assert!(e.message.contains("overlap 1"), "{}", e.message);
    assert!(e.message.contains("(first: a and b)"), "{}", e.message);
    assert!(e.message.contains("place.legalize"), "{}", e.message);
}

#[test]
fn knobs_out_of_range_are_plc0703() {
    let p = parts(&[("a", 2, 0, 0)], &[], &[&["a"]], &[(0, 20)]);
    let (m, _) = model(&design(&p));
    let cases: [(&str, DpKnobs); 9] = [
        ("place.dp.rounds` is -1", knobs(|k| k.rounds = -1)),
        (
            "place.dp.min_gain` is NaN",
            knobs(|k| k.min_gain = f64::NAN),
        ),
        ("place.dp.min_gain` is 1.5", knobs(|k| k.min_gain = 1.5)),
        ("place.dp.candidates` is 0", knobs(|k| k.candidates = 0)),
        (
            "place.dp.net_degree_max` is 1",
            knobs(|k| k.net_degree_max = 1),
        ),
        ("place.dp.window` is 5", knobs(|k| k.window = 5)),
        ("place.dp.ism_size` is 1", knobs(|k| k.ism_size = 1)),
        ("place.dp.ism_size` is 1025", knobs(|k| k.ism_size = 1025)),
        ("place.dp.ism_window` is 0", knobs(|k| k.ism_window = 0)),
    ];
    for (want, k) in cases {
        let e = detailed(&m, &m.objs.at, &k, &Job::new(None)).unwrap_err();
        assert_eq!(e.code().as_str(), "PLC0703");
        assert!(e.message.contains(want), "{} vs {want}", e.message);
    }
}

#[test]
fn work_is_charged_once_per_round() {
    let p = parts(
        &[("a", 2, 0, 0), ("b", 2, 20, 0)],
        &[],
        &[&["a", "b"]],
        &[(0, 40)],
    );
    let (m, _) = model(&design(&p));
    let k = knobs(|k| {
        k.reorder = false;
        k.rounds = 1;
    });
    let job = Job::new(None);
    detailed(&m, &m.objs.at, &k, &job).unwrap();
    let done = job.progress().done;
    // Two cells, and each evaluated its gaps, its own slot and the other cell.
    assert!(done >= 4, "{done}");
    // A budget below that is refused with KRN0002 after the one charge of the round.
    let job = Job::new(Some(1));
    let e = detailed(&m, &m.objs.at, &k, &job).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0002");
    assert_eq!(job.progress().done, done);
    // A cancelled job stops before any work.
    let job = Job::new(None);
    job.cancel();
    let e = detailed(&m, &m.objs.at, &k, &job).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0003");
}

/// A random design, as numbers.
#[derive(Debug)]
struct Spec {
    pitch: i32,
    x0: i32,
    sites: u32,
    first_fs: bool,
    /// `(width / 2, tall, x, row)` of each fixed block.
    blocks: Vec<(i32, bool, i32, i32)>,
    /// `(width / 2, x, y)` of each movable cell.
    cells: Vec<(i32, i32, i32)>,
    tall: Option<(bool, i32)>,
    /// Each net: pins as indices into cells then blocks, with an offset in x and y.
    nets: Vec<Vec<(usize, i32, i32)>>,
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
                prop::collection::vec((1..4i32, -5..90i32, -3..20i32), 2..24),
                prop::collection::vec(
                    prop::collection::vec((0..30usize, -1..2i32, -1..2i32), 2..5),
                    1..14,
                ),
            )
                .prop_map(move |(blocks, cells, nets)| Spec {
                    pitch,
                    x0: x0 * 2 + 1,
                    sites,
                    first_fs,
                    blocks,
                    cells,
                    tall,
                    nets,
                })
        })
}

/// The design of a spec, before legalisation.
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
    let all: Vec<String> = n.iter().map(|t| t.0.to_owned()).collect();
    let net_pins: Vec<Vec<(&str, f64, f64)>> = sp
        .nets
        .iter()
        .map(|net| {
            net.iter()
                .map(|&(i, ox, oy)| (all[i % all.len()].as_str(), f64::from(ox), f64::from(oy)))
                .collect()
        })
        .collect();
    let refs: Vec<&[(&str, f64, f64)]> = net_pins.iter().map(Vec::as_slice).collect();
    let parts = Parts {
        nodes: nodes(&n),
        nets: nets_text(&refs),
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
    let mut db = design(&parts);
    let mut t = db.begin();
    for (i, &o) in orients.iter().enumerate() {
        t.delete_row(craft_core::id::RowId::new(u32::try_from(i).unwrap()))
            .unwrap();
        t.add_row(
            &format!("r{i}"),
            "core",
            Point {
                x: sp.x0,
                y: i32::try_from(i).unwrap() * 4,
            },
            o,
            sp.sites,
            Point { x: sp.pitch, y: 0 },
        );
    }
    let _ = t.commit("rows");
    db
}

/// Commits a placement of `m` to `db`.
fn commit(db: &mut Db, m: &PlaceModel, pos: &[Point], orient: &[Orient]) {
    let mut t = db.begin();
    for (i, src) in m.objs.src.iter().enumerate() {
        if let (ObjSrc::Inst(id), true) = (src, m.objs.movable[i]) {
            t.place(*id, pos[i], orient[i], PlaceStatus::Placed)
                .unwrap();
        }
    }
    let _ = t.commit("legal");
}

#[test]
fn result_stays_legal() {
    let config = Config {
        cases: 64,
        ..Config::default()
    };
    let mut runner =
        TestRunner::new_with_rng(config, TestRng::deterministic_rng(RngAlgorithm::ChaCha));
    let improved = std::cell::Cell::new(0_u32);
    let tall_seen = std::cell::Cell::new(0_u32);
    let weighted_moved = std::cell::Cell::new(0_u32);
    runner
        .run(&random_spec(), |sp| {
            let mut db = build(&sp);
            let (m0, _) = model(&db);
            let Ok((pos, orient, _)) = legalize(&m0, &m0.objs.at, Scope::All, &Job::new(None))
            else {
                return Err(TestCaseError::reject("cannot be legalised"));
            };
            commit(&mut db, &m0, &pos, &orient);
            let (m, _) = model(&db);
            prop_assert!(check(&m, &m.objs.at, &m.objs.orient).is_legal());
            tall_seen.set(tall_seen.get() + u32::from(sp.tall.is_some()));
            let before = wire(&m, &m.objs.at, &m.objs.orient);
            // The window takes every size from 2 to 4 over the cases.
            let k = knobs(|k| {
                k.rounds = 4;
                k.window = 2 + (sp.cells.len() % 3) as i64;
            });
            let (p2, o2, stats) = detailed(&m, &m.objs.at, &k, &Job::new(None))
                .map_err(|e| TestCaseError::fail(format!("{e:?}")))?;
            let r = check(&m, &p2, &o2);
            prop_assert!(r.is_legal(), "{r:?}");
            let after = wire(&m, &p2, &o2);
            prop_assert!(after <= before, "{after} > {before}");
            // Committed proposals share no net, so the sum of their gains is the difference of
            // the lengths (no net is left out here).
            let diff = (before - after) as f64 / 2.0;
            prop_assert!(stats.committed_gain_dbu.to_bits() == diff.to_bits());
            prop_assert!(stats.gain_dbu.to_bits() == diff.to_bits());
            // Tall objects and fixed objects did not move.
            #[allow(clippy::needless_range_loop, reason = "three arrays share the index")]
            for i in 0..m.objs.len() {
                if !m.objs.movable[i] || m.objs.h[i] > 4 {
                    prop_assert_eq!(p2[i], m.objs.at[i]);
                }
            }
            improved.set(improved.get() + u32::from(after < before));
            // With nets left out (every net of 3 pins or more, or of 4 or more) the result is
            // still legal and never longer; the debug check of the box against a scan runs on
            // every proposal.
            let k_out = knobs(|k| {
                k.rounds = 4;
                k.net_degree_max = 2 + (sp.cells.len() % 2) as i64;
            });
            let (p3, o3, _) = detailed(&m, &m.objs.at, &k_out, &Job::new(None))
                .map_err(|e| TestCaseError::fail(format!("{e:?}")))?;
            let r = check(&m, &p3, &o3);
            prop_assert!(r.is_legal(), "{r:?}");
            prop_assert!(wire(&m, &p3, &o3) <= before);
            let again = detailed(&m, &m.objs.at, &k, &Job::new(None)).unwrap();
            prop_assert_eq!((&again.0, &again.1), (&p2, &o2));
            // Every weight equal is the unweighted run, bit for bit.
            let same = vec![2 * WEIGHT_ONE; m.net_count()];
            let (p4, o4, _) = run_weighted(&m, &k, &same);
            prop_assert_eq!((&p4, &o4), (&p2, &o2));
            // Weights from 1 to 2: legal, the weighted length never grows, and the committed
            // gains add up to its change (no net is left out).
            let w: Vec<u32> = (0..m.net_count())
                .map(|n| WEIGHT_ONE + ((n * 389 + sp.cells.len() * 7) % 1025) as u32)
                .collect();
            let (p5, o5, st5) = run_weighted(&m, &k, &w);
            let r = check(&m, &p5, &o5);
            prop_assert!(r.is_legal(), "{r:?}");
            let wb = weighted(&m, &m.objs.at, &m.objs.orient, &w);
            let wa = weighted(&m, &p5, &o5, &w);
            prop_assert!(wa <= wb, "{wa} > {wb}");
            let unit = 2.0 * f64::from(WEIGHT_ONE);
            let wdiff = (wb - wa) as f64 / unit;
            prop_assert!(st5.committed_gain_dbu.to_bits() == wdiff.to_bits());
            prop_assert!(st5.weighted_gain_dbu.to_bits() == wdiff.to_bits());
            let real = (before - wire(&m, &p5, &o5)) as f64 / 2.0;
            prop_assert!(st5.gain_dbu.to_bits() == real.to_bits());
            weighted_moved.set(weighted_moved.get() + u32::from(p5 != p2));
            Ok(())
        })
        .unwrap();
    // The cases must reach the moves and the tall object, or they prove little.
    assert!(improved.get() >= 10, "{}", improved.get());
    assert!(tall_seen.get() >= 5, "{}", tall_seen.get());
    // The weights change the result in some cases, or the weighted checks prove little.
    assert!(weighted_moved.get() >= 3, "{}", weighted_moved.get());
}

/// 50,000 cells of width 2 or 4 on 700 rows of 300 sites, placed row by row in a random order,
/// on random nets of 2 to 4 pins.
fn big() -> Db {
    let mut rng = Rng::new(7, "dp.big", TaskKey(0));
    let n = 50_000_usize;
    let names: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
    let widths: Vec<i32> = (0..n).map(|_| 2 + 2 * rng.below(2) as i32).collect();
    let mut order: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        order.swap(i, rng.below(i as u64 + 1) as usize);
    }
    let mut at = vec![(0_i32, 0_i32); n];
    let (mut x, mut y) = (0_i32, 0_i32);
    for &c in &order {
        if x + widths[c] > 300 {
            x = 0;
            y += 2;
        }
        at[c] = (x, y);
        x += widths[c] + i32::from(rng.below(3) == 0);
    }
    let nodes_v: Vec<(&str, i32, i32, bool)> = (0..n)
        .map(|i| (names[i].as_str(), widths[i], 2, false))
        .collect();
    let pl_v: Vec<(&str, i32, i32, bool)> = (0..n)
        .map(|i| (names[i].as_str(), at[i].0, at[i].1, false))
        .collect();
    let net_pins: Vec<Vec<(&str, f64, f64)>> = (0..60_000)
        .map(|_| {
            let k = 2 + rng.below(3) as usize;
            (0..k)
                .map(|_| (names[rng.below(n as u64) as usize].as_str(), 0.0, 0.0))
                .collect()
        })
        .collect();
    let refs: Vec<&[(&str, f64, f64)]> = net_pins.iter().map(Vec::as_slice).collect();
    let p = Parts {
        nodes: nodes(&nodes_v),
        nets: nets_text(&refs),
        pl: pl(&pl_v),
        scl: scl(&(0..700).map(|r| (r * 2, 2, 1, 0, 300)).collect::<Vec<_>>()),
    };
    design(&p)
}

#[test]
fn dp_bits_1_8_16() {
    let db = big();
    let (m, _) = model(&db);
    assert_legal(&m, &m.objs.at, &m.objs.orient);
    // The window is fixed here: the number of sets this random design gives depends on it, and
    // the test needs many.
    let k = knobs(|k| {
        k.rounds = 3;
        k.ism_window = 8;
    });
    let w: Vec<u32> = (0..m.net_count())
        .map(|n| WEIGHT_ONE + ((n * 7919) % 1025) as u32)
        .collect();
    let go = || {
        let (pos, orient, stats) = detailed(&m, &m.objs.at, &k, &Job::new(None)).unwrap();
        let weighted = detailed_weighted(&m, &m.objs.at, &k, Some(&w), &Job::new(None)).unwrap();
        (
            pos,
            orient,
            stats.moves,
            stats.gain_dbu.to_bits(),
            stats.sets_won,
            weighted.0,
            weighted.2.weighted_gain_dbu.to_bits(),
        )
    };
    let one = run_at(1, go).unwrap();
    assert!(one.2 > 1000, "{} moves", one.2);
    // Matching ran and committed sets, or the test would not cover it.
    assert!(one.4 > 100, "{} sets", one.4);
    assert_legal(&m, &one.0, &one.1);
    assert!(wire(&m, &one.0, &one.1) < wire(&m, &m.objs.at, &m.objs.orient));
    assert!(one.5 != one.0, "the weights change the placement");
    for threads in [8, 16] {
        assert_eq!(run_at(threads, go).unwrap(), one, "{threads} threads");
    }
}

/// A cell that is legal and sticks out of the segment that holds its lower-left corner, or lies
/// across two segments, is an obstacle in each segment it overlaps. If it were left out, the
/// sites it covers would look free and a move into them would be illegal (`PLC0702`).
fn legal_obstacle_case(p: &Parts, name: &str) {
    let (m, _) = model(&design(p));
    assert_legal(&m, &m.objs.at, &m.objs.orient);
    let (pos, orient, _) = run(&m, &DpKnobs::default());
    assert_eq!(pos[obj(&m, name)], m.objs.at[obj(&m, name)], "{name} stays");
    assert_legal(&m, &pos, &orient);
}

#[test]
fn a_cell_across_two_touching_rows_is_an_obstacle() {
    // Rows [0, 20) and [20, 40) at y 0. s (4 wide) sits at 18, across both. c is on a net with
    // T above x 18 and wants s's place; the free sites it would take are s's.
    let p = parts(
        &[("c", 2, 0, 0), ("s", 4, 18, 0)],
        &[("T", 2, 4, 18, 40)],
        &[&["c", "T"]],
        &[(0, 20)],
    );
    let p = Parts {
        scl: scl(&[(0, 4, 1, 0, 20), (0, 4, 1, 20, 20)]),
        ..p
    };
    legal_obstacle_case(&p, "s");
}

#[test]
fn a_cell_past_the_rounded_end_of_its_segment_is_an_obstacle() {
    // Site pitch 4, a fixed object at x 10 cuts the row: the segment ends at 8, the next starts
    // at 12. s (6 wide) at x 4 ends at 10, past the segment end, and is legal.
    let p = Parts {
        nodes: nodes(&[
            ("c", 2, 4, false),
            ("s", 6, 4, false),
            ("F", 2, 4, true),
            ("T", 2, 4, true),
        ]),
        nets: nets_text(&[&[("c", 0.0, 0.0), ("T", 0.0, 0.0)]]),
        pl: pl(&[
            ("c", 20, 0, false),
            ("s", 4, 0, false),
            ("F", 10, 0, true),
            ("T", 4, 40, true),
        ]),
        scl: scl(&[(0, 4, 4, 0, 10)]),
    };
    legal_obstacle_case(&p, "s");
}

#[test]
fn a_tall_object_across_two_segments_is_an_obstacle_in_both() {
    // Rows at y 0 and 4, each [0, 20) and [20, 40). t (4 wide, 8 high) at x 18 covers both
    // segments of both rows. c is drawn to T above x 20, which is inside the part of t that
    // lies in the second segment: c must stop at the end of t, 22. If t were an obstacle in the
    // first segment only, c would be put on x 20 and overlap it.
    let mut p = parts(
        &[("c", 2, 0, 0)],
        &[("T", 2, 4, 20, 40)],
        &[&["c", "T"], &["t", "T"]],
        &[(0, 20)],
    );
    p.nodes = nodes(&[("c", 2, 4, false), ("t", 4, 8, false), ("T", 2, 4, true)]);
    p.pl = pl(&[("c", 0, 0, false), ("t", 18, 0, false), ("T", 20, 40, true)]);
    p.scl = scl(&[
        (0, 4, 1, 0, 20),
        (0, 4, 1, 20, 20),
        (4, 4, 1, 0, 20),
        (4, 4, 1, 20, 20),
    ]);
    legal_obstacle_case(&p, "t");
}

#[test]
fn a_result_that_is_not_legal_is_plc0702() {
    // a and b overlap: the check of the result names the kind, the count and the first one.
    let p = parts(
        &[("a", 4, 0, 0), ("b", 4, 2, 0)],
        &[],
        &[&["a", "b"]],
        &[(0, 20)],
    );
    let (m, _) = model(&design(&p));
    let e = sc_place::dp::verify(&m, &m.objs.at, &m.objs.orient).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0702");
    assert!(
        e.message
            .starts_with("the detailed placement is not legal: overlap 1 (first: "),
        "{}",
        e.message
    );
    // The first violation names the pair, with the instance names of the design.
    assert!(e.message.ends_with("(first: a and b)"), "{}", e.message);
    // A legal placement passes.
    let q = parts(
        &[("a", 4, 0, 0), ("b", 4, 4, 0)],
        &[],
        &[&["a", "b"]],
        &[(0, 20)],
    );
    let (m, _) = model(&design(&q));
    assert!(sc_place::dp::verify(&m, &m.objs.at, &m.objs.orient).is_ok());
}

#[test]
fn nets_left_out_never_make_the_wirelength_longer() {
    // a is on n0 with T1 (2 pins) and on n1 and n2 with T2 and T3 (3 pins each). With
    // net_degree_max 2 only n0 is claimed and drives the optimal region; the move it asks for
    // makes n1 and n2 longer by more than n0 gains. The gain of a proposal counts all nets, so
    // that move is not proposed. b, on a net of its own with T4 far to the right, has a pure
    // gain and does move: if a's move were proposed with the gain of n0 alone, the pass would
    // be worse as a whole and would be rolled back, and b would not move either.
    let p = parts(
        &[("a", 2, 0, 0), ("b", 2, 20, 0)],
        &[
            ("T1", 2, 4, 30, 40),
            ("T2", 2, 4, 0, 40),
            ("T3", 2, 4, 0, 44),
            ("T4", 2, 4, 38, 40),
        ],
        &[
            &["a", "T1"],
            &["a", "T2", "T3"],
            &["a", "T2", "T3"],
            &["b", "T4"],
        ],
        &[(0, 40)],
    );
    let (m, _) = model(&design(&p));
    let before = wire(&m, &m.objs.at, &m.objs.orient);
    for max in [2, 3, 1000] {
        let k = knobs(|k| k.net_degree_max = max);
        let (pos, orient, stats) = run(&m, &k);
        let after = wire(&m, &pos, &orient);
        assert!(after < before, "max {max}: {after} >= {before}");
        assert_eq!(stats.gain_dbu, (before - after) as f64 / 2.0, "max {max}");
        assert_eq!(at(&m, &pos, "b"), (38, 0), "max {max}");
        assert_legal(&m, &pos, &orient);
        if max == 2 {
            // a stays: its move is worse on the nets that are left out.
            assert_eq!(at(&m, &pos, "a"), (0, 0));
        }
    }
}

#[test]
fn two_moves_on_a_left_out_net_that_make_it_longer_are_rolled_back() {
    // Five nets N through p, q and the terminal A, each with 3 pins, above net_degree_max 2.
    // p (centre x 31) and q (centre x 11) are the right and the left end of every N. p is
    // drawn to Tp (centre x 6) and q to Tq (centre x 40), on nets of their own. Alone, each
    // move is a gain on the five N as well (p: N goes from 20 to 15; q: from 20 to 19), 50 and
    // 34 in all. Together p and q cross and every N is 34 long: 14 more, 70 in all, against 54
    // on their own nets. The proposals share no net that is claimed, so both commit, the
    // pass is worse (-16), and it is rolled back: no cell moves, bit for bit.
    let n: &[&str] = &["p", "q", "A"];
    let p = parts(
        &[("q", 2, 10, 4), ("p", 2, 30, 0)],
        &[("A", 2, 4, 20, 8), ("Tp", 2, 4, 5, -4), ("Tq", 2, 4, 39, 8)],
        &[&["p", "Tp"], &["q", "Tq"], n, n, n, n, n],
        &[(0, 60), (4, 60)],
    );
    let (m, _) = model(&design(&p));
    let before = wire(&m, &m.objs.at, &m.objs.orient);
    let k = knobs(|k| {
        k.net_degree_max = 2;
        k.reorder = false;
        k.ism = false;
    });
    let (pos, orient, stats) = run(&m, &k);
    assert_eq!(pos, m.objs.at);
    assert_eq!(orient, m.objs.orient);
    assert_eq!(wire(&m, &pos, &orient), before);
    assert_eq!((stats.moves, stats.gain_dbu), (0, 0.0));
    // The pass ran and ended the run: the length after it is the length before.
    assert_eq!(stats.rounds, 1);
    assert_eq!(stats.round_hpwl_dbu, [before as f64 / 2.0]);
    // With every net claimed the two proposals conflict, one commits and the length falls.
    let k = knobs(|k| {
        k.reorder = false;
        k.ism = false;
    });
    let (pos, orient, _) = run(&m, &k);
    assert!(wire(&m, &pos, &orient) < before);
    assert_legal(&m, &pos, &orient);
}

/// `n` cells of width 2 or 4 placed row by row in a random order, on `6n/5` random nets of 2
/// to 4 pins, and with `clock` one more net through every cell.
fn scaled(n: usize, clock: bool) -> Db {
    let mut rng = Rng::new(7, "dp.scaled", TaskKey(0));
    let names: Vec<String> = (0..n).map(|i| format!("c{i}")).collect();
    let widths: Vec<i32> = (0..n).map(|_| 2 + 2 * rng.below(2) as i32).collect();
    let mut order: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        order.swap(i, rng.below(i as u64 + 1) as usize);
    }
    let mut at = vec![(0_i32, 0_i32); n];
    let (mut x, mut y) = (0_i32, 0_i32);
    for &c in &order {
        if x + widths[c] > 300 {
            x = 0;
            y += 2;
        }
        at[c] = (x, y);
        x += widths[c] + i32::from(rng.below(3) == 0);
    }
    let rows = y / 2 + 2;
    let nodes_v: Vec<(&str, i32, i32, bool)> = (0..n)
        .map(|i| (names[i].as_str(), widths[i], 2, false))
        .collect();
    let pl_v: Vec<(&str, i32, i32, bool)> = (0..n)
        .map(|i| (names[i].as_str(), at[i].0, at[i].1, false))
        .collect();
    let mut net_pins: Vec<Vec<(&str, f64, f64)>> = (0..n * 6 / 5)
        .map(|_| {
            let k = 2 + rng.below(3) as usize;
            (0..k)
                .map(|_| (names[rng.below(n as u64) as usize].as_str(), 0.0, 0.0))
                .collect()
        })
        .collect();
    if clock {
        net_pins.push(names.iter().map(|c| (c.as_str(), 0.0, 0.0)).collect());
    }
    let refs: Vec<&[(&str, f64, f64)]> = net_pins.iter().map(Vec::as_slice).collect();
    design(&Parts {
        nodes: nodes(&nodes_v),
        nets: nets_text(&refs),
        pl: pl(&pl_v),
        scl: scl(&(0..rows).map(|r| (r * 2, 2, 1, 0, 300)).collect::<Vec<_>>()),
    })
}

#[test]
fn a_net_through_every_cell_costs_linear_work() {
    // One pass over designs of 5,000 and 20,000 cells, each with a net through every cell (far
    // above `net_degree_max`). Every candidate that moves a cell needs the length of that net
    // after the move; scanning its pins each time makes a pass quadratic. The box of the net
    // is taken once per pass and a proposal reads the pins of its own cells, so the pins
    // visited grow with the cells. The count does not depend on time or threads.
    let k = knobs(|k| k.rounds = 1);
    let visits = |n: usize, clock: bool| {
        let (m, _) = model(&scaled(n, clock));
        run(&m, &k).2.pin_visits
    };
    let (small, large) = (visits(5_000, true), visits(20_000, true));
    // 4 times the cells: about 4 times the visits. A scan of the net per candidate would give
    // about 16 times.
    assert!(
        large < 6 * small,
        "pin visits {small} at 5000 cells, {large} at 20000"
    );
    // And it is a few visits of the net per cell at most: the box, and a rescan when a cell
    // alone on a side of the box moves.
    assert!(large < 20 * 20_000, "{large} visits at 20000 cells");
    // Without the net there are no such visits.
    assert_eq!(visits(5_000, false), 0);
}

/// Three cells of width 2 in one row at x 2, 14 and 26, each with a terminal over the place of
/// the next one: a over b, b over c, c over a. Pins are at the centres; the terminals are 2 by 4
/// at y 40, so every net has a height of 40 and only x counts.
fn cycle_parts() -> Parts {
    parts(
        &[("a", 2, 2, 0), ("b", 2, 14, 0), ("c", 2, 26, 0)],
        &[
            ("TA", 2, 4, 14, 40),
            ("TB", 2, 4, 26, 40),
            ("TC", 2, 4, 2, 40),
        ],
        &[&["a", "TA"], &["b", "TB"], &["c", "TC"]],
        &[(0, 30)],
    )
}

/// Only matching: swap and re-ordering off, one pass.
fn only_ism(f: impl FnOnce(&mut DpKnobs)) -> DpKnobs {
    knobs(|k| {
        k.swap = false;
        k.reorder = false;
        k.rounds = 1;
        f(k);
    })
}

#[test]
fn ism_hand_permutation() {
    // Before: a (centre x 3) is 12 from TA (15), b (15) is 12 from TB (27) and c (27) is 24
    // from TC (3); every net is 40 high: 52 + 52 + 64 = 168. The best assignment of the three
    // slots is the cycle a to the slot of b (x 14), b to the slot of c (x 26), c to the slot of
    // a (x 2): every net is 0 wide, 120 in all, gain 48. The best swap of two of them, a and
    // c, gains 24 on c and 0 on a.
    let (m, _) = model(&design(&cycle_parts()));
    assert_eq!(wire(&m, &m.objs.at, &m.objs.orient), 2 * 168);
    let (pos, orient, stats) = run(&m, &only_ism(|_| {}));
    assert_eq!(at(&m, &pos, "a"), (14, 0));
    assert_eq!(at(&m, &pos, "b"), (26, 0));
    assert_eq!(at(&m, &pos, "c"), (2, 0));
    assert_eq!(wire(&m, &pos, &orient), 2 * 120);
    assert_eq!(stats.gain_dbu, 48.0);
    assert_eq!(stats.committed_gain_dbu, 48.0);
    assert_eq!(stats.moves, 3);
    assert_eq!((stats.sets, stats.sets_won), (1, 1));
    assert_legal(&m, &pos, &orient);
    // Without matching nothing moves (swap and re-ordering are off).
    let (pos, _, stats) = run(&m, &only_ism(|k| k.ism = false));
    assert_eq!(pos, m.objs.at);
    assert_eq!((stats.moves, stats.sets), (0, 0));
}

#[test]
fn ism_size_limits_the_set() {
    // With sets of 2 the cycle cannot be found. The set is a and b (the seed and its nearest):
    // swapped, a gains 12 and b loses 12.
    let (m, _) = model(&design(&cycle_parts()));
    let (pos, _, stats) = run(&m, &only_ism(|k| k.ism_size = 2));
    assert_eq!(pos, m.objs.at);
    assert_eq!((stats.moves, stats.sets_won), (0, 0));
}

#[test]
fn ism_window_limits_the_set() {
    // A window of 1 row height (4) puts a, b and c (x 2, 14, 26) in bins 0, 3 and 6, which are
    // not next to each other, so they are never in one set.
    let (m, _) = model(&design(&cycle_parts()));
    let (pos, _, stats) = run(&m, &only_ism(|k| k.ism_window = 1));
    assert_eq!(pos, m.objs.at);
    assert_eq!((stats.moves, stats.sets), (0, 0));
    // A window of 4 row heights (16): bins 0, 0 and 1 hold them (a and b in bin 0, c in bin 1),
    // all next to each other: the cycle is found.
    let (pos, _, stats) = run(&m, &only_ism(|k| k.ism_window = 4));
    assert_eq!(stats.moves, 3);
    assert_eq!(at(&m, &pos, "a"), (14, 0));
}

#[test]
fn ism_skips_connected_cells() {
    // a at x 2 and b at x 26 are on one net, and each is on a net with a terminal over the
    // other's place (centres 27 and 3). Swapped, the net between them keeps its length 24, so
    // the real gain is 24 + 24 = 48; matched as independent, each would count the 24 of the
    // shared net as well and claim 96. They are never in one set, and no other cell has their
    // width, so nothing moves.
    let p = parts(
        &[("a", 2, 2, 0), ("b", 2, 26, 0)],
        &[("T1", 2, 4, 26, 40), ("T2", 2, 4, 2, 40)],
        &[&["a", "b"], &["a", "T1"], &["b", "T2"]],
        &[(0, 30)],
    );
    let (m, _) = model(&design(&p));
    let (pos, _, stats) = run(&m, &only_ism(|_| {}));
    assert_eq!(pos, m.objs.at);
    assert_eq!((stats.moves, stats.sets), (0, 0));
    // The swap itself is legal and gains 48 (twice that, doubled), not 96.
    let mut swapped = m.objs.at.clone();
    swapped[obj(&m, "a")] = Point { x: 26, y: 0 };
    swapped[obj(&m, "b")] = Point { x: 2, y: 0 };
    assert_legal(&m, &swapped, &m.objs.orient);
    assert_eq!(
        wire(&m, &m.objs.at, &m.objs.orient) - wire(&m, &swapped, &m.objs.orient),
        2 * 48
    );
}

#[test]
fn ism_equal_width_only() {
    // a is 2 wide at x 2 and b is 4 wide at x 22, each with a terminal over the place of the
    // other. The row is empty, so the swap would be legal, but cells of different widths are
    // never matched: nothing moves.
    let p = parts(
        &[("a", 2, 2, 0), ("b", 4, 22, 0)],
        &[("T1", 2, 4, 22, 40), ("T2", 2, 4, 2, 40)],
        &[&["a", "T1"], &["b", "T2"]],
        &[(0, 40)],
    );
    let (m, _) = model(&design(&p));
    let (pos, _, stats) = run(&m, &only_ism(|_| {}));
    assert_eq!(pos, m.objs.at);
    assert_eq!((stats.moves, stats.sets), (0, 0));
}

#[test]
fn ism_works_across_rows() {
    // Three cells of width 2 at x 2 in rows 0, 4 and 8, and terminals at x 20 (outside the
    // rows) with centre y 10 for a, 2 for b and 6 for c. Pins are at the centres; x is the
    // same before and after. Before: a (centre y 2) is 8 away, b (6) 4 away, c (10) 4 away.
    // The best assignment is the cycle a to row 8, b to row 0, c to row 4: every net is flat,
    // gain 16.
    let p = parts(
        &[("a", 2, 2, 0), ("b", 2, 2, 4), ("c", 2, 2, 8)],
        &[
            ("TA", 2, 4, 20, 8),
            ("TB", 2, 4, 20, 0),
            ("TC", 2, 4, 20, 4),
        ],
        &[&["a", "TA"], &["b", "TB"], &["c", "TC"]],
        &[(0, 10), (4, 10), (8, 10)],
    );
    let (m, _) = model(&design(&p));
    let (pos, orient, stats) = run(&m, &only_ism(|_| {}));
    assert_eq!(at(&m, &pos, "a"), (2, 8));
    assert_eq!(at(&m, &pos, "b"), (2, 0));
    assert_eq!(at(&m, &pos, "c"), (2, 4));
    assert_eq!(stats.gain_dbu, 16.0);
    assert_legal(&m, &pos, &orient);
}

#[test]
fn ism_leaves_out_cells_with_no_net() {
    // a sits under its terminal. d1 and d2 are of the same class and have no net. Without the
    // exclusion they would form a set with a, whose matrix is all zero: it would be claimed
    // for nothing. With it there is no set at all.
    let p = parts(
        &[("a", 2, 2, 0), ("d1", 2, 10, 0), ("d2", 2, 18, 0)],
        &[("T", 2, 4, 2, 40)],
        &[&["a", "T"]],
        &[(0, 30)],
    );
    let (m, _) = model(&design(&p));
    let (pos, _, stats) = run(&m, &only_ism(|_| {}));
    assert_eq!(pos, m.objs.at);
    assert_eq!((stats.sets_made, stats.sets), (0, 0));
}

#[test]
fn ism_with_a_net_left_out_through_the_set_stays_legal_and_never_longer() {
    // The cycle of `cycle_parts` and a net through a, b and c, which `net_degree_max` 2 leaves
    // out of the claims: matching is exact on the counted nets only, so the run checks the real
    // length after each pass. The cells only permute their places, so the box of that net is
    // the same: the gain is 48. Counted, the net makes them dependent.
    let mut p = cycle_parts();
    p.nets = nets_text(&[
        &[("a", 0.0, 0.0), ("TA", 0.0, 0.0)],
        &[("b", 0.0, 0.0), ("TB", 0.0, 0.0)],
        &[("c", 0.0, 0.0), ("TC", 0.0, 0.0)],
        &[("a", 0.0, 0.0), ("b", 0.0, 0.0), ("c", 0.0, 0.0)],
    ]);
    let (m, _) = model(&design(&p));
    let before = wire(&m, &m.objs.at, &m.objs.orient);
    assert_eq!(before, 2 * (168 + 24));
    for max in [2, 1000] {
        let (pos, orient, stats) = run(&m, &only_ism(|k| k.net_degree_max = max));
        assert_legal(&m, &pos, &orient);
        let after = wire(&m, &pos, &orient);
        assert!(after <= before, "max {max}");
        // Counted (max 1000), the net joins a, b and c: they are never in one set and nothing
        // moves. Left out (max 2), they are independent and the cycle is found.
        let (want, gain) = if max == 2 {
            (120 + 24, 48.0)
        } else {
            (168 + 24, 0.0)
        };
        assert_eq!(after, 2 * want, "max {max}");
        assert_eq!(stats.gain_dbu, gain, "max {max}");
        assert!(stats.round_hpwl_dbu.windows(2).all(|w| w[1] <= w[0]));
    }
}

/// Row `y` of `sites` sites filled with 2-wide cells without nets, named by `names`, leaving
/// out `gaps` (the left end of each two free places).
fn row_of_fillers<'a>(y: i32, sites: i32, gaps: &[i32], names: &'a [String]) -> Vec<Cell<'a>> {
    let mut out = Vec::new();
    let mut x = 0;
    let mut k = 0;
    while x + 2 <= sites {
        if gaps.contains(&x) {
            x += 4;
            continue;
        }
        out.push((names[k].as_str(), 2, x, y));
        k += 1;
        x += 2;
    }
    out
}

/// A cell on the two-pin nets of a long wire: its x does not change the length anywhere between
/// the two ends, so its optimal region is the whole wire.
#[test]
fn a_cell_on_a_long_wire_stays_near_when_every_place_of_its_region_gains_the_same() {
    // Rows 0 and 4 have 100 sites. b (2 wide) is in row 4 at x 60, on the nets of T1 (centre
    // x 1, y -6) and T2 (centre x 99, y -6). In x its optimal region is the whole row; in y it
    // is the height of the terminals, so it wants row 0. Every place of row 0 gains the same 8
    // (4 on each net). Row 0 is full of cells without nets, with free places at x 8 and x 58.
    //   nearest place: x 60, the free interval [58, 62), displacement 4 in y only.
    let names: Vec<String> = (0..50).map(|i| format!("f{i}")).collect();
    let mut cells = row_of_fillers(0, 100, &[8, 58], &names);
    cells.push(("b", 2, 60, 4));
    let p = parts(
        &cells,
        &[("T1", 2, 4, 0, -8), ("T2", 2, 4, 98, -8)],
        &[&["T1", "b"], &["b", "T2"]],
        &[(0, 100), (4, 100)],
    );
    let (m, _) = model(&design(&p));
    let k = knobs(|k| {
        k.ism = false;
        k.reorder = false;
        k.rounds = 1;
    });
    let (pos, orient, stats) = run(&m, &k);
    assert_eq!(at(&m, &pos, "b"), (60, 0));
    assert_eq!(stats.gain_dbu, 8.0);
    assert_eq!(stats.moves, 1);
    assert_legal(&m, &pos, &orient);
}

/// The first row that holds a candidate is not the nearest place: among equal gains the smaller
/// displacement wins, also across rows.
#[test]
fn among_equal_gains_the_nearest_candidate_of_any_row_wins() {
    // Rows at y 0, 4, 8 and 12, 100 sites each. b (2 wide) is in row 12 at x 60, on the nets of
    // T1 (centre x 1, y -6) and T2 (centre x 119, y 10). Its optimal region runs from y 0 to
    // y 8 and over the whole row in x. Row 8 is the nearest row of the region, but the block B
    // covers x 40 to 80 of it, so its nearest places are x 38 and x 80 (displacement 26 and
    // 24). Row 4 gains the same 8 at x 60 (displacement 8).
    let p = parts(
        &[("b", 2, 60, 12)],
        &[
            ("T1", 2, 4, 0, -8),
            ("T2", 2, 4, 118, 8),
            ("B", 40, 4, 40, 8),
        ],
        &[&["T1", "b"], &["b", "T2"]],
        &[(0, 100), (4, 100), (8, 100), (12, 100)],
    );
    let (m, _) = model(&design(&p));
    let k = knobs(|k| {
        k.ism = false;
        k.reorder = false;
        k.rounds = 1;
    });
    let (pos, orient, stats) = run(&m, &k);
    assert_eq!(at(&m, &pos, "b"), (60, 4));
    assert_eq!(stats.gain_dbu, 8.0);
    assert_legal(&m, &pos, &orient);
}

/// The case of `swap_hand_case_improves`: a and b swap over 25 DBU (6.25 rows of 4).
fn swap_case() -> PlaceModel {
    let p = parts(
        &[("a", 2, 2, 0), ("c", 2, 14, 0), ("b", 2, 26, 0)],
        &[
            ("T1", 2, 4, 27, 40),
            ("T2", 2, 4, 1, 40),
            ("T3", 2, 4, 14, 40),
        ],
        &[&["a", "T1"], &["b", "T2"], &["c", "T3"]],
        &[(0, 30)],
    );
    model(&design(&p)).0
}

fn swap_only(x: i64) -> DpKnobs {
    knobs(|k| {
        k.ism = false;
        k.reorder = false;
        k.rounds = 1;
        k.max_displacement_x = x;
    })
}

#[test]
fn the_bound_keeps_a_swap_that_would_move_a_cell_past_it() {
    let m = swap_case();
    // 5 rows of 4 DBU are 20: the swap moves a by 25 and b by 24.
    // The cells still move inside the bound (a shift into the space next to them), but
    // none goes past it and the swap does not happen.
    let (pos, orient, _) = run(&m, &swap_only(5));
    assert_ne!(at(&m, &pos, "a"), (27, 0));
    for (i, p) in pos.iter().enumerate() {
        assert!((p.x - m.objs.at[i].x).abs() <= 20, "object {i}");
    }
    assert_legal(&m, &pos, &orient);
    // 7 rows are 28: both fit.
    let (pos, _, stats) = run(&m, &swap_only(7));
    assert_eq!(at(&m, &pos, "a"), (27, 0));
    assert_eq!(at(&m, &pos, "b"), (2, 0));
    assert_eq!(stats.moves, 2);
    // 0 is no bound.
    let (pos, _, _) = run(&m, &swap_only(0));
    assert_eq!(at(&m, &pos, "a"), (27, 0));
}

#[test]
fn the_bound_is_against_the_start_of_the_run_over_all_passes() {
    // Passes of a run never add up to more than the bound from the start.
    let m = swap_case();
    let k = knobs(|k| {
        k.rounds = 10;
        k.max_displacement_x = 3;
        k.max_displacement_y = 1;
    });
    let (pos, _, _) = run(&m, &k);
    for (i, p) in pos.iter().enumerate() {
        if m.objs.movable[i] {
            assert!((p.x - m.objs.at[i].x).abs() <= 12, "x of object {i}");
            assert!((p.y - m.objs.at[i].y).abs() <= 4, "y of object {i}");
        }
    }
}

#[test]
fn the_fault_that_ignores_the_bound_moves_the_cell_past_it() {
    let m = swap_case();
    let _armed = sc_place::dp::hooks::arm_ignore_bound();
    let (pos, _, stats) = run(&m, &swap_only(5));
    assert_eq!(at(&m, &pos, "a"), (27, 0));
    assert_eq!(stats.moves, 2);
}

#[test]
fn the_bound_gives_the_same_placement_at_any_thread_count() {
    let m = swap_case();
    let k = knobs(|k| k.max_displacement_x = 6);
    let one = run_at(1, || run(&m, &k)).unwrap();
    let eight = run_at(8, || run(&m, &k)).unwrap();
    assert_eq!(one.0, eight.0);
}
