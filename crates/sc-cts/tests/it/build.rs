//! Properties of whole builds on generated sinks (fixed seeds) and the determinism check.

use craft_core::geom::Point;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use sc_cts::dme::NONE;
use sc_cts::{
    BuildLimits, Built, DelayModel, GreedyDme, LevelCluster, NodeKind, TreeBuilder, TreeInput,
    WireRc, evaluate,
};

use crate::common::{WIRE, build, limits, model, model_130, random_sinks, sink};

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
    let key = craft_kernel::determinism_check(|| {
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
        gate_root: false,
    };
    let job = craft_kernel::Job::new(None);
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

/// The buffers from the root to each sink of a built tree.
fn buffers_to_sinks(b: &Built) -> Vec<u32> {
    let mut depth = vec![0u32; b.nodes.len()];
    let mut out = Vec::new();
    for (i, v) in b.nodes.iter().enumerate() {
        if i > 0 {
            depth[i] = depth[v.parent as usize];
        }
        match v.kind {
            NodeKind::Buffer(_) => depth[i] += 1,
            NodeKind::Sink(_) => out.push(depth[i]),
            _ => {}
        }
    }
    out
}

/// Limits of the tests of far nodes.
fn far_limits() -> BuildLimits {
    BuildLimits {
        max_slew_ps: 400.0,
        share: 0.9,
        skew_bound_ps: 0.0,
        cluster_size: 32,
        cluster_diameter_dbu: 60_000,
        max_detour_dbu: 50_000,
    }
}

/// A dense group of `n` sinks of `cap` fF at `(x, y)`, 1 um apart.
fn group(x: i32, y: i32, n: i32, cap: f64) -> Vec<sc_cts::Sink> {
    (0..n)
        .map(|i| sink(x + 1_000 * (i % 6), y + 1_000 * (i / 6), cap))
        .collect()
}

/// Five groups on a line; the bisection leaves the middle one alone in its cluster on the next
/// level. That group is heavy, so its buffer must stay strong: the buffer of the next level goes
/// above it and does not replace it with the cell that a light load would take. The six buffers
/// of the second level gather at one point over wires of 0 to 1.7 mm, so the bound also holds
/// the delay stage a node with a short wire takes there: without it the skew is 180 ps.
#[test]
fn a_lone_node_keeps_its_buffer_and_gets_the_buffer_of_the_level() {
    let m = model_130();
    let lim = far_limits();
    let mut sinks = group(0, 0, 30, 0.5);
    sinks.extend(group(100_000, 0, 30, 0.5));
    sinks.extend(group(1_500_000, 0, 30, 10.0));
    sinks.extend(group(3_500_000, 0, 30, 0.5));
    sinks.extend(group(3_600_000, 0, 30, 0.5));
    let job = craft_kernel::Job::new(None);
    let b = LevelCluster
        .build(
            &TreeInput {
                root: root(),
                sinks: &sinks,
                gate_root: false,
            },
            &m,
            &lim,
            &job,
        )
        .unwrap();
    let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert_eq!(ev.slew_over, 0, "worst slew {}", ev.worst_slew_ps);
    assert_eq!(b.over_limit, 0);
    let d = buffers_to_sinks(&b);
    let (lo, hi) = (d.iter().min().unwrap(), d.iter().max().unwrap());
    // Delay buffers of the levels may add some.
    assert!(hi - lo <= 2, "buffers to a sink from {lo} to {hi}");
    // 98 ps with the buffer of the level, 121 ps when it replaces the buffer below.
    assert!(ev.skew_ps() < 110.0, "skew {}", ev.skew_ps());
}

/// A heavy cluster and a single sink on one level: the buffer of the single sink is ahead by
/// more than a stage of the weakest cell, so it gets delay buffers. The tapping point cannot
/// give that much on a wire this weak, and without them the skew stays at the full gap.
#[test]
fn a_node_behind_its_level_gets_a_delay_buffer() {
    let m = model_130();
    let lim = BuildLimits {
        max_slew_ps: 1_000.0,
        ..far_limits()
    };
    let mut sinks = group(0, 0, 30, 20.0);
    sinks.push(sink(200_000, 0, 2.0));
    let job = craft_kernel::Job::new(None);
    let b = LevelCluster
        .build(
            &TreeInput {
                root: root(),
                sinks: &sinks,
                gate_root: false,
            },
            &m,
            &lim,
            &job,
        )
        .unwrap();
    let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    let stage = m.delay(0, m.cells[0].in_cap_ff);
    assert!(ev.skew_ps() <= stage, "skew {} stage {stage}", ev.skew_ps());
}

/// Sinks farther apart than a stage can reach, and a root far from them: repeaters on the way
/// keep every stage within the limits and the far sinks within half a stage of each other.
#[test]
fn far_sinks_and_a_far_root_get_repeaters_within_the_limits() {
    let m = model_130();
    let lim = BuildLimits {
        max_slew_ps: 400.0,
        share: 0.9,
        skew_bound_ps: 0.0,
        cluster_size: 32,
        cluster_diameter_dbu: 60_000,
        max_detour_dbu: 50_000,
    };
    let mut sinks = Vec::new();
    for &(x, y) in &[
        (0, 0),
        (6_000_000, 0),
        (0, 6_000_000),
        (6_000_000, 6_000_000),
        (3_000_000, 3_000_000),
    ] {
        sinks.push(sink(x, y, 2.0));
    }
    let job = craft_kernel::Job::new(None);
    let b = LevelCluster
        .build(
            &TreeInput {
                root: Point {
                    x: 9_000_000,
                    y: 9_000_000,
                },
                sinks: &sinks,
                gate_root: false,
            },
            &m,
            &lim,
            &job,
        )
        .unwrap();
    assert_eq!(b.over_limit, 0, "stages above a limit");
    let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert!(ev.reached.iter().all(|&r| r == 1));
    assert_eq!(ev.slew_over, 0);
    assert_eq!(ev.cap_over, 0);
    // No more than half a stage of the weakest cell at its smallest load, per stage kept: the
    // whole tree stays within two stages.
    let stage = m.delay(0, m.cells[0].in_cap_ff);
    assert!(
        ev.skew_ps() < 2.0 * stage,
        "skew {} stage {stage}",
        ev.skew_ps()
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
                gate_root: false,
            },
            &m,
            &lim,
            &craft_kernel::Job::new(None),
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

/// 35,000 sinks spread over a 5 mm square, as the registers of a large design without macros:
/// above the first levels the buffers are about as far apart as one stage reaches, so a level
/// of clusters drives two or three of them. Such levels must gather the nodes with repeaters
/// instead (two levels of repeaters and a cluster beat four levels of clusters at a ratio of
/// 1.3), so the tree stays shallow: the stages from the root pin to any sink, the repeaters of
/// distance included, are bounded by the distance over the reach of a stage plus the levels of
/// fanout.
#[test]
fn sparse_upper_levels_gather_and_keep_the_tree_shallow() {
    let side = 5_000_000;
    let sinks = random_sinks(35_000, side, 7);
    let m = model_130();
    let lim = far_limits();
    let at = Point { x: 0, y: side / 2 };
    let run = || {
        LevelCluster
            .build(
                &TreeInput {
                    root: at,
                    sinks: &sinks,
                    gate_root: false,
                },
                &m,
                &lim,
                &craft_kernel::Job::new(None),
            )
            .unwrap()
    };
    // The gathers plan their groups in parallel: the tree is the same at any thread count.
    let key = craft_kernel::determinism_check(|| {
        run()
            .nodes
            .iter()
            .map(|n| (n.kind, n.parent, n.at, n.wire_dbu, n.detour_dbu))
            .collect::<Vec<_>>()
    });
    let b = run();
    assert_eq!(key.len(), b.nodes.len());
    check_shape(&b);
    let e = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert!(e.reached.iter().all(|&r| r == 1));
    let depth = buffers_to_sinks(&b).into_iter().max().unwrap();
    let late = e.latency.iter().copied().fold(f64::MIN, f64::max);
    assert!(depth <= 16, "{depth} buffers on the deepest path");
    assert!(late < 5_000.0, "latency {late:.0} ps");
}

/// A tree of one far clock gate input (the clock reaches a gate through a long chain, as the
/// top of a gated clock does): the root buffer and the repeaters drive the wire to the pin, one
/// buffer for each stretch of at most one stage, and no buffer sits at the pin, which would add
/// a stage and a hop of no length.
#[test]
fn a_lone_far_gate_input_is_driven_by_the_chain_and_has_no_buffer_of_its_own() {
    let m = model_130();
    let lim = far_limits();
    let mut sinks = vec![sink(218_000, 1_069_000, 2.0)];
    sinks[0].direct = true;
    sinks[0].offset_ps = 1_900.0;
    let at = Point {
        x: 2_416_000,
        y: 14_000,
    };
    let b = LevelCluster
        .build(
            &TreeInput {
                root: at,
                sinks: &sinks,
                gate_root: false,
            },
            &m,
            &lim,
            &craft_kernel::Job::new(None),
        )
        .unwrap();
    check_shape(&b);
    assert_eq!(b.over_limit, 0);
    let e = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert!(e.reached.iter().all(|&r| r == 1));
    // 3253 um at a reach of 1363 um: three stretches, three buffers.
    let depth = buffers_to_sinks(&b);
    assert_eq!(depth, [3], "buffers from the root pin to the gate input");
    // The last hop is a full stretch to the pin, not a hop of no length to a buffer at it.
    let sink_at = b
        .nodes
        .iter()
        .position(|n| matches!(n.kind, NodeKind::Sink(_)))
        .unwrap();
    assert!(
        b.nodes[sink_at].wire_dbu > 1_000_000,
        "the last hop is a full stretch"
    );
}

/// A flop (sink 1, with delay stages to wait for the gate) and a far gate input (sink 0, direct,
/// with the offset of the tree below it): the two are 2 mm apart, more than one stage drives,
/// so they gather with repeaters at their centroid. The cluster that then joins the two
/// repeaters has no buffer of its own: the stage above drives their inputs. With a buffer there
/// the clock reached the gate through one stage more, behind a hop of no length.
fn gate_and_flop(root: Point) -> (Vec<sc_cts::Sink>, Built) {
    let m = model_130();
    let lim = far_limits();
    let mut sinks = vec![
        sink(218_000, 1_069_000, 3.8),
        sink(1_526_000, 1_743_000, 2.0),
    ];
    sinks[0].direct = true;
    sinks[0].offset_ps = 2_904.0;
    let b = LevelCluster
        .build(
            &TreeInput {
                root,
                sinks: &sinks,
                gate_root: false,
            },
            &m,
            &lim,
            &craft_kernel::Job::new(None),
        )
        .unwrap();
    (sinks, b)
}

#[test]
fn the_cluster_of_gathered_repeaters_at_the_top_has_no_buffer_of_its_own() {
    let at = Point {
        x: 2_416_000,
        y: 14_000,
    };
    let (sinks, b) = gate_and_flop(at);
    let (m, lim) = (model_130(), far_limits());
    check_shape(&b);
    assert_eq!(b.over_limit, 0);
    let e = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert!(e.reached.iter().all(|&r| r == 1));
    assert_eq!((e.slew_over, e.cap_over), (0, 0));
    // No buffer stands at the point where the two meet: the joint is a Steiner point.
    let joint = joint_of(&b);
    assert!(
        matches!(b.nodes[joint].kind, NodeKind::Steiner),
        "the joint of the two repeaters is {:?}",
        b.nodes[joint].kind
    );
    // Every buffer on the way to the gate drives a wire to the next node of the way, but the
    // gate's own at its pin: no stage stands behind a hop of no length.
    let path = path_to(&b, 0);
    for w in path.windows(2).skip(1) {
        if matches!(b.nodes[w[1]].kind, NodeKind::Buffer(_)) {
            assert!(
                b.nodes[w[0]].wire_dbu > 0,
                "buffer {} drives node {} with no wire",
                w[1],
                w[0]
            );
        }
    }
}

/// The nodes from sink `k` up to the root, the sink first.
fn path_to(b: &Built, k: u32) -> Vec<usize> {
    let mut at = b
        .nodes
        .iter()
        .position(|n| n.kind == NodeKind::Sink(k))
        .unwrap();
    let mut out = vec![at];
    while at != 0 {
        at = b.nodes[at].parent as usize;
        out.push(at);
    }
    out
}

/// The lowest node above both sinks of [`gate_and_flop`].
fn joint_of(b: &Built) -> usize {
    let flop = path_to(b, 1);
    *path_to(b, 0).iter().find(|i| flop.contains(i)).unwrap()
}

/// A lone flop on the clock port beside a gate input whose tree below is 2.9 ns late waits for
/// it: the flop gets delay stages for the whole offset (a whole stage is 177 ps here), and the
/// tuning leaves the two within the longest stem of each other.
#[test]
fn a_lone_port_flop_waits_for_a_late_gate() {
    let at = Point {
        x: 2_416_000,
        y: 14_000,
    };
    let (sinks, mut b) = gate_and_flop(at);
    let (m, lim) = (model_130(), far_limits());
    sc_cts::tune(
        &mut b,
        &sinks,
        &sc_cts::Corr::NONE,
        &m,
        &lim,
        sc_cts::tune::MODEL_ROUNDS,
        &craft_kernel::Job::new(None),
    )
    .unwrap();
    check_shape(&b);
    let e = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert_eq!((e.slew_over, e.cap_over), (0, 0));
    let t = sc_cts::node_times(&b, &sinks, &m);
    let lat = |k: u32| {
        let i = path_to(&b, k)[0];
        t.arrival[i] + sinks[k as usize].offset_ps
    };
    let stages = path_to(&b, 1)
        .iter()
        .filter(|&&i| matches!(b.nodes[i].kind, NodeKind::Buffer(_)))
        .count();
    assert!(stages > 12, "{stages} buffers above the flop");
    assert!(
        (lat(0) - lat(1)).abs() < 5.0,
        "gate {:.1} ps, flop {:.1} ps",
        lat(0),
        lat(1)
    );
}

/// The joint of the two repeaters holds both inputs, so the stage above it reaches less than
/// one stage that drives a single buffer input. A root pin between the two reaches is driven
/// by a repeater, not by the root buffer alone (a wire above the reach of the load it holds
/// breaks the slew limit).
#[test]
fn the_stage_above_the_joint_reaches_for_the_inputs_it_holds() {
    // The joint is at (872, 1406) um; the root is 1.32 mm to its right.
    let at = Point {
        x: 2_192_000,
        y: 1_406_000,
    };
    let (sinks, b) = gate_and_flop(at);
    let (m, lim) = (model_130(), far_limits());
    check_shape(&b);
    assert_eq!(b.over_limit, 0, "stages above a limit");
    let e = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert_eq!((e.slew_over, e.cap_over), (0, 0));
    // Above the joint: the root buffer and a repeater on the 1.32 mm.
    let joint = joint_of(&b);
    let above = path_to(&b, 0)
        .into_iter()
        .skip_while(|&i| i != joint)
        .filter(|&i| matches!(b.nodes[i].kind, NodeKind::Buffer(_)))
        .count();
    assert_eq!(above, 2, "buffers above the joint");
}

/// A lone flop keeps the buffer that drives its pin: only a gate input goes without.
#[test]
fn a_lone_far_flop_keeps_its_own_buffer() {
    let m = model_130();
    let lim = far_limits();
    let sinks = vec![sink(218_000, 1_069_000, 2.0)];
    let at = Point {
        x: 2_416_000,
        y: 14_000,
    };
    let b = LevelCluster
        .build(
            &TreeInput {
                root: at,
                sinks: &sinks,
                gate_root: false,
            },
            &m,
            &lim,
            &craft_kernel::Job::new(None),
        )
        .unwrap();
    check_shape(&b);
    assert_eq!(b.over_limit, 0);
    let s = b
        .nodes
        .iter()
        .position(|n| n.kind == NodeKind::Sink(0))
        .unwrap();
    let parent = &b.nodes[b.nodes[s].parent as usize];
    assert!(matches!(parent.kind, NodeKind::Buffer(_)));
    assert_eq!(parent.at, b.nodes[s].at, "the buffer stands at the pin");
}

/// Registers and the inputs of 48 clock gates in one area, the gates with offsets (the latency
/// of their trees) from 300 to 864 ps, more than a level of the tree apart.
fn gated_area() -> (Built, Vec<sc_cts::Sink>, BuildLimits) {
    let lim = far_limits();
    let mut sinks = group(0, 0, 96, 2.0);
    for k in 0..48 {
        let mut g = sink(500 + 2_000 * (k % 8), 500 + 2_000 * (k / 8), 2.0);
        g.offset_ps = 300.0 + 12.0 * f64::from(k);
        g.direct = true;
        sinks.push(g);
    }
    let b = LevelCluster
        .build(
            &TreeInput {
                root: Point { x: 0, y: 100_000 },
                sinks: &sinks,
                gate_root: false,
            },
            &model_130(),
            &lim,
            &craft_kernel::Job::new(None),
        )
        .unwrap();
    check_shape(&b);
    (b, sinks, lim)
}

/// A gate joins the first level that reaches its offset and every node of a level is padded
/// toward the latest of the level, never past it (whole stages and a stem for the rest); the
/// tuning of `cts.build` then pads the points below the early inputs. The gate inputs have
/// offsets 12 ps apart, which no delay stage resolves, so a gate input may stay early: the
/// tree below its gate takes that up. The tuning judges the latest sink against the earliest
/// register, never makes it worse, and leaves the registers within a stage of the weakest cell
/// of the latest sink.
#[test]
fn gates_between_two_levels_are_padded_to_their_level() {
    let m = model_130();
    let stage = m.delay(0, m.cells[0].in_cap_ff);
    let (mut b, sinks, lim) = gated_area();
    let built = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert!(built.reached.iter().all(|&r| r == 1));
    assert!(b.stem_dbu > 0, "no stem");
    // The latest sink against the earliest register.
    let spread = |e: &sc_cts::Evaluation| {
        let lo = e
            .latency
            .iter()
            .zip(&sinks)
            .filter(|(_, s)| !s.direct)
            .map(|(l, _)| *l)
            .fold(f64::INFINITY, f64::min);
        e.max_ps - lo
    };
    let out = sc_cts::tune(
        &mut b,
        &sinks,
        &sc_cts::Corr::NONE,
        &m,
        &lim,
        sc_cts::tune::MODEL_ROUNDS,
        &craft_kernel::Job::new(None),
    )
    .unwrap();
    let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert!(ev.reached.iter().all(|&r| r == 1));
    assert!(
        spread(&ev) <= spread(&built) + 1e-9,
        "tuned {:.2} ps, built {:.2} ps",
        spread(&ev),
        spread(&built)
    );
    assert!(
        (out.skew_after_ps - spread(&ev)).abs() < 1e-6,
        "the tuning reports {:.2} ps, the tree has {:.2} ps",
        out.skew_after_ps,
        spread(&ev)
    );
    assert!(
        spread(&ev) < stage,
        "spread {:.2} ps, stage {stage:.1} ps",
        spread(&ev)
    );
}

/// The gate stages are planned in parallel and appended in node order: the tree is the same at
/// any thread count.
#[test]
fn gate_stages_are_the_same_at_any_thread_count() {
    let key = craft_kernel::determinism_check(|| {
        gated_area()
            .0
            .nodes
            .iter()
            .map(|n| (n.kind, n.parent, n.at, n.wire_dbu, n.detour_dbu))
            .collect::<Vec<_>>()
    });
    assert!(
        key.iter().any(|n| matches!(n.0, NodeKind::Buffer(_))),
        "no buffer"
    );
}
