//! The moves of refinement on hand trees with a straight-line stage model: every expected
//! cell, place and predicted latency is computed here from the model.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Orient, Point};
use craft_core::id::LibCellId;
use sc_buffer::{BufferCell, BuildKnobs, SinkWire, StageDetail, StageEst, StageModel, StageSink};
use sc_cts::refine::{
    Cx, Kind, Limits, Meas, NONE, ORIENTS, Pass, RCell, RNode, RTree, Set, SplitCx, figures,
    model_times, pass, predict_from_times, split,
};
use sc_steiner::{Lut, SteinerKnobs};

/// A cell of the model: delay `d0 + r * load + k * in_slew`, slew `s0 + rs * load`.
#[derive(Clone, Copy)]
struct Lin {
    d0: f64,
    r: f64,
    s0: f64,
    rs: f64,
}

/// The input slew factor of every cell.
const K: f64 = 0.1;

/// The model: cells by library ID, and a wire delay per database unit of the straight distance
/// from the driver output to each sink (`wire`, ps per DBU) with a capacitance per DBU (`cw`).
struct Model {
    cells: Vec<Lin>,
    wire: f64,
    cw: f64,
}

fn dist(a: Point, b: Point) -> f64 {
    ((i64::from(a.x) - i64::from(b.x)).abs() + (i64::from(a.y) - i64::from(b.y)).abs()) as f64
}

impl Model {
    fn est(&self, cell: LibCellId, at: Point, sinks: &[StageSink], in_slew: f64) -> StageEst {
        let c = self.cells[cell.raw() as usize];
        let load: f64 = sinks
            .iter()
            .map(|s| s.cap_ff + self.cw * dist(at, s.at))
            .sum();
        StageEst {
            load_ff: load,
            delay_ps: c.d0 + c.r * load + K * in_slew,
            worst_slew_ps: c.s0 + c.rs * load,
        }
    }
}

impl StageModel for Model {
    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let e = self.est(cell, at, sinks, in_slew_ps);
        let mut d = StageDetail::uniform(e.load_ff, e.delay_ps, e.worst_slew_ps, sinks.len());
        for edge in &mut d.sink {
            for (w, s) in edge.iter_mut().zip(sinks) {
                w.delay_ps = self.wire * dist(at, s.at);
            }
        }
        Ok(d)
    }

    /// No wire delay to the sinks of the driver.
    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        let e = self.est(cell, at, sinks, 0.0);
        Ok(StageDetail::uniform(
            e.load_ff,
            e.delay_ps,
            e.worst_slew_ps,
            sinks.len(),
        ))
    }

    fn wire_rc(&self) -> (f64, f64) {
        (0.0, self.cw)
    }
}

const WEAK: Lin = Lin {
    d0: 50.0,
    r: 5.0,
    s0: 10.0,
    rs: 2.0,
};
const STRONG: Lin = Lin {
    d0: 60.0,
    r: 1.0,
    s0: 12.0,
    rs: 0.5,
};

fn model() -> Model {
    Model {
        cells: vec![WEAK, STRONG],
        wire: 0.0,
        cw: 0.0,
    }
}

fn rcell(id: u32, area: f64) -> RCell {
    RCell {
        buf: BufferCell {
            cell: LibCellId::new(id),
            name: format!("c{id}"),
            area_um2: area,
            in_cap_ff: 2.0,
            in_fanout: 1.0,
            in_max_trans: f64::INFINITY,
            out_max_cap: 1.0e6,
            out_max_fanout: f64::INFINITY,
            out_max_trans: f64::INFINITY,
            in_off: Point { x: 0, y: 0 },
            out_off: Point { x: 0, y: 0 },
            width_sites: 0,
        },
        out_pin: 1,
        in_pin: 0,
        offs: Vec::new(),
        usable: true,
    }
}

fn cells() -> Vec<RCell> {
    vec![rcell(0, 1.0), rcell(1, 4.0)]
}

const LIM: Limits = Limits {
    max_slew_ps: 1.0e6,
    share: 1.0,
};

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

fn node(parent: u32, kind: Kind, at: Point) -> RNode {
    RNode {
        parent,
        kind,
        at,
        orient: Orient::N,
    }
}

fn leaf(parent: u32, at: Point) -> RNode {
    node(
        parent,
        Kind::Leaf {
            cap_ff: 10.0,
            pin: None,
        },
        at,
    )
}

/// The measured values of `t` under model `m`: the timer's values when the model is exact.
/// Every node is timed from the root at latency 0 and slew 0.
fn exact(t: &RTree, cells: &[RCell], m: &Model) -> Meas {
    let n = t.nodes().len();
    let mut arr = vec![[0.0; 2]; n];
    let mut slew = vec![[0.0; 2]; n];
    for (i, v) in t.nodes().iter().enumerate() {
        let i32_ = u32::try_from(i).unwrap();
        let kids = t.kids(i32_);
        if kids.is_empty() {
            continue;
        }
        let sinks: Vec<StageSink> = kids
            .iter()
            .map(|&c| {
                let k = &t.nodes()[c as usize];
                match k.kind {
                    Kind::Buffer { cell } => StageSink {
                        at: cells[usize::from(cell)].buf.in_at(k.at),
                        cap_ff: cells[usize::from(cell)].buf.in_cap_ff,
                        pin: None,
                    },
                    Kind::Leaf { cap_ff, .. } => StageSink {
                        at: k.at,
                        cap_ff,
                        pin: None,
                    },
                    _ => unreachable!(),
                }
            })
            .collect();
        let mut out = Vec::new();
        let (d, ws) = match v.kind {
            Kind::Buffer { cell } => {
                let b = &cells[usize::from(cell)].buf;
                let det = m
                    .stage_detail(b.cell, b.out_at(v.at), &sinks, slew[i][0])
                    .unwrap();
                det.worst_sinks(&mut out);
                let e = det.est();
                (e.delay_ps, e.worst_slew_ps)
            }
            Kind::Root(None) => {
                out = sinks
                    .iter()
                    .map(|_| SinkWire {
                        delay_ps: 0.0,
                        slew_ps: 0.0,
                    })
                    .collect();
                (0.0, 0.0)
            }
            _ => unreachable!(),
        };
        for (j, &c) in kids.iter().enumerate() {
            let a = arr[i][0] + d + out[j].delay_ps;
            arr[c as usize] = [a; 2];
            slew[c as usize] = [ws; 2];
        }
    }
    Meas { arr, slew }
}

/// A port drives buffers `b1` (ten sinks) and `b2` (one sink), both of cell `c1` and `c2`.
fn two_nets(c1: u16, c2: u16) -> RTree {
    let mut v = vec![
        node(NONE, Kind::Root(None), p(0, 0)),
        node(0, Kind::Buffer { cell: c1 }, p(0, 0)),
        node(0, Kind::Buffer { cell: c2 }, p(0, 0)),
    ];
    for _ in 0..10 {
        v.push(leaf(1, p(0, 0)));
    }
    v.push(leaf(2, p(0, 0)));
    RTree::new(v).unwrap()
}

/// The slow net gets the strong cell: weak at 100 fF is `50 + 500`, strong `60 + 100`; the
/// fast net keeps its cell, since a change there does not lower the latest latency.
#[test]
fn speed_gives_the_slow_net_the_strong_cell_and_leaves_the_other() {
    let (m, cs) = (model(), cells());
    let t = two_nets(0, 0);
    let meas = exact(&t, &cs, &m);
    assert_eq!(meas.arr[3][0], 550.0);
    let cx = Cx {
        tree: &t,
        cells: &cs,
        model: &m,
        meas: &meas,
        lim: LIM,
    };
    let (sets, pred) = pass(
        &cx,
        Pass::Speed {
            floor: f64::NEG_INFINITY,
        },
    )
    .unwrap();
    assert_eq!(
        sets,
        [Set {
            node: 1,
            cell: 1,
            at: p(0, 0)
        }]
    );
    // The prediction is the model's: the strong cell at 100 fF.
    assert_eq!(pred.arr[3][0], 160.0);
    assert_eq!(pred.arr[13][0], meas.arr[13][0]);
}

/// A floor keeps every subtree's earliest latency: the strong cell would take the slow net
/// from 550 to 160 ps, below a floor of 500, so it is not taken; a floor of 100 allows it.
#[test]
fn speed_keeps_the_subtrees_above_the_floor() {
    let (m, cs) = (model(), cells());
    let t = two_nets(0, 0);
    let meas = exact(&t, &cs, &m);
    let cx = Cx {
        tree: &t,
        cells: &cs,
        model: &m,
        meas: &meas,
        lim: LIM,
    };
    let (sets, _) = pass(&cx, Pass::Speed { floor: 500.0 }).unwrap();
    assert!(sets.is_empty(), "{sets:?}");
    let (sets, _) = pass(&cx, Pass::Speed { floor: 100.0 }).unwrap();
    assert_eq!(sets.len(), 1);
}

/// The fast net gives back its strong cell when the weak one stays within the slack to the
/// target: weak at 10 fF is `50 + 50 = 100` against `70`; the slow net keeps the strong cell
/// (`550` breaks the target). With a smaller share of the slack the weak cell does not fit.
#[test]
fn recover_takes_the_smallest_cell_within_the_share_of_the_slack() {
    let (m, cs) = (model(), cells());
    let t = two_nets(1, 1);
    let meas = exact(&t, &cs, &m);
    assert_eq!((meas.arr[3][0], meas.arr[13][0]), (160.0, 70.0));
    let cx = Cx {
        tree: &t,
        cells: &cs,
        model: &m,
        meas: &meas,
        lim: LIM,
    };
    let (sets, pred) = pass(
        &cx,
        Pass::Recover {
            target: 160.0,
            floor: f64::NEG_INFINITY,
            share: 0.5,
        },
    )
    .unwrap();
    assert_eq!(
        sets,
        [Set {
            node: 2,
            cell: 0,
            at: p(0, 0)
        }]
    );
    assert_eq!(pred.arr[13][0], 100.0);
    // A share of 0.2 allows `70 + 0.2 * 90 = 88`, below the 100 of the weak cell.
    let (sets, _) = pass(
        &cx,
        Pass::Recover {
            target: 160.0,
            floor: f64::NEG_INFINITY,
            share: 0.2,
        },
    )
    .unwrap();
    assert!(sets.is_empty(), "{sets:?}");
}

/// A buffer `A` (strong) drives `B1` (two sinks), `B2` (one sink) and `B3` (ten sinks), all
/// strong, the strong cell with a pin of 20 fF and the weak one of 2 fF. `A` at 60 fF is
/// `60 + 60 = 120` ps with a slew of 42 ps: the sinks of `B1`, `B2` and `B3` are at 204.2,
/// 194.2 and 284.2 ps. The weak cell for `B1` (`102 + 50 + 100 + 3.3`, 255.3 ps) and for `B2`
/// stay within the slack to 284.2, but each lightens the net of `A`, so the other gets
/// earlier: `B2` to 175.3 ps and `B1` to 185.3 ps, below the earliest sink (194.2 ps). With
/// the earliest latency as the floor no cell is given back; without a floor both are.
#[test]
fn recover_leaves_no_subtree_earlier_than_the_floor() {
    let m = model();
    let mut cs = cells();
    cs[1].buf.in_cap_ff = 20.0;
    let mut v = vec![
        node(NONE, Kind::Root(None), p(0, 0)),
        node(0, Kind::Buffer { cell: 1 }, p(0, 0)),
        node(1, Kind::Buffer { cell: 1 }, p(0, 0)),
        node(1, Kind::Buffer { cell: 1 }, p(0, 0)),
        node(1, Kind::Buffer { cell: 1 }, p(0, 0)),
    ];
    for k in [2, 2, 3] {
        v.push(leaf(k, p(0, 0)));
    }
    for _ in 0..10 {
        v.push(leaf(4, p(0, 0)));
    }
    let t = RTree::new(v).unwrap();
    let meas = exact(&t, &cs, &m);
    let at = |i: usize| (meas.arr[i][0] * 10.0).round() / 10.0;
    assert_eq!((at(5), at(7), at(8)), (204.2, 194.2, 284.2));
    let cx = Cx {
        tree: &t,
        cells: &cs,
        model: &m,
        meas: &meas,
        lim: LIM,
    };
    let f = figures(&[(&t, &meas)]);
    assert_eq!(((f.latency_min * 10.0).round() / 10.0), 194.2);
    let recover = |floor: f64| {
        pass(
            &cx,
            Pass::Recover {
                target: f.latency_max,
                floor,
                share: 1.0,
            },
        )
        .unwrap()
        .0
    };
    let floored = recover(f.latency_min);
    assert!(floored.is_empty(), "{floored:?}");
    let nodes: Vec<(u32, u16)> = recover(f64::NEG_INFINITY)
        .iter()
        .map(|s| (s.node, s.cell))
        .collect();
    assert_eq!(nodes, [(2, 0), (3, 0)]);
}

/// A buffer away from its loads moves to their centroid: the wire delay from the buffer to the
/// loads shrinks at every step toward it (the root stage of the model has no wire).
#[test]
fn relocation_moves_a_buffer_to_the_centroid_of_its_loads() {
    let m = Model {
        cells: vec![WEAK, STRONG],
        wire: 0.001,
        cw: 0.0,
    };
    let cs = cells();
    let mut v = vec![
        node(NONE, Kind::Root(Some((LibCellId::new(1), 1))), p(0, 0)),
        node(0, Kind::Buffer { cell: 1 }, p(100_000, 50_000)),
    ];
    v.push(leaf(1, p(0, 100_000)));
    v.push(leaf(1, p(0, 100_000)));
    let t = RTree::new(v).unwrap();
    // The root drives one buffer: delay 60 + 2; the buffer drives 20 fF: 80, and its wire to
    // the loads is 150 ps.
    let mut meas = Meas {
        arr: vec![[0.0; 2]; 4],
        slew: vec![[0.0; 2]; 4],
    };
    meas.arr[1] = [62.0; 2];
    meas.arr[2] = [292.0; 2];
    meas.arr[3] = [292.0; 2];
    let cx = Cx {
        tree: &t,
        cells: &cs,
        model: &m,
        meas: &meas,
        lim: LIM,
    };
    let (sets, pred) = pass(
        &cx,
        Pass::Relocate {
            points: 4,
            floor: f64::NEG_INFINITY,
        },
    )
    .unwrap();
    assert_eq!(
        sets,
        [Set {
            node: 1,
            cell: 1,
            at: p(0, 100_000)
        }]
    );
    // At the centroid the wire to the loads is 0.
    assert_eq!(pred.arr[2][0], 292.0 - 150.0);
    // No candidate place: nothing moves.
    let (sets, _) = pass(
        &cx,
        Pass::Relocate {
            points: 0,
            floor: f64::NEG_INFINITY,
        },
    )
    .unwrap();
    assert!(sets.is_empty(), "{sets:?}");
}

fn split_knobs() -> BuildKnobs {
    BuildKnobs {
        share: 1.0,
        gain: f64::INFINITY,
        max_fanout: f64::INFINITY,
        logical: false,
        steiner: SteinerKnobs::new(9, 0.3),
        full: true,
        critical_slack: 0.0,
        vg: true,
        dp_sinks: usize::MAX,
        step_dbu: 20_000,
        segments: 0,
        punch: false,
        curve_terms: usize::MAX,
    }
}

/// A buffer drives two loads 2 mm away over a heavy wire: a buffer near the loads takes the
/// wire off it, and every load of the net hangs from the new buffer. The same net with the
/// loads next to the driver gets none: a buffer there only adds its delay.
#[test]
fn split_buffers_a_long_net_and_not_a_short_one() {
    let m = Model {
        cells: vec![WEAK, STRONG],
        wire: 0.0,
        cw: 0.0002,
    };
    let cs = cells();
    let lut = Lut::load().unwrap();
    let tree = |far: i32| {
        RTree::new(vec![
            node(NONE, Kind::Root(None), p(0, 0)),
            node(0, Kind::Buffer { cell: 1 }, p(0, 0)),
            leaf(1, p(far, 0)),
            leaf(1, p(far, 1_000)),
        ])
        .unwrap()
    };
    let t = tree(2_000_000);
    let meas = Meas {
        arr: vec![[0.0; 2]; 4],
        slew: vec![[0.0; 2]; 4],
    };
    let cx = Cx {
        tree: &t,
        cells: &cs,
        model: &m,
        meas: &meas,
        lim: LIM,
    };
    let s = split(
        &cx,
        &SplitCx {
            knobs: split_knobs(),
            lut,
        },
    )
    .unwrap();
    assert_eq!(s.len(), 1, "{s:?}");
    assert_eq!(s[0].driver, 1);
    assert!(s[0].gain_ps > 0.0);
    assert_eq!(s[0].bufs[0].parent, None);
    let mut loads: Vec<u32> = s[0].bufs.iter().flat_map(|b| b.loads.clone()).collect();
    loads.sort_unstable();
    assert_eq!(loads, [2, 3]);
    let t = tree(1_000);
    let cx = Cx { tree: &t, ..cx };
    let s = split(
        &cx,
        &SplitCx {
            knobs: split_knobs(),
            lut,
        },
    )
    .unwrap();
    assert!(s.is_empty(), "{s:?}");
}

/// The figures read the sinks at the edges they have: a sink timed at its rising edge only
/// leaves its falling latency out of the skew; slews count at every node.
#[test]
fn figures_of_two_trees_read_the_sinks_at_their_edges() {
    let t = RTree::new(vec![
        node(NONE, Kind::Root(None), p(0, 0)),
        node(0, Kind::Buffer { cell: 0 }, p(0, 0)),
        leaf(1, p(0, 0)),
        leaf(1, p(0, 0)),
    ])
    .unwrap();
    // The buffer's input is no sink: its 10 ps count for neither latency nor skew.
    let a = Meas {
        arr: vec![[0.0; 2], [10.0; 2], [100.0, f64::NAN], [130.0, 400.0]],
        slew: vec![[5.0; 2], [1.0; 2], [20.0; 2], [30.0, 35.0]],
    };
    let b = Meas {
        arr: vec![[0.0; 2], [10.0; 2], [90.0, 395.0], [120.0, f64::NAN]],
        slew: vec![[0.0; 2]; 4],
    };
    let f = figures(&[(&t, &a), (&t, &b)]);
    assert_eq!(f.latency_max, 400.0);
    assert_eq!(f.skew, 40.0);
    assert_eq!(f.slew_max, 35.0);
}

#[test]
fn a_tree_lists_its_root_first_and_parents_before_children() {
    assert!(RTree::new(vec![leaf(NONE, p(0, 0))]).is_err());
    assert!(
        RTree::new(vec![
            node(NONE, Kind::Root(None), p(0, 0)),
            leaf(2, p(0, 0)),
            leaf(0, p(0, 0)),
        ])
        .is_err()
    );
    assert!(
        RTree::new(vec![
            node(NONE, Kind::Root(None), p(0, 0)),
            leaf(0, p(0, 0)),
            leaf(1, p(0, 0)),
        ])
        .is_err()
    );
}

/// A tree of many nets gives the same moves and predictions at 1, 2 and 8 threads.
#[test]
fn the_moves_are_the_same_at_any_thread_count() {
    let (m, cs) = (
        Model {
            cells: vec![WEAK, STRONG],
            wire: 0.0005,
            cw: 0.01,
        },
        cells(),
    );
    let mut v = vec![node(NONE, Kind::Root(None), p(0, 0))];
    let mut x: u64 = 7;
    let mut rnd = |k: i32| {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        i32::try_from((x >> 33) % u64::try_from(k).unwrap()).unwrap()
    };
    for b in 0..40u32 {
        let parent = if b < 8 { 0 } else { 1 + (b % 8) };
        let cell = u16::try_from(b % 2).unwrap();
        v.push(node(
            parent,
            Kind::Buffer { cell },
            p(rnd(200_000), rnd(200_000)),
        ));
    }
    for s in 0..400u32 {
        v.push(leaf(9 + s % 32, p(rnd(200_000), rnd(200_000))));
    }
    let t = RTree::new(v).unwrap();
    let meas = exact(&t, &cs, &m);
    let key = craft_kernel::determinism_check(|| {
        let cx = Cx {
            tree: &t,
            cells: &cs,
            model: &m,
            meas: &meas,
            lim: LIM,
        };
        let a = pass(
            &cx,
            Pass::Speed {
                floor: f64::NEG_INFINITY,
            },
        )
        .unwrap();
        let b = pass(
            &cx,
            Pass::Relocate {
                points: 4,
                floor: f64::NEG_INFINITY,
            },
        )
        .unwrap();
        let c = pass(
            &cx,
            Pass::Recover {
                target: figures(&[(&t, &meas)]).latency_max,
                floor: f64::NEG_INFINITY,
                share: 1.0,
            },
        )
        .unwrap();
        (a, b, c)
    });
    assert!(!key.0.0.is_empty() && !key.1.0.is_empty());
}

/// A model with the two edges of the timer: the fall edge is slower, reads its input slew with
/// a larger factor and leaves with a slew half as large again; a port root is an ideal source whose wire to
/// its sinks has a delay and a slew degradation per database unit.
struct Edges {
    cells: Vec<Lin>,
    /// The capacitance of the wire to a sink per database unit of distance, in fF.
    cw: f64,
    wire: f64,
    root_wire: f64,
    degrade: f64,
}

/// The input slew factor per edge.
const KE: [f64; 2] = [0.1, 0.4];

impl StageModel for Edges {
    fn stage_detail(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        self.stage_detail_edges(cell, at, sinks, [in_slew_ps; 2])
    }

    fn stage_detail_edges(
        &self,
        cell: LibCellId,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: [f64; 2],
    ) -> Result<StageDetail, Diagnostic> {
        let c = self.cells[cell.raw() as usize];
        let load: f64 = sinks
            .iter()
            .map(|s| s.cap_ff + self.cw * dist(at, s.at))
            .sum();
        let mut d = StageDetail::uniform(load, 0.0, 0.0, sinks.len());
        for e in 0..2 {
            let fall = if e == 1 { 1.0 } else { 0.0 };
            d.delay_ps[e] = c.d0 + c.r * load + KE[e] * in_slew_ps[e] + 20.0 * fall;
            d.out_slew_ps[e] = (c.s0 + c.rs * load) * (1.0 + 0.5 * fall);
            for (w, s) in d.sink[e].iter_mut().zip(sinks) {
                w.delay_ps = self.wire * dist(at, s.at);
                w.slew_ps = d.out_slew_ps[e];
            }
        }
        Ok(d)
    }

    fn driver_stage_detail(
        &self,
        cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.stage_detail_edges(cell, at, sinks, [0.0; 2])
    }

    fn ideal_stage_detail(
        &self,
        at: Point,
        sinks: &[StageSink],
        in_slew_ps: [f64; 2],
    ) -> Result<Option<StageDetail>, Diagnostic> {
        let load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        let mut d = StageDetail::uniform(load, 0.0, 0.0, sinks.len());
        for (e, &slew) in in_slew_ps.iter().enumerate() {
            d.out_slew_ps[e] = slew;
            for (w, s) in d.sink[e].iter_mut().zip(sinks) {
                w.delay_ps = self.root_wire * dist(at, s.at);
                w.slew_ps = slew + self.degrade * dist(at, s.at);
            }
        }
        Ok(Some(d))
    }

    fn wire_rc(&self) -> (f64, f64) {
        (0.0, 0.0)
    }
}

/// The values of `t` under the model of the two edges, timed from the root at latency 0 and
/// slew 0, stage by stage as the timer does: what a timer measures after the moves.
fn timed(t: &RTree, cells: &[RCell], m: &Edges) -> Meas {
    let n = t.nodes().len();
    let mut arr = vec![[0.0; 2]; n];
    let mut slew = vec![[0.0; 2]; n];
    for (i, v) in t.nodes().iter().enumerate() {
        let kids = t.kids(u32::try_from(i).unwrap());
        if kids.is_empty() {
            continue;
        }
        let sinks: Vec<StageSink> = kids
            .iter()
            .map(|&c| {
                let k = &t.nodes()[c as usize];
                match k.kind {
                    Kind::Buffer { cell } => StageSink {
                        at: placed(&cells[usize::from(cell)], k.orient, k.at, 0),
                        cap_ff: cells[usize::from(cell)].buf.in_cap_ff,
                        pin: None,
                    },
                    Kind::Leaf { cap_ff, .. } => StageSink {
                        at: k.at,
                        cap_ff,
                        pin: None,
                    },
                    _ => unreachable!(),
                }
            })
            .collect();
        let det = match v.kind {
            Kind::Buffer { cell } => {
                let b = &cells[usize::from(cell)];
                m.stage_detail_edges(b.buf.cell, placed(b, v.orient, v.at, 1), &sinks, slew[i])
                    .unwrap()
            }
            Kind::Root(None) => m
                .ideal_stage_detail(v.at, &sinks, slew[i])
                .unwrap()
                .unwrap(),
            _ => unreachable!(),
        };
        for (j, &c) in kids.iter().enumerate() {
            for e in 0..2 {
                arr[c as usize][e] = arr[i][e] + det.delay_ps[e] + det.sink[e][j].delay_ps;
                slew[c as usize][e] = det.sink[e][j].slew_ps;
            }
        }
    }
    Meas { arr, slew }
}

/// The place of pin `which` (0 input, 1 output) of cell `c` at `at` in orientation `o`, from the
/// table of the cell (a table of its own, a cell with none has its pins at its place).
fn placed(c: &RCell, o: Orient, at: Point, which: usize) -> Point {
    let off = c
        .offs
        .get(ORIENTS.iter().position(|&x| x == o).unwrap())
        .map_or(p(0, 0), |x| x[which]);
    p(at.x + off.x, at.y + off.y)
}

/// `t` with the buffers of `sets` changed.
fn with(t: &RTree, sets: &[Set]) -> RTree {
    let mut nodes = t.nodes().to_vec();
    for s in sets {
        nodes[s.node as usize].kind = Kind::Buffer { cell: s.cell };
        nodes[s.node as usize].at = s.at;
    }
    RTree::new(nodes).unwrap()
}

/// The predicted values of every node equal those of the changed tree under the model.
fn assert_predicts(t: &RTree, sets: &[Set], pred: &Meas, cs: &[RCell], m: &Edges) {
    let after = timed(&with(t, sets), cs, m);
    for i in 0..t.nodes().len() {
        for e in 0..2 {
            assert!(
                (pred.arr[i][e] - after.arr[i][e]).abs() < 1e-9,
                "node {i} edge {e}: predicted {} against {}",
                pred.arr[i][e],
                after.arr[i][e]
            );
            assert!(
                (pred.slew[i][e] - after.slew[i][e]).abs() < 1e-9,
                "node {i} edge {e}: predicted slew {} against {}",
                pred.slew[i][e],
                after.slew[i][e]
            );
        }
    }
}

/// A port drives two buffers in a chain; the second drives eight buffers of two sinks each.
fn chain() -> RTree {
    let mut v = vec![
        node(NONE, Kind::Root(None), p(0, 0)),
        node(0, Kind::Buffer { cell: 0 }, p(0, 0)),
        node(1, Kind::Buffer { cell: 0 }, p(0, 0)),
    ];
    for _ in 0..8 {
        v.push(node(2, Kind::Buffer { cell: 0 }, p(0, 0)));
    }
    for b in 0..8 {
        v.push(leaf(3 + b, p(0, 0)));
        v.push(leaf(3 + b, p(0, 0)));
    }
    RTree::new(v).unwrap()
}

/// What the model predicts for a sizing pass is what it gives for the changed tree: per
/// edge, with the slew of each edge read by the buffers below and the slew a change leaves
/// two stages down. A prediction on one slew and one delay for both edges (the larger of the
/// two) differs by the difference of the edges' slew factors times the slew change.
#[test]
fn speed_predicts_each_edge_with_the_slew_of_that_edge_down_the_chain() {
    let m = Edges {
        cells: vec![WEAK, STRONG],
        cw: 0.0,
        wire: 0.0,
        root_wire: 0.0,
        degrade: 0.0,
    };
    let cs = cells();
    let t = chain();
    let meas = timed(&t, &cs, &m);
    let cx = Cx {
        tree: &t,
        cells: &cs,
        model: &m,
        meas: &meas,
        lim: LIM,
    };
    let (sets, pred) = pass(
        &cx,
        Pass::Speed {
            floor: f64::NEG_INFINITY,
        },
    )
    .unwrap();
    assert!(!sets.is_empty(), "the pass changes nothing");
    assert_predicts(&t, &sets, &pred, &cs, &m);
}

/// A buffer at the port that moves toward its loads changes the wire from the port to it and
/// the slew it reads: the port is an ideal source, timed by the model as the timer times it.
#[test]
fn relocation_predicts_the_wire_from_a_port_root() {
    let m = Edges {
        cells: vec![WEAK, STRONG],
        cw: 0.0,
        wire: 0.0002,
        root_wire: 0.00001,
        degrade: 0.0002,
    };
    let cs = cells();
    let mut v = vec![
        node(NONE, Kind::Root(None), p(0, 0)),
        node(0, Kind::Buffer { cell: 0 }, p(0, 0)),
    ];
    for _ in 0..4 {
        v.push(leaf(1, p(100_000, 0)));
    }
    let t = RTree::new(v).unwrap();
    let meas = timed(&t, &cs, &m);
    let cx = Cx {
        tree: &t,
        cells: &cs,
        model: &m,
        meas: &meas,
        lim: LIM,
    };
    let (sets, pred) = pass(
        &cx,
        Pass::Relocate {
            points: 4,
            floor: f64::NEG_INFINITY,
        },
    )
    .unwrap();
    assert!(!sets.is_empty(), "the pass changes nothing");
    assert_predicts(&t, &sets, &pred, &cs, &m);
}

/// The legaliser puts a moved buffer on a site beside its planned place, and the wire to its
/// loads changes with it. The values predicted from the planned tree miss that; the model's
/// times of the legal tree, added to the measured values of the tree before, are those of the
/// legal tree.
#[test]
fn the_prediction_from_the_legal_tree_counts_the_place_the_legaliser_gave() {
    let m = Edges {
        cells: vec![WEAK, STRONG],
        cw: 0.0,
        wire: 0.0002,
        root_wire: 0.00001,
        degrade: 0.0002,
    };
    let cs = cells();
    let mut v = vec![
        node(NONE, Kind::Root(None), p(0, 0)),
        node(0, Kind::Buffer { cell: 0 }, p(0, 0)),
    ];
    for _ in 0..4 {
        v.push(leaf(1, p(100_000, 0)));
    }
    let t = RTree::new(v).unwrap();
    let meas = timed(&t, &cs, &m);
    let cx = Cx {
        tree: &t,
        cells: &cs,
        model: &m,
        meas: &meas,
        lim: LIM,
    };
    let (sets, planned) = pass(
        &cx,
        Pass::Relocate {
            points: 4,
            floor: f64::NEG_INFINITY,
        },
    )
    .unwrap();
    assert!(!sets.is_empty(), "the pass changes nothing");
    // The buffer lands 40 um off its planned place.
    let mut moved = sets.clone();
    moved[0].at = Point {
        x: moved[0].at.x - 40_000,
        y: moved[0].at.y + 3_000,
    };
    let legal = with(&t, &moved);
    let before = model_times(&t, &cs, &m, meas.slew[0]).unwrap();
    let after = model_times(&legal, &cs, &m, meas.slew[0]).unwrap();
    let map: Vec<usize> = (0..t.nodes().len()).collect();
    let predicted = predict_from_times(&meas, &before, &after, &map);
    let exact = timed(&legal, &cs, &m);
    let mut gap = 0.0f64;
    for i in 0..t.nodes().len() {
        for e in 0..2 {
            assert!(
                (predicted.arr[i][e] - exact.arr[i][e]).abs() < 1e-9,
                "node {i} edge {e}: {} against {}",
                predicted.arr[i][e],
                exact.arr[i][e]
            );
            gap = gap.max((planned.arr[i][e] - exact.arr[i][e]).abs());
        }
    }
    assert!(
        gap > 1.0,
        "the planned place already gives the legal values: {gap}"
    );
}

/// A buffer in a flipped row has its output pin on the other side of its place: the stage is
/// timed from that pin, and the load of the wire to its sinks with it. A prediction that takes
/// every cell as placed in orientation N is off by the difference of the loads.
#[test]
fn speed_predicts_from_the_pins_of_a_flipped_buffer() {
    let m = Edges {
        cells: vec![WEAK, STRONG],
        cw: 0.01,
        wire: 0.0,
        root_wire: 0.0,
        degrade: 0.0,
    };
    // The output pin of a cell in orientation FS is 60 um above the one of a cell in N.
    let mut cs = cells();
    for c in &mut cs {
        c.offs = ORIENTS
            .iter()
            .map(|&o| {
                let up = if o == Orient::FS { 60_000 } else { 0 };
                [p(0, 0), p(0, up)]
            })
            .collect();
    }
    let mut nodes = vec![
        node(NONE, Kind::Root(None), p(0, 0)),
        RNode {
            orient: Orient::FS,
            ..node(0, Kind::Buffer { cell: 0 }, p(0, 0))
        },
    ];
    for _ in 0..6 {
        nodes.push(leaf(1, p(0, 0)));
    }
    let t = RTree::new(nodes).unwrap();
    let meas = timed(&t, &cs, &m);
    let cx = Cx {
        tree: &t,
        cells: &cs,
        model: &m,
        meas: &meas,
        lim: LIM,
    };
    let (sets, pred) = pass(
        &cx,
        Pass::Speed {
            floor: f64::NEG_INFINITY,
        },
    )
    .unwrap();
    assert!(!sets.is_empty(), "the pass changes nothing");
    assert_predicts(&t, &sets, &pred, &cs, &m);
}
