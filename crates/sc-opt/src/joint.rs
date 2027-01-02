//! The pass `size_joint`: discrete gate sizing by Lagrangian relaxation over the critical zone
//! of the placed timer, after Chen, Chu and Wong and the sizers of Flach and others and of
//! Sharma and others. The setup search and the band sizing make one move at a time and keep it
//! only when the worst slack is no lower, so they cannot cross a state where every single move
//! loses. This pass changes many cells in one iteration with no keep rule per move and keeps
//! the best state it saw.
//!
//! An iteration:
//!
//! 1. The zone: the vertices on a path to an endpoint within `opt.sizing.joint_zone_pct`
//!    percent of the shortest clock period of the worst slack, found by a walk back from those
//!    endpoints over the arcs whose source has a slack in the zone (`zone`).
//! 2. The multipliers: one for each timing arc of the zone and each edge. A net arc has the
//!    multiplier of its sink pin, a cell arc that of its input pin and output edge. An endpoint
//!    takes its last multiplier times `(1 - (slack - worst) / T) ^ K` (`factor`; `T` is the
//!    shortest clock period less the worst slack, `K` the exponent of the iteration,
//!    `sharpness_at`), and the
//!    endpoints are scaled to the sum 1. From the last level to the first, the sum over the
//!    sinks of the net of an output pin is shared among the arcs into that pin in proportion
//!    to their last multipliers times the same factor of the slack of the arc, so the sum
//!    into a pin is the sum out of it (the flow condition of the relaxation; the projection
//!    of Flach and others).
//! 3. The sweep, from the first level to the last: each cell of the zone that may be resized
//!    takes the member of its size family, any drive and any variant in its Vt class
//!    ([`crate::recover::family_members`]), that has the least cost. The cost of a member is
//!    the multiplier-weighted delay of its own arcs and of the wires and slews of its output
//!    nets, the weighted change of the arrivals and slews at the sinks of the nets in front of
//!    its input pins with its pin capacitance there, and its area times a weight
//!    (`opt.sizing.joint_area_weight`). A slew at an input pin counts with the measured change
//!    of the delay of the cell behind it. The stages are read from the stage model of the
//!    timer at the slews the timer has ([`sc_timing::stage::StageCalc::with_inputs`]) with the
//!    cells the sweep has chosen so far. A member must hold the design-rule trial of the area
//!    recovery and the capacitance limit of the nets in front
//!    (`crate::recover::rules_hold`, `crate::size::front_holds`).
//! 4. One transaction, one timer sync, and the figures: the state is the best one when its
//!    worst slack, then its total negative slack, is higher than that of the best state so
//!    far, the design has no more design-rule violations than at the start and no hold
//!    endpoint is harmed.
//!
//! The iterations end when the best state has not changed for [`PATIENCE`] iterations, at
//! `opt.sizing.joint_passes`, when a sweep changes no cell or when no endpoint is below the
//! margin. The journal then goes back to the best state.
//!
//! Parallel: the cells of one level are one unit each in steps 2 and 3 (`map_range`), and they
//! read the multipliers and the cells of the levels before them only, so the result is the
//! same at any thread count. Serial: the merge of each level and the one commit and sync of an
//! iteration. Memory: the vertices and cells of the zone, and per thread the stages of the
//! nets of one cell; no array is sized by the design. An iteration reads the design twice:
//! the marks of `set_dont_touch` over the instances and the count of the design-rule
//! violations of `size::all_rules`.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_core::geom::Point;
use craft_core::id::{InstId, LibCellId};
use craft_db::library::{ArcKind, PinDirection, Sense};
use craft_db::{DesignPlacement, InstOrigin, LibSet, PlaceStatus, Snapshot};
use craft_kernel::{Analyses, Cx, Env, Mark, fail_in, map_range};
use craft_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_buffer::{Sizes, StageDetail, StageSink};
use sc_synth::{DontUse, NetlistSubject};
use sc_timing::path::TNS_SCALE;
use sc_timing::stage::StageCalc;
use sc_timing::types::{El, Scenario, VertexId};
use sc_timing::{Figures, TimingReady};
use schemars::JsonSchema;
use serde::Serialize;

use crate::codes::{
    JOINT_SIZING_PASS, JOINT_SIZING_PLACED, JOINT_SIZING_SUMMARY, JOINT_UNDO_FAILED,
};
use crate::engine::legacy::shortest_period;
use crate::engine::moves::SIZING_AREA_LIMIT;
use crate::engine::vt::VtMap;
use crate::hold::guard::hold_harm;
use crate::hooks::{JointFault, armed};
use crate::recover::{
    Judged, RuleCx, Run, commit_resizes, family_members, rules_hold, show_ps, timer_key,
};
use crate::size::{all_rules, front_holds, lib_cell};
use crate::{HierState, OptRepairTimingKnobs, OptSizingKnobs, ResizePlan};

/// The iterations without a new best state after which the pass ends.
pub const PATIENCE: u32 = 12;

/// The factor the exponent of the multiplier update falls by with each iteration.
pub const SHARPNESS_DECAY: f64 = 0.8;

/// The least exponent of the multiplier update, when the knob is not below it.
pub const SHARPNESS_FLOOR: f64 = 8.0;

/// The least cost a member must win by, relative to the weight of the cell.
const COST_EPS: f64 = 1e-9;

/// Why the iterations ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum JointStop {
    /// No endpoint is below the margin.
    #[default]
    Met,
    /// The best state did not change for [`PATIENCE`] iterations.
    NoProgress,
    /// A sweep changed no cell.
    NoChange,
    /// `opt.sizing.joint_passes` iterations ran.
    PassLimit,
    /// The zone has no width, or no cell of it may be resized.
    NoZone,
    /// The step places its cells (`legalize_changed`), so the pass did not run.
    Placed,
}

/// One iteration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct JointPass {
    /// The vertices of the zone.
    pub vertices: u64,
    /// The cells of the zone that may be resized.
    pub cells: u64,
    /// The cells that took another member.
    pub changed: u64,
    /// The members with a lower cost that a design rule refused.
    pub refused: u64,
    /// The members with a lower cost that would make a pin later by more than its share of
    /// the margin (`opt.sizing.joint_margin_share`).
    pub bounded: u64,
    /// The area the iteration added in um^2.
    pub area_added_um2: f64,
    /// The worst setup slack after the iteration in ps.
    pub wns_ps: Option<f64>,
    /// The total negative setup slack after the iteration in ps.
    pub tns_ps: f64,
    /// The design-rule violations of the design after the iteration.
    pub rules: u64,
    /// The hold endpoints the state harms.
    pub hold_harmed: u64,
    /// Whether the state after the iteration is the best one so far.
    pub best: bool,
}

/// The output of the pass `size_joint`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct JointOut {
    /// The iterations.
    pub passes: Vec<JointPass>,
    /// The iteration whose state the pass ended on; 0 for the state at the start.
    pub best_pass: u64,
    /// The cells whose member at the end is not the one at the start.
    pub kept: u64,
    /// The area added in um^2.
    pub area_added_um2: f64,
    /// The worst setup slack at the start in ps.
    pub wns_before_ps: Option<f64>,
    /// The worst setup slack at the end in ps.
    pub wns_after_ps: Option<f64>,
    /// The total negative setup slack at the start in ps.
    pub tns_before_ps: f64,
    /// The total negative setup slack at the end in ps.
    pub tns_after_ps: f64,
    /// Why the iterations ended.
    pub stop: JointStop,
    /// Set by the caller that runs the greedy steps after the pass and judges the round:
    /// whether it took the pass and those steps back.
    pub taken_back: bool,
}

/// The pass `size_joint`.
#[derive(Debug, Default)]
pub struct SizeJoint {
    /// Whether the step places the cells it changes (`legalize_changed` of `optimize`): the
    /// pass then does not run (`OPT0296`).
    pub legalize: bool,
    /// What the last run did.
    pub out: JointOut,
}

impl SizeJoint {
    /// The pass for a step that places its cells when `legalize` is set.
    #[must_use]
    pub fn placing(legalize: bool) -> SizeJoint {
        SizeJoint {
            legalize,
            out: JointOut::default(),
        }
    }

    /// The description of the pass. Its check is exempt as that of
    /// [`crate::size::SizeSetup`] is.
    pub const META: PassMeta = PassMeta::new(
        "size_joint",
        "Size the cells of the critical zone together by Lagrangian relaxation: multipliers on the timing arcs from their slack, each cell the member of its size family with the least weighted delay and area, many cells in an iteration, and the best state by the placed timer kept",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist, Fact::Placed], &[Fact::Netlist])
    .with_knobs(&[
        "opt",
        "opt.buffer",
        "opt.repair_timing",
        "opt.sizing",
        "synth",
        "run.self_check",
        "timing",
        "wire",
        "kernel.backend.sta",
    ])
    .with_codes(&[
        "OPT0004", "OPT0293", "OPT0294", "OPT0295", "OPT0296", "DB0225", "TIM0108", "TIM0401",
        "APP1426", "KRN0002", "KRN0003",
    ])
    .with_phases(&["size_joint", "joint_zone", "joint_sweep", "edit", "sync"])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
        &[],
        &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "a resize keeps the function of the cell and run.self_check checks each edit independently",
    });
}

impl Pass<NetlistSubject> for SizeJoint {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = JointOut::default();
        let legalize = self.legalize;
        let mut an = craft_kernel::take(env);
        let start = an.mark(subject.db_mut(), &mut []);
        let mut cx = Cx {
            db: subject.db_mut(),
            env,
        };
        let r = body(&mut cx, &mut an, legalize);
        let r = match r {
            Ok(o) => an.release(cx.db, start, &mut []).map(|()| o),
            Err(mut e) => {
                if let Err(u) = an.back_to(cx.db, start, &mut []) {
                    e.message = format!(
                        "{} (and the commits of the earlier iterations could not be taken back: {})",
                        e.message, u.message
                    );
                }
                Err(e)
            }
        };
        self.out = craft_kernel::put_back(cx.env, an, r)?;
        Ok(())
    }
}

/// The test faults of a run, read once on the caller: the sweep runs on pool threads.
#[derive(Clone, Copy, Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each test fault"
)]
struct Faults {
    earliest_arc: bool,
    no_carry: bool,
    no_bound: bool,
    no_anneal: bool,
    no_area_weight: bool,
    end_on_last: bool,
    runs_when_placed: bool,
}

impl Faults {
    fn current() -> Faults {
        Faults {
            earliest_arc: armed(JointFault::EarliestArc),
            no_carry: armed(JointFault::NoCarry),
            no_bound: armed(JointFault::NoBound),
            no_anneal: armed(JointFault::NoAnneal),
            no_area_weight: armed(JointFault::NoAreaWeight),
            end_on_last: armed(JointFault::EndOnLast),
            runs_when_placed: armed(JointFault::RunsWhenPlaced),
        }
    }
}

/// The knobs of a run.
#[derive(Clone, Copy, Debug)]
struct Cfg {
    zone_pct: f64,
    area_weight: f64,
    sharpness: f64,
    share: f64,
    faults: Faults,
}

/// The exponent of the multiplier update in iteration `turn` (from 1): `sharpness` in the
/// first one, then lower by [`SHARPNESS_DECAY`] with each iteration, not below
/// [`SHARPNESS_FLOOR`] (or `sharpness`, when that is lower).
fn sharpness_at(sharpness: f64, turn: u32) -> f64 {
    (sharpness * SHARPNESS_DECAY.powi(i32::try_from(turn).unwrap_or(i32::MAX) - 1))
        .max(SHARPNESS_FLOOR.min(sharpness))
}

fn body(cx: &mut Cx<'_>, an: &mut Analyses, legalize: bool) -> Result<JointOut, Diagnostic> {
    let _phase = cx.env.live.phase("size_joint");
    let faults = Faults::current();
    if legalize && !faults.runs_when_placed {
        cx.env.emit(Diagnostic::new(
            JOINT_SIZING_PLACED,
            "the joint sizing does not run in a step that places its cells (`legalize_changed`): it changes many cells in an iteration and reads the timer with each cell at the place of the cell it replaces",
        ));
        return Ok(JointOut {
            stop: JointStop::Placed,
            ..JointOut::default()
        });
    }
    let rk = OptRepairTimingKnobs::from_values(&cx.env.knobs)?;
    let sk = OptSizingKnobs::from_values(&cx.env.knobs)?;
    let dont_use = match DontUse::from_knobs(&cx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail_in(cx.env, diags, "reading synth.dont_use")),
    };
    let check = sc_synth::self_check_on(&cx.env.knobs)?;
    let (key, rules) = timer_key(cx.env)?;
    let snap0 = cx.db.snapshot();
    let Some(libs0) = snap0.design.libs.clone() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let mut timing = an.lease::<sc_timing::Timing>(cx.db, cx.env, (), key)?;
    let mut hs = if check {
        Some(an.lease::<HierState>(cx.db, cx.env, (), false)?)
    } else {
        None
    };
    let mut run = Run {
        sizes: Sizes::new(&libs0, |n| dont_use.matches(n)),
        vt: VtMap::new(&libs0, &[]),
        rules,
        margin_ps: rk.setup_margin,
        margin_fixed: TNS_SCALE.to_fixed(rk.setup_margin).unwrap_or(0),
        ripple_ps: rk.ripple_ps,
        max_passes: u32::try_from(sk.joint_passes).unwrap_or(1),
        check,
        faults: crate::recover::Faults::default(),
        footprint: false,
        timing: &mut timing,
    };
    let cfg = Cfg {
        zone_pct: sk.joint_zone_pct,
        area_weight: sk.joint_area_weight,
        sharpness: sk.joint_sharpness,
        share: sk.joint_margin_share,
        faults,
    };
    let r = iterations(cx, an, &mut run, hs.as_deref_mut(), &libs0, cfg);
    drop(run);
    an.give_back(cx.db, timing);
    if let Some(hs) = hs {
        an.give_back(cx.db, hs);
    }
    r
}

/// Whether the figures `now` are better than `best`: a higher worst slack, then a higher total
/// negative slack.
fn better(now: &Figures, best: &Figures) -> bool {
    match (now.wns_fixed, best.wns_fixed) {
        (Some(a), Some(b)) if a != b => a > b,
        (None, Some(_)) => true,
        (Some(_), None) => false,
        _ => now.tns_fixed > best.tns_fixed,
    }
}

/// The cells the iterations changed: the cell each instance had at the start, what it has now
/// and what it had at the best state.
#[derive(Default)]
struct Track {
    first: BTreeMap<InstId, LibCellId>,
    now: BTreeMap<InstId, LibCellId>,
    best: BTreeMap<InstId, LibCellId>,
}

fn iterations(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    mut hs: Option<&mut HierState>,
    libs: &LibSet,
    cfg: Cfg,
) -> Result<JointOut, Diagnostic> {
    let mut out = JointOut::default();
    let base = run.judge(cx, &[])?;
    if base.f.violators == 0 {
        return Ok(out);
    }
    out.wns_before_ps = base.f.wns_ps;
    out.tns_before_ps = base.f.tns_ps;
    let rules0 = all_rules(cx, run)?;
    let hold0 = base.hold.clone();
    let mut best = base.f;
    // The mark of the best state: the journal goes back to it at the end.
    let mut best_mark = an.mark(cx.db, &mut []);
    let mut track = Track::default();
    let mut last: Vec<(u32, [f64; 2])> = Vec::new();
    let mut since_best = 0_u32;
    let mut pass_no = 0_u32;
    loop {
        if pass_no >= run.max_passes {
            out.stop = JointStop::PassLimit;
            break;
        }
        cx.env.job.check()?;
        pass_no += 1;
        let snap = cx.db.snapshot();
        let sw = sweep(cx, run, libs, &snap, &last, cfg, pass_no)?;
        let Some(sw) = sw else {
            out.stop = JointStop::NoZone;
            break;
        };
        last = sw.multipliers;
        let mut row = JointPass {
            vertices: sw.vertices,
            cells: sw.cells,
            changed: sw.steps.len() as u64,
            refused: sw.refused,
            bounded: sw.bounded,
            area_added_um2: sw.area,
            ..JointPass::default()
        };
        if sw.steps.is_empty() {
            row.wns_ps = best.wns_ps;
            row.tns_ps = best.tns_ps;
            note_pass(cx, pass_no, &row);
            out.passes.push(row);
            out.stop = JointStop::NoChange;
            break;
        }
        let now = commit_steps(
            cx,
            run,
            hs.as_deref_mut(),
            (&snap, libs),
            sw.steps,
            &mut track,
        )?;
        row.wns_ps = now.f.wns_ps;
        row.tns_ps = now.f.tns_ps;
        row.rules = all_rules(cx, run)?;
        row.hold_harmed = hold_harm(&hold0, &now.hold, run.ripple_ps).endpoints;
        let sound = row.rules <= rules0 && row.hold_harmed == 0;
        if sound && better(&now.f, &best) {
            an.release(cx.db, best_mark, &mut [])?;
            best_mark = an.mark(cx.db, &mut []);
            best = now.f;
            track.best.clone_from(&track.now);
            out.best_pass = u64::from(pass_no);
            row.best = true;
            since_best = 0;
        } else {
            since_best += 1;
        }
        note_pass(cx, pass_no, &row);
        out.passes.push(row);
        if sound && now.f.violators == 0 {
            out.stop = JointStop::Met;
            break;
        }
        if since_best >= PATIENCE {
            out.stop = JointStop::NoProgress;
            break;
        }
    }
    end_on_best(cx, an, run, hs, (libs, cfg), (best_mark, track), out)
}

/// The commit of the resizes of one iteration and what the timer says after its one sync.
fn commit_steps(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    hs: Option<&mut HierState>,
    (snap, libs): (&Snapshot, &LibSet),
    steps: Vec<ResizePlan>,
    track: &mut Track,
) -> Result<Judged, Diagnostic> {
    for s in &steps {
        track.first.entry(s.inst).or_insert(s.from);
        track.now.insert(s.inst, s.to);
    }
    {
        let _p = cx.env.live.phase("edit");
        commit_resizes(cx, hs, snap, libs, steps, run.check, "size_joint")?;
    }
    let _p = cx.env.live.phase("sync");
    run.judge(cx, &[])
}

/// The end of the iterations: the journal goes back to the best state, and the output gets the
/// figures there and the cells that are not the ones of the start.
fn end_on_best(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    hs: Option<&mut HierState>,
    (libs, cfg): (&LibSet, Cfg),
    (best_mark, mut track): (Mark, Track),
    mut out: JointOut,
) -> Result<JointOut, Diagnostic> {
    if cfg.faults.end_on_last {
        an.release(cx.db, best_mark, &mut [])?;
        track.best.clone_from(&track.now);
    } else {
        an.back_to(cx.db, best_mark, &mut []).map_err(|e| {
            Diagnostic::new(
                JOINT_UNDO_FAILED,
                format!(
                    "the joint sizing could not go back to its best state: {}",
                    e.message
                ),
            )
        })?;
    }
    if let Some(h) = hs {
        h.reset();
    }
    let end = run.judge(cx, &[])?;
    out.wns_after_ps = end.f.wns_ps;
    out.tns_after_ps = end.f.tns_ps;
    let area = |c: LibCellId| libs.master(c).area_um2.filter(|a| a.is_finite());
    for (i, &to) in &track.best {
        let from = track.first.get(i).copied().unwrap_or(to);
        if from != to {
            out.kept += 1;
            out.area_added_um2 += area(to).zip(area(from)).map_or(0.0, |(a, b)| a - b);
        }
    }
    note_summary(cx, &out);
    metrics(cx, &out);
    Ok(out)
}

fn note_pass(cx: &mut Cx<'_>, pass_no: u32, row: &JointPass) {
    cx.env.emit(Diagnostic::new(
        JOINT_SIZING_PASS,
        format!(
            "joint sizing iteration {pass_no}: {} vertices and {} cells in the zone, {} cells took another member ({} members refused by a design rule, {} by the bound on the margin of a pin), {:.3} um2 added, worst setup slack {} ps, total negative slack {:.3} ps, {} design-rule violations, {} hold endpoints harmed{}",
            row.vertices,
            row.cells,
            row.changed,
            row.refused,
            row.bounded,
            row.area_added_um2 + 0.0,
            show_ps(row.wns_ps),
            row.tns_ps,
            row.rules,
            row.hold_harmed,
            if row.best { "; the best state so far" } else { "" },
        ),
    ));
}

fn note_summary(cx: &mut Cx<'_>, out: &JointOut) {
    cx.env.emit(Diagnostic::new(
        JOINT_SIZING_SUMMARY,
        format!(
            "the joint sizing ended on the state of iteration {} of {}: {} cells have another member and {:.3} um2 are added, worst setup slack {} ps after {} ps, total negative slack {:.3} ps after {:.3} ps; it ended {}",
            out.best_pass,
            out.passes.len(),
            out.kept,
            out.area_added_um2 + 0.0,
            show_ps(out.wns_after_ps),
            show_ps(out.wns_before_ps),
            out.tns_after_ps,
            out.tns_before_ps,
            match out.stop {
                JointStop::Met => "with no endpoint below the margin",
                JointStop::NoProgress => "when its best state stopped changing",
                JointStop::NoChange => "when a sweep changed no cell",
                JointStop::PassLimit => "at the iteration limit",
                JointStop::NoZone => "with no cell to size in the zone",
                JointStop::Placed => "without a run",
            },
        ),
    ));
}

fn metrics(cx: &mut Cx<'_>, out: &JointOut) {
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    let n = |v: u64| v as f64;
    let ev = &mut cx.env.events;
    ev.metric(None, "opt.sizing.joint.passes", n(out.passes.len() as u64));
    ev.metric(None, "opt.sizing.joint.best_pass", n(out.best_pass));
    ev.metric(None, "opt.sizing.joint.kept", n(out.kept));
    ev.metric(None, "opt.sizing.joint.area_added_um2", out.area_added_um2);
}

/// The factor of the multiplier update for the slack `slack` against the worst slack `worst`
/// and the scale `t` (the shortest clock period less the worst slack):
/// `(1 - (slack - worst) / t) ^ k`, 1 at the worst slack and 0 for a slack `t` above it or for
/// no slack.
fn factor(slack: f64, worst: f64, t: f64, k: f64) -> f64 {
    if !slack.is_finite() || t <= 0.0 {
        return 0.0;
    }
    (1.0 - (slack - worst) / t).clamp(0.0, 1.0).powf(k)
}

/// The vertices of the zone, ascending: those from which an endpoint with a slack at or below
/// `limit` is reached over arcs whose source has a slack at or below `limit`. A walk back from
/// those endpoints, one wave at a time, the vertices of a wave in parallel. Check arcs, the
/// arcs that start a path and the clock network are not followed. Work: the arcs into the
/// vertices of the zone.
fn zone(tr: &TimingReady<'_>, limit: f64) -> Vec<u32> {
    let tm = tr.timer();
    let graph = tm.graph();
    let slack_of = |v: u32| {
        tr.slack(VertexId(v), El::Late)
            .map_or(f64::INFINITY, |s| s[0].min(s[1]))
    };
    let ends = tm.endpoints();
    let mut wave: Vec<u32> = tr
        .endpoints_below(El::Late, limit)
        .iter()
        .filter_map(|&(ei, _)| ends.get(ei).map(|e| e.vertex.0))
        .collect();
    wave.sort_unstable();
    wave.dedup();
    let mut seen: std::collections::BTreeSet<u32> = wave.iter().copied().collect();
    let mut all = wave.clone();
    while !wave.is_empty() {
        let found: Vec<Vec<u32>> = map_range(wave.len(), |k| {
            let mut out = Vec::new();
            for &a in graph.fanin.row(wave[k] as usize) {
                let a = a.0 as usize;
                if graph.arcs.disabled[a]
                    || graph.arcs.cut[a]
                    || matches!(graph.arcs.kind[a], sc_timing::graph::ArcKind::Check(_))
                {
                    continue;
                }
                let u = graph.arcs.from[a];
                if slack_of(u) <= limit && !tm.clock_net().is_member(VertexId(u)) {
                    out.push(u);
                }
            }
            out
        });
        let mut next: Vec<u32> = found
            .into_iter()
            .flatten()
            .filter(|u| !seen.contains(u))
            .collect();
        next.sort_unstable();
        next.dedup();
        seen.extend(next.iter().copied());
        all.extend(next.iter().copied());
        wave = next;
    }
    all.sort_unstable();
    all
}

/// A combinational cell with an output pin in the zone.
#[derive(Clone, Debug)]
struct ZCell {
    inst: InstId,
    cell: LibCellId,
    /// Whether the pass may resize it.
    free: bool,
    /// The least level of its output pins of the zone.
    level: u32,
    /// The output pins, of the zone or not: vertex and pin of the cell.
    outs: Vec<(u32, u16)>,
    /// The input pins: vertex and pin of the cell.
    ins: Vec<(u32, u16)>,
}

/// The edges of the output that an arc of sense `sense` gives for the input edge `rf_in`.
fn out_edges(sense: Sense, rf_in: usize) -> &'static [usize] {
    match (sense, rf_in) {
        (Sense::Positive, 0) | (Sense::Negative, 1) => &[0],
        (Sense::Positive | Sense::Negative, _) => &[1],
        (Sense::Non, _) => &[0, 1],
    }
}

/// For each input pin of `cell` in `ins` order and each input edge, whether a combinational
/// arc to the output pin `out` gives each output edge.
#[allow(
    clippy::needless_range_loop,
    reason = "the edge is an index and an argument"
)]
fn reach(libs: &LibSet, cell: LibCellId, ins: &[(u32, u16)], out: u16) -> Vec<[[bool; 2]; 2]> {
    let m = libs.master(cell);
    let mut r = vec![[[false; 2]; 2]; ins.len()];
    for a in m
        .arcs
        .iter()
        .filter(|a| a.to == out && a.kind == ArcKind::Combinational)
    {
        if let Some(k) = ins.iter().position(|i| i.1 == a.from) {
            for rf_in in 0..2 {
                for &rf_out in out_edges(a.sense, rf_in) {
                    r[k][rf_in][rf_out] = true;
                }
            }
        }
    }
    r
}

/// The multipliers of an iteration over the vertices `z` of the zone.
struct Multipliers {
    /// The vertices of the zone, ascending.
    z: Vec<u32>,
    /// Per vertex of the zone and edge: the multiplier of the net arc into a sink pin.
    nu: Vec<[f64; 2]>,
    /// Per vertex of the zone and edge: the weight of a ps of slew at an input pin (the
    /// multipliers of its cell arcs times the change of their delay per ps of slew).
    slew: Vec<[f64; 2]>,
}

impl Multipliers {
    fn index(&self, v: u32) -> Option<usize> {
        self.z.binary_search(&v).ok()
    }

    fn nu_of(&self, v: u32) -> [f64; 2] {
        self.index(v).map_or([0.0; 2], |k| self.nu[k])
    }

    fn slew_of(&self, v: u32) -> [f64; 2] {
        self.index(v).map_or([0.0; 2], |k| self.slew[k])
    }
}

/// What the projection of one cell gives: the multiplier of each of its input pins by input
/// edge, and of each of its cell arcs (output, input) by output edge.
struct Projected {
    nu: Vec<[f64; 2]>,
    arcs: Vec<[f64; 2]>,
}

/// What a sweep reads.
struct SweepCx<'a, 'b> {
    rc: &'a RuleCx<'b>,
    /// The stage model at the slews of the timer.
    calc: &'a StageCalc<'b>,
    sizes: &'a Sizes,
    vt: &'a VtMap,
    cells: &'a [ZCell],
    mu: &'a Multipliers,
    /// The weight of a um^2 in the unit of the weighted delays.
    alpha: f64,
    tr: &'a TimingReady<'b>,
    bound: Bound,
    /// The multiplier of a sink outside the zone by edge: that of an endpoint with its slack.
    side: &'a (dyn Fn(u32) -> [f64; 2] + Sync),
    faults: Faults,
}

impl SweepCx<'_, '_> {
    /// The multiplier of the net arc into the sink `v` by edge: its multiplier in the zone,
    /// and outside the zone the one an endpoint with its slack has. A load next to the zone
    /// has no part in the flow, but it is on a path that a slower net makes more critical.
    fn nu_at(&self, v: u32) -> [f64; 2] {
        match self.mu.index(v) {
            Some(k) => self.mu.nu[k],
            None => (self.side)(v),
        }
    }

    /// The index of the cell of the instance `i` among the cells of the zone.
    fn cell_of(&self, i: InstId) -> Option<usize> {
        self.cells.binary_search_by_key(&i, |c| c.inst).ok()
    }
}

/// What a sweep did.
struct Swept {
    steps: Vec<ResizePlan>,
    multipliers: Vec<(u32, [f64; 2])>,
    vertices: u64,
    cells: u64,
    refused: u64,
    bounded: u64,
    area: f64,
}

/// One iteration up to its commit: the zone, the multipliers and the sweep. `last` are the
/// multipliers of the last iteration by vertex key, ascending. `None` when the zone has no
/// cell to size.
fn sweep(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    libs: &LibSet,
    snap: &Snapshot,
    last: &[(u32, [f64; 2])],
    cfg: Cfg,
    turn: u32,
) -> Result<Option<Swept>, Diagnostic> {
    let at = DesignPlacement::of(cx.db.id(), snap);
    let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
    let timer = view.timer();
    let period = shortest_period(timer).filter(|p| p.is_finite());
    let marks = timer.dont_touch();
    let guard = timer.timing_ready(Scenario(0))?;
    let tr = guard.ready();
    let tm = tr.timer();
    let (Some(worst), Some(period)) = (tr.wns_tns(El::Late).0, period) else {
        return Ok(None);
    };
    let width = period * cfg.zone_pct / 100.0;
    if width <= 0.0 {
        return Ok(None);
    }
    // 1. The zone.
    let zone_vertices = {
        let _p = cx.env.live.phase("joint_zone");
        zone(&tr, worst + width)
    };
    let cells = zone_cells(&tr, &snap.design, libs, &marks, &zone_vertices);
    let n_free = cells.iter().filter(|c| c.free).count();
    if n_free == 0 {
        return Ok(None);
    }
    let (order, levels) = by_level(&cells);
    // 2. The multipliers.
    let scale = period - worst;
    let last_of = |v: u32| -> Option<[f64; 2]> {
        let key = tm.vertex_key(VertexId(v))?;
        last.binary_search_by_key(&key, |e| e.0)
            .ok()
            .map(|k| last[k].1)
    };
    let k_now = exponent(cfg, turn);
    let fac = |v: u32| -> [f64; 2] {
        let s = tr
            .slack(VertexId(v), El::Late)
            .unwrap_or([f64::INFINITY; 2]);
        [0, 1].map(|rf| factor(s[rf], worst, scale, k_now))
    };
    let (mut mu, unit) = endpoints(&tr, libs, zone_vertices, &fac, &last_of);
    let drc = tr.drc()?;
    let ix = drc.drc_index();
    let trial = drc.stage()?;
    let inputs = drc.driver_inputs();
    let at_slews = drc.stage()?.with_inputs(&inputs);
    let rc = RuleCx {
        drc,
        ix: &ix,
        calc: &trial,
        snap,
        libs,
        at: &at,
        fallback: run.rules.fanout_fallback,
    };
    let up = Update {
        worst,
        t: scale,
        k: k_now,
    };
    let by = (&cells[..], &order[..], &levels[..]);
    let arcs = project_levels(&tr, &rc, &at_slews, by, &mut mu, &last_of, up)?;
    let _p = cx.env.live.phase("joint_sweep");
    slews_of(&rc, &at_slews, &cells, &arcs, &mut mu)?;
    let zone_area = free_area(libs, &cells);
    let side = |v: u32| -> [f64; 2] {
        let f = fac(v);
        [f[0] * unit, f[1] * unit]
    };
    let sx = SweepCx {
        rc: &rc,
        calc: &at_slews,
        sizes: &run.sizes,
        vt: &run.vt,
        cells: &cells,
        mu: &mu,
        alpha: if zone_area > 0.0 && !cfg.faults.no_area_weight {
            cfg.area_weight * scale / zone_area
        } else {
            0.0
        },
        side: &side,
        tr: &tr,
        bound: Bound {
            worst,
            share: cfg.share,
            free: cfg.faults.no_bound,
        },
        faults: cfg.faults,
    };
    // 3. The sweep: the cells of a level in parallel, on the cells chosen in the levels before.
    let (cur, refused, bounded) = choose_levels(&sx, &order, &levels)?;
    let (steps, area) = steps_of(libs, &cells, &cur);
    Ok(Some(Swept {
        steps,
        multipliers: carried(&tr, &mu),
        vertices: mu.z.len() as u64,
        cells: n_free as u64,
        refused,
        bounded,
        area,
    }))
}

/// The exponent of the multiplier update in iteration `turn`: it starts sharp, on the latest
/// arcs, and falls with the iterations ([`sharpness_at`]).
fn exponent(cfg: Cfg, turn: u32) -> f64 {
    if cfg.faults.no_anneal {
        cfg.sharpness
    } else {
        sharpness_at(cfg.sharpness, turn)
    }
}

/// The area of the cells of the zone that may be resized, in um^2.
fn free_area(libs: &LibSet, cells: &[ZCell]) -> f64 {
    cells
        .iter()
        .filter(|c| c.free)
        .filter_map(|c| libs.master(c.cell).area_um2.filter(|a| a.is_finite()))
        .sum()
}

/// The multipliers above 0 by vertex key, ascending: what the next iteration starts from.
fn carried(tr: &TimingReady<'_>, mu: &Multipliers) -> Vec<(u32, [f64; 2])> {
    let tm = tr.timer();
    let mut multipliers: Vec<(u32, [f64; 2])> =
        mu.z.iter()
            .zip(&mu.nu)
            .filter(|(_, n)| n[0] > 0.0 || n[1] > 0.0)
            .filter_map(|(&v, &n)| tm.vertex_key(VertexId(v)).map(|key| (key, n)))
            .collect();
    multipliers.sort_unstable_by_key(|e| e.0);
    multipliers
}

/// The direction of pin `pin` of the library cell `cell`.
fn dir_of(libs: &LibSet, cell: LibCellId, pin: u16) -> Option<PinDirection> {
    libs.master(cell)
        .pins
        .get(usize::from(pin))
        .map(|p| p.direction)
}

/// The combinational cells with an output pin among the vertices `z` of the zone, by instance,
/// each with its pins and whether the pass may resize it: not a fixed cell, a cell of the hold
/// repair, a marked cell or a cell with a pin on the clock network. One task per vertex, then
/// one per cell.
fn zone_cells(
    tr: &TimingReady<'_>,
    d: &craft_db::Design,
    libs: &LibSet,
    marks: &craft_db::dont_touch::DontTouch,
    z: &[u32],
) -> Vec<ZCell> {
    let tm = tr.timer();
    let graph = tm.graph();
    let free = |i: InstId| {
        *d.insts.status.get(i.raw()) != PlaceStatus::Fixed
            && d.insts.origin_of(i) != InstOrigin::Hold
            && !marks.inst(i)
            && !d.pins_of(i).iter().any(|&q| {
                tm.pin_vertex(q)
                    .is_some_and(|v| tm.clock_net().is_member(v))
            })
    };
    let mut owners: Vec<InstId> = map_range(z.len(), |k| {
        let v = VertexId(z[k]);
        let info = tm.vertex_info(v);
        let cell = info.cell?;
        if libs.master(cell).seq.is_some()
            || dir_of(libs, cell, info.pin) != Some(PinDirection::Output)
        {
            return None;
        }
        tm.vertex_pin(v).map(|q| *d.pins.inst.get(q.raw()))
    })
    .into_iter()
    .flatten()
    .collect();
    owners.sort_unstable();
    owners.dedup();
    map_range(owners.len(), |k| {
        let inst = owners[k];
        let cell = lib_cell(d, inst)?;
        let mut c = ZCell {
            inst,
            cell,
            free: d.insts.is_alive(inst) && free(inst),
            level: u32::MAX,
            outs: Vec::new(),
            ins: Vec::new(),
        };
        for q in d.pins_of(inst) {
            let Some(v) = tm.pin_vertex(q) else { continue };
            let pin = tm.vertex_info(v).pin;
            match dir_of(libs, cell, pin) {
                Some(PinDirection::Output) => {
                    if z.binary_search(&v.0).is_ok() {
                        c.level = c.level.min(graph.vlevel[v.0 as usize]);
                    }
                    c.outs.push((v.0, pin));
                }
                Some(PinDirection::Input) => c.ins.push((v.0, pin)),
                _ => {}
            }
        }
        c.outs.sort_unstable();
        c.ins.sort_unstable();
        (c.level != u32::MAX).then_some(c)
    })
    .into_iter()
    .flatten()
    .collect()
}

/// The cells by level, ascending, then by index: the order and the range of each level in it.
fn by_level(cells: &[ZCell]) -> (Vec<usize>, Vec<std::ops::Range<usize>>) {
    let mut order: Vec<usize> = (0..cells.len()).collect();
    order.sort_by_key(|&k| (cells[k].level, k));
    let mut levels: Vec<std::ops::Range<usize>> = Vec::new();
    let mut start = 0;
    for end in 1..=order.len() {
        if end == order.len() || cells[order[end]].level != cells[order[start]].level {
            levels.push(start..end);
            start = end;
        }
    }
    (order, levels)
}

/// The multipliers of the endpoints of the zone `z` (the sinks that are no pin of a
/// combinational cell), scaled to the sum 1, with 0 at every other vertex, and the unit of a
/// sink outside the zone: what an endpoint with the mean last multiplier and the factor 1 has.
fn endpoints(
    tr: &TimingReady<'_>,
    libs: &LibSet,
    z: Vec<u32>,
    fac: &(dyn Fn(u32) -> [f64; 2] + Sync),
    last_of: &(dyn Fn(u32) -> Option<[f64; 2]> + Sync),
) -> (Multipliers, f64) {
    let tm = tr.timer();
    let graph = tm.graph();
    let ends: Vec<Option<[f64; 2]>> = map_range(z.len(), |k| {
        let v = z[k];
        let info = tm.vertex_info(VertexId(v));
        let comb = info.cell.is_some_and(|c| libs.master(c).seq.is_none());
        let is_out = info
            .cell
            .is_some_and(|c| dir_of(libs, c, info.pin) == Some(PinDirection::Output));
        if comb || is_out || graph.fanin.row(v as usize).is_empty() {
            return None;
        }
        let f = fac(v);
        let l = last_of(v).unwrap_or([1.0; 2]);
        Some([l[0] * f[0], l[1] * f[1]])
    });
    let total: f64 = ends.iter().flatten().map(|e| e[0] + e[1]).sum();
    let unit = {
        let (sum, n) = ends.iter().enumerate().filter(|(_, e)| e.is_some()).fold(
            (0.0, 0_u32),
            |(s, n), (k, _)| {
                let l = last_of(z[k]).unwrap_or([1.0; 2]);
                (s + l[0] + l[1], n + 2)
            },
        );
        if n > 0 && total > 0.0 {
            sum / f64::from(n) / total
        } else {
            0.0
        }
    };
    let mu = Multipliers {
        nu: ends
            .iter()
            .map(|e| match e {
                Some(e) if total > 0.0 => [e[0] / total, e[1] / total],
                _ => [0.0; 2],
            })
            .collect(),
        slew: vec![[0.0; 2]; z.len()],
        z,
    };
    (mu, unit)
}

/// The projection from the last level to the first, the cells of a level in parallel: the
/// multipliers of the input pins go into `mu`, and the multipliers of the cell arcs of each
/// cell are returned.
fn project_levels(
    tr: &TimingReady<'_>,
    rc: &RuleCx<'_>,
    calc: &StageCalc<'_>,
    (cells, order, levels): (&[ZCell], &[usize], &[std::ops::Range<usize>]),
    mu: &mut Multipliers,
    last_of: &(dyn Fn(u32) -> Option<[f64; 2]> + Sync),
    up: Update,
) -> Result<Vec<Vec<[f64; 2]>>, Diagnostic> {
    let mut arcs: Vec<Vec<[f64; 2]>> = vec![Vec::new(); cells.len()];
    for lv in levels.iter().rev() {
        let read: &Multipliers = mu;
        let done: Vec<Result<Projected, Diagnostic>> = map_range(lv.len(), |k| {
            project(tr, rc, calc, &cells[order[lv.start + k]], read, last_of, up)
        });
        for (k, p) in done.into_iter().enumerate() {
            let p = p?;
            let c = &cells[order[lv.start + k]];
            for (j, &(v, _)) in c.ins.iter().enumerate() {
                if let Some(zi) = mu.index(v) {
                    mu.nu[zi] = p.nu[j];
                }
            }
            arcs[order[lv.start + k]] = p.arcs;
        }
    }
    Ok(arcs)
}

/// The weight of a ps of slew at each input pin of the cells, in parallel per cell, into `mu`.
fn slews_of(
    rc: &RuleCx<'_>,
    calc: &StageCalc<'_>,
    cells: &[ZCell],
    arcs: &[Vec<[f64; 2]>],
    mu: &mut Multipliers,
) -> Result<(), Diagnostic> {
    let slews: Vec<Result<Vec<[f64; 2]>, Diagnostic>> =
        map_range(cells.len(), |k| slew_weights(rc, calc, &cells[k], &arcs[k]));
    for (k, s) in slews.into_iter().enumerate() {
        let s = s?;
        for (j, &(v, _)) in cells[k].ins.iter().enumerate() {
            if let Some(zi) = mu.index(v) {
                mu.slew[zi] = s[j];
            }
        }
    }
    Ok(())
}

/// Step 3 over the levels, the cells of a level in parallel on the cells chosen in the levels
/// before: the cell of each cell of the zone after the sweep, and the members a design rule
/// and the bound refused.
fn choose_levels(
    sx: &SweepCx<'_, '_>,
    order: &[usize],
    levels: &[std::ops::Range<usize>],
) -> Result<(Vec<LibCellId>, u64, u64), Diagnostic> {
    let mut cur: Vec<LibCellId> = sx.cells.iter().map(|c| c.cell).collect();
    let mut later: Vec<[f64; 2]> = vec![[0.0; 2]; sx.mu.z.len()];
    let mut refused = 0_u64;
    let mut bounded = 0_u64;
    for lv in levels {
        let picked: Vec<Result<Choice, Diagnostic>> =
            map_range(lv.len(), |k| choose(sx, order[lv.start + k], &cur, &later));
        for (k, p) in picked.into_iter().enumerate() {
            let p = p?;
            refused += p.refused;
            bounded += p.bounded;
            if let Some(to) = p.to {
                cur[order[lv.start + k]] = to;
            }
            for (v, l) in p.later {
                if let Some(zi) = sx.mu.index(v) {
                    later[zi] = l;
                }
            }
            for (v, l) in p.side {
                if let Some(zi) = sx.mu.index(v) {
                    later[zi][0] += l[0];
                    later[zi][1] += l[1];
                }
            }
        }
    }
    Ok((cur, refused, bounded))
}

/// The resizes of a sweep, in the order of the cells, and the area they add in um^2.
fn steps_of(libs: &LibSet, cells: &[ZCell], cur: &[LibCellId]) -> (Vec<ResizePlan>, f64) {
    let area_of = |c: LibCellId| libs.master(c).area_um2.filter(|a| a.is_finite());
    let mut steps = Vec::new();
    let mut area = 0.0;
    for (k, c) in cells.iter().enumerate() {
        if cur[k] != c.cell {
            area += area_of(cur[k])
                .zip(area_of(c.cell))
                .map_or(0.0, |(a, b)| a - b);
            steps.push(ResizePlan {
                inst: c.inst,
                from: c.cell,
                to: cur[k],
            });
        }
    }
    (steps, area)
}

/// The slack scale of the multiplier update: the worst slack, the shortest clock period less
/// the worst slack, and the exponent.
#[derive(Clone, Copy, Debug)]
struct Update {
    worst: f64,
    t: f64,
    k: f64,
}

/// The projection of the cell `c`: the sum of the multipliers of the sinks of the net of each
/// output pin, by edge, shared among the arcs into that pin in proportion to the last
/// multiplier of their input pin and edge (the mean of the known ones of the cell for one with
/// none, 1 when none is known) times the factor of the slack of the arc: the required time at
/// the output pin less the arrival at the input pin and the delay of the cell through that
/// pin, read from the stage model. An output whose stage cannot be read takes the slack of
/// the input pin. Work: the pins of the nets of the outputs of the cell.
#[allow(
    clippy::needless_range_loop,
    reason = "the edges are indices of several arrays"
)]
fn project(
    tr: &TimingReady<'_>,
    rc: &RuleCx<'_>,
    calc: &StageCalc<'_>,
    c: &ZCell,
    mu: &Multipliers,
    last_of: &(dyn Fn(u32) -> Option<[f64; 2]> + Sync),
    up: Update,
) -> Result<Projected, Diagnostic> {
    let tm = tr.timer();
    let libs = rc.libs;
    let graph = tm.graph();
    let mut p = Projected {
        nu: vec![[0.0; 2]; c.ins.len()],
        arcs: vec![[0.0; 2]; c.outs.len() * c.ins.len()],
    };
    let known: Vec<Option<[f64; 2]>> = c
        .ins
        .iter()
        .map(|&(v, _)| mu.index(v).and_then(|_| last_of(v)))
        .collect();
    let (sum, n) = known
        .iter()
        .flatten()
        .fold((0.0, 0_u32), |(s, n), l| (s + l[0] + l[1], n + 2));
    let mean = if n > 0 && sum > 0.0 {
        sum / f64::from(n)
    } else {
        1.0
    };
    let in_times: Vec<([f64; 2], [f64; 2])> = c
        .ins
        .iter()
        .map(|&(v, _)| tr.late_times(VertexId(v)))
        .collect();
    for (o, &(ov, opin)) in c.outs.iter().enumerate() {
        let Some(net) = tm.vertex_net(VertexId(ov)) else {
            continue;
        };
        let mut lambda = [0.0; 2];
        for &s in graph.nets.sinks.row(net as usize) {
            let n = mu.nu_of(s);
            lambda[0] += n[0];
            lambda[1] += n[1];
        }
        if lambda[0] <= 0.0 && lambda[1] <= 0.0 {
            continue;
        }
        let reach = reach(libs, c.cell, &c.ins, opin);
        let (_, req) = tr.late_times(VertexId(ov));
        let delays = match stage_of(rc, ov) {
            Some(st) => {
                Some(calc.driver_pin_delays(c.cell, opin, st.driver, st.at, &st.ns.sinks, None)?)
            }
            None => None,
        };
        // The weight of the arc from the input `k` and edge `rf_in` to the edge `rf_out`.
        let weight = |k: usize, rf_in: usize, rf_out: usize| -> f64 {
            let (iv, ipin) = c.ins[k];
            if mu.index(iv).is_none() {
                return 0.0;
            }
            let delay = delays
                .as_ref()
                .and_then(|d| d.iter().find(|e| e.0 == ipin))
                .map(|e| e.1[rf_out])
                .filter(|d| d.is_finite());
            let slack = match delay {
                Some(d) => req[rf_out] - in_times[k].0[rf_in] - d,
                None => in_times[k].1[rf_in] - in_times[k].0[rf_in],
            };
            known[k].map_or(mean, |l| l[rf_in]) * factor(slack, up.worst, up.t, up.k)
        };
        for rf_out in 0..2 {
            if lambda[rf_out] <= 0.0 {
                continue;
            }
            let mut total = 0.0;
            let mut arcs_in = 0_u32;
            for (k, r) in reach.iter().enumerate() {
                for rf_in in 0..2 {
                    if r[rf_in][rf_out] {
                        total += weight(k, rf_in, rf_out);
                        arcs_in += 1;
                    }
                }
            }
            if arcs_in == 0 {
                continue;
            }
            for (k, r) in reach.iter().enumerate() {
                for rf_in in 0..2 {
                    if !r[rf_in][rf_out] {
                        continue;
                    }
                    // With no weight on any arc the sum is shared evenly.
                    let share = if total > 0.0 {
                        lambda[rf_out] * weight(k, rf_in, rf_out) / total
                    } else {
                        lambda[rf_out] / f64::from(arcs_in)
                    };
                    p.nu[k][rf_in] += share;
                    p.arcs[o * c.ins.len() + k][rf_out] += share;
                }
            }
        }
    }
    Ok(p)
}

/// The stage of one net of a cell as the sweep reads it.
struct Stage {
    ns: sc_timing::stage::NetStage,
    at: Point,
    /// The vertex of the driver pin.
    driver: u32,
}

/// The stage of the net of the pin vertex `v`; `None` for a net with no driver cell or place,
/// or one the timer has no stage for.
fn stage_of(rc: &RuleCx<'_>, v: u32) -> Option<Stage> {
    let net = rc.drc.timer().vertex_net(VertexId(v))?;
    let ns = rc.drc.net_stage(net, rc.at)?;
    let nl = rc.drc.net_limits(rc.ix, net)?;
    let at = ns.at?;
    ns.driver?;
    Some(Stage {
        ns,
        at,
        driver: nl.driver.0,
    })
}

/// The weight of a ps of slew at each input pin of `c` by input edge: over its output pins of
/// the zone, the multiplier of the arc from the pin times the change of its delay per ps of
/// slew at the pin, measured on the stage model with the slew of the timer and a slew a tenth
/// (at least 1 ps) above it.
fn slew_weights(
    rc: &RuleCx<'_>,
    calc: &StageCalc<'_>,
    c: &ZCell,
    arcs: &[[f64; 2]],
) -> Result<Vec<[f64; 2]>, Diagnostic> {
    let tm = rc.drc.timer();
    let mut out = vec![[0.0; 2]; c.ins.len()];
    for (o, &(ov, opin)) in c.outs.iter().enumerate() {
        let Some(st) = stage_of(rc, ov) else { continue };
        let reach = reach(rc.libs, c.cell, &c.ins, opin);
        for (k, &(iv, ipin)) in c.ins.iter().enumerate() {
            let m = arcs[o * c.ins.len() + k];
            if m[0] <= 0.0 && m[1] <= 0.0 {
                continue;
            }
            let s = tm.slew_ready(VertexId(iv), Scenario(0))?[El::Late.idx()];
            if !(s[0].is_finite() && s[1].is_finite()) {
                continue;
            }
            let step = (0.1 * s[0].max(s[1])).max(1.0);
            let base = calc.driver_arc_detail(
                c.cell,
                opin,
                st.driver,
                st.at,
                &st.ns.sinks,
                ipin,
                [s[0], s[1]],
            )?;
            let more = calc.driver_arc_detail(
                c.cell,
                opin,
                st.driver,
                st.at,
                &st.ns.sinks,
                ipin,
                [s[0] + step, s[1] + step],
            )?;
            for rf_out in 0..2 {
                let per_ps = (more.delay_ps[rf_out] - base.delay_ps[rf_out]) / step;
                if !per_ps.is_finite() {
                    continue;
                }
                for rf_in in 0..2 {
                    if reach[k][rf_in][rf_out] {
                        out[k][rf_in] += m[rf_out] * per_ps;
                    }
                }
            }
        }
    }
    Ok(out)
}

/// The sinks of the stage `ns` with the cells the sweep has chosen (`cur`), and whether one of
/// them changed: a sink pin of a cell of the zone that took another member has the capacitance
/// of that member. `None` when the library gives a new pin no capacitance.
fn sinks_now(
    sx: &SweepCx<'_, '_>,
    ns: &sc_timing::stage::NetStage,
    cur: &[LibCellId],
) -> Option<(Vec<StageSink>, bool)> {
    let d = &sx.rc.snap.design;
    let tm = sx.rc.drc.timer();
    let mut sinks = ns.sinks.clone();
    let mut changed = false;
    for (j, &sv) in ns.sink_vertex.iter().enumerate() {
        let Some(k) = tm
            .vertex_pin(VertexId(sv))
            .map(|q| *d.pins.inst.get(q.raw()))
            .and_then(|i| sx.cell_of(i))
        else {
            continue;
        };
        if cur[k] == sx.cells[k].cell {
            continue;
        }
        let pin = tm.vertex_info(VertexId(sv)).pin;
        sinks[j].cap_ff = tm.pin_cap_ff(Scenario(0), cur[k], pin)?;
        sinks[j].pin = Some((cur[k], pin));
        changed = true;
    }
    Some((sinks, changed))
}

/// The arrival at sink `i` of a stage by edge: the delay of the driver and the wire to it.
fn arrival(d: &StageDetail, i: usize) -> [f64; 2] {
    [0, 1].map(|rf| d.delay_ps[rf] + d.sink[rf].get(i).map_or(f64::NAN, |w| w.delay_ps))
}

/// The slew at sink `i` of a stage by edge.
fn slew_at(d: &StageDetail, i: usize) -> [f64; 2] {
    [0, 1].map(|rf| d.sink[rf].get(i).map_or(f64::NAN, |w| w.slew_ps))
}

/// `a - b` when both are finite, 0 when neither is (an edge with no arc), `None` when one is:
/// the change cannot be read, and counting it as none would give a member a gain it has not.
fn diff(a: f64, b: f64) -> Option<f64> {
    match (a.is_finite(), b.is_finite()) {
        (true, true) => Some(a - b),
        (false, false) => Some(0.0),
        _ => None,
    }
}

/// The net in front of one input pin of a cell, as the sweep reads it.
struct Front {
    st: Stage,
    /// The sinks with the cells chosen so far.
    sinks: Vec<StageSink>,
    /// The index of the pin among the sinks.
    at: usize,
    /// The cell of the driver now.
    driver_cell: LibCellId,
    out_pin: u16,
    /// Whether the driver or a sink has another cell than the timer has.
    dirty: bool,
    /// The stage with the present cell at the pin.
    base: StageDetail,
    /// The stages read so far by the bits of the capacitance of the pin.
    seen: Vec<(u64, StageDetail)>,
}

/// What a member of a cell does, against the timer state: how much later each sink of each
/// output net is reached, the slews there, and against the present cell how much later the
/// other sinks of the nets in front are reached and their slews change.
struct Eval {
    /// Per output, per sink, by edge: the arrival less the arrival the timer has.
    out: Vec<Vec<[f64; 2]>>,
    /// Per output, per sink, by edge: the slew.
    out_slew: Vec<Vec<[f64; 2]>>,
    /// Per input with a front, per sink of its net, by edge: the change of the arrival and of
    /// the slew against the present cell (0 at the pin itself).
    side: Vec<Vec<([f64; 2], [f64; 2])>>,
}

/// What step 3 gives for one cell.
struct Choice {
    /// The member it takes, when it is not the present one.
    to: Option<LibCellId>,
    /// The members with a lower cost that a design rule refused.
    refused: u64,
    /// The members with a lower cost that would take more margin from a pin than the bound.
    bounded: u64,
    /// By sink vertex of its output nets: the arrival less the arrival the timer has.
    later: Vec<(u32, [f64; 2])>,
    /// By the other sink vertices of the nets in front: how much later they are reached.
    side: Vec<(u32, [f64; 2])>,
}

/// The bound of the margin a member may take from a pin it slows: a pin with the slack
/// `slack` may get later by `share` of its slack above the worst slack, so a pin at the
/// worst slack gets no later.
#[derive(Clone, Copy, Debug)]
struct Bound {
    worst: f64,
    share: f64,
    /// A test fault: every pin may get later by any amount.
    free: bool,
}

impl Bound {
    /// Whether a pin with the slack `slack` may get later by `by`.
    fn allows(self, slack: f64, by: f64) -> bool {
        self.free
            || by <= 1e-6
            || !slack.is_finite()
            || by <= self.share * (slack - self.worst).max(0.0)
    }
}

/// Step 3 for the cell `k`: the member with the least cost that holds the bound and the design
/// rules, when it is not the present one. `cur` are the cells chosen so far and `later` how
/// much later each vertex of the zone is reached with them than in the timer.
///
/// The arrival at an output is the latest over the arcs of the cell of the arrival at their
/// input pin (the timer's, later by what the levels before changed and by what the new pin
/// capacitance does to the net in front) plus the delay of the member through that pin at the
/// slew the net in front gives. So only the latest arc of each edge counts, as in the timer.
fn choose(
    sx: &SweepCx<'_, '_>,
    k: usize,
    cur: &[LibCellId],
    later: &[[f64; 2]],
) -> Result<Choice, Diagnostic> {
    let c = &sx.cells[k];
    let rc = sx.rc;
    let libs = rc.libs;
    let mut choice = Choice {
        to: None,
        refused: 0,
        bounded: 0,
        later: Vec::new(),
        side: Vec::new(),
    };
    let outs = out_stages(sx, c)?;
    if outs.is_empty() {
        return Ok(choice);
    }
    // The nets in front of the input pins, with the cells chosen so far.
    let mut fronts: Vec<Option<Front>> = Vec::new();
    for &(iv, _) in &c.ins {
        fronts.push(front_of(sx, iv, cur)?);
    }
    let cell_in = CellIn {
        c,
        outs,
        in_arr: c
            .ins
            .iter()
            .map(|&(v, _)| sx.tr.late_times(VertexId(v)).0)
            .collect(),
        in_later: c.ins.iter().map(|&(v, _)| later_of(sx, later, v)).collect(),
    };
    let Some(stay) = eval(sx, &cell_in, c.cell, &mut fronts)? else {
        return Ok(choice);
    };
    choice.later = sinks_later(sx, &cell_in.outs, &stay);
    let area = |m: LibCellId| libs.master(m).area_um2.filter(|a| a.is_finite());
    let Some(area0) = area(c.cell) else {
        return Ok(choice);
    };
    let mut costs: Vec<(f64, LibCellId, Eval)> = Vec::new();
    for m in members_of(sx, c, area0) {
        if m == c.cell {
            continue;
        }
        let Some(a) = area(m) else { continue };
        let Some(e) = eval(sx, &cell_in, m, &mut fronts)? else {
            continue;
        };
        let weighted_area = sx.alpha * (a - area0);
        let (cost, ok) = cost_of(sx, &cell_in, later, &fronts, (&e, &stay), weighted_area);
        if !cost.is_finite() || cost >= -COST_EPS {
            continue;
        }
        if !ok {
            choice.bounded += 1;
            continue;
        }
        costs.push((cost, m, e));
    }
    costs.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    for (_, m, e) in costs {
        if rules_hold(rc, c.inst, m)? && front_holds(rc, (c.inst, c.cell, m), None)? {
            choice.to = Some(m);
            choice.later = sinks_later(sx, &cell_in.outs, &e);
            for (fi, f) in fronts.iter().flatten().enumerate() {
                for (i, &sv) in f.st.ns.sink_vertex.iter().enumerate() {
                    if i != f.at && sx.mu.index(sv).is_some() {
                        choice.side.push((sv, e.side[fi][i].0));
                    }
                }
            }
            return Ok(choice);
        }
        choice.refused += 1;
    }
    Ok(choice)
}

/// The net of one output pin of a cell with the present cell on it.
struct OutStage {
    st: Stage,
    tree: sc_timing::stage::StageTree,
    opin: u16,
    /// The delay through each input pin with the present cell.
    through: Vec<(u16, [f64; 2])>,
    detail: StageDetail,
}

/// What the members of one cell are read against: the nets of its outputs, the arrival the
/// timer has at each input pin and how much later the levels before made it.
struct CellIn<'a> {
    c: &'a ZCell,
    outs: Vec<OutStage>,
    in_arr: Vec<[f64; 2]>,
    in_later: Vec<[f64; 2]>,
}

/// How much later the vertex `v` is reached with the cells chosen so far than in the timer.
fn later_of(sx: &SweepCx<'_, '_>, later: &[[f64; 2]], v: u32) -> [f64; 2] {
    if sx.faults.no_carry {
        return [0.0; 2];
    }
    sx.mu.index(v).map_or([0.0; 2], |zi| later[zi])
}

/// The late slack of the vertex `v` by edge, `+inf` for none.
fn slack_at(sx: &SweepCx<'_, '_>, v: u32) -> [f64; 2] {
    sx.tr
        .slack(VertexId(v), El::Late)
        .unwrap_or([f64::INFINITY; 2])
}

/// The nets of the outputs of `c`: their sinks are in later levels, so they have the cells of
/// the timer. An output the model cannot read is left to the design-rule trial.
fn out_stages(sx: &SweepCx<'_, '_>, c: &ZCell) -> Result<Vec<OutStage>, Diagnostic> {
    let mut outs = Vec::new();
    for &(ov, opin) in &c.outs {
        let Some(st) = stage_of(sx.rc, ov) else {
            continue;
        };
        let tree = sx.calc.stage_tree(st.at, &st.ns.sinks)?;
        let through =
            sx.calc
                .driver_pin_delays(c.cell, opin, st.driver, st.at, &st.ns.sinks, None)?;
        let detail =
            sx.calc
                .driver_stage_detail_on(&tree, c.cell, opin, st.driver, st.at, &st.ns.sinks)?;
        outs.push(OutStage {
            st,
            tree,
            opin,
            through,
            detail,
        });
    }
    Ok(outs)
}

/// The net in front of the input pin vertex `iv`, with the cells chosen so far (`cur`);
/// `None` when the model cannot read it.
fn front_of(sx: &SweepCx<'_, '_>, iv: u32, cur: &[LibCellId]) -> Result<Option<Front>, Diagnostic> {
    let d = &sx.rc.snap.design;
    let Some(st) = stage_of(sx.rc, iv) else {
        return Ok(None);
    };
    let Some(at) = st.ns.sink_vertex.iter().position(|&s| s == iv) else {
        return Ok(None);
    };
    let Some((dpin, dcell, out_pin)) = st.ns.driver else {
        return Ok(None);
    };
    let driver_cell = sx
        .cell_of(*d.pins.inst.get(dpin.raw()))
        .map_or(dcell, |j| cur[j]);
    let Some((sinks, changed)) = sinks_now(sx, &st.ns, cur) else {
        return Ok(None);
    };
    let base = sx
        .calc
        .driver_stage_detail(driver_cell, out_pin, st.driver, st.at, &sinks)?;
    Ok(Some(Front {
        st,
        sinks,
        at,
        driver_cell,
        out_pin,
        dirty: changed || driver_cell != dcell,
        base,
        seen: Vec::new(),
    }))
}

/// What the input pins of a member do to the nets in front of them.
struct PinEffects {
    /// Per input: how much later the pin is reached with the pin of the member on its net.
    later: Vec<[f64; 2]>,
    /// Per input: the slew at the pin (NaN for the slew the timer has).
    slew: Vec<[f64; 2]>,
    /// As [`Eval::side`].
    side: Vec<Vec<([f64; 2], [f64; 2])>>,
}

/// The effects of the input pins of the member `m` of the cell `c`; `None` when a value of it
/// cannot be read. A stage read for a pin capacitance is kept in the front.
fn pin_effects(
    sx: &SweepCx<'_, '_>,
    c: &ZCell,
    m: LibCellId,
    fronts: &mut [Option<Front>],
) -> Result<Option<PinEffects>, Diagnostic> {
    let tm = sx.rc.drc.timer();
    let mut fx = PinEffects {
        later: vec![[0.0; 2]; c.ins.len()],
        slew: vec![[f64::NAN; 2]; c.ins.len()],
        side: Vec::new(),
    };
    for (j, f) in fronts.iter_mut().enumerate() {
        let Some(f) = f else { continue };
        let ipin = c.ins[j].1;
        let det = if m == c.cell {
            None
        } else {
            let Some(cap) = tm.pin_cap_ff(Scenario(0), m, ipin) else {
                return Ok(None);
            };
            let bits = cap.to_bits();
            if !f.seen.iter().any(|s| s.0 == bits) {
                let mut sinks = f.sinks.clone();
                sinks[f.at].cap_ff = cap;
                sinks[f.at].pin = Some((m, ipin));
                let det = sx.calc.driver_stage_detail(
                    f.driver_cell,
                    f.out_pin,
                    f.st.driver,
                    f.st.at,
                    &sinks,
                )?;
                f.seen.push((bits, det));
            }
            f.seen.iter().find(|s| s.0 == bits).map(|s| &s.1)
        };
        let mut side = vec![([0.0; 2], [0.0; 2]); f.sinks.len()];
        if let Some(det) = det {
            for (i, s) in side.iter_mut().enumerate() {
                let (a1, a0) = (arrival(det, i), arrival(&f.base, i));
                let (s1, s0) = (slew_at(det, i), slew_at(&f.base, i));
                for rf in 0..2 {
                    let (Some(da), Some(ds)) = (diff(a1[rf], a0[rf]), diff(s1[rf], s0[rf])) else {
                        return Ok(None);
                    };
                    if i == f.at {
                        fx.later[j][rf] = da;
                    } else {
                        s.0[rf] = da;
                        s.1[rf] = ds;
                    }
                }
            }
            fx.slew[j] = slew_at(det, f.at);
        } else if f.dirty {
            fx.slew[j] = slew_at(&f.base, f.at);
        }
        fx.side.push(side);
    }
    Ok(Some(fx))
}

/// Per sink of an output net and edge: the arrival less the arrival the timer has, and the
/// slew.
type SinkEffects = (Vec<[f64; 2]>, Vec<[f64; 2]>);

/// The arrival at an output over the arcs seen so far and one more: the later one (the
/// earlier one under the test fault).
fn latest(earliest: bool, so_far: f64, a: f64) -> f64 {
    if earliest && so_far.is_finite() {
        so_far.min(a)
    } else {
        so_far.max(a)
    }
}

/// What the member `m` does at the sinks of one output net: per sink and edge the arrival less
/// the arrival the timer has, and the slew. `None` when a value of it cannot be read.
///
/// The arrival at the output is the latest over the arcs of the cell of the arrival at their
/// input pin (the timer's, later by what the levels before changed and by what the new pin
/// capacitance does to the net in front) plus the delay of the member through that pin at the
/// slew the net in front gives. So only the latest arc of each edge counts, as in the timer.
#[allow(
    clippy::needless_range_loop,
    reason = "the edges are indices of several arrays"
)]
fn out_effects(
    sx: &SweepCx<'_, '_>,
    cell_in: &CellIn<'_>,
    m: LibCellId,
    out: &OutStage,
    fx: &PinEffects,
) -> Result<Option<SinkEffects>, Diagnostic> {
    let c = cell_in.c;
    let (st, opin) = (&out.st, out.opin);
    let earliest = sx.faults.earliest_arc;
    let plain = sx
        .calc
        .driver_pin_delays(m, opin, st.driver, st.at, &st.ns.sinks, None)?;
    let det = sx
        .calc
        .driver_stage_detail_on(&out.tree, m, opin, st.driver, st.at, &st.ns.sinks)?;
    let reach = reach(sx.rc.libs, c.cell, &c.ins, opin);
    let mut a_new = [f64::NEG_INFINITY; 2];
    let mut a_old = [f64::NEG_INFINITY; 2];
    for (j, &(_, ipin)) in c.ins.iter().enumerate() {
        let through = if fx.slew[j][0].is_nan() && fx.slew[j][1].is_nan() {
            plain
                .iter()
                .find(|x| x.0 == ipin)
                .map_or([f64::NAN; 2], |x| x.1)
        } else {
            sx.calc
                .driver_arc_detail_on(
                    &out.tree,
                    (m, opin, st.driver),
                    st.at,
                    &st.ns.sinks,
                    (ipin, fx.slew[j]),
                )?
                .delay_ps
        };
        let old = out
            .through
            .iter()
            .find(|x| x.0 == ipin)
            .map_or([f64::NAN; 2], |x| x.1);
        for rf_in in 0..2 {
            if !cell_in.in_arr[j][rf_in].is_finite() {
                continue;
            }
            for rf_out in 0..2 {
                if !reach[j][rf_in][rf_out] {
                    continue;
                }
                if old[rf_out].is_finite() != through[rf_out].is_finite() {
                    return Ok(None);
                }
                if old[rf_out].is_finite() {
                    a_old[rf_out] = latest(
                        earliest,
                        a_old[rf_out],
                        cell_in.in_arr[j][rf_in] + old[rf_out],
                    );
                    a_new[rf_out] = latest(
                        earliest,
                        a_new[rf_out],
                        cell_in.in_arr[j][rf_in]
                            + cell_in.in_later[j][rf_in]
                            + fx.later[j][rf_in]
                            + through[rf_out],
                    );
                }
            }
        }
    }
    let mut later = Vec::with_capacity(st.ns.sinks.len());
    let mut slews = Vec::with_capacity(st.ns.sinks.len());
    for i in 0..st.ns.sinks.len() {
        let mut l = [0.0; 2];
        for rf in 0..2 {
            let w1 = det.sink[rf].get(i).map_or(f64::NAN, |w| w.delay_ps);
            let w0 = out.detail.sink[rf].get(i).map_or(f64::NAN, |w| w.delay_ps);
            let Some(dw) = diff(w1, w0) else {
                return Ok(None);
            };
            if a_new[rf].is_finite() && a_old[rf].is_finite() {
                l[rf] = a_new[rf] - a_old[rf] + dw;
            }
        }
        later.push(l);
        slews.push(slew_at(&det, i));
    }
    Ok(Some((later, slews)))
}

/// The member `m` of the cell of `cell_in`; `None` when a value of it cannot be read.
fn eval(
    sx: &SweepCx<'_, '_>,
    cell_in: &CellIn<'_>,
    m: LibCellId,
    fronts: &mut [Option<Front>],
) -> Result<Option<Eval>, Diagnostic> {
    let Some(fx) = pin_effects(sx, cell_in.c, m, fronts)? else {
        return Ok(None);
    };
    let mut e = Eval {
        out: Vec::new(),
        out_slew: Vec::new(),
        side: Vec::new(),
    };
    for out in &cell_in.outs {
        let Some((later, slews)) = out_effects(sx, cell_in, m, out, &fx)? else {
            return Ok(None);
        };
        e.out.push(later);
        e.out_slew.push(slews);
    }
    e.side = fx.side;
    Ok(Some(e))
}

/// By sink vertex of the output nets that is in the zone: the arrival with the member of `e`
/// less the arrival the timer has.
fn sinks_later(sx: &SweepCx<'_, '_>, outs: &[OutStage], e: &Eval) -> Vec<(u32, [f64; 2])> {
    let mut v = Vec::new();
    for (o, out) in outs.iter().enumerate() {
        for (i, &sv) in out.st.ns.sink_vertex.iter().enumerate() {
            if sx.mu.index(sv).is_some() {
                v.push((sv, e.out[o][i]));
            }
        }
    }
    v
}

/// The members the cell `c` of area `area0` may take in one iteration: those of its size
/// family within the area limit of the size-up of the search, up or down. The stages are read
/// around the present cells, and the iterations go on. None for a cell that keeps its size.
fn members_of(sx: &SweepCx<'_, '_>, c: &ZCell, area0: f64) -> Vec<LibCellId> {
    if !c.free {
        return Vec::new();
    }
    let libs = sx.rc.libs;
    let area = |m: LibCellId| libs.master(m).area_um2.filter(|a| a.is_finite());
    family_members(libs, sx.sizes, sx.vt, c.cell)
        .into_iter()
        .filter(|&m| {
            area(m)
                .is_some_and(|a| a <= area0 * SIZING_AREA_LIMIT && a * SIZING_AREA_LIMIT >= area0)
        })
        .collect()
}

/// The cost of the member of `e` against the present cell (`stay`), from `weighted_area` on:
/// the multiplier-weighted change of the arrivals and slews at the sinks of the output nets
/// and at the other sinks of the nets in front. The flag is whether every pin it makes later
/// stays within the bound.
fn cost_of(
    sx: &SweepCx<'_, '_>,
    cell_in: &CellIn<'_>,
    later: &[[f64; 2]],
    fronts: &[Option<Front>],
    (e, stay): (&Eval, &Eval),
    weighted_area: f64,
) -> (f64, bool) {
    let mut cost = weighted_area;
    let mut ok = true;
    for (o, out) in cell_in.outs.iter().enumerate() {
        for (i, &sv) in out.st.ns.sink_vertex.iter().enumerate() {
            let (nu, sl, slack) = (sx.nu_at(sv), sx.mu.slew_of(sv), slack_at(sx, sv));
            for rf in 0..2 {
                let by = e.out[o][i][rf] - stay.out[o][i][rf];
                cost += nu[rf] * by;
                if sl[rf] > 0.0 {
                    match diff(e.out_slew[o][i][rf], stay.out_slew[o][i][rf]) {
                        Some(ds) => cost += sl[rf] * ds,
                        None => ok = false,
                    }
                }
                if !sx.bound.allows(slack[rf] - stay.out[o][i][rf], by) {
                    ok = false;
                }
            }
        }
    }
    for (fi, f) in fronts.iter().flatten().enumerate() {
        for (i, &sv) in f.st.ns.sink_vertex.iter().enumerate() {
            if i == f.at {
                continue;
            }
            let (nu, sl, slack) = (sx.nu_at(sv), sx.mu.slew_of(sv), slack_at(sx, sv));
            let (da, ds) = e.side[fi][i];
            let was = later_of(sx, later, sv);
            for rf in 0..2 {
                cost += nu[rf] * da[rf] + sl[rf] * ds[rf];
                if !sx.bound.allows(slack[rf] - was[rf], da[rf]) {
                    ok = false;
                }
            }
        }
    }
    (cost, ok)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_factor_is_one_at_the_worst_slack_and_falls_with_the_slack() {
        assert!((factor(-100.0, -100.0, 500.0, 8.0) - 1.0).abs() < 1e-12);
        let near = factor(-90.0, -100.0, 500.0, 8.0);
        let far = factor(-50.0, -100.0, 500.0, 8.0);
        assert!(near < 1.0 && far < near && far > 0.0);
        assert!((near - 0.98_f64.powf(8.0)).abs() < 1e-12);
        assert_eq!(factor(f64::INFINITY, -100.0, 500.0, 8.0), 0.0);
        assert_eq!(factor(500.0, -100.0, 500.0, 8.0), 0.0);
        assert_eq!(factor(-100.0, -100.0, 0.0, 8.0), 0.0);
    }

    #[test]
    fn the_exponent_falls_by_a_fifth_with_each_iteration_down_to_its_floor() {
        assert_eq!(sharpness_at(256.0, 1), 256.0);
        assert!((sharpness_at(256.0, 2) - 204.8).abs() < 1e-9);
        assert!((sharpness_at(256.0, 3) - 163.84).abs() < 1e-9);
        assert_eq!(sharpness_at(256.0, 40), SHARPNESS_FLOOR);
        // A knob below the floor stays where it is.
        assert_eq!(sharpness_at(4.0, 1), 4.0);
        assert_eq!(sharpness_at(4.0, 9), 4.0);
        assert_eq!(sharpness_at(0.0, 3), 0.0);
    }

    #[test]
    fn a_pin_gets_later_by_at_most_its_share_of_its_slack_above_the_worst() {
        let b = Bound {
            worst: -100.0,
            share: 0.1,
            free: false,
        };
        // A pin 50 ps above the worst slack may get later by 5 ps.
        assert!(b.allows(-50.0, 5.0));
        assert!(!b.allows(-50.0, 5.1));
        // A pin at the worst slack, or below it, gets no later; earlier is always allowed.
        assert!(!b.allows(-100.0, 0.1));
        assert!(!b.allows(-120.0, 0.1));
        assert!(b.allows(-100.0, -3.0));
        assert!(b.allows(-100.0, 0.0));
        // A pin with no slack is not timed and is not held.
        assert!(b.allows(f64::INFINITY, 1000.0));
        // With the share 0 no timed pin gets later.
        let none = Bound { share: 0.0, ..b };
        assert!(!none.allows(500.0, 0.1));
        // The test fault lets every member through.
        let free = Bound { free: true, ..b };
        assert!(free.allows(-100.0, 1000.0));
    }

    #[test]
    fn a_negative_arc_gives_the_other_edge_and_a_non_unate_arc_both() {
        assert_eq!(out_edges(Sense::Positive, 0), &[0]);
        assert_eq!(out_edges(Sense::Positive, 1), &[1]);
        assert_eq!(out_edges(Sense::Negative, 0), &[1]);
        assert_eq!(out_edges(Sense::Negative, 1), &[0]);
        assert_eq!(out_edges(Sense::Non, 0), &[0, 1]);
    }

    #[test]
    fn a_state_is_better_by_its_worst_slack_and_then_by_its_total() {
        let f = |w: i64, t: i64| Figures {
            wns_fixed: Some(w),
            tns_fixed: t,
            ..Figures::default()
        };
        assert!(better(&f(-10, -500), &f(-11, -100)));
        assert!(!better(&f(-11, -100), &f(-10, -500)));
        assert!(better(&f(-10, -400), &f(-10, -500)));
        assert!(!better(&f(-10, -500), &f(-10, -500)));
    }
}
