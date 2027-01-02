//! The model of a tree of stages: a hand-computed tree of three levels whose buffer delay depends
//! on its input slew and whose rise and fall values differ, and the malformed inputs.
#![allow(
    clippy::unwrap_used,
    clippy::cast_precision_loss,
    clippy::manual_midpoint,
    reason = "test code"
)]

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;
use sc_buffer::tree::{BufStage, Load, RootStage, StageTree, TreeSink, evaluate};
use sc_buffer::{SinkWire, StageDetail, StageModel, StageSink};

/// A model with slews and edges (`e` is 0 for rise, 1 for fall). A buffer: delay `1 + 0.6 e + 0.1
/// load + 0.5 in_slew`, output slew `(2 + e) load`. The driver: delay `2 + 0.4 e + 0.2 load`,
/// output slew `(3 + e) load`. Sink `i` of a stage: wire delay `0.5 (i + 1) + 0.5 e`, slew the
/// output slew plus `1 + e`. The fall values are the larger ones.
///
/// The mutations: `in_slew` times every buffer at that input slew whatever its parent gives
/// (the slew of the sinks of the root stage for every buffer), `rise_only` gives the rise values
/// on both edges (the evaluation reads edge 0 only), `short` gives one wire result too few.
struct Edges {
    in_slew: Option<f64>,
    rise_only: bool,
    short: bool,
}

fn model() -> Edges {
    Edges {
        in_slew: None,
        rise_only: false,
        short: false,
    }
}

impl Edges {
    fn detail(&self, load: f64, delay: [f64; 2], slew_k: [f64; 2], sinks: usize) -> StageDetail {
        let edge = |e: usize| {
            let e = if self.rise_only { 0 } else { e };
            let out = slew_k[e] * load;
            let n = if self.short { sinks - 1 } else { sinks };
            let wires: Vec<SinkWire> = (0..n)
                .map(|i| SinkWire {
                    delay_ps: 0.5 * (i as f64 + 1.0) + 0.5 * e as f64,
                    slew_ps: out + 1.0 + e as f64,
                })
                .collect();
            (delay[e], out, wires)
        };
        let (r, f) = (edge(0), edge(1));
        StageDetail {
            load_ff: [load; 2],
            delay_ps: [r.0, f.0],
            out_slew_ps: [r.1, f.1],
            sink: [r.2, f.2],
        }
    }
}

impl StageModel for Edges {
    fn stage_detail(
        &self,
        _cell: LibCellId,
        _at: Point,
        sinks: &[StageSink],
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        let s = self.in_slew.unwrap_or(in_slew_ps);
        let d = |e: f64| 1.0 + 0.6 * e + 0.1 * load + 0.5 * s;
        Ok(self.detail(load, [d(0.0), d(1.0)], [2.0, 3.0], sinks.len()))
    }

    fn driver_stage_detail(
        &self,
        _cell: LibCellId,
        _out_pin: u16,
        _driver: u32,
        _at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        let load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        let d = |e: f64| 2.0 + 0.4 * e + 0.2 * load;
        Ok(self.detail(load, [d(0.0), d(1.0)], [3.0, 4.0], sinks.len()))
    }

    /// The port 7 only: delay `5 + 0.1 load` rise, `6 + 0.1 load` fall, output slew `(3 + e) load`.
    fn port_stage_detail(
        &self,
        port: u32,
        _at: Point,
        sinks: &[StageSink],
    ) -> Result<Option<StageDetail>, Diagnostic> {
        if port != 7 {
            return Ok(None);
        }
        let load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        Ok(Some(self.detail(
            load,
            [5.0 + 0.1 * load, 6.0 + 0.1 * load],
            [3.0, 4.0],
            sinks.len(),
        )))
    }

    fn wire_rc(&self) -> (f64, f64) {
        (0.0, 0.0)
    }
}

fn sink(cap: f64, load: Load) -> TreeSink {
    TreeSink {
        at: Point { x: 0, y: 0 },
        cap_ff: cap,
        load,
    }
}

fn buf(sites: u32, sinks: Vec<TreeSink>) -> BufStage {
    BufStage {
        cell: LibCellId::new(1),
        out_at: Point { x: 0, y: 0 },
        sites,
        sinks,
    }
}

/// The driver drives the buffer `B0` (1 fF) and a leaf (100 ps, 2 fF). `B0` drives `B1` (1 fF)
/// and a leaf (90 ps, 1.5 fF). `B1` drives two leaves (80 ps, 1 fF and 75 ps, 2 fF). Buffer `b`
/// is at the place `pos[b]` of the list.
fn tree(pos: [usize; 3]) -> StageTree {
    let ids = pos.map(|p| u32::try_from(p).unwrap());
    let defs = [
        buf(
            3,
            vec![
                sink(1.0, Load::Buf(ids[1])),
                sink(1.5, Load::Leaf { q_ps: 90.0 }),
            ],
        ),
        buf(
            2,
            vec![
                sink(1.0, Load::Leaf { q_ps: 80.0 }),
                sink(2.0, Load::Leaf { q_ps: 75.0 }),
            ],
        ),
        // Not reached by any sink: not part of the tree.
        buf(100, vec![sink(1.0, Load::Leaf { q_ps: 0.0 })]),
    ];
    let mut bufs = vec![defs[0].clone(); 3];
    for (b, d) in defs.iter().enumerate() {
        bufs[pos[b]] = d.clone();
    }
    StageTree {
        root: RootStage {
            cell: LibCellId::new(0),
            out_pin: 0,
            driver: 0,
            port: None,
            at: Point { x: 0, y: 0 },
            sinks: vec![
                sink(1.0, Load::Buf(ids[0])),
                sink(2.0, Load::Leaf { q_ps: 100.0 }),
            ],
        },
        bufs,
    }
}

const ORDER: [usize; 3] = [0, 1, 2];

/// By hand, with the fall values (the worse edge of everything here).
///
/// - The driver stage: load 3, delay 2.4 + 0.6 = 3.0, output slew 4 * 3 = 12, so the slew at
///   its sinks is 12 + 2 = 14 and the wire delays are 1.0 and 1.5.
/// - `B0` is timed with input slew 14: load 2.5, delay 1.6 + 0.25 + 7 = 8.85, output slew 3 *
///   2.5 = 7.5, slew at its sinks 9.5, wire delays 1.0 and 1.5.
/// - `B1` is timed with the slew of `B0` at its input, 9.5 (not 14, the slew of the root
///   stage): load 3, delay 1.6 + 0.3 + 4.75 = 6.65, wire delays 1.0 and 1.5.
/// - q at the input of `B1`: min(80 - 1.0, 75 - 1.5) - 6.65 = 73.5 - 6.65 = 66.85.
/// - q at the input of `B0`: min(66.85 - 1.0, 90 - 1.5) - 8.85 = 65.85 - 8.85 = 57.0.
/// - q at the root: min(57.0 - 1.0, 100 - 1.5) - 3.0 = 56.0 - 3.0 = 53.0.
///
/// The buffers are 3 and 2 sites; the unreached third is not counted.
#[test]
fn evaluate_matches_a_hand_computed_three_level_tree() {
    for order in [[0, 1, 2], [2, 1, 0], [1, 2, 0]] {
        let e = evaluate(&model(), &tree(order)).unwrap();
        assert!((e.q_root - 53.0).abs() < 1e-9, "{order:?}: {}", e.q_root);
        assert!((e.d_drv_ps - 3.0).abs() < 1e-9);
        assert_eq!(e.area_sites, 5, "{order:?}");
    }
}

/// The mutations of `evaluate`, as models: every buffer at the slew of the root's sinks (14)
/// gives q 50.75 (`B1` delay 8.9, `B0` 8.85); the rise values only give 59.85. Both differ from
/// the hand value, so the test above kills them.
#[test]
fn the_mutants_give_other_numbers() {
    let t = tree(ORDER);
    let m = Edges {
        in_slew: Some(14.0),
        ..model()
    };
    let q = evaluate(&m, &t).unwrap().q_root;
    assert!((q - 50.75).abs() < 1e-9, "{q}");
    let m = Edges {
        rise_only: true,
        ..model()
    };
    let q = evaluate(&m, &t).unwrap().q_root;
    assert!((q - 59.85).abs() < 1e-9, "{q}");
}

#[test]
fn a_tree_without_buffers_is_the_driver_stage_alone() {
    let t = StageTree {
        root: RootStage {
            cell: LibCellId::new(0),
            out_pin: 0,
            driver: 0,
            port: None,
            at: Point { x: 0, y: 0 },
            sinks: vec![sink(2.0, Load::Leaf { q_ps: 10.0 })],
        },
        bufs: Vec::new(),
    };
    let e = evaluate(&model(), &t).unwrap();
    // 10 - 1.0 wire - (2.4 + 0.4) driver.
    assert!((e.q_root - 6.2).abs() < 1e-9, "{}", e.q_root);
    assert_eq!(e.area_sites, 0);
}

fn refused(m: &Edges, t: &StageTree, what: &str) {
    let e = evaluate(m, t).unwrap_err();
    assert_eq!(e.code().as_str(), "BUF0001");
    assert!(e.message.contains(what), "{}", e.message);
}

#[test]
fn a_missing_buffer_is_refused() {
    let mut t = tree(ORDER);
    t.root.sinks[0].load = Load::Buf(7);
    refused(&model(), &t, "names buffer 7, the tree has 3");
}

#[test]
fn a_buffer_named_twice_is_refused() {
    // By two stages.
    let mut t = tree(ORDER);
    t.bufs[0].sinks[1].load = Load::Buf(1);
    refused(&model(), &t, "buffer 1: named by more than one sink");
    // By one stage twice.
    let mut t = tree(ORDER);
    t.root.sinks[1].load = Load::Buf(0);
    refused(&model(), &t, "buffer 0: named by more than one sink");
}

#[test]
fn a_model_with_too_few_wire_results_is_refused() {
    let m = Edges {
        short: true,
        ..model()
    };
    refused(&m, &tree(ORDER), "gave 1 per-sink wire results for 2 sinks");
}

fn port_tree(port: u32) -> StageTree {
    StageTree {
        root: RootStage {
            cell: LibCellId::new(0),
            out_pin: 0,
            driver: 0,
            port: Some(port),
            at: Point { x: 0, y: 0 },
            sinks: vec![sink(2.0, Load::Leaf { q_ps: 10.0 })],
        },
        bufs: Vec::new(),
    }
}

/// A port root is timed by the stage of the port, not by the stage of a driver cell: by hand,
/// load 2, the port's fall delay 6.2 and the wire delay of the first sink 1.0 on the fall edge,
/// so q is 10 - 1.0 - 6.2 = 2.8, where the driver stage of the same sinks gives 6.2.
#[test]
fn a_port_root_is_timed_by_the_stage_of_the_port() {
    let e = evaluate(&model(), &port_tree(7)).unwrap();
    assert!((e.q_root - 2.8).abs() < 1e-9, "{}", e.q_root);
    assert!((e.d_drv_ps - 6.2).abs() < 1e-9, "{}", e.d_drv_ps);
}

/// The delay from the output of the driver to the most critical leaf, by hand on the tree above
/// (fall values): the leaf of 75 ps under `B1` has the smallest required time minus delay (56.0
/// against 61.5, 78.65 and 98.5). Its delay is the wire to `B0` 1.0, the delay of `B0` 8.85, the
/// wire to `B1` 1.0, the delay of `B1` 6.65 and its own wire 1.5, which is 19.0. With no buffer
/// the delay is the wire alone: 1.0 for the first sink.
#[test]
fn the_critical_delay_is_that_of_the_leaf_with_the_least_margin() {
    let e = evaluate(&model(), &tree(ORDER)).unwrap();
    assert!((e.crit_ps - 19.0).abs() < 1e-9, "{}", e.crit_ps);
    let mut t = port_tree(7);
    t.root.port = None;
    let e = evaluate(&model(), &t).unwrap();
    assert!((e.crit_ps - 1.0).abs() < 1e-9, "{}", e.crit_ps);
}

#[test]
fn a_port_the_model_has_no_stage_for_is_refused() {
    let e = evaluate(&model(), &port_tree(9)).unwrap_err();
    assert_eq!(e.code().as_str(), "BUF0001");
    assert!(
        e.message.contains("the model has no stage for the port"),
        "{}",
        e.message
    );
}
