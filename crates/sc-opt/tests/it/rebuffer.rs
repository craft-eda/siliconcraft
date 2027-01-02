//! The keep rule and the relaxation of `rebuffer`, on hand numbers.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_wrap,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "test code"
)]

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::{LibCellId, PinId};
use sc_buffer::tree::{BufStage, Load, RootStage, StageTree, TreeEval, TreeSink};
use sc_buffer::vg::{Extra, Shape, Source, Vg};
use sc_buffer::{BufferCell, BuildKnobs, DriverIn, Src, StageDetail, StageModel, StageSink, Term};
use sc_opt::Hier;
use sc_opt::rebuffer::{
    Case, Pick, RECOVER_SKIP_WORK, Strip, choose, choose_with, paying_reference, pays,
    plan_net_with, recover_bound, relax,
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

/// The area bound per gain: a tree wider than the old one competes only when it gains at least
/// `per_site_ps` per site it adds; with none left the old tree is kept, below the floor too.
#[test]
fn a_wider_tree_that_gains_too_little_per_site_loses_to_the_old_one() {
    let old = ev(80.0, 6);
    // Best gains 20 ps for 4 sites: 5 ps per site.
    let best = ev(100.0, 10);
    assert!(pays(&old, &best, 5.0));
    assert!(!pays(&old, &best, 5.000_001));
    // A narrower tree always pays.
    assert!(pays(&old, &ev(70.0, 2), 1.0e9));
    assert_eq!(choose_with(&old, &best, None, 10.0, false, 0.0), Pick::Best);
    assert_eq!(choose_with(&old, &best, None, 10.0, false, 5.0), Pick::Best);
    // At 6 ps per site best does not pay: the old tree stays although it is below the floor.
    assert_eq!(choose_with(&old, &best, None, 10.0, false, 6.0), Pick::Old);
    // A recovery tree of 8 sites at 95 ps pays 7.5 ps per site. The timing tree does not pay,
    // so the floor comes from the old tree (70), which both meet: the narrower old tree wins.
    let rec = ev(95.0, 8);
    assert_eq!(paying_reference(&old, &best, 6.0).q_root, 80.0);
    assert_eq!(
        choose_with(&old, &best, Some(&rec), 10.0, false, 6.0),
        Pick::Old
    );
    // When the timing tree pays it sets the floor (90): the old tree misses it and the
    // recovery tree wins on width.
    assert_eq!(
        choose_with(&old, &best, Some(&rec), 10.0, false, 5.0),
        Pick::Rec
    );
    // The fault that drops the old tree keeps the timing tree.
    assert_eq!(choose_with(&old, &best, None, 10.0, true, 6.0), Pick::Best);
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
            timed: true,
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
        isolate: true,
        always_new: false,
        old_limits: Vec::new(),
        sizing: None,
        per_site_ps: 0.0,
        keep_port: None,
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
    // dynamic program, less the relaxation.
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
    // The program scores its tree as the evaluation does, although it times its buffers at the
    // slew 5 and the evaluation at the slew their parent gives them: the two frames agree.
    let best = p.best.unwrap();
    assert!((best.q_root - sol.q).abs() < 1e-9, "{best:?} {}", sol.q);
    assert_eq!(p.dp_q, Some(sol.q));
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

/// The keep rule never takes a tree more than the relaxation below the best tree it knows: when
/// the old tree is faster than the timing tree of the program (which happens when the program
/// solves a reduced problem, the isolation of a net above `dp_sinks`), the floor is the old
/// tree's, so a narrower but slower timing tree does not replace it.
#[test]
fn the_floor_is_below_the_faster_of_the_old_and_the_timing_tree() {
    // old q 100 on 20 sites, best q 80 on 10 sites, relax 5: best is 20 ps slower.
    let (old, best) = (ev(100.0, 20), ev(80.0, 10));
    assert_eq!(choose(&old, &best, None, 5.0), Pick::Old);
    // A recovery tree within the relaxation of the old tree and narrower than it wins.
    assert_eq!(choose(&old, &best, Some(&ev(96.0, 12)), 5.0), Pick::Rec);
    assert_eq!(choose(&old, &best, Some(&ev(94.0, 12)), 5.0), Pick::Old);
    // When best is the faster one nothing changes: its floor, the least width.
    assert_eq!(choose(&ev(95.0, 4), &ev(100.0, 30), None, 10.0), Pick::Old);
}

/// The old tree of `s` as a good buffered tree: leaf 0 on the driver net, the other leaves in
/// groups of `per` behind a buffer of cell 2 each, those buffers behind one more buffer of cell 2.
fn buffered_old(s: &Setup, per: usize) -> StageTree {
    let at = Point { x: 0, y: 0 };
    let groups: Vec<Vec<usize>> = (1..s.terms.len())
        .collect::<Vec<_>>()
        .chunks(per)
        .map(<[usize]>::to_vec)
        .collect();
    let leaf = |i: usize| TreeSink {
        at: s.terms[i].at,
        cap_ff: s.terms[i].cap_ff,
        load: Load::Leaf {
            q_ps: s.terms[i].q_ps,
        },
    };
    let input = |j: u32| TreeSink {
        at,
        cap_ff: 1.0,
        load: Load::Buf(j),
    };
    let mut bufs = vec![BufStage {
        cell: LibCellId::new(2),
        out_at: at,
        sites: 4,
        sinks: (0..groups.len()).map(|g| input(g as u32 + 1)).collect(),
    }];
    for g in &groups {
        bufs.push(BufStage {
            cell: LibCellId::new(2),
            out_at: at,
            sites: 4,
            sinks: g.iter().map(|&i| leaf(i)).collect(),
        });
    }
    StageTree {
        root: RootStage {
            cell: LibCellId::new(0),
            out_pin: 0,
            driver: 0,
            port: None,
            at,
            sinks: vec![leaf(0), input(0)],
        },
        bufs,
    }
}

/// The plan of the net of `setup(100)` (above `dp_sinks`, so isolated) with the good buffered
/// old tree of `buffered_old`, at the slack `slack_old`, `skip_work` as in [`plan_net_with`] and
/// the switch of the isolation.
fn plan_good_old(slack_old: f64, skip_work: u64, iso: bool) -> sc_opt::rebuffer::NetPlan {
    let s = setup(100);
    let f = flat();
    let snap = f.w.db.snapshot();
    let hier = Hier::new(&snap.design, &f.w.libs).unwrap();
    let routed: BTreeSet<_> = routed_nets(&snap.design);
    let guard = Guard::default();
    let m = Lin;
    let mut c = case(&s, &m, slack_old);
    c.old = buffered_old(&s, 10);
    c.isolate = iso;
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

/// The required time of the timing tree of the program on the reduced problem of `setup(100)`:
/// from the plan with the unbuffered old tree, which the timing tree beats, so its floor is that
/// required time less the relaxation.
fn timing_q_reduced(slack_old: f64) -> f64 {
    let p = plan(&setup(100), slack_old);
    assert!(p.best.unwrap().q_root > p.old.q_root, "{p:?}");
    p.dp_floor.unwrap() + p.relax
}

/// The plan of a net above `dp_sinks` whose old tree is already good: whatever the isolation
/// builds, the tree kept has a required time at the driver no more than the relaxation below
/// the old one, under the same model.
#[test]
fn a_net_above_dp_sinks_never_loses_more_than_the_relaxation_against_its_old_tree() {
    let p = plan_good_old(0.0, RECOVER_SKIP_WORK, true);
    // The case of the test: the timing tree of the reduced problem is slower than the old tree
    // by more than the relaxation, and narrower.
    let best = p.best.unwrap();
    assert!(best.q_root < p.old.q_root - p.relax, "{best:?} {:?}", p.old);
    assert!(best.area_sites < p.old.area_sites, "{best:?} {:?}", p.old);
    let kept = match p.pick {
        Pick::Old => p.old,
        Pick::Best => best,
        Pick::Rec => p.rec.unwrap(),
        Pick::Cheapest => p.cheapest.unwrap(),
    };
    assert!(
        kept.q_root >= p.old.q_root - p.relax,
        "kept {kept:?} against old {:?}, relax {}, pick {:?}, best {best:?}",
        p.old,
        p.relax,
        p.pick,
    );
}

/// When the old tree is faster than the timing tree by more than the relaxation, the floor of the
/// recovery pass lies above the timing tree of the program: the pass cannot find a tree and does
/// not run, and that is no cap.
#[test]
fn the_recovery_does_not_run_when_its_floor_is_above_the_timing_tree() {
    let p = plan_good_old(0.0, RECOVER_SKIP_WORK, true);
    let no_rec = plan_good_old(0.0, 0, true);
    assert!(p.old.q_root - p.best.unwrap().q_root > p.relax, "{p:?}");
    assert!(p.rec.is_none() && !p.capped, "{p:?}");
    // The work is that of the timing pass alone: a plan whose recovery is skipped by the work.
    assert_eq!(p.work, no_rec.work, "{p:?}");
}

/// When the old tree is faster than the timing tree by less than the relaxation, the floor of the
/// recovery pass is raised by that difference, and the recovery tree meets the floor of the keep
/// rule.
#[test]
fn the_floor_of_the_recovery_pass_is_raised_to_the_old_tree() {
    // A slack of 2000 ps gives a relaxation of about 500 ps, above what the old tree has over the
    // timing tree.
    let p = plan_good_old(2000.0, RECOVER_SKIP_WORK, true);
    let (best, old) = (p.best.unwrap(), p.old);
    let gap = old.q_root - best.q_root;
    assert!(gap > 0.0 && gap < p.relax, "gap {gap} relax {}", p.relax);
    // The program's own timing tree, on the reduced problem of the plan.
    let sol_q = timing_q_reduced(2000.0);
    assert!(
        (p.dp_floor.unwrap() - (sol_q + gap - p.relax)).abs() < 1e-9,
        "floor {:?}, program {sol_q}, gap {gap}, relax {}",
        p.dp_floor,
        p.relax
    );
    let rec = p.rec.unwrap();
    assert!(
        rec.q_root >= old.q_root - p.relax,
        "{rec:?} {old:?} {}",
        p.relax
    );
}

/// With the isolation off, a net above `dp_sinks` has no reduced problem and keeps its old tree
/// without running the program, whose work grows with the terminals.
#[test]
fn a_net_above_dp_sinks_without_the_isolation_keeps_its_tree_without_the_program() {
    let p = plan_good_old(0.0, RECOVER_SKIP_WORK, false);
    assert_eq!(p.pick, Pick::Old, "{p:?}");
    assert!(p.best.is_none() && p.rec.is_none(), "{p:?}");
    assert_eq!(p.work, 0, "{p:?}");
}
