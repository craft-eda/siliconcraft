//! Tests of the Steiner trees.
//!
//! The exact reference is a Dreyfus-Wagner search on the Hanan grid (Dreyfus and Wagner, "The
//! Steiner problem in graphs", Networks 1(3):195-207, 1971, doi 10.1002/net.3230010302):
//! Hanan's theorem (SIAM J. Appl. Math. 14(2):255-265, 1966, doi 10.1137/0114025) says an
//! optimal rectilinear tree uses only Steiner points on that grid.

#![allow(clippy::many_single_char_names)]

use craft_core::geom::Point;
use proptest::prelude::*;

use super::bi1s;
use super::flute::{self, Ctx};
use super::lut::Lut;
use super::measure::radius;
use super::pd;
use super::raw::{P, VIRT};
use super::{SteinerKnobs, Tree, steiner, steiner_counted, steiner_with};

fn lut() -> &'static Lut {
    Lut::load().expect("the embedded tables parse")
}

/// The form of the global router: FLUTE up to 11 pins, Prim-Dijkstra at 0.45 above.
fn knobs() -> SteinerKnobs {
    SteinerKnobs::new(11, 0.45)
}

/// FLUTE for every degree.
fn flute_knobs() -> SteinerKnobs {
    SteinerKnobs {
        pd_degree: usize::MAX,
        ..knobs()
    }
}

fn pt(x: i32, y: i32) -> Point {
    Point { x, y }
}

/// A `SplitMix64` step: the tests make their nets from a seed.
fn next(s: &mut u64) -> u64 {
    *s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *s;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// A net of `n` pins with coordinates in `0..range`. Pin IDs are `10 * i + 3`.
fn random_net(seed: u64, n: usize, range: i32) -> Vec<(Point, u32)> {
    let mut s = seed;
    let r = u64::try_from(range).unwrap();
    (0..n)
        .map(|i| {
            let x = i32::try_from(next(&mut s) % r).unwrap();
            let y = i32::try_from(next(&mut s) % r).unwrap();
            (pt(x, y), u32::try_from(10 * i + 3).unwrap())
        })
        .collect()
}

/// The tree has the pins first in input order, spans them, and lists its edges in preorder
/// from node 0. Every Steiner point has degree 3 or more.
fn assert_valid(t: &Tree, pins: &[(Point, u32)]) {
    let n = pins.len();
    assert!(t.nodes.len() >= n);
    for (i, p) in pins.iter().enumerate() {
        assert_eq!(t.nodes[i], p.0, "pin {i} is node {i}");
    }
    assert_eq!(
        t.edges.len(),
        t.nodes.len() - 1,
        "a tree has one edge less than nodes"
    );
    let mut reached = vec![false; t.nodes.len()];
    reached[0] = true;
    let mut degree = vec![0_usize; t.nodes.len()];
    for &(p, c) in &t.edges {
        assert!(
            reached[p as usize],
            "parent {p} is reached before child {c}"
        );
        assert!(!reached[c as usize], "node {c} has one parent");
        reached[c as usize] = true;
        degree[p as usize] += 1;
        degree[c as usize] += 1;
    }
    assert!(reached.iter().all(|&r| r), "the tree spans every node");
    for (i, d) in degree.iter().enumerate().skip(n) {
        assert!(*d >= 3, "Steiner point {i} has degree {d}");
    }
}

/// The length of an optimal rectilinear Steiner tree, by Dreyfus-Wagner on the Hanan grid.
fn exact_rsmt(points: &[Point]) -> i64 {
    let mut terms: Vec<(i64, i64)> = points
        .iter()
        .map(|p| (i64::from(p.x), i64::from(p.y)))
        .collect();
    terms.sort_unstable();
    terms.dedup();
    let k = terms.len();
    if k <= 1 {
        return 0;
    }
    let mut xs: Vec<i64> = terms.iter().map(|t| t.0).collect();
    let mut ys: Vec<i64> = terms.iter().map(|t| t.1).collect();
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    let grid: Vec<(i64, i64)> = xs
        .iter()
        .flat_map(|&x| ys.iter().map(move |&y| (x, y)))
        .collect();
    let d = |a: (i64, i64), b: (i64, i64)| (a.0 - b.0).abs() + (a.1 - b.1).abs();
    let v = grid.len();
    let full = (1_usize << k) - 1;
    let mut dp = vec![vec![i64::MAX / 4; v]; full + 1];
    for (i, &t) in terms.iter().enumerate() {
        for (j, &g) in grid.iter().enumerate() {
            dp[1 << i][j] = d(t, g);
        }
    }
    for mask in 1..=full {
        if mask.is_power_of_two() {
            continue;
        }
        let mut merged = vec![i64::MAX / 4; v];
        let mut sub = (mask - 1) & mask;
        while sub > 0 {
            if sub < mask ^ sub {
                for j in 0..v {
                    merged[j] = merged[j].min(dp[sub][j] + dp[mask ^ sub][j]);
                }
            }
            sub = (sub - 1) & mask;
        }
        for (u, &gu) in grid.iter().enumerate() {
            dp[mask][u] = (0..v)
                .map(|j| merged[j] + d(grid[j], gu))
                .min()
                .unwrap_or(i64::MAX);
        }
    }
    let at = grid.iter().position(|&g| g == terms[0]).unwrap();
    dp[full][at]
}

#[test]
fn two_and_three_pin_trees_are_exact() {
    let l = lut();
    let k = flute_knobs();
    let pins = [(pt(0, 0), 7), (pt(10, 0), 8), (pt(5, 8), 9)];
    let t = steiner(&pins, &k, l);
    assert_valid(&t, &pins);
    // One Steiner point at the median (5, 0), and length 5 + 5 + 8.
    assert_eq!(t.nodes, [pt(0, 0), pt(10, 0), pt(5, 8), pt(5, 0)]);
    assert_eq!(t.edges, [(0, 3), (3, 2), (3, 1)]);
    assert_eq!(t.length(), 18);

    let two = [(pt(3, 4), 1), (pt(-2, 9), 2)];
    let t = steiner(&two, &k, l);
    assert_eq!(t.edges, [(0, 1)]);
    assert_eq!(t.length(), 10);

    // The median is a pin: no Steiner point.
    for pins in [
        [(pt(0, 0), 1), (pt(10, 0), 2), (pt(5, 0), 3)],
        [(pt(0, 0), 1), (pt(4, 0), 2), (pt(4, 3), 3)],
    ] {
        let t = steiner(&pins, &k, l);
        assert_valid(&t, &pins);
        assert_eq!(t.nodes.len(), 3);
    }
    let t = steiner(&[(pt(0, 0), 1), (pt(4, 0), 2), (pt(4, 3), 3)], &k, l);
    assert_eq!(t.length(), 7);
}

/// The next permutation in lexicographic order; false after the last.
fn next_permutation(a: &mut [usize]) -> bool {
    let Some(i) = (1..a.len()).rev().find(|&i| a[i - 1] < a[i]) else {
        return false;
    };
    let j = (i..a.len()).rev().find(|&j| a[j] > a[i - 1]).unwrap();
    a.swap(i - 1, j);
    a[i..].reverse();
    true
}

/// Every position sequence (the whole group index, flip and swap mapping of the table lookup)
/// of degree 4 to 7, with random gaps between the grid lines, equals the exact optimum.
#[test]
fn every_permutation_up_to_degree_7_is_optimal() {
    let mut s = 7_u64;
    for n in 4..=7_usize {
        // Fewer gap draws for the larger degrees keep the exact search short.
        let draws = if n == 7 { 1 } else { 4 };
        let mut perm: Vec<usize> = (0..n).collect();
        let mut count = 0;
        loop {
            for _ in 0..draws {
                // x rank of pin i is perm[i]; pin i is the i-th lowest.
                let mut xs = vec![0_i32; n];
                let mut x = 0;
                for slot in &mut xs {
                    x += 1 + i32::try_from(next(&mut s) % 9).unwrap();
                    *slot = x;
                }
                let mut y = 0;
                let pins: Vec<(Point, u32)> = (0..n)
                    .map(|i| {
                        y += 1 + i32::try_from(next(&mut s) % 9).unwrap();
                        (pt(xs[perm[i]], y), u32::try_from(i).unwrap())
                    })
                    .collect();
                let t = steiner(&pins, &flute_knobs(), lut());
                assert_valid(&t, &pins);
                let pts: Vec<Point> = pins.iter().map(|p| p.0).collect();
                assert_eq!(
                    t.length(),
                    exact_rsmt(&pts),
                    "permutation {perm:?}: {pins:?}"
                );
            }
            count += 1;
            if !next_permutation(&mut perm) {
                break;
            }
        }
        assert_eq!(count, (1..=n).product::<usize>());
    }
}

#[test]
fn single_pin_and_empty_net() {
    let t = steiner(&[(pt(5, 5), 1)], &knobs(), lut());
    assert_eq!(t.nodes, [pt(5, 5)]);
    assert_eq!(t.edges, []);
    let t = steiner(&[], &knobs(), lut());
    assert!(t.nodes.is_empty() && t.edges.is_empty());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    #[test]
    fn flute_optimal_up_to_degree_9_matches_exhaustive(seed in any::<u64>(), n in 4_usize..=9) {
        let pins = random_net(seed, n, 64);
        let t = steiner(&pins, &flute_knobs(), lut());
        assert_valid(&t, &pins);
        let pts: Vec<Point> = pins.iter().map(|p| p.0).collect();
        prop_assert_eq!(t.length(), exact_rsmt(&pts), "net {:?}", pins);
    }

    /// Coordinates in `0..5` give many pins on one grid line or at one point.
    #[test]
    fn flute_optimal_with_ties_matches_exhaustive(seed in any::<u64>(), n in 4_usize..=9) {
        let pins = random_net(seed, n, 5);
        let t = steiner(&pins, &flute_knobs(), lut());
        assert_valid(&t, &pins);
        let pts: Vec<Point> = pins.iter().map(|p| p.0).collect();
        prop_assert_eq!(t.length(), exact_rsmt(&pts), "net {:?}", pins);
    }
}

/// The bound of one net's FLUTE length on its BI1S length. `measure_flute_against_bi1s` found
/// at most 1.081 over 600 random nets of each degree 10, 12, 15, 20, 25, 30 and 40 (accuracy
/// 3, `delta` 1/4); see `docs/site/src/content/docs/design/timing/steiner-trees.mdx`.
const BI1S_BOUND: f64 = 1.10;

/// The bound of the mean of FLUTE over BI1S on the nets of
/// `flute_mean_is_close_to_bi1s`; the measured mean per degree is at most 1.016.
const BI1S_MEAN_BOUND: f64 = 1.02;

/// A degree-40 net that FLUTE solves 18 percent above BI1S without the breaking range of
/// FLUTE08 section VI-B; with `delta = 1/4` it is 7 percent above. Pins the range.
#[test]
fn breaking_range_keeps_the_worst_net_near_bi1s() {
    let pins = random_net(3_389_372, 40, 1000);
    let t = steiner(&pins, &flute_knobs(), lut());
    assert_valid(&t, &pins);
    let pts: Vec<bi1s::Pt> = pins
        .iter()
        .map(|p| (i64::from(p.0.x), i64::from(p.0.y)))
        .collect();
    #[allow(clippy::cast_precision_loss)]
    let ratio = t.length() as f64 / bi1s::length(&pts) as f64;
    assert!(ratio <= BI1S_BOUND, "ratio {ratio}");
}

#[test]
fn flute_mean_is_close_to_bi1s() {
    let degrees = [10_usize, 12, 15, 20, 25, 30, 40];
    let (mut sum, mut count) = (0.0_f64, 0.0_f64);
    for round in 0..8_u64 {
        for &n in &degrees {
            let pins = random_net(round * 1_000 + n as u64, n, 1000);
            let t = steiner(&pins, &flute_knobs(), lut());
            let pts: Vec<bi1s::Pt> = pins
                .iter()
                .map(|p| (i64::from(p.0.x), i64::from(p.0.y)))
                .collect();
            #[allow(clippy::cast_precision_loss)]
            let r = t.length() as f64 / bi1s::length(&pts) as f64;
            sum += r;
            count += 1.0;
        }
    }
    let mean = sum / count;
    assert!(mean <= BI1S_MEAN_BOUND, "mean FLUTE/BI1S {mean}");
    // BI1S is itself about half a percent above the optimum, so FLUTE is not below it by much.
    assert!(mean >= 0.98, "mean FLUTE/BI1S {mean}");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    #[test]
    fn flute_within_bi1s(seed in any::<u64>(), n in 10_usize..=40) {
        let pins = random_net(seed, n, 1000);
        let t = steiner(&pins, &flute_knobs(), lut());
        assert_valid(&t, &pins);
        let pts: Vec<bi1s::Pt> = pins.iter().map(|p| (i64::from(p.0.x), i64::from(p.0.y))).collect();
        let oracle = bi1s::length(&pts);
        #[allow(clippy::cast_precision_loss)]
        let ratio = t.length() as f64 / oracle as f64;
        prop_assert!(ratio <= BI1S_BOUND, "FLUTE {} against BI1S {oracle} for {:?}", t.length(), pins);
    }
}

#[test]
fn optimal_break_is_exact() {
    // Five pins at the lower left and five at the upper right: the lowest five pins are the
    // leftmost five, so theorem 3 applies and the result is the sum of two exact trees.
    let mut s = 99_u64;
    for round in 0..20 {
        let mut pins: Vec<(Point, u32)> = Vec::new();
        for i in 0..10_u32 {
            let off = if i < 5 { 0 } else { 40 };
            let x = off + i32::try_from(next(&mut s) % 30).unwrap();
            let y = off + i32::try_from(next(&mut s) % 30).unwrap();
            pins.push((pt(x, y), i));
        }
        let t = steiner(&pins, &flute_knobs(), lut());
        assert_valid(&t, &pins);
        let lo: Vec<Point> = pins[..5].iter().map(|p| p.0).collect();
        let hi: Vec<Point> = pins[5..].iter().map(|p| p.0).collect();
        let c = pt(
            lo.iter().map(|p| p.x).max().unwrap(),
            lo.iter().map(|p| p.y).max().unwrap(),
        );
        let (mut a, mut b) = (lo, hi);
        a.push(c);
        b.push(c);
        assert_eq!(
            t.length(),
            exact_rsmt(&a) + exact_rsmt(&b),
            "round {round}: {pins:?}"
        );
    }
}

/// The path length from the driver to each sink, in a tree.
fn path_lengths(t: &Tree) -> Vec<i64> {
    let mut len = vec![0_i64; t.nodes.len()];
    for &(p, c) in &t.edges {
        let (a, b) = (t.nodes[p as usize], t.nodes[c as usize]);
        len[c as usize] = len[p as usize]
            + (i64::from(a.x) - i64::from(b.x)).abs()
            + (i64::from(a.y) - i64::from(b.y)).abs();
    }
    len
}

#[test]
fn high_degree_net_uses_pd() {
    let pins = random_net(5, 2000, 100_000);
    for alpha in [0.0, 0.45, 1.0] {
        let k = SteinerKnobs {
            pd_alpha: alpha,
            ..knobs()
        };
        let t = steiner(&pins, &k, lut());
        assert_valid(&t, &pins);
        assert_ne!(
            t,
            steiner(&pins, &flute_knobs(), lut()),
            "alpha {alpha}: 2000 pins get a PD tree, not FLUTE"
        );
    }
}

/// `log2(n)`, rounded up.
fn log2(n: u64) -> u64 {
    u64::from(64 - (n - 1).leading_zeros())
}

#[test]
fn pd_work_grows_as_n_log_n() {
    // Prim-Dijkstra over all pairs scans every node at every step, n^2 = 4e8 here; on the
    // spanning graph the sweeps, the heap and the Steinerisation stay within 64 n log2 n.
    let n = 20_000_u64;
    let pins = random_net(41, 20_000, 1_000_000);
    for alpha in [0.0, 0.45, 1.0] {
        let k = SteinerKnobs {
            pd_alpha: alpha,
            ..knobs()
        };
        let (t, work) = steiner_counted(&pins, &k, lut());
        assert_valid(&t, &pins);
        assert!(
            work <= 64 * n * log2(n),
            "alpha {alpha}: work {work} above 64 n log2 n = {}",
            64 * n * log2(n)
        );
        assert!(
            work >= n * log2(n),
            "alpha {alpha}: the sort alone is {work}"
        );
    }
}

#[test]
fn pd_degree_is_the_largest_net_that_gets_flute() {
    let pins = random_net(11, 200, 10_000);
    let at = |pd_degree| {
        steiner(
            &pins,
            &SteinerKnobs {
                pd_degree,
                ..knobs()
            },
            lut(),
        )
    };
    let (pd, fl) = (at(199), at(200));
    assert_valid(&pd, &pins);
    assert_valid(&fl, &pins);
    assert_eq!(pd, at(2), "199 < 200 pins: PD");
    assert_eq!(fl, at(usize::MAX), "200 pins with pd_degree 200: FLUTE");
    assert_ne!(pd, fl);
    assert!(fl.length() < pd.length(), "FLUTE is the shorter tree");
}

#[test]
fn pd_alpha_trades_wirelength_for_path_length() {
    let pins = random_net(21, 120, 10_000);
    let at = |a: f64| {
        let k = SteinerKnobs {
            pd_degree: 10,
            pd_alpha: a,
            ..knobs()
        };
        let t = steiner(&pins, &k, lut());
        assert_valid(&t, &pins);
        let paths: i64 = path_lengths(&t).iter().take(pins.len()).sum();
        (t.length(), paths)
    };
    let (wl0, pl0) = at(0.0);
    let (wl1, pl1) = at(1.0);
    assert!(
        wl0 < wl1,
        "alpha 0 is the shorter tree: {wl0} against {wl1}"
    );
    assert!(
        pl1 < pl0,
        "alpha 1 has the shorter paths: {pl1} against {pl0}"
    );
}

/// A tree in terms that do not depend on the input order: the pin IDs of the pins and the
/// position of the Steiner points.
fn canonical(t: &Tree, pins: &[(Point, u32)]) -> Vec<(String, String)> {
    let name = |i: u32| {
        let i = i as usize;
        if i < pins.len() {
            format!("pin{}", pins[i].1)
        } else {
            format!("steiner({},{})", t.nodes[i].x, t.nodes[i].y)
        }
    };
    t.edges.iter().map(|&(p, c)| (name(p), name(c))).collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(60))]

    #[test]
    fn input_order_does_not_change_tree(
        seed in any::<u64>(),
        n in prop_oneof![4_usize..=9, 10_usize..=30, 31_usize..=60],
        range in prop_oneof![Just(6_i32), Just(500_i32)],
        shuffle in any::<u64>(),
    ) {
        let pins = random_net(seed, n, range);
        // A low PD threshold sends the largest nets through Prim-Dijkstra.
        let k = SteinerKnobs { pd_degree: 40, ..knobs() };
        let t = steiner(&pins, &k, lut());
        assert_valid(&t, &pins);
        // The driver stays first; the sinks are permuted.
        let mut perm = pins.clone();
        let mut s = shuffle;
        for i in (2..n).rev() {
            let j = 1 + usize::try_from(next(&mut s) % u64::try_from(i).unwrap()).unwrap();
            perm.swap(i, j);
        }
        let u = steiner(&perm, &k, lut());
        assert_valid(&u, &perm);
        prop_assert_eq!(canonical(&t, &pins), canonical(&u, &perm));
        prop_assert_eq!(t.length(), u.length());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(40))]

    #[test]
    fn pd_tree_is_valid_and_independent_of_input_order(
        seed in any::<u64>(),
        n in 12_usize..=600,
        range in prop_oneof![Just(5_i32), Just(40), Just(1_000_000)],
        alpha in prop_oneof![Just(0.0_f64), Just(0.45), Just(1.0)],
        shuffle in any::<u64>(),
    ) {
        // The default `pd_degree` sends every net here to Prim-Dijkstra; small ranges put many
        // pins on one place, row or diagonal.
        let pins = random_net(seed, n, range);
        let k = SteinerKnobs { pd_alpha: alpha, ..knobs() };
        let (t, work) = steiner_counted(&pins, &k, lut());
        assert_valid(&t, &pins);
        let mut perm = pins.clone();
        let mut s = shuffle;
        for i in (2..n).rev() {
            let j = 1 + usize::try_from(next(&mut s) % u64::try_from(i).unwrap()).unwrap();
            perm.swap(i, j);
        }
        let (u, work_u) = steiner_counted(&perm, &k, lut());
        assert_valid(&u, &perm);
        prop_assert_eq!(canonical(&t, &pins), canonical(&u, &perm));
        prop_assert_eq!(work, work_u);
    }
}

/// The bounds of the Prim-Dijkstra tree on the spanning graph against the tree over all pairs
/// (`pd::tree_dense`): the mean ratios of wirelength and radius (the longest path from the
/// driver to a sink), and the ratios of one net. On these nets the largest are 1.0006, 1.043 and
/// 1.076. The four octants of the upper half plane alone give 1.0055 and 1.176 for the radius.
const GRAPH_MEAN_BOUND: f64 = 1.002;
const GRAPH_WL_BOUND: f64 = 1.06;
const GRAPH_RADIUS_BOUND: f64 = 1.1;

#[test]
fn the_graph_tree_is_close_to_the_all_pairs_tree() {
    for alpha in [0.0, 0.2, 0.45] {
        let k = SteinerKnobs {
            pd_alpha: alpha,
            ..knobs()
        };
        let (mut wl, mut rad, mut count) = (0.0_f64, 0.0_f64, 0.0_f64);
        let (mut worst_wl, mut worst_rad) = (0.0_f64, 0.0_f64);
        for round in 0..40_u64 {
            for n in [12_usize, 20, 40, 63, 150] {
                let pins = random_net(round * 1_000 + n as u64, n, 1_000_000);
                let (graph, _) = steiner_with(&pins, &k, lut(), pd::tree);
                let (all, _) = steiner_with(&pins, &k, lut(), pd::tree_dense);
                assert_valid(&graph, &pins);
                #[allow(clippy::cast_precision_loss)]
                let w = graph.length() as f64 / all.length() as f64;
                let r = radius(&graph, n).0 / radius(&all, n).0;
                wl += w;
                rad += r;
                count += 1.0;
                worst_wl = worst_wl.max(w);
                worst_rad = worst_rad.max(r);
            }
        }
        let (wl, rad) = (wl / count, rad / count);
        assert!(
            wl <= GRAPH_MEAN_BOUND && rad <= GRAPH_MEAN_BOUND,
            "alpha {alpha}: mean wirelength {wl}, mean radius {rad}"
        );
        assert!(
            worst_wl <= GRAPH_WL_BOUND && worst_rad <= GRAPH_RADIUS_BOUND,
            "alpha {alpha}: worst wirelength {worst_wl}, worst radius {worst_rad}"
        );
    }
}

#[test]
fn zero_length_net_is_single_point() {
    for n in [2, 3, 5, 12, 80] {
        let pins: Vec<(Point, u32)> = (0..n).map(|i| (pt(7, -3), i)).collect();
        let t = steiner(
            &pins,
            &SteinerKnobs {
                pd_degree: 50,
                ..knobs()
            },
            lut(),
        );
        assert_valid(&t, &pins);
        assert_eq!(
            t.nodes.len(),
            n as usize,
            "no Steiner point at one place: {n} pins"
        );
        assert!(t.nodes.iter().all(|p| *p == pt(7, -3)));
        assert_eq!(t.length(), 0);
    }
}

#[test]
fn work_depends_on_the_pins_only() {
    let pins = random_net(31, 50, 1000);
    let a = steiner_counted(&pins, &knobs(), lut());
    let b = steiner_counted(&pins, &knobs(), lut());
    assert_eq!(a, b);
    assert!(a.1 > 0);
}

#[test]
fn every_group_of_every_degree_has_a_solution() {
    let l = lut();
    for d in 4..=9 {
        for k in 0..super::lut::groups(d) {
            assert!(l.group(d, k).count() >= 1, "degree {d} group {k}");
        }
    }
    // Degree 4 holds 6 groups and 3 solutions: FLUTE08 Table I.
    let sols: usize = (0..6).map(|k| l.group(4, k).count()).sum();
    assert_eq!(sols, 1 + 1 + 2 + 2 + 2 + 2);
}

const POWV_D4: &str = "d=4\n1\n0$\n00\n2\n04$\n01$\n02\n02\n02\n";
const POST_D4: &[u8] = b"d=4\nIXDUU\nHXDUU\nHITTU\n";
/// The first group of degree 5 in the Steiner tree file.
const POST_D4_D5: &[u8] = b"d=4\nIXDUU\nHXDUU\nHITTU\nd=5\nJYhUgvf\n";

fn parse_err(powv: &[u8], post: &[u8]) -> String {
    let e = Lut::parse(powv, post).expect_err("malformed tables");
    assert_eq!(e.code().as_str(), "STN0001");
    e.message.clone()
}

#[test]
fn lut_bad_line_is_tim0402() {
    // A repeated group that refers to a group of the future, on line 14 of the file.
    let mut powv = String::from(POWV_D4);
    powv.push_str("d=5\n1\n0$\n0x\n");
    let m = parse_err(powv.as_bytes(), POST_D4_D5);
    assert!(m.starts_with("POWV9.dat line 14 "), "{m}");
    assert!(m.contains("expected a number"), "{m}");

    // A segment that is not a gap of the grid: 'Z' is 35.
    let m = parse_err(b"d=4\n1\n0Z\n", POST_D4);
    assert!(m.starts_with("POWV9.dat line 3 "), "{m}");
    assert!(m.contains("not a gap"), "{m}");

    // A parent that is not an earlier solution.
    let m = parse_err(b"d=4\n1\n0$\n00\n2\n04$\n21$\n", POST_D4);
    assert!(m.starts_with("POWV9.dat line 7 "), "{m}");
    assert!(m.contains("parent"), "{m}");

    // The first fault of the Steiner tree file, line 6: the file ends after the header of d=5.
    let mut powv = String::from(POWV_D4);
    powv.push_str("d=5\n1\n0$\n");
    let mut post = POST_D4.to_vec();
    post.extend_from_slice(b"d=5\n");
    let m = parse_err(powv.as_bytes(), &post);
    assert!(m.starts_with("POST9.dat line 6 "), "{m}");
    assert!(m.contains("unexpected end"), "{m}");

    // A neighbour outside the tree: 0xFF is 15 and 15, but d=4 has 6 nodes.
    let m = parse_err(POWV_D4.as_bytes(), b"d=4\nIX\xff\xff\xffU\n");
    assert!(m.starts_with("POST9.dat line 2 "), "{m}");
    assert!(m.contains("neighbour"), "{m}");

    // A truncated file, and no data at all.
    let m = parse_err(&POWV_D4.as_bytes()[..12], POST_D4);
    assert!(m.starts_with("POWV9.dat"), "{m}");
    let m = parse_err(b"", b"");
    assert!(m.contains("expected the section header d=4"), "{m}");
}

#[test]
fn lut_diagnostic_carries_a_span() {
    let e = Lut::parse(b"d=4\n1\n0Z\n", POST_D4).expect_err("bad segment");
    match &e.locations[..] {
        [craft_api::diag::Location::Span { file, start, .. }] => {
            assert_eq!(file, "POWV9.dat");
            assert_eq!(*start, 7);
        }
        other => panic!("expected one span, got {other:?}"),
    }
}

#[test]
fn flute_ctx_counts_table_work() {
    let pts: Vec<P> = [(0, 0), (4, 9), (7, 3), (2, 6), (9, 8)]
        .iter()
        .enumerate()
        .map(|(i, &(x, y))| P {
            x,
            y,
            id: u32::try_from(i).unwrap(),
        })
        .collect();
    let mut ctx = Ctx {
        lut: lut(),
        delta_den: flute::DEFAULT_DELTA_DEN,
        work: 0,
    };
    let raw = flute::solve(&pts, 3, &mut ctx);
    assert!(ctx.work > 0);
    assert!(raw.nodes.iter().filter(|p| p.id == VIRT).count() <= 3);
}

/// Prints the length of FLUTE against BI1S per degree for random nets: the measurement that
/// sets `BI1S_BOUND`. Run with `cargo nextest run -p sc-steiner --run-ignored only
/// measure_flute_against_bi1s --no-capture`.
#[test]
#[ignore = "measurement"]
fn measure_flute_against_bi1s() {
    let acc: usize = std::env::var("SC_MEASURE_ACC")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    let den: usize = std::env::var("SC_MEASURE_DELTA_DEN")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(flute::DEFAULT_DELTA_DEN);
    println!("accuracy {acc}, delta 1/{den}");
    println!("degree  nets  mean(FLUTE/BI1S)  max(FLUTE/BI1S)");
    for n in [10_usize, 12, 15, 20, 25, 30, 40] {
        let cnt: u32 = std::env::var("SC_MEASURE_NETS")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(40);
        let (mut sum, mut max, mut worst) = (0.0_f64, 0.0_f64, 0_u64);
        for c in 0..cnt {
            let pins = random_net(u64::from(c) * 7919 + n as u64, n, 1000);
            let k = SteinerKnobs {
                accuracy: acc,
                delta_den: den,
                ..flute_knobs()
            };
            let t = steiner(&pins, &k, lut());
            let pts: Vec<bi1s::Pt> = pins
                .iter()
                .map(|p| (i64::from(p.0.x), i64::from(p.0.y)))
                .collect();
            #[allow(clippy::cast_precision_loss)]
            let r = t.length() as f64 / bi1s::length(&pts) as f64;
            sum += r;
            if r > max {
                max = r;
                worst = u64::from(c) * 7919 + n as u64;
            }
        }
        println!(
            "{n:>6} {cnt:>5} {:>17.4} {max:>16.4}  worst seed {worst}",
            sum / f64::from(cnt)
        );
    }
}

/// Prints the wall time and the work count of the Prim-Dijkstra tree per net shape (random,
/// grid, one column, one place, ring) and size. Run with `cargo nextest run --release -p
/// sc-steiner --run-ignored only measure_shapes --no-capture`.
#[test]
#[ignore = "measurement"]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::cast_sign_loss,
    clippy::disallowed_methods,
    reason = "a measurement of wall time on generated nets"
)]
fn measure_shapes() {
    for n in [25_000_usize, 50_000, 100_000, 200_000] {
        let side = (n as f64).sqrt() as usize;
        let id = |i: usize| u32::try_from(i).unwrap();
        let mut ring: Vec<(Point, u32)> = (0..n)
            .map(|i| {
                let a = i as f64 * std::f64::consts::TAU / n as f64;
                (pt((1e6 * a.cos()) as i32, (1e6 * a.sin()) as i32), id(i))
            })
            .collect();
        ring[0].0 = pt(0, 0);
        let shapes: Vec<(&str, Vec<(Point, u32)>)> = vec![
            ("random", random_net(5, n, 10_000_000)),
            (
                "grid",
                (0..n)
                    .map(|i| {
                        (
                            pt(((i % side) * 1000) as i32, ((i / side) * 1000) as i32),
                            id(i),
                        )
                    })
                    .collect(),
            ),
            (
                "column",
                (0..n).map(|i| (pt(0, (i * 100) as i32), id(i))).collect(),
            ),
            ("same", (0..n).map(|i| (pt(500, 500), id(i))).collect()),
            ("ring", ring),
        ];
        for (name, pins) in shapes {
            let t0 = std::time::Instant::now();
            let (t, work) = steiner_counted(&pins, &knobs(), lut());
            println!(
                "{name:>7} n={n:>7} {:>8.2} s work/(n log n) {:>7.1} nodes {}",
                t0.elapsed().as_secs_f64(),
                work as f64 / (n as f64 * (n as f64).log2()),
                t.nodes.len()
            );
        }
    }
}

/// Sinks that share one place (the pins of a cell at one point, a stack of cells before
/// legalisation) and a driver elsewhere: FLUTE at every degree spans every pin, with the
/// length of the one wire from the driver to the place.
#[test]
fn flute_spans_the_pins_that_share_one_place() {
    for sinks in 2_usize..=60 {
        let mut pins = vec![(pt(1971, 2010), 7_u32)];
        pins.extend((0..sinks).map(|i| (pt(18, 10), u32::try_from(20 + i).unwrap())));
        let t = steiner(&pins, &flute_knobs(), lut());
        let reached: std::collections::BTreeSet<u32> =
            t.edges.iter().flat_map(|&(a, b)| [a, b]).collect();
        assert_eq!(
            reached.len(),
            t.nodes.len(),
            "{sinks} sinks: edges {:?}",
            t.edges
        );
        assert_valid(&t, &pins);
        assert_eq!(t.length(), 1953 + 2000, "{sinks} sinks");
    }
}

/// Two places with many pins each, and a net whose pins lie on a few places of a line.
#[test]
fn flute_spans_the_pins_of_a_few_shared_places() {
    for n in 10_usize..=48 {
        for places in 2_usize..=4 {
            let pins: Vec<(Point, u32)> = (0..n)
                .map(|i| {
                    let k = i32::try_from(i % places).unwrap();
                    (pt(100 * k, 37 * k * k), u32::try_from(3 * i + 1).unwrap())
                })
                .collect();
            let t = steiner(&pins, &flute_knobs(), lut());
            assert_valid(&t, &pins);
        }
    }
}
