//! The defining properties of the isolation on a hand model: which sinks stay terminals, which
//! are clustered, and the required time of a cluster terminal.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "test code"
)]

use super::*;
use craft_core::id::{LibCellId, ModuleId, NetId, PinId};
use sc_buffer::tree::{RootStage, StageTree};
use sc_buffer::vg::Source;
use sc_buffer::{BufferCell, BuildKnobs, DriverIn, StageDetail, StageModel};
use sc_steiner::SteinerKnobs;

/// Delay = `d0 + res * load`, slew = load, no wire, no slew term: the delay of a cluster buffer
/// is known by hand. Cell 0 is the driver, 1 and 2 the buffers.
struct Lin;

const PARAMS: [(f64, f64); 3] = [(10.0, 4.0), (5.0, 3.0), (6.0, 1.0)];

impl StageModel for Lin {
    fn wire_rc(&self) -> (f64, f64) {
        (0.0, 0.0)
    }

    fn stage_detail(
        &self,
        c: LibCellId,
        _at: Point,
        sinks: &[StageSink],
        _in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let (d0, res) = PARAMS[c.raw() as usize];
        let load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        Ok(StageDetail::uniform(
            load,
            d0 + res * load,
            load,
            sinks.len(),
        ))
    }

    fn driver_stage_detail(
        &self,
        c: LibCellId,
        _out_pin: u16,
        _driver: u32,
        at: Point,
        sinks: &[StageSink],
    ) -> Result<StageDetail, Diagnostic> {
        self.stage_detail(c, at, sinks, 0.0)
    }
}

fn cell(id: u32, width: u32) -> BufferCell {
    BufferCell {
        cell: LibCellId::new(id),
        name: format!("B{id}"),
        area_um2: f64::from(width),
        in_cap_ff: 1.0,
        in_fanout: 1.0,
        in_max_trans: f64::INFINITY,
        out_max_cap: 1.0e6,
        out_max_fanout: f64::INFINITY,
        out_max_trans: f64::INFINITY,
        in_off: Point { x: 0, y: 0 },
        out_off: Point { x: 0, y: 0 },
        width_sites: width,
    }
}

/// `n` leaves of 6 fF; leaf `i` has the required time `q(i)`.
fn leaves(n: usize, q: impl Fn(usize) -> f64) -> Vec<Term> {
    (0..n)
        .map(|i| Term {
            src: Src::Pin(PinId::new(i as u32)),
            at: Point {
                x: 1000 + 500 * (i as i32 % 8),
                y: 1000 + 500 * (i as i32 / 8),
            },
            cap_ff: 6.0,
            fanout: 1.0,
            max_trans: f64::INFINITY,
            q_ps: q(i),
            timed: true,
            pts: None,
        })
        .collect()
}

fn knobs() -> BuildKnobs {
    BuildKnobs {
        share: 1.0,
        gain: 30.0,
        max_fanout: f64::INFINITY,
        logical: false,
        steiner: SteinerKnobs::new(12, 0.3),
        full: true,
        critical_slack: 0.0,
        vg: true,
        dp_sinks: 16,
        punch: false,
        curve_terms: 8192,
        step_dbu: 1000,
        segments: 0,
    }
}

fn bufs() -> [BufferCell; 2] {
    [cell(1, 2), cell(2, 4)]
}

fn with_case<R>(terms: &[Term], f: impl FnOnce(&Case<'_>) -> R) -> R {
    let bufs = bufs();
    let at = Point { x: 0, y: 0 };
    let root = RootStage {
        cell: LibCellId::new(0),
        out_pin: 0,
        driver: 0,
        port: None,
        at,
        sinks: Vec::new(),
    };
    let c = Case {
        root_net: NetId::new(0),
        root_pin: PinId::new(0),
        module: ModuleId::new(0),
        tree_insts: Vec::new(),
        leaves: terms.to_vec(),
        entry: at,
        source: Source::Driver(DriverIn {
            cell: LibCellId::new(0),
            out_pin: 0,
            pin: 0,
            max_trans: f64::INFINITY,
            max_cap: f64::INFINITY,
            max_fanout: f64::INFINITY,
        }),
        root: root.clone(),
        old: StageTree {
            root,
            bufs: Vec::new(),
        },
        slack_old: 0.0,
        buffers: &bufs,
        knobs: knobs(),
        model: &Lin,
        in_slew_ps: Some(5.0),
        isolate: true,
        always_new: false,
        old_limits: Vec::new(),
        sizing: None,
        per_site_ps: 0.0,
        keep_port: None,
    };
    f(&c)
}

/// Three critical leaves (required time 0 to 2 ps) among 40 with much slack: the critical ones
/// are terminals of their own, every other leaf is in exactly one cluster, and only they are.
#[test]
fn the_least_required_sinks_stay_terminals_and_only_the_others_are_clustered() {
    let terms = leaves(40, |i| match i {
        7 => 0.0,
        21 => 1.0,
        33 => 2.0,
        _ => 1000.0 + i as f64,
    });
    let iso = with_case(&terms, |c| isolate(c).unwrap().unwrap());
    assert_eq!(iso.terms.len(), iso.map.len());
    assert!(iso.terms.len() <= 16, "{}", iso.terms.len());
    let mut crit: Vec<u32> = Vec::new();
    let mut seen = vec![0_u32; terms.len()];
    for r in &iso.map {
        match r {
            Reduced::Leaf(k) => {
                crit.push(*k);
                seen[*k as usize] += 1;
            }
            Reduced::Group(g) => {
                for &m in &g.members {
                    seen[m as usize] += 1;
                }
            }
        }
    }
    assert_eq!(crit, vec![7, 21, 33]);
    assert!(seen.iter().all(|&n| n == 1), "{seen:?}");
}

/// The required time of a cluster terminal is the least required time of its members less the
/// delay of its buffer at their load (no wire here), and the terminal is the input pin of that
/// buffer.
#[test]
fn a_cluster_terminal_has_the_required_time_at_the_input_of_its_buffer() {
    let terms = leaves(40, |i| if i == 0 { 0.0 } else { 500.0 + 3.0 * i as f64 });
    let iso = with_case(&terms, |c| isolate(c).unwrap().unwrap());
    let bufs = bufs();
    let mut groups = 0;
    for (t, r) in iso.terms.iter().zip(&iso.map) {
        let Reduced::Group(g) = r else { continue };
        groups += 1;
        let load: f64 = g.members.iter().map(|&m| terms[m as usize].cap_ff).sum();
        let (d0, res) = PARAMS[bufs[g.buf as usize].cell.raw() as usize];
        let q_min = g
            .members
            .iter()
            .map(|&m| terms[m as usize].q_ps)
            .fold(f64::INFINITY, f64::min);
        let want = q_min - (d0 + res * load);
        assert!((g.q - want).abs() < 1e-9, "{} against {want}", g.q);
        assert!((t.q_ps - want).abs() < 1e-9, "{} against {want}", t.q_ps);
        assert!((t.cap_ff - 1.0).abs() < 1e-12, "{t:?}");
    }
    assert!(groups >= 2, "{groups} clusters");
}

/// A net at or below `dp_sinks` has no reduced problem.
#[test]
fn a_net_within_dp_sinks_is_not_isolated() {
    let terms = leaves(16, |i| i as f64);
    assert!(with_case(&terms, |c| isolate(c).unwrap()).is_none());
}
