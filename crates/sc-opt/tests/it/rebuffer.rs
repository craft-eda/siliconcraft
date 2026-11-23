//! The keep rule and the relaxation of `opt.rebuffer`, on hand numbers.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "test code"
)]

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_buffer::tree::{Load, RootStage, StageTree, TreeEval, TreeSink};
use sc_buffer::vg::{Extra, Shape, Source, Vg};
use sc_buffer::{BufferCell, BuildKnobs, DriverIn, Src, StageDetail, StageModel, StageSink, Term};
use sc_core::geom::Point;
use sc_core::id::{LibCellId, PinId};
use sc_opt::Hier;
use sc_opt::rebuffer::{
    Case, Pick, RECOVER_SKIP_WORK, Strip, choose, plan_net_with, recover_bound, relax,
};
use sc_opt::remove::{Guard, routed_nets};
use sc_steiner::{Lut, SteinerKnobs};

use crate::common::flat;

fn ev(q: f64, area: u64) -> TreeEval {
    TreeEval {
        q_root: q,
        d_drv_ps: 0.0,
        area_sites: area,
        crit_ps: 0.0,
    }
}

#[test]
fn the_relaxation_is_a_quarter_of_a_positive_slack_plus_one_percent_of_the_delays() {
    // 40 / 4 + 0.01 * (30 + 70) = 11.
    assert!((relax(40.0, 30.0, 70.0) - 11.0).abs() < 1e-12);
    // A negative slack gives no quarter.
    assert!((relax(-40.0, 30.0, 70.0) - 1.0).abs() < 1e-12);
}

#[test]
fn the_least_area_within_the_floor_wins() {
    // floor 100 - 10 = 90: old (q 95, 20 sites) and rec (q 91, 8 sites) meet it, best (q 100, 30).
    let (old, best, rec) = (ev(95.0, 20), ev(100.0, 30), ev(91.0, 8));
    assert_eq!(choose(&old, &best, Some(&rec), 10.0), Pick::Rec);
    // With the floor at best (relax 0) only best meets it: the floor of the area test.
    assert_eq!(choose(&old, &best, Some(&rec), 0.0), Pick::Best);
}

#[test]
fn the_old_tree_is_kept_when_it_wins_the_recovery_objective() {
    let (old, best, rec) = (ev(95.0, 4), ev(100.0, 30), ev(92.0, 8));
    assert_eq!(choose(&old, &best, Some(&rec), 10.0), Pick::Old);
}

#[test]
fn ties_go_to_the_larger_required_time_then_to_the_order() {
    let (old, best) = (ev(95.0, 8), ev(100.0, 8));
    assert_eq!(choose(&old, &best, None, 10.0), Pick::Best);
    let (old, best) = (ev(100.0, 8), ev(100.0, 8));
    assert_eq!(choose(&old, &best, None, 10.0), Pick::Old);
    let rec = ev(100.0, 8);
    assert_eq!(
        choose(&ev(90.0, 9), &ev(100.0, 8), Some(&rec), 20.0),
        Pick::Best
    );
}

/// By the evaluated numbers: a recovery tree whose model q falls below the evaluated floor is not
/// taken, whatever the program said.
#[test]
fn best_is_taken_when_neither_old_nor_rec_meets_the_floor() {
    let (old, best, rec) = (ev(50.0, 2), ev(100.0, 30), ev(89.9, 1));
    assert_eq!(choose(&old, &best, Some(&rec), 10.0), Pick::Best);
}

#[test]
fn without_a_recovery_tree_the_keep_rule_gives_the_timing_tree_or_the_old_one() {
    // A cap hit leaves `rec` empty. The old tree wins when it is within the floor and smaller;
    // else the timing tree is taken, which always meets the floor.
    let best = ev(100.0, 10);
    assert_eq!(choose(&ev(95.0, 6), &best, None, 10.0), Pick::Old);
    assert_eq!(choose(&ev(80.0, 6), &best, None, 10.0), Pick::Best);
    assert_eq!(choose(&ev(95.0, 12), &best, None, 10.0), Pick::Best);
}

/// Delay = `d0 + res * load` per cell, slew = load, no wire. Cell 0 is the driver, 1 and 2 the
/// buffers.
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
        in_slew_ps: f64,
    ) -> Result<StageDetail, Diagnostic> {
        let (d0, res) = PARAMS[c.raw() as usize];
        let load: f64 = sinks.iter().map(|s| s.cap_ff).sum();
        // A buffer is slower for a slow input: the program times it at a fixed slew, the
        // evaluation at the slew its parent gives.
        let slew_term = if c.raw() == 0 { 0.0 } else { 0.5 * in_slew_ps };
        Ok(StageDetail::uniform(
            load,
            d0 + res * load + slew_term,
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

/// One critical leaf and `n` leaves with slack, all at the same place: isolating the others
/// behind a buffer takes their load off the driver.
fn leaves(n: usize) -> Vec<Term> {
    (0..=n)
        .map(|i| Term {
            src: Src::Pin(PinId::new(i as u32)),
            at: Point {
                x: 1000 + 500 * (i as i32 % 4),
                y: 1000 + 500 * (i as i32 / 4),
            },
            cap_ff: if i == 0 { 2.0 } else { 6.0 },
            fanout: 1.0,
            max_trans: f64::INFINITY,
            q_ps: if i == 0 {
                100.0
            } else {
                100.0 + 40.0 * i as f64
            },
            pts: None,
        })
        .collect()
}

struct Setup {
    bufs: Vec<BufferCell>,
    knobs: BuildKnobs,
    terms: Vec<Term>,
}

fn setup(n: usize) -> Setup {
    Setup {
        bufs: vec![cell(1, 2), cell(2, 4)],
        knobs: BuildKnobs {
            share: 1.0,
            gain: 100.0,
            max_fanout: f64::INFINITY,
            logical: false,
            steiner: SteinerKnobs::new(12, 0.3),
            full: true,
            critical_slack: 0.0,
            vg: true,
            dp_sinks: 64,
            punch: false,
            curve_terms: 8192,
            step_dbu: 1000,
            segments: 0,
        },
        terms: leaves(n),
    }
}

fn driver() -> DriverIn {
    DriverIn {
        cell: LibCellId::new(0),
        out_pin: 0,
        pin: 0,
        max_trans: f64::INFINITY,
        max_cap: f64::INFINITY,
        max_fanout: f64::INFINITY,
    }
}

fn case<'a>(s: &'a Setup, model: &'a Lin, slack_old: f64) -> Case<'a> {
    let at = Point { x: 0, y: 0 };
    let root = RootStage {
        cell: LibCellId::new(0),
        out_pin: 0,
        driver: 0,
        port: None,
        at,
        sinks: s
            .terms
            .iter()
            .map(|t| TreeSink {
                at: t.at,
                cap_ff: t.cap_ff,
                load: Load::Leaf { q_ps: t.q_ps },
            })
            .collect(),
    };
    let f = flat();
    Case {
        root_net: f.a,
        root_pin: PinId::new(0),
        module: f.top,
        tree_insts: Vec::new(),
        leaves: s.terms.clone(),
        entry: at,
        source: Source::Driver(driver()),
        root: RootStage {
            sinks: Vec::new(),
            ..root.clone()
        },
        old: StageTree {
            root,
            bufs: Vec::new(),
        },
        slack_old,
        buffers: &s.bufs,
        knobs: s.knobs,
        model,
        in_slew_ps: Some(5.0),
        recover_margin_ps: 0.0,
        isolate: true,
    }
}

fn plan(s: &Setup, slack_old: f64) -> sc_opt::rebuffer::NetPlan {
    plan_with(s, slack_old, RECOVER_SKIP_WORK)
}

fn plan_with(s: &Setup, slack_old: f64, skip_work: u64) -> sc_opt::rebuffer::NetPlan {
    let f = flat();
    let snap = f.w.db.snapshot();
    let hier = Hier::new(&snap.design, &f.w.libs).unwrap();
    let routed: BTreeSet<_> = routed_nets(&snap.design);
    let guard = Guard::default();
    let m = Lin;
    let c = case(s, &m, slack_old);
    plan_net_with(
        &c,
        &Strip {
            hier: &hier,
            routed: &routed,
            guard: &guard,
        },
        skip_work,
    )
    .unwrap()
}

#[test]
fn the_recovery_bound_is_the_old_width_when_the_old_tree_meets_the_floor() {
    // best has q 100 and a relaxation of 20: the floor is 80.
    let best = ev(100.0, 12);
    // Meets the floor with fewer sites: the bound is its width.
    assert_eq!(recover_bound(12, &ev(80.0, 3), &best, 20.0), 3);
    // Meets it with more sites than the timing tree: the timing tree's width stays.
    assert_eq!(recover_bound(12, &ev(90.0, 20), &best, 20.0), 12);
    // Misses the floor: its width says nothing.
    assert_eq!(recover_bound(12, &ev(79.9, 0), &best, 20.0), 12);
}

/// The work of the timing pass of a net of `n` leaves.
fn timing_work(n: usize) -> u64 {
    let s = setup(n);
    let m = Lin;
    let c = case(&s, &m, 0.0);
    let shape = Shape::new(c.entry, &c.leaves, &c.knobs, Lut::load().unwrap());
    let vg = Vg {
        model: &m,
        buffers: &s.bufs,
        knobs: &s.knobs,
        prune_by_cost: true,
        in_slew_ps: Some(5.0),
    };
    vg.solve(c.source, &shape, &c.leaves, &Extra::default())
        .unwrap()
        .work
}

#[test]
fn the_recovery_does_not_run_past_the_work_of_the_timing_pass() {
    // The limit is the work of the timing pass of 12 leaves: nets of that size and more skip it,
    // smaller nets recover.
    let limit = timing_work(12);
    assert!(timing_work(6) < limit, "{} {limit}", timing_work(6));
    for (n, skipped) in [(3, false), (6, false), (12, true), (24, true)] {
        let p = plan_with(&setup(n), 400.0, limit);
        if skipped {
            // No recovery tree and no work of it: the count is the timing pass alone.
            assert!(p.capped && p.rec.is_none(), "{n} leaves: {p:?}");
            assert_eq!(p.work, timing_work(n), "{n} leaves");
        } else {
            assert!(!p.capped && p.rec.is_some(), "{n} leaves: {p:?}");
        }
    }
}

#[test]
fn the_dp_floor_is_in_the_dp_model() {
    // The floor of the recovery pass is the required time of the timing pass in the model of the
    // dynamic program, less the relaxation: not the required time of the evaluated tree.
    let s = setup(6);
    let p = plan(&s, 0.0);
    let m = Lin;
    let c = case(&s, &m, 0.0);
    let shape = Shape::new(c.entry, &c.leaves, &c.knobs, Lut::load().unwrap());
    let vg = Vg {
        model: &m,
        buffers: &s.bufs,
        knobs: &s.knobs,
        prune_by_cost: true,
        in_slew_ps: Some(5.0),
    };
    let sol = vg
        .solve(c.source, &shape, &c.leaves, &Extra::default())
        .unwrap()
        .sol
        .unwrap();
    assert_eq!(p.dp_floor, Some(sol.q - p.relax), "{p:?}");
    // The frame of the evaluated tree differs from that of the program here, so a floor taken
    // from the evaluation would be another number.
    let best = p.best.unwrap();
    assert_ne!(best.q_root - p.relax, sol.q - p.relax, "{best:?} {}", sol.q);
}

#[test]
fn area_recovery_uses_less_area_within_the_floor() {
    let s = setup(6);
    // A slack of 400 ps gives a relaxation of about 100 ps to give back for area.
    let p = plan(&s, 400.0);
    let (best, rec) = (p.best.unwrap(), p.rec.unwrap());
    assert!(best.area_sites > 0, "{best:?}");
    assert!(rec.area_sites < best.area_sites, "{best:?} {rec:?}");
    // The recovery gives back required time, but not more than the relaxation.
    assert!(
        rec.q_root >= best.q_root - p.relax,
        "{best:?} {rec:?} {}",
        p.relax
    );
    assert!(rec.q_root <= best.q_root);
}

#[test]
fn a_net_above_dp_sinks_keeps_its_critical_sink_and_clusters_the_others_behind_buffers() {
    // 101 leaves, above `dp_sinks` 64: leaf 0 is the critical one, the others have slack. The
    // dynamic program runs on the critical leaf and the clusters of the rest, so the plan has
    // buffers, the critical leaf stays on the net of the driver and the others move behind them.
    let s = setup(100);
    assert!(s.terms.len() > s.knobs.dp_sinks);
    let p = plan(&s, 0.0);
    let (old, best) = (p.old, p.best.unwrap());
    assert!(best.q_root > old.q_root, "{old:?} {best:?}");
    assert_ne!(p.pick, Pick::Old, "{p:?}");
    let b = &p.build;
    assert!(b.buffers.len() >= 2, "{b:?}");
    assert_eq!(b.nets.len(), b.buffers.len());
    // The critical leaf is not moved; every move goes to a new net; no leaf moves twice.
    assert!(b.moves.iter().all(|m| m.pin != PinId::new(0)), "{b:?}");
    let mut moved: Vec<u32> = b.moves.iter().map(|m| m.pin.raw()).collect();
    moved.sort_unstable();
    moved.dedup();
    assert_eq!(moved.len(), b.moves.len());
    assert!(moved.len() >= 90, "{} leaves behind buffers", moved.len());
    // The dynamic programs run on at most `dp_sinks` terminals: their work is that of a small
    // net, not of the hundred leaves.
    let small = plan(&setup(30), 0.0);
    assert!(
        p.work < 50 * small.work.max(1),
        "{} against {}",
        p.work,
        small.work
    );
}

fn plan_margin(s: &Setup, slack_old: f64, margin: f64) -> sc_opt::rebuffer::NetPlan {
    let f = flat();
    let snap = f.w.db.snapshot();
    let hier = Hier::new(&snap.design, &f.w.libs).unwrap();
    let routed: BTreeSet<_> = routed_nets(&snap.design);
    let guard = Guard::default();
    let m = Lin;
    let mut c = case(s, &m, slack_old);
    c.recover_margin_ps = margin;
    plan_net_with(
        &c,
        &Strip {
            hier: &hier,
            routed: &routed,
            guard: &guard,
        },
        RECOVER_SKIP_WORK,
    )
    .unwrap()
}

#[test]
fn the_recovery_margin_reduces_the_relaxation_and_keeps_required_time() {
    let s = setup(6);
    // A slack of 400 ps gives a relaxation of about 100 ps (see the recovery test above).
    let base = plan_margin(&s, 400.0, 0.0);
    let half = plan_margin(&s, 400.0, base.relax / 2.0);
    let all = plan_margin(&s, 400.0, 1.0e9);
    assert!(base.relax > 50.0, "{}", base.relax);
    assert!(
        (half.relax - base.relax / 2.0).abs() < 1e-6,
        "{} {}",
        half.relax,
        base.relax
    );
    assert_eq!(all.relax, 0.0);
    // The less is given back, the more required time stays and the more width.
    let (rb, rh, ra) = (base.rec.unwrap(), half.rec.unwrap(), all.rec.unwrap());
    assert!(
        rb.q_root <= rh.q_root && rh.q_root <= ra.q_root,
        "{rb:?} {rh:?} {ra:?}"
    );
    assert!(rb.area_sites <= rh.area_sites && rh.area_sites <= ra.area_sites);
    assert!(rb.area_sites < ra.area_sites, "{rb:?} {ra:?}");
}
