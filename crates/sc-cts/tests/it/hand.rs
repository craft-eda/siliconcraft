//! Trees computed by hand.

use craft_core::geom::Point;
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
                gate_root: false,
            },
            &m,
            &lim,
            &craft_kernel::Job::new(None),
        )
        .unwrap();
    let ev = evaluate(&b, &sinks, &m, lim.max_slew_ps);
    assert!(ev.reached.iter().all(|&r| r == 1));
    assert!(ev.buffers >= 5, "{ev:?}");
    assert!(ev.skew_ps() < 80.0, "{ev:?}");
    assert!(ev.latency[8] >= 400.0);
}

/// The tabled model with delay `100 + 2 C + 0.5 s` (C the load in fF, s the input slew in ps)
/// and output slew `20 + C`, on a wire of no resistance and 0.2 fF per DBU, read on the
/// Steiner wire of each stage with `steiner`, else on the planned wire.
fn tabled(steiner: bool) -> sc_cts::Tabled {
    let slews = vec![0.0, 400.0];
    let loads = vec![0.0, 200.0];
    let mut delay = Vec::new();
    let mut slew = Vec::new();
    for &s in &slews {
        for &c in &loads {
            delay.push(100.0 + 2.0 * c + 0.5 * s);
            slew.push(20.0 + c);
        }
    }
    let cell = sc_cts::CellModel {
        name: "b".to_owned(),
        in_cap_ff: 1.0,
        in_pin: None,
        d0_ps: 0.0,
        r_kohm: 0.0,
        s0_ps: 0.0,
        rs_kohm: 0.0,
        max_cap_ff: 1000.0,
        area_um2: 1.0,
        width_dbu: 0,
    };
    sc_cts::Tabled {
        wire: WireRc { r: 0.0, c: 0.2 },
        cells: vec![cell],
        tables: vec![sc_cts::StageTable {
            slews,
            loads,
            delay,
            worst_slew: slew.clone(),
            slew,
        }],
        slew_k: 4.0_f64.ln(),
        in_slew_ps: 100.0,
        steiner: steiner.then(|| sc_steiner::SteinerKnobs::new(9, 0.3)),
    }
}

fn node(kind: NodeKind, parent: u32, at: Point, wire: i64, detour: i64) -> sc_cts::BuiltNode {
    sc_cts::BuiltNode {
        kind,
        parent,
        at,
        wire_dbu: wire,
        detour_dbu: detour,
        stage: sc_cts::Stage::Cluster,
    }
}

/// A buffer 100 DBU from its one sink of 5 fF, with a planned wire of 500 DBU (400 of it a
/// detour). The timer and the router make the 100 DBU of the Steiner tree, so the stage is
/// loaded with 5 + 0.2 * 100 = 25 fF and its delay is 100 + 2 * 25 + 0.5 * 100 = 200 ps at the
/// slew of the root pin (100 ps, the wire adds none). The planned wire gives 105 fF and 360 ps:
/// 160 ps more than the stage the timer times.
#[test]
fn a_stage_is_loaded_with_the_wire_that_is_built() {
    let b = sc_cts::Built {
        nodes: vec![
            node(NodeKind::Root, sc_cts::dme::NONE, p(0, 0), 0, 0),
            node(NodeKind::Buffer(0), 0, p(0, 0), 0, 0),
            node(NodeKind::Sink(0), 1, p(100, 0), 500, 400),
        ],
        clusters: 1,
        over_limit: 0,
        root_slew_ps: 100.0,
        root_fall_slew_ps: 100.0,
        root_drive: None,
        stem_dbu: 0,
    };
    let sinks = [sink(100, 0, 5.0)];
    let built = evaluate(&b, &sinks, &tabled(true), 400.0);
    assert_eq!(built.latency[0], 200.0, "{built:?}");
    let planned = evaluate(&b, &sinks, &tabled(false), 400.0);
    assert_eq!(planned.latency[0], 360.0, "{planned:?}");
}

/// The slew passes down: the second of two buffers reads its delay at the slew the first gives
/// it. The first drives the second (1 fF) at no distance: delay 100 + 2 + 50 = 152 ps at the
/// root slew of 100 ps, output slew 21 ps; the second drives the 5 fF sink at no distance:
/// delay 100 + 10 + 0.5 * 21 = 120.5 ps. The latency is 272.5 ps; at the assumed slew of
/// 100 ps for both it would be 312 ps.
#[test]
fn the_input_slew_of_a_buffer_comes_from_the_stage_above() {
    let o = p(0, 0);
    let b = sc_cts::Built {
        nodes: vec![
            node(NodeKind::Root, sc_cts::dme::NONE, o, 0, 0),
            node(NodeKind::Buffer(0), 0, o, 0, 0),
            node(NodeKind::Buffer(0), 1, o, 0, 0),
            node(NodeKind::Sink(0), 2, o, 0, 0),
        ],
        clusters: 1,
        over_limit: 0,
        root_slew_ps: 100.0,
        root_fall_slew_ps: 100.0,
        root_drive: None,
        stem_dbu: 0,
    };
    let sinks = [sink(0, 0, 5.0)];
    let ev = evaluate(&b, &sinks, &tabled(true), 400.0);
    assert_eq!(ev.latency[0], 272.5, "{ev:?}");
}

/// Two buffers under the root buffer, one of them 50 ps early: its sink has no offset, the
/// other's has 50 ps.
fn two_subtrees() -> (sc_cts::Built, [sc_cts::Sink; 2]) {
    let b = sc_cts::Built {
        nodes: vec![
            node(NodeKind::Root, sc_cts::dme::NONE, p(300, 0), 0, 0),
            node(NodeKind::Buffer(0), 0, p(300, 0), 0, 0),
            node(NodeKind::Buffer(0), 1, p(100, 0), 200, 0),
            node(NodeKind::Buffer(0), 1, p(500, 0), 200, 0),
            node(NodeKind::Sink(0), 2, p(110, 0), 10, 0),
            node(NodeKind::Sink(1), 3, p(510, 0), 10, 0),
        ],
        clusters: 2,
        over_limit: 0,
        root_slew_ps: 100.0,
        root_fall_slew_ps: 100.0,
        root_drive: None,
        stem_dbu: 0,
    };
    let mut sinks = [sink(110, 0, 5.0), sink(510, 0, 5.0)];
    sinks[1].offset_ps = 50.0;
    (b, sinks)
}

/// The leveling of a build slows the early buffer by its slack: a stem toward its driver (its
/// own wire, read at its slew) or delay stages, and the skew is gone within the tolerance of
/// the leveling. The padding is real wire or real buffers: the tree has more of one of them
/// after.
#[test]
fn the_tuning_slows_the_early_subtree_by_its_slack() {
    let m = tabled(true);
    let mut lim = crate::common::limits();
    lim.max_slew_ps = 1000.0;
    let (mut b, sinks) = two_subtrees();
    let before = evaluate(&b, &sinks, &m, 1000.0);
    assert!((before.skew_ps() - 50.0).abs() < 1e-6, "{before:?}");
    let wire0 = before.wire_dbu;
    let out = sc_cts::tune(
        &mut b,
        &sinks,
        &sc_cts::Corr::NONE,
        &m,
        &lim,
        8,
        &craft_kernel::Job::new(None),
    )
    .unwrap();
    let after = evaluate(&b, &sinks, &m, 1000.0);
    assert!(
        after.skew_ps() <= sc_cts::tune::LEVEL_TOL_PS,
        "{out:?} {after:?}"
    );
    assert!(out.pads >= 1 && out.rounds >= 1, "{out:?}");
    assert!(out.stem_dbu > 0 || out.stages > 0, "{out:?}");
    // The stem of the early buffer points at its driver, so it takes wire from the stage
    // above instead of adding any here.
    assert_eq!(after.wire_dbu, wire0, "{after:?}");
    // Only the early subtree is slowed: the latest latency does not grow.
    assert!(after.max_ps <= before.max_ps + 1e-9, "{before:?} {after:?}");
    // Parents still come before children.
    for (i, v) in b.nodes.iter().enumerate().skip(1) {
        assert!((v.parent as usize) < i);
    }
}

/// The balance across gates stops at the resolution of the knobs, not at a fixed tolerance:
/// what is left is below the resolution, and a pad rounds down, so the latest latency never
/// moves up and no sink ends past it.
#[test]
fn the_balance_pads_down_to_the_resolution_of_the_knobs() {
    let m = tabled(true);
    let mut lim = crate::common::limits();
    lim.max_slew_ps = 1000.0;
    let (mut b, sinks) = two_subtrees();
    let before = evaluate(&b, &sinks, &m, 1000.0);
    let out = sc_cts::tune_to(
        &mut b,
        &sinks,
        &sc_cts::Corr::NONE,
        &[],
        &m,
        &lim,
        sc_cts::Rule::Resolution,
        8,
        None,
        &craft_kernel::Job::new(None),
    )
    .unwrap();
    let after = evaluate(&b, &sinks, &m, 1000.0);
    assert!(out.pads >= 1, "{out:?}");
    assert!(
        out.resolution_ps >= 0.0 && out.resolution_ps.is_finite(),
        "{out:?}"
    );
    assert!(
        after.max_ps <= before.max_ps + 1e-9,
        "the latest moved up: {before:?} {after:?}"
    );
    assert!(
        out.residual_ps <= out.resolution_ps,
        "left {} ps, resolution {} ps: {out:?}",
        out.residual_ps,
        out.resolution_ps
    );
    // The tolerance of the leveling is gone: the skew left is within the resolution too.
    assert!(
        after.skew_ps() <= out.resolution_ps,
        "{} ps left: {out:?}",
        after.skew_ps()
    );
}

/// The correction of a gate input follows the slew the input has in the tree as it is: a
/// curve of 0.1 ps per ps of slew gives a sink behind a slower stage a later latency by the
/// curve at its own slew, and a sink with no curve gets none.
#[test]
fn the_correction_of_a_gate_input_follows_its_slew() {
    use sc_cts::{Corr, sink_latencies};
    let m = tabled(true);
    let (b, sinks) = two_subtrees();
    let curve: Vec<f64> = sc_cts::tune::SLEWS.iter().map(|s| 0.1 * s).collect();
    let curves = vec![curve, Vec::new()];
    let t = sc_cts::node_times(&b, &sinks, &m);
    let plain = sink_latencies(&b, &sinks, &Corr::NONE, &t);
    let with = sink_latencies(
        &b,
        &sinks,
        &Corr {
            fixed: &[3.0, 0.0],
            curves: &curves,
        },
        &t,
    );
    let at = |s: usize| {
        b.nodes
            .iter()
            .position(|v| matches!(v.kind, NodeKind::Sink(k) if k as usize == s))
            .unwrap()
    };
    let slew = t.slew[at(0)];
    assert!(slew > 0.0 && slew < 800.0, "{slew}");
    assert!((with[0] - plain[0] - (3.0 + 0.1 * slew)).abs() < 1e-9);
    assert!((with[1] - plain[1]).abs() < 1e-12);
    // Between the points of the table the change is linear, and beyond them it is held.
    let c = &curves[0];
    assert!((sc_cts::below_change(c, 75.0) - 7.5).abs() < 1e-9);
    assert_eq!(sc_cts::below_change(c, 5000.0), 80.0);
    assert_eq!(sc_cts::below_change(c, -1.0), 0.0);
    assert_eq!(sc_cts::below_change(&c[..3], 75.0), 0.0);
}

/// A buffer and its one sink of 5 fF planned at one point. Two cells cannot share a point, so
/// the stage has at least the buffer's width of wire: with a width of 300 DBU the load is
/// 5 + 0.2 * 300 = 65 fF and the delay 100 + 130 + 50 = 280 ps, where the planned point alone
/// gives 160 ps.
#[test]
fn a_stage_of_one_leaf_has_the_width_of_its_buffer_in_wire() {
    let o = p(0, 0);
    let b = sc_cts::Built {
        nodes: vec![
            node(NodeKind::Root, sc_cts::dme::NONE, o, 0, 0),
            node(NodeKind::Buffer(0), 0, o, 0, 0),
            node(NodeKind::Sink(0), 1, o, 0, 0),
        ],
        clusters: 1,
        over_limit: 0,
        root_slew_ps: 100.0,
        root_fall_slew_ps: 100.0,
        root_drive: None,
        stem_dbu: 0,
    };
    let sinks = [sink(0, 0, 5.0)];
    let mut m = tabled(true);
    assert_eq!(evaluate(&b, &sinks, &m, 400.0).latency[0], 160.0);
    m.cells[0].width_dbu = 300;
    assert_eq!(evaluate(&b, &sinks, &m, 400.0).latency[0], 280.0);
}

/// A model that times stages per edge: a buffer's delay grows with the slew at its input (rise
/// 100 + s / 10, fall 80 + s / 5), its output slews are 50 and 40 ps, the gate at the root (handle
/// 7) has 30 and 20 ps and 60 and 70 ps; leaf `k` of a stage is `k + 1` ps down the wire and has
/// the output slew plus 5 ps.
struct Edged(sc_cts::Linear);

impl sc_cts::DelayModel for Edged {
    fn wire(&self) -> WireRc {
        self.0.wire
    }
    fn cells(&self) -> &[sc_cts::CellModel] {
        &self.0.cells
    }
    fn delay(&self, i: usize, load_ff: f64) -> f64 {
        sc_cts::DelayModel::delay(&self.0, i, load_ff)
    }
    fn slew(&self, i: usize, load_ff: f64) -> f64 {
        sc_cts::DelayModel::slew(&self.0, i, load_ff)
    }
    fn wire_slew(&self, elmore_ps: f64) -> f64 {
        self.0.wire_slew(elmore_ps)
    }
    fn stage(
        &self,
        drive: sc_cts::model::Drive,
        _at: Point,
        leaves: &[sc_buffer::StageSink],
        in_slew_ps: [f64; 2],
    ) -> Option<sc_buffer::StageDetail> {
        let (delay, slew) = match drive {
            sc_cts::model::Drive::Cell(_) => (
                [100.0 + in_slew_ps[0] / 10.0, 80.0 + in_slew_ps[1] / 5.0],
                [50.0, 40.0],
            ),
            sc_cts::model::Drive::Root(Some(7)) => ([30.0, 20.0], [60.0, 70.0]),
            sc_cts::model::Drive::Root(_) => ([0.0; 2], in_slew_ps),
        };
        let sink = |e: usize| {
            (0..leaves.len())
                .map(|k| sc_buffer::SinkWire {
                    delay_ps: (k + 1) as f64,
                    slew_ps: slew[e] + 5.0,
                })
                .collect::<Vec<_>>()
        };
        Some(sc_buffer::StageDetail {
            load_ff: [1.0; 2],
            delay_ps: delay,
            out_slew_ps: slew,
            sink: [sink(0), sink(1)],
        })
    }
}

/// With a model that times stages, each edge has its own arrival: the gate at the root counts,
/// a buffer reads the slew its stage leaf has on that edge, and its sinks add their wire.
#[test]
fn a_timed_model_gives_each_edge_its_own_arrival_and_passes_the_slew_down() {
    let b = sc_cts::Built {
        nodes: vec![
            node(NodeKind::Root, sc_cts::dme::NONE, p(0, 0), 0, 0),
            node(NodeKind::Buffer(0), 0, p(10, 0), 10, 0),
            node(NodeKind::Sink(0), 1, p(20, 0), 10, 0),
            node(NodeKind::Sink(1), 1, p(30, 0), 20, 0),
        ],
        clusters: 1,
        over_limit: 0,
        root_slew_ps: 200.0,
        root_fall_slew_ps: 100.0,
        root_drive: Some(7),
        stem_dbu: 0,
    };
    let sinks = [sink(20, 0, 1.0), sink(30, 0, 1.0)];
    let m = Edged(model(WIRE));
    let t = sc_cts::node_times(&b, &sinks, &m);
    // The buffer: the gate (30 / 20) and its wire (1); its input slew 65 / 75.
    assert_eq!((t.arrival[1], t.fall[1]), (31.0, 21.0));
    assert_eq!((t.slew[1], t.fall_slew[1]), (65.0, 75.0));
    // The sinks: the buffer at that slew (106.5 / 95) and wires of 1 and 2 ps.
    assert_eq!((t.arrival[2], t.fall[2]), (138.5, 117.0));
    assert_eq!((t.arrival[3], t.fall[3]), (139.5, 118.0));
    assert_eq!((t.slew[3], t.fall_slew[3]), (55.0, 45.0));
    // The latencies are those of the rising edge; the slew limit sees the worse edge.
    let ev = evaluate(&b, &sinks, &m, 70.0);
    assert_eq!(ev.latency, vec![138.5, 139.5]);
    assert_eq!(ev.worst_slew_ps, 75.0);
    assert_eq!(ev.slew_over, 1);
}

/// A model whose gate at the root (handle 3) slows by 0.1 ps per database unit of the wire it
/// drives (from its pin to the leaves of its stage, rectilinear), on top of 30 ps, with an
/// output slew of 20 ps plus half its input slew plus 0.05 ps per unit, and whose buffers slow
/// by 0.01 ps per unit, on top of 50 ps, with 40 ps of slew; the leaves of a stage get no wire
/// delay and the output slew of the driver.
struct GateLoaded(sc_cts::Linear);

impl sc_cts::DelayModel for GateLoaded {
    fn wire(&self) -> WireRc {
        self.0.wire
    }
    fn cells(&self) -> &[sc_cts::CellModel] {
        &self.0.cells
    }
    fn delay(&self, i: usize, load_ff: f64) -> f64 {
        sc_cts::DelayModel::delay(&self.0, i, load_ff)
    }
    fn slew(&self, i: usize, load_ff: f64) -> f64 {
        sc_cts::DelayModel::slew(&self.0, i, load_ff)
    }
    fn wire_slew(&self, elmore_ps: f64) -> f64 {
        self.0.wire_slew(elmore_ps)
    }
    fn stage(
        &self,
        drive: sc_cts::model::Drive,
        at: Point,
        leaves: &[sc_buffer::StageSink],
        in_slew_ps: [f64; 2],
    ) -> Option<sc_buffer::StageDetail> {
        #[allow(clippy::cast_precision_loss, reason = "a test length")]
        let wire = leaves
            .iter()
            .map(|l| craft_core::geom::manhattan(at, l.at))
            .sum::<i64>() as f64;
        let (d, slew) = match drive {
            sc_cts::model::Drive::Root(Some(3)) => {
                (30.0 + 0.1 * wire, 20.0 + in_slew_ps[0] / 2.0 + 0.05 * wire)
            }
            sc_cts::model::Drive::Root(_) => (0.0, 40.0),
            sc_cts::model::Drive::Cell(_) => (50.0 + 0.01 * wire, 40.0),
        };
        let sink = || {
            leaves
                .iter()
                .map(|_| sc_buffer::SinkWire {
                    delay_ps: 0.0,
                    slew_ps: slew,
                })
                .collect::<Vec<_>>()
        };
        Some(sc_buffer::StageDetail {
            load_ff: [1.0; 2],
            delay_ps: [d; 2],
            out_slew_ps: [slew; 2],
            sink: [sink(), sink()],
        })
    }
}

/// Free sites every 10 database units in x and y.
struct Grid10;

impl sc_cts::tune::Sites for Grid10 {
    fn site(&self, _cell: u16, at: Point) -> Option<Point> {
        Some(p(at.x.div_euclid(10) * 10, at.y.div_euclid(10) * 10))
    }

    fn pitch_dbu(&self) -> i64 {
        10
    }
}

/// The tree below a gate (handle 3) with one buffer under the gate and two registers 1000 units
/// to the right; a floor 40 ps above its latest.
fn gated_tree() -> (sc_cts::Built, [sc_cts::Sink; 2], GateLoaded, f64) {
    let mut b = sc_cts::Built {
        nodes: vec![
            node(NodeKind::Root, sc_cts::dme::NONE, p(0, 0), 0, 0),
            node(NodeKind::Buffer(0), 0, p(0, 0), 0, 0),
            node(NodeKind::Sink(0), 1, p(1000, 0), 1000, 0),
            node(NodeKind::Sink(1), 1, p(1000, 100), 1100, 0),
        ],
        ..sc_cts::Built::default()
    };
    b.root_drive = Some(3);
    let sinks = [sink(1000, 0, 1.0), sink(1000, 100, 1.0)];
    let m = GateLoaded(model(WIRE));
    let before = evaluate(&b, &sinks, &m, 1.0e9).max_ps;
    (b, sinks, m, before + 40.0)
}

/// The buffer a gate drives alone takes a floor finer than a delay stage by its stem: it moves
/// away from the gate on free sites, and the gate drives the longer wire. Without the sites the
/// point under the gate takes no stem, and a stage is too coarse for 40 ps.
#[test]
fn the_buffer_a_gate_drives_alone_meets_a_floor_by_its_stem_on_free_sites() {
    let mut lim = limits();
    lim.max_slew_ps = 1.0e9;
    let job = craft_kernel::Job::new(None);
    let (mut b, sinks, m, floor) = gated_tree();
    let out = sc_cts::tune_to(
        &mut b,
        &sinks,
        &sc_cts::Corr::NONE,
        &[floor; 2],
        &m,
        &lim,
        sc_cts::Rule::Resolution,
        8,
        Some(&Grid10),
        &job,
    )
    .unwrap();
    let got = evaluate(&b, &sinks, &m, 1.0e9).max_ps;
    assert!((got - floor).abs() <= 2.0, "{got} against {floor}, {out:?}");
    // On a site, toward the registers, and the tree has no new buffer.
    let at = b.nodes[1].at;
    assert!(at.x > 0 && at.x % 10 == 0 && at.y % 10 == 0, "{at:?}");
    assert_eq!(b.nodes.len(), 4);
    assert_eq!(
        b.nodes[1].wire_dbu,
        craft_core::geom::manhattan(p(0, 0), at)
    );
    // Without sites, nothing below a delay stage moves it.
    let (mut b0, _, _, _) = gated_tree();
    sc_cts::tune_to(
        &mut b0,
        &sinks,
        &sc_cts::Corr::NONE,
        &[floor; 2],
        &m,
        &lim,
        sc_cts::Rule::Resolution,
        8,
        None,
        &job,
    )
    .unwrap();
    let got0 = evaluate(&b0, &sinks, &m, 1.0e9).max_ps;
    assert!((got0 - floor).abs() > 5.0, "{got0} against {floor}");
}

/// The stem keeps the gate's stage within the share of the slew limit when the gate's input
/// gets the largest slew a stage of the tree above leaves, not only at the slew this tree was
/// built with: a stage that breaks it there makes the commit give the gate a stronger cell,
/// which the tree is not timed with.
#[test]
fn the_stem_keeps_the_slew_limit_at_the_largest_input_slew_of_the_gate() {
    let mut lim = limits();
    let limit = 100.0;
    lim.max_slew_ps = limit / lim.share;
    let job = craft_kernel::Job::new(None);
    let (mut b, sinks, m, floor) = gated_tree();
    // 70 ps more than the latest needs 875 units of stem: 63.75 ps of slew at an input slew of
    // 0, 113.75 at the limit.
    let floor = floor + 30.0;
    sc_cts::tune_to(
        &mut b,
        &sinks,
        &sc_cts::Corr::NONE,
        &[floor; 2],
        &m,
        &lim,
        sc_cts::Rule::Resolution,
        8,
        Some(&Grid10),
        &job,
    )
    .unwrap();
    assert!(b.nodes[1].at.x > 0, "{:?}", b.nodes[1]);
    let mut w = b.clone();
    w.root_slew_ps = limit;
    w.root_fall_slew_ps = limit;
    let t = sc_cts::node_times(&w, &sinks, &m);
    assert!(
        t.slew[1] <= limit,
        "{} at the buffer, stem to {:?}",
        t.slew[1],
        b.nodes[1].at
    );
}

/// The buffer a gate drives alone goes to the free site nearest its point; a tree with several
/// leaves under the gate has none.
#[test]
fn the_buffer_a_gate_drives_alone_is_put_on_a_site() {
    let (mut b, _, _, _) = gated_tree();
    b.nodes[1].at = p(7, 13);
    assert_eq!(sc_cts::tune::gate_root_buffer(&b), Some(1));
    assert!(sc_cts::tune::root_on_site(&mut b, &Grid10));
    assert_eq!(b.nodes[1].at, p(0, 10));
    assert_eq!(b.nodes[1].wire_dbu, 10);
    assert_eq!(b.nodes[2].wire_dbu, 1010);
    b.root_drive = None;
    assert_eq!(sc_cts::tune::gate_root_buffer(&b), None);
    b.root_drive = Some(3);
    b.nodes[2].parent = 0;
    assert_eq!(sc_cts::tune::gate_root_buffer(&b), None);
}
