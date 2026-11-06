//! Properties of whole builds on generated sinks (fixed seeds) and the determinism check.

use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use sc_core::geom::Point;
use sc_cts::dme::NONE;
use sc_cts::{
    BuildLimits, Built, GreedyDme, LevelCluster, NodeKind, TreeBuilder, TreeInput, WireRc, evaluate,
};

use crate::common::{WIRE, build, limits, model, model_130, random_sinks};

fn root() -> Point {
    Point { x: 0, y: 0 }
}

/// Parents come before children, every node but the root has a parent, and the wire of each
/// node is at least the distance to its parent plus its detour.
fn check_shape(b: &Built) {
    assert_eq!(b.nodes[0].kind, NodeKind::Root);
    assert_eq!(b.nodes[0].parent, NONE);
    for (i, n) in b.nodes.iter().enumerate().skip(1) {
        assert!((n.parent as usize) < i, "node {i} before its parent");
        let q = b.nodes[n.parent as usize].at;
        let d = i64::from((n.at.x - q.x).abs()) + i64::from((n.at.y - q.y).abs());
        assert_eq!(n.wire_dbu, d + n.detour_dbu, "node {i}");
        let pk = b.nodes[n.parent as usize].kind;
        assert!(
            !matches!(pk, NodeKind::Sink(_)),
            "node {i} hangs below a sink"
        );
    }
}

/// Every sink is reached exactly once, the shape holds, and every stage keeps its limits
/// unless the build counted it.
#[test]
fn every_sink_is_reached_once_within_the_limits() {
    let m = model(WIRE);
    let lim = limits();
    for (n, side, seed) in [
        (1, 1_000, 1),
        (2, 50_000, 2),
        (17, 80_000, 3),
        (300, 300_000, 4),
        (2_000, 400_000, 5),
    ] {
        let sinks = random_sinks(n, side, seed);
        let b = build(root(), &sinks, &m, &lim);
        check_shape(&b);
        let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
        assert!(ev.reached.iter().all(|&r| r == 1), "n = {n}");
        // A stage above a limit is one the build counted (a merge whose wire is too long for
        // the strongest cell).
        assert!(
            (ev.slew_over, ev.cap_over) == (0, 0) || b.over_limit > 0,
            "n = {n}: {ev:?}"
        );
        if n <= 300 {
            assert_eq!(b.over_limit, 0, "n = {n}");
        }
        assert!(ev.buffers >= 1 && ev.wire_dbu > 0 || n == 1, "n = {n}");
        assert!(b.clusters as usize <= n && b.clusters >= 1, "n = {n}");
    }
}

/// With a resistive wire that balances in short detours, a zero-skew build has zero skew under
/// the Elmore delay up to the rounding to the database unit, at every size (property test
/// with a fixed seed).
#[test]
fn zero_skew_builds_have_zero_elmore_skew() {
    let w = WireRc { r: 2e-5, c: 2e-4 };
    let m = model(w);
    let mut lim = limits();
    lim.max_detour_dbu = 10_000_000;
    let cfg = Config {
        cases: 24,
        failure_persistence: None,
        ..Config::default()
    };
    let mut runner =
        TestRunner::new_with_rng(cfg, TestRng::from_seed(RngAlgorithm::ChaCha, &[7; 32]));
    runner
        .run(&(2usize..400, 1u64..1_000_000), |(n, seed)| {
            let sinks = random_sinks(n, 200_000, seed);
            let b = build(root(), &sinks, &m, &lim);
            let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
            prop_assert!(ev.reached.iter().all(|&r| r == 1));
            // Each level rounds once; a tree has fewer than 2 n levels.
            let tol = 2.0 * n as f64 * w.elmore(1, 500.0);
            prop_assert!(
                ev.skew_ps() <= tol,
                "n {} skew {} tol {}",
                n,
                ev.skew_ps(),
                tol
            );
            Ok(())
        })
        .unwrap();
}

/// A bound lets the build leave skew up to the bound and saves wire.
#[test]
fn a_skew_bound_saves_wire() {
    let w = WireRc { r: 2e-5, c: 2e-4 };
    let m = model(w);
    let mut lim = limits();
    lim.max_detour_dbu = 10_000_000;
    let sinks = random_sinks(500, 200_000, 11);
    let zero = evaluate(
        &build(root(), &sinks, &m, &lim),
        &sinks,
        &m,
        lim.max_slew_ps,
    );
    lim.skew_bound_ps = 20.0;
    let bounded = evaluate(
        &build(root(), &sinks, &m, &lim),
        &sinks,
        &m,
        lim.max_slew_ps,
    );
    assert!(
        bounded.wire_dbu < zero.wire_dbu,
        "{} {}",
        bounded.wire_dbu,
        zero.wire_dbu
    );
    // The bound is used, and kept up to the rounding of each level.
    assert!(bounded.skew_ps() > 1.0, "{}", bounded.skew_ps());
    assert!(
        bounded.skew_ps() <= 20.0 + 1000.0 * w.elmore(1, 500.0),
        "{}",
        bounded.skew_ps()
    );
}

/// The tree is the same at 1, 2 and 8 threads (and twice at 8): several rounds use the index.
#[test]
fn the_tree_is_the_same_at_any_thread_count() {
    let m = model(WIRE);
    let lim = limits();
    let sinks = random_sinks(6_000, 1_500_000, 21);
    let key = sc_kernel::determinism_check(|| {
        let b = build(root(), &sinks, &m, &lim);
        b.nodes
            .iter()
            .map(|n| (n.kind, n.parent, n.at, n.wire_dbu, n.detour_dbu))
            .collect::<Vec<_>>()
    });
    assert!(key.len() > 6_000);
}

/// On a weak clock wire the tapping point cannot balance two buffer levels: the level builder,
/// which gives every sink the same number of buffers and balances each level by the cell
/// choice, leaves far less skew under the model than merges with buffers per merge.
#[test]
fn the_level_builder_balances_better_than_pairwise_merges() {
    let m = model_130();
    let lim = BuildLimits {
        max_slew_ps: 200.0,
        share: 0.9,
        skew_bound_ps: 0.0,
        cluster_size: 32,
        cluster_diameter_dbu: 60_000,
        max_detour_dbu: 50_000,
    };
    let sinks = random_sinks(2_000, 500_000, 3);
    let input = TreeInput {
        root: root(),
        sinks: &sinks,
    };
    let job = sc_kernel::Job::new(None);
    let level = LevelCluster.build(&input, &m, &lim, &job).unwrap();
    let greedy = GreedyDme.build(&input, &m, &lim, &job).unwrap();
    let (l, g) = (
        evaluate(&level, &sinks, &m, lim.max_slew_ps),
        evaluate(&greedy, &sinks, &m, lim.max_slew_ps),
    );
    assert!(l.reached.iter().all(|&r| r == 1) && g.reached.iter().all(|&r| r == 1));
    assert!(l.skew_ps() < 200.0, "level {}", l.skew_ps());
    assert!(
        2.0 * l.skew_ps() < g.skew_ps(),
        "level {} greedy {}",
        l.skew_ps(),
        g.skew_ps()
    );
}

/// Clusters that size and diameter allow but the strongest cell cannot drive within the slew
/// limit are split again: no stage leaf is above the limit.
#[test]
fn clusters_are_split_by_the_electrical_limits() {
    let m = model_130();
    let lim = BuildLimits {
        max_slew_ps: 200.0,
        share: 0.9,
        skew_bound_ps: 0.0,
        cluster_size: 100_000,
        cluster_diameter_dbu: i64::MAX,
        max_detour_dbu: 50_000,
    };
    let sinks = random_sinks(400, 200_000, 9);
    let b = sc_cts::GreedyDme
        .build(
            &TreeInput {
                root: root(),
                sinks: &sinks,
            },
            &m,
            &lim,
            &sc_kernel::Job::new(None),
        )
        .unwrap();
    let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert!(b.clusters > 1, "{}", b.clusters);
    assert_eq!(
        (ev.slew_over, ev.cap_over, b.over_limit),
        (0, 0, 0),
        "{ev:?}"
    );
}
