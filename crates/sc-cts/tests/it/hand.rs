//! Trees computed by hand.

use sc_core::geom::Point;
use sc_cts::{LevelCluster, NodeKind, TreeBuilder, TreeInput, WireRc, evaluate};

use crate::common::{WIRE, build, limits, model, sink};

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

/// Two sinks 100 um apart, 2 and 8 fF, in one cluster. The tapping point (Tsay, eq. 5) is at
/// `x = r L (C_b + c L / 2) / (r L (c L + C_a + C_b))` from the first sink:
/// `r L = 1.66e-7 * 1e5 = 0.0166`, `c L = 21.5`, so `x = 0.0166 * 18.75 / (0.0166 * 31.5)
/// = 0.595238`, 59 524 DBU. The buffer of the cluster sits there; both sinks see the same
/// Elmore delay.
#[test]
fn two_sinks_meet_at_the_zero_skew_point() {
    let m = model(WIRE);
    let mut lim = limits();
    lim.cluster_diameter_dbu = 200_000;
    let sinks = [sink(0, 0, 2.0), sink(100_000, 0, 8.0)];
    let b = build(p(50_000, 50_000), &sinks, &m, &lim);
    let kinds: Vec<NodeKind> = b.nodes.iter().map(|n| n.kind).collect();
    assert_eq!(kinds[0], NodeKind::Root);
    // The root buffer at the root pin, then the buffer of the cluster.
    assert!(matches!(kinds[1], NodeKind::Buffer(_)), "{kinds:?}");
    assert_eq!((b.nodes[1].at, b.nodes[1].wire_dbu), (p(50_000, 50_000), 0));
    assert!(matches!(kinds[2], NodeKind::Buffer(_)), "{kinds:?}");
    assert_eq!(b.nodes[2].at, p(59_524, 0));
    // The wire of the root buffer is the distance to the cluster buffer.
    assert_eq!(b.nodes[2].wire_dbu, 9_524 + 50_000);
    let wires: Vec<(NodeKind, i64)> = b.nodes[3..].iter().map(|n| (n.kind, n.wire_dbu)).collect();
    assert_eq!(
        wires,
        [(NodeKind::Sink(0), 59_524), (NodeKind::Sink(1), 40_476)]
    );
    let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    // Rounding to the DBU leaves at most the delay of one DBU of wire.
    assert!(ev.skew_ps() < WIRE.elmore(1, 10.0), "{ev:?}");
    assert!(ev.min_ps > 0.0);
    assert_eq!(ev.reached, [1, 1]);
    assert_eq!(ev.buffers, 2);
}

/// A sink that needs 30 ps more than its neighbour: the tapping point sits on it and the wire to
/// the other sink is a detour of length `l` with `r l (c l / 2 + C) = 30`. With
/// `r = c = 1e-4` and `C = 5`: `5e-9 l^2 + 5e-4 l = 30`, `l = 42 195.4`, rounded up to 42 196.
#[test]
fn a_late_sink_makes_a_detour() {
    let w = WireRc { r: 1e-4, c: 1e-4 };
    let m = model(w);
    let mut lim = limits();
    lim.cluster_diameter_dbu = 200_000;
    let mut sinks = [sink(0, 0, 5.0), sink(10_000, 0, 5.0)];
    sinks[1].offset_ps = 30.0;
    let b = build(p(5_000, 0), &sinks, &m, &lim);
    let s0 = b
        .nodes
        .iter()
        .find(|n| n.kind == NodeKind::Sink(0))
        .unwrap();
    let s1 = b
        .nodes
        .iter()
        .find(|n| n.kind == NodeKind::Sink(1))
        .unwrap();
    assert_eq!((s0.wire_dbu, s0.detour_dbu), (42_196, 32_196));
    assert_eq!((s1.wire_dbu, s1.detour_dbu), (0, 0));
    assert_eq!(b.nodes[s1.parent as usize].at, p(10_000, 0));
    let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert!(ev.skew_ps() < w.elmore(1, 10.0), "{ev:?}");
    assert_eq!(ev.detour_dbu, 32_196);
}

/// The detour is capped: with a cap of 1000 DBU the same pair keeps most of its skew.
#[test]
fn the_detour_is_capped() {
    let w = WireRc { r: 1e-4, c: 1e-4 };
    let m = model(w);
    let mut lim = limits();
    lim.cluster_diameter_dbu = 200_000;
    lim.max_detour_dbu = 1_000;
    let mut sinks = [sink(0, 0, 5.0), sink(10_000, 0, 5.0)];
    sinks[1].offset_ps = 30.0;
    let b = build(p(5_000, 0), &sinks, &m, &lim);
    let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert_eq!(ev.detour_dbu, 1_000);
    // The tapping point is on the late sink; the wire of 11 000 DBU to the other gives
    // 1e-4 * 11000 * (0.55 + 5) = 6.105 ps of the 30.
    let left = 30.0 - w.elmore(11_000, 5.0);
    assert!(
        (ev.skew_ps() - left).abs() < 1e-6,
        "{} {left}",
        ev.skew_ps()
    );
}

/// A gate input whose offset is the 400 ps latency of the tree below it: the registers next
/// to it get delay buffers until the rest is less than one buffer stage, not a detour of
/// millimetres.
#[test]
fn a_gate_offset_takes_delay_buffers() {
    let m = model(WIRE);
    let lim = limits();
    let mut sinks: Vec<_> = (0..8).map(|k| sink(k * 2_000, 0, 2.0)).collect();
    let mut gate = sink(20_000, 5_000, 3.0);
    gate.offset_ps = 400.0;
    gate.direct = true;
    sinks.push(gate);
    let b = build(p(0, 50_000), &sinks, &m, &lim);
    let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert!(ev.reached.iter().all(|&r| r == 1));
    // 400 ps over stages of 60 to 80 ps: at least four delay buffers.
    assert!(ev.buffers >= 5, "{ev:?}");
    // What the buffers could not balance is less than one stage.
    assert!(ev.skew_ps() < 80.0, "{ev:?}");
    assert!(ev.detour_dbu <= lim.max_detour_dbu, "{ev:?}");
    // The gate is reached with its offset in the latency.
    let gl = ev.latency[8];
    assert!(gl >= 400.0, "{gl}");
}

/// The level builder with the same gate: the registers' single node waits for the gate's level
/// behind delay buffers, so the gate and the registers end within one buffer stage.
#[test]
fn the_level_builder_delays_the_registers_of_a_gate() {
    let m = model(WIRE);
    let lim = limits();
    let mut sinks: Vec<_> = (0..8).map(|k| sink(k * 2_000, 0, 2.0)).collect();
    let mut gate = sink(20_000, 5_000, 3.0);
    gate.offset_ps = 400.0;
    gate.direct = true;
    sinks.push(gate);
    let b = LevelCluster
        .build(
            &TreeInput {
                root: p(0, 50_000),
                sinks: &sinks,
            },
            &m,
            &lim,
            &sc_kernel::Job::new(None),
        )
        .unwrap();
    let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert!(ev.reached.iter().all(|&r| r == 1));
    assert!(ev.buffers >= 5, "{ev:?}");
    assert!(ev.skew_ps() < 80.0, "{ev:?}");
    assert!(ev.latency[8] >= 400.0);
}
