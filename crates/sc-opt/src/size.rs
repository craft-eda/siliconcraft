//! The pass `size_setup`: global, timing-driven gate sizing on the placed timer, after the
//! greedy sensitivity sizing of Fishburn and Dunlop (TILOS) with the local cost of the
//! Lagrangian relaxation sizers (Chen, Chu and Wong; Flach and others) as its estimate. The
//! phase `setup` of `optimize` runs it after its search. It shares the timer session, the
//! design-rule trial, the edit and the judge of the area recovery (`recover.rs`).
//!
//! A pass:
//!
//! 1. The multipliers: the worst path of every endpoint below
//!    `opt.repair_timing.setup_margin` is read, and a pin carries the number of those paths
//!    that pass it. This is the change of the total negative slack for a change of the arrival
//!    at the pin, the multiplier of the relaxation with all of it on the worst input of a cell.
//! 2. The offers: a cell with a pin on such a path offers the next larger and the next smaller
//!    member of its size family, a load of a net of such a path the next smaller one, each in
//!    the Vt class of the cell (`recover::next_larger`, `next_smaller`). Fixed cells, cells of
//!    the hold repair, cells with a pin on the clock network and marked cells offer nothing.
//! 3. The estimate, per offer in parallel: the design-rule trial of the recovery
//!    (`recover::rules_hold`, each cell at the transition limit of its input pins) and, for a
//!    larger cell, the capacitance limit of the nets in front of its input pins
//!    (`front_holds`, the rule of the size-up of the search), then the
//!    local cost: the stage of each output net with the new cell and the stage of each net in
//!    front with the new pin, read from the stage model of the timer at the slews the timer
//!    has at the input pins of each driver (`StageCalc::with_inputs`), give the change of the
//!    arrival at the sinks of those nets, and each sink counts it with its multiplier. A sink
//!    that gets slower and has no multiplier counts as one endpoint. No cone is computed. A
//!    net with no driver stage (a port drives it, or the timer times no stage for it) has no
//!    stage to change and adds nothing. An offer with no estimate (a pin of the new cell with
//!    no record or no capacitance, a stage with a delay for an edge on one side only) is not
//!    ranked and is counted in the note of the pass.
//! 4. The picks: the offers with an estimated gain by gain per added area (a smaller cell that
//!    gains comes first), in that order until [`SHARE`] of them are picked. No two picks have a
//!    pin on one net. Before an offer is picked the timer computes its cone
//!    (`Timer::evaluate_resizes`): it is dropped when the total slack below the margin does
//!    not rise or an endpoint falls below the worst slack.
//! 5. One transaction, one timer sync and the keep rule: the total slack below the margin is
//!    higher, the worst slack is not lower, no design rule around the cells is new and no hold
//!    endpoint is harmed. A set that loses is taken back and tried again in two halves, down
//!    to one resize, which is then left out of the later passes.
//!
//! With `legalize` (`legalize_changed` of `optimize`) the cells with a kept resize are placed
//! on free sites after the last pass, in one transaction (`place_cells`: the cells around them
//! may move to make room), and the keep rule is asked once more against the state before the
//! first pass. When the placed result does not keep the gain, every resize and the placement
//! are taken back (`OPT0252`). So the search that follows starts from a legal placement, or
//! from the design as it was. Without `legalize` a resized cell stays at the place of the cell
//! it replaces.
//!
//! Parallel: the paths of step 1, the cells of step 2 and the offers of step 3 are one unit
//! each (`map_range`, `try_map`: one small task per unit, so the threads steal and no thread
//! is left with a long tail), merged in input order, so the output is the same at any
//! thread count. Serial: the merges (sorts of the path pins and of the offers), the cones of
//! step 4 and step 5. A cone is written into the one timer and put back, so one timer computes
//! one cone at a time; a pass asks for cones only for the offers it is about to pick, in rank
//! order, never for the offers it reads. Step 5 is one transaction and one sync of the one
//! timer per part, and a set that loses costs up to two parts for each of its picks: it is
//! tried again in halves with no cone of a half in between. The placement of `legalize` is
//! one placement of the changed cells and one sync, once per run.
//!
//! Memory: the pins of the worst paths of the failing endpoints, one offer per candidate
//! cell, and per thread the stages of the nets of one cell. The passes size nothing by the
//! design; the one placement of `legalize` builds the placement model of the design.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_buffer::{Sizes, StageDetail};
use sc_core::id::{InstId, LibCellId, NetId};
use sc_db::library::PinDirection;
use sc_db::{DesignPlacement, InstOrigin, LibSet, MasterRef, PlaceStatus, Snapshot};
use sc_kernel::{Analyses, Cx, Env, fail_in, map_range, try_map};
use sc_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_synth::{DontUse, NetlistSubject};
use sc_timing::path::TNS_SCALE;
use sc_timing::stage::StageCalc;
use sc_timing::types::{El, Scenario, VertexId};
use sc_timing::{Figures, PlacedRegions, Timing, TimingReady};
use schemars::JsonSchema;
use serde::Serialize;

use crate::buffering::place_changed::{emit_moves, place_cells};
use crate::codes::{
    SIZING_PASS, SIZING_PLACE_FAILED, SIZING_PLACE_UNDO_FAILED, SIZING_PLACED_WORSE,
    SIZING_SUMMARY, SIZING_UNDO_FAILED,
};
use crate::engine::moves::room_ok;
use crate::engine::read::{driver_of, pins};
use crate::engine::vt::VtMap;
use crate::hold::guard::hold_harm;
use crate::hooks::{SizeFault, armed};
use crate::recover::{
    Judged, RuleCx, Run, commit_resizes, nets_around, next_larger, next_smaller, rules_hold,
    show_ps, timer_key,
};
use crate::remap::{CONE_LIMIT, UNJUDGEABLE};
use crate::{HierState, OptRepairTimingKnobs, OptSizingKnobs, ResizePlan};

/// The share of the offers with an estimated gain that a pass picks. Measured: shares of a
/// quarter, a half and all of them end within a few ps of each other (design page).
pub const SHARE: f64 = 0.5;

/// The least estimated or computed gain of an offer, in ps of total slack.
const GAIN_EPS: f64 = 1e-6;

/// Why the passes ended.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum SizeStop {
    /// No endpoint is below the margin.
    #[default]
    Met,
    /// A pass found no resize to pick.
    NoPick,
    /// A pass kept no resize.
    NoneKept,
    /// `opt.sizing.max_passes` passes ran.
    PassLimit,
    /// With `legalize`: the placement of the resized cells lost the gain or failed, and every
    /// resize was taken back.
    TakenBack,
}

/// One pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct SizePass {
    /// The endpoints below the margin.
    pub endpoints: u64,
    /// The resizes offered.
    pub offers: u64,
    /// The offers a design rule refused.
    pub rules: u64,
    /// The offers with no estimate: a pin of the new cell the library has no record or no
    /// capacitance for, a net of the graph the timer has no flat net for, or a stage with a
    /// delay for an edge on one side only.
    pub unread: u64,
    /// The offers with an estimated gain.
    pub gaining: u64,
    /// The cones the timer computed.
    pub cones: u64,
    /// The offers left out for a pick on a net they share.
    pub conflicts: u64,
    /// The resizes picked.
    pub picked: u64,
    /// The resizes kept.
    pub kept: u64,
    /// The parts kept.
    pub kept_parts: u64,
    /// The parts taken back.
    pub undone_parts: u64,
    /// The timer syncs of the judge.
    pub syncs: u64,
    /// The area the kept resizes added in um^2.
    pub area_added_um2: f64,
    /// The worst setup slack before the pass in ps.
    pub wns_before_ps: Option<f64>,
    /// The worst setup slack after the pass in ps.
    pub wns_after_ps: Option<f64>,
    /// The total negative setup slack before the pass in ps.
    pub tns_before_ps: f64,
    /// The total negative setup slack after the pass in ps.
    pub tns_after_ps: f64,
}

/// The output of the pass `size_setup`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct SizeOut {
    /// The passes.
    pub passes: Vec<SizePass>,
    /// The resizes kept over all passes.
    pub kept: u64,
    /// The area added in um^2.
    pub area_added_um2: f64,
    /// Why the passes ended.
    pub stop: SizeStop,
    /// With `legalize`: the resized cells that were placed on free sites after the passes.
    pub placed: u64,
    /// With `legalize`: the cells around them that moved to make room.
    pub neighbours_moved: u64,
    /// With `legalize`: whether the placement lost the gain or failed, so that every resize
    /// was taken back. `kept`, `area_added_um2`, `placed` and `neighbours_moved` are then 0;
    /// the rows of `passes` still say what each pass kept before that.
    pub taken_back: bool,
}

/// The pass `size_setup`.
#[derive(Debug, Default)]
pub struct SizeSetup {
    /// Whether the resized cells are placed on free sites after the passes
    /// (`legalize_changed` of `optimize`).
    pub legalize: bool,
    /// What the last run did.
    pub out: SizeOut,
}

impl SizeSetup {
    /// The pass that places the cells it resized when `legalize` is set.
    #[must_use]
    pub fn placing(legalize: bool) -> SizeSetup {
        SizeSetup {
            legalize,
            out: SizeOut::default(),
        }
    }

    /// The description of the pass. Its check is exempt: a resize keeps the function of the
    /// cell, and `run.self_check` runs the independent check of every edit (`OPT0004`).
    pub const META: PassMeta = PassMeta::new(
        "size_setup",
        "Resize the cells on the worst paths of the failing endpoints and the loads of their nets, many in one pass, and keep the set when the placed timer says the total negative slack is better and the worst slack no lower",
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
        "OPT0004", "OPT0044", "OPT0056", "OPT0247", "OPT0248", "OPT0249", "OPT0252", "OPT0253",
        "OPT0254", "DB0225", "TIM0108", "TIM0401", "APP1426",
        "KRN0002", "KRN0003",
    ])
    .with_phases(&[
        "size_setup",
        "size_read",
        "size_cones",
        "around",
        "edit",
        "sync",
        "undo",
        "place",
    ])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
        &[],
        &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "a resize keeps the function of the cell and run.self_check checks each edit independently",
    });
}

impl Pass<NetlistSubject> for SizeSetup {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = SizeOut::default();
        let mut an = sc_kernel::take(env);
        let start = an.mark(subject.db_mut(), &mut []);
        let mut cx = Cx {
            db: subject.db_mut(),
            env,
        };
        let r = body(&mut cx, &mut an, self.legalize);
        let r = match r {
            Ok(o) => an.release(cx.db, start, &mut []).map(|()| o),
            Err(mut e) => {
                if let Err(u) = an.back_to(cx.db, start, &mut []) {
                    e.message = format!(
                        "{} (and the commits of the earlier passes could not be taken back: {})",
                        e.message, u.message
                    );
                }
                Err(e)
            }
        };
        self.out = sc_kernel::put_back(cx.env, an, r)?;
        Ok(())
    }
}

/// The faults of the pass, read once on the caller: the estimates run on pool threads.
#[derive(Clone, Copy, Debug)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each test fault"
)]
struct Faults {
    no_gain_filter: bool,
    rank_by_gain: bool,
    cone_unchecked: bool,
    shared_net: bool,
    keep_worse: bool,
    no_retry: bool,
    no_pass_limit: bool,
    fixed_goes: bool,
    marked_goes: bool,
    rules_unchecked: bool,
    keep_misplaced: bool,
    clock_goes: bool,
    load_goes_up: bool,
    no_quota: bool,
    cone_no_worst: bool,
    no_tabu: bool,
}

impl Faults {
    fn current() -> Faults {
        Faults {
            no_gain_filter: armed(SizeFault::NoGainFilter),
            rank_by_gain: armed(SizeFault::RankByGain),
            cone_unchecked: armed(SizeFault::ConeUnchecked),
            shared_net: armed(SizeFault::SharedNet),
            keep_worse: armed(SizeFault::KeepWorse),
            no_retry: armed(SizeFault::NoRetry),
            no_pass_limit: armed(SizeFault::NoPassLimit),
            fixed_goes: armed(SizeFault::FixedGoes),
            marked_goes: armed(SizeFault::MarkedGoes),
            rules_unchecked: armed(SizeFault::RulesUnchecked),
            keep_misplaced: armed(SizeFault::KeepMisplaced),
            clock_goes: armed(SizeFault::ClockGoes),
            load_goes_up: armed(SizeFault::LoadGoesUp),
            no_quota: armed(SizeFault::NoQuota),
            cone_no_worst: armed(SizeFault::ConeNoWorst),
            no_tabu: armed(SizeFault::NoTabu),
        }
    }
}

/// A resize a pass may pick.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Offer {
    inst: InstId,
    from: LibCellId,
    to: LibCellId,
    /// The area it adds in um^2; negative for a smaller cell.
    added: f64,
    /// The estimated change of the total slack below the margin in ps; higher is better.
    gain: f64,
}

impl Offer {
    /// The key of the greedy choice: the gain per added area, and a cell that gains and adds
    /// no area before every cell that adds some. `by_gain` (a test fault) ranks by the gain.
    fn key(&self, by_gain: bool) -> f64 {
        if by_gain {
            self.gain
        } else if self.added > 0.0 {
            self.gain / self.added
        } else {
            self.gain * 1e9
        }
    }
}

/// The state of a run.
struct St {
    /// The figures the last kept part left.
    base: Judged,
    /// The hold violators at the start of the run.
    hold0: Vec<(usize, f64)>,
    /// The figures before the first pass.
    start: Figures,
    /// The cells with a kept resize.
    changed: BTreeSet<InstId>,
    /// The resizes that lost alone.
    tabu: BTreeSet<(InstId, LibCellId)>,
    faults: Faults,
    /// The row of the pass whose parts are being tried.
    row: SizePass,
}

fn body(cx: &mut Cx<'_>, an: &mut Analyses, legalize: bool) -> Result<SizeOut, Diagnostic> {
    let _phase = cx.env.live.phase("size_setup");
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
    let mut timing = an.lease::<Timing>(cx.db, cx.env, (), key)?;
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
        max_passes: u32::try_from(sk.max_passes).unwrap_or(1),
        check,
        faults: crate::recover::Faults::default(),
        timing: &mut timing,
    };
    let r = passes(cx, an, &mut run, hs.as_deref_mut(), &libs0, legalize);
    drop(run);
    an.give_back(cx.db, timing);
    if let Some(hs) = hs {
        an.give_back(cx.db, hs);
    }
    r
}

fn passes(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    mut hs: Option<&mut HierState>,
    libs: &LibSet,
    legalize: bool,
) -> Result<SizeOut, Diagnostic> {
    let mut out = SizeOut::default();
    let base = run.judge(cx, &[])?;
    // A design with no endpoint below the margin is left as it is, with no note.
    if base.f.violators == 0 {
        return Ok(out);
    }
    let start = base.f;
    let all = an.mark(cx.db, &mut []);
    let mut st = St {
        hold0: base.hold.clone(),
        start,
        changed: BTreeSet::new(),
        tabu: BTreeSet::new(),
        faults: Faults::current(),
        row: SizePass::default(),
        base,
    };
    let mut pass_no = 0_u32;
    loop {
        if st.base.f.violators == 0 {
            out.stop = SizeStop::Met;
            break;
        }
        if pass_no >= run.max_passes && !st.faults.no_pass_limit {
            out.stop = SizeStop::PassLimit;
            break;
        }
        cx.env.job.check()?;
        pass_no += 1;
        let mut row = SizePass {
            wns_before_ps: st.base.f.wns_ps,
            tns_before_ps: st.base.f.tns_ps,
            ..SizePass::default()
        };
        let snap = cx.db.snapshot();
        let ranked = read(cx, run, libs, &snap, &st, &mut row)?;
        let picks = choose(cx, run, &snap, &st, &ranked, &mut row)?;
        row.picked = picks.len() as u64;
        if !picks.is_empty() {
            st.row = row;
            try_part(cx, an, run, hs.as_deref_mut(), libs, &mut st, &picks)?;
            row = st.row;
        }
        row.wns_after_ps = st.base.f.wns_ps;
        row.tns_after_ps = st.base.f.tns_ps;
        out.kept += row.kept;
        out.area_added_um2 += row.area_added_um2;
        note_pass(cx, pass_no, &row);
        out.passes.push(row);
        if row.picked == 0 {
            out.stop = SizeStop::NoPick;
            break;
        }
        if row.kept == 0 {
            out.stop = SizeStop::NoneKept;
            break;
        }
    }
    if legalize && out.kept > 0 {
        let placed = place_kept(cx, an, run, hs, libs, &mut st, all)?;
        note_placed(&mut out, placed);
    } else {
        an.release(cx.db, all, &mut [])?;
    }
    cx.env.emit(Diagnostic::new(
        SIZING_SUMMARY,
        format!(
            "the setup sizing kept {} resizes in {} passes and added {:.3} um2: worst setup slack {} ps after {} ps, total negative slack {:.3} ps after {:.3} ps; it ended {}",
            out.kept,
            out.passes.len(),
            out.area_added_um2,
            show_ps(st.base.f.wns_ps),
            show_ps(start.wns_ps),
            st.base.f.tns_ps,
            start.tns_ps,
            match out.stop {
                SizeStop::NoneKept => "when a pass kept no resize",
                SizeStop::NoPick => "when a pass found no resize",
                SizeStop::Met => "with no endpoint below the margin",
                SizeStop::PassLimit => "at the pass limit",
                SizeStop::TakenBack => "with every resize taken back after the placement",
            },
        ),
    ));
    metrics(cx, &out);
    Ok(out)
}

/// What [`place_kept`] did, in the output: the cells placed and moved, or the take-back.
fn note_placed(out: &mut SizeOut, placed: Option<(u64, u64)>) {
    if let Some((placed, moved)) = placed {
        out.placed = placed;
        out.neighbours_moved = moved;
    } else {
        out.kept = 0;
        out.area_added_um2 = 0.0;
        out.taken_back = true;
        out.stop = SizeStop::TakenBack;
    }
}

/// The note of one pass (`OPT0247`).
fn note_pass(cx: &mut Cx<'_>, pass_no: u32, row: &SizePass) {
    cx.env.emit(Diagnostic::new(
        SIZING_PASS,
        format!(
            "pass {pass_no} of the setup sizing: {} endpoints below the margin, {} resizes offered, {} refused by a design rule, {} with no estimate, {} with an estimated gain, {} cones, {} picked ({} left out next to a pick), {} kept in {} parts, {} parts taken back, {} timer syncs, {:.3} um2 added; worst setup slack {} ps after {} ps, total negative slack {:.3} ps after {:.3} ps",
            row.endpoints,
            row.offers,
            row.rules,
            row.unread,
            row.gaining,
            row.cones,
            row.picked,
            row.conflicts,
            row.kept,
            row.kept_parts,
            row.undone_parts,
            row.syncs,
            row.area_added_um2,
            show_ps(row.wns_after_ps),
            show_ps(row.wns_before_ps),
            row.tns_after_ps,
            row.tns_before_ps,
        ),
    ));
}

/// The multipliers of a pass: the vertices of the worst paths of the failing endpoints, in
/// vertex order, each with the number of those paths that pass it.
#[derive(Debug, Default, PartialEq)]
struct Multipliers {
    vertex: Vec<u32>,
    count: Vec<u32>,
}

impl Multipliers {
    /// From the pins of each path. Work: a sort of the pins of the paths.
    fn of(paths: &[Vec<u32>]) -> Multipliers {
        let mut all: Vec<u32> = paths.iter().flatten().copied().collect();
        all.sort_unstable();
        let mut m = Multipliers::default();
        for v in all {
            if m.vertex.last() == Some(&v) {
                if let Some(c) = m.count.last_mut() {
                    *c += 1;
                }
            } else {
                m.vertex.push(v);
                m.count.push(1);
            }
        }
        m
    }

    /// The multiplier of vertex `v`; 0 for a vertex on no worst path.
    fn get(&self, v: u32) -> f64 {
        self.vertex
            .binary_search(&v)
            .map_or(0.0, |k| f64::from(self.count[k]))
    }
}

/// The change of the total slack below `margin` at one vertex with the multiplier `mu` and the
/// slack `slack` by edge, when the arrival there is later by `later` by edge. A vertex that
/// gets slower and is on no worst path counts as one endpoint: a slower side path can become
/// the worst path of an endpoint.
fn vertex_gain(mu: f64, slack: Option<[f64; 2]>, later: [f64; 2], margin: f64) -> f64 {
    let Some(s) = slack else { return 0.0 };
    let old = s[0].min(s[1]);
    if !old.is_finite() {
        return 0.0;
    }
    let new = (s[0] - later[0]).min(s[1] - later[1]);
    let below = |x: f64| (x - margin).min(0.0);
    let change = below(new) - below(old);
    let weight = if change < 0.0 { mu.max(1.0) } else { mu };
    weight * change
}

/// The arrival at sink `k` of a stage by edge: the delay of the driver and the wire to it.
fn arrival(d: &StageDetail, k: usize) -> [f64; 2] {
    [0, 1].map(|rf| d.delay_ps[rf] + d.sink[rf].get(k).map_or(0.0, |w| w.delay_ps))
}

/// How much later a sink is reached by edge with the new stage (`new`) than with the old one
/// (`old`). An edge neither stage has a delay for (NaN on both sides: the cell has no arc for
/// it) is no later. `None` when one stage has a delay for an edge and the other has none: the
/// change cannot be estimated, and counting it as none would give the offer a gain it does
/// not have.
fn later(old: [f64; 2], new: [f64; 2]) -> Option<[f64; 2]> {
    let mut d = [0.0; 2];
    for rf in 0..2 {
        match (old[rf].is_nan(), new[rf].is_nan()) {
            (false, false) => d[rf] = new[rf] - old[rf],
            (true, true) => {}
            _ => return None,
        }
    }
    Some(d)
}

/// The local estimate of the offer of `to` for the cell `inst` with the cell `from`: the
/// change of the total slack below `margin`, or `None` when a net of the cell cannot be read.
/// Work: the pins of the nets of the cell.
#[allow(
    clippy::many_single_char_names,
    reason = "the names of the stage reads of this crate"
)]
fn local_gain(
    rc: &RuleCx<'_>,
    tr: &TimingReady<'_>,
    mu: &Multipliers,
    margin: f64,
    calc: &StageCalc<'_>,
    (inst, from, to): (InstId, LibCellId, LibCellId),
) -> Result<Option<f64>, Diagnostic> {
    let d = &rc.snap.design;
    let tm = rc.drc.timer();
    let m = rc.libs.master(to);
    let mut gain = 0.0;
    // The later arrival at the input pin of the least slack, which the outputs inherit.
    let (mut shift, mut in_slack) = (0.0_f64, f64::INFINITY);
    let mut outs: Vec<(u32, [f64; 2])> = Vec::new();
    for q in d.pins_of(inst) {
        let Some(vid) = tm.pin_vertex(q) else {
            continue;
        };
        let lib_pin = tm.vertex_info(vid).pin;
        let Some(pin) = m.pins.get(usize::from(lib_pin)) else {
            return Ok(None);
        };
        let Some(net) = *d.pins.net.get(q.raw()) else {
            continue;
        };
        let Some(flat) = rc.drc.flat_net(net) else {
            return Ok(None);
        };
        let (Some(ns), Some(nl)) = (
            rc.drc.net_stage(flat, rc.at),
            rc.drc.net_limits(rc.ix, flat),
        ) else {
            continue;
        };
        // A net a port drives has no driver stage to read.
        let (Some(at), Some((_, cell, out_pin))) = (ns.at, ns.driver) else {
            continue;
        };
        let driver = nl.driver.0;
        match pin.direction {
            PinDirection::Output => {
                let tree = calc.stage_tree(at, &ns.sinks)?;
                let old =
                    calc.driver_stage_detail_on(&tree, from, out_pin, driver, at, &ns.sinks)?;
                let new = calc.driver_stage_detail_on(&tree, to, out_pin, driver, at, &ns.sinks)?;
                for (k, &sv) in ns.sink_vertex.iter().enumerate() {
                    let Some(later) = later(arrival(&old, k), arrival(&new, k)) else {
                        return Ok(None);
                    };
                    outs.push((sv, later));
                }
            }
            PinDirection::Input => {
                let Some(k) = ns.sink_vertex.iter().position(|&sv| sv == vid.0) else {
                    continue;
                };
                let old = calc.driver_stage_detail(cell, out_pin, driver, at, &ns.sinks)?;
                let mut sinks = ns.sinks.clone();
                sinks[k].pin = Some((to, lib_pin));
                // No silent default: a pin of the new cell with no capacitance has no estimate.
                let Some(c) = tm.pin_cap_ff(Scenario(0), to, lib_pin) else {
                    return Ok(None);
                };
                sinks[k].cap_ff = c;
                let new = calc.driver_stage_detail(cell, out_pin, driver, at, &sinks)?;
                for (j, &sv) in ns.sink_vertex.iter().enumerate() {
                    let Some(later) = later(arrival(&old, j), arrival(&new, j)) else {
                        return Ok(None);
                    };
                    if j == k {
                        let s = tr
                            .slack(vid, El::Late)
                            .map_or(f64::INFINITY, |s| s[0].min(s[1]));
                        if s < in_slack {
                            in_slack = s;
                            shift = later[0].max(later[1]);
                        }
                    } else {
                        gain += vertex_gain(
                            mu.get(sv),
                            tr.slack(VertexId(sv), El::Late),
                            later,
                            margin,
                        );
                    }
                }
            }
            _ => {}
        }
    }
    for (sv, later) in outs {
        gain += vertex_gain(
            mu.get(sv),
            tr.slack(VertexId(sv), El::Late),
            [later[0] + shift, later[1] + shift],
            margin,
        );
    }
    Ok(Some(gain))
}

/// Whether the nets in front of the input pins of `inst` take the cell `to` in place of `from`:
/// a pin whose capacitance grows must fit in what the capacitance limit of the driver of its
/// net leaves, and a driver already over its limit takes no more (`room_ok`, the rule of the
/// size-up of the setup search), whether a cell or an input port drives the net. The trial of
/// `rules_hold` holds the output nets and the slew at the input pins; the keep rule compares
/// violations by key, so a net that is over its limit before and more so after is not new
/// there. A pin with no capacitance on either cell, or a net with no driver the timer times,
/// has no load to compare and is not held here. Work: the pins of the nets in front.
fn front_holds(
    rc: &RuleCx<'_>,
    inst: InstId,
    from: LibCellId,
    to: LibCellId,
) -> Result<bool, Diagnostic> {
    let d = &rc.snap.design;
    let tm = rc.drc.timer();
    for q in d.pins_of(inst) {
        let Some(vid) = tm.pin_vertex(q) else {
            continue;
        };
        let lib_pin = tm.vertex_info(vid).pin;
        let is_input = rc
            .libs
            .master(to)
            .pins
            .get(usize::from(lib_pin))
            .is_some_and(|p| p.direction == PinDirection::Input);
        if !is_input {
            continue;
        }
        let (Some(old), Some(new)) = (
            tm.pin_cap_ff(Scenario(0), from, lib_pin),
            tm.pin_cap_ff(Scenario(0), to, lib_pin),
        ) else {
            continue;
        };
        if new <= old {
            continue;
        }
        let Some(flat) = (*d.pins.net.get(q.raw())).and_then(|n| rc.drc.flat_net(n)) else {
            continue;
        };
        let (Some(ns), Some(nl)) = (
            rc.drc.net_stage(flat, rc.at),
            rc.drc.net_limits(rc.ix, flat),
        ) else {
            continue;
        };
        let (Some(at), Some((port, cell, out_pin, lim))) =
            (ns.at, driver_of(&rc.drc, rc.fallback, flat, &ns, &nl))
        else {
            continue;
        };
        let detail = match port {
            Some(p) => tm.port_stage_detail(Scenario(0), p, at, &ns.sinks, !tm.has_wire_model())?,
            None => Some(
                rc.calc
                    .driver_stage_detail(cell, out_pin, nl.driver.0, at, &ns.sinks)?,
            ),
        };
        if let Some(detail) = detail
            && !room_ok(new - old, detail.est().load_ff, lim.max_cap_ff)
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether a design rule refuses the offer of `to` for the cell `inst` with the cell `from`:
/// the trial of the area recovery ([`rules_hold`]) or, for the nets in front of its input pins,
/// [`front_holds`].
fn refused(
    rc: &RuleCx<'_>,
    faults: Faults,
    (inst, from, to): (InstId, LibCellId, LibCellId),
) -> Result<bool, Diagnostic> {
    if faults.rules_unchecked {
        return Ok(false);
    }
    Ok(!rules_hold(rc, inst, to)? || !front_holds(rc, inst, from, to)?)
}

/// What the read of one candidate cell gives: its offers that hold the design rules, the
/// number of offers made, the number a rule refused and the number with no estimate.
type CellRead = (Vec<Offer>, u64, u64, u64);

/// The library cell of instance `i`; `None` for an instance of a module.
fn lib_cell(d: &sc_db::Design, i: InstId) -> Option<LibCellId> {
    match *d.insts.master.get(i.raw()) {
        MasterRef::LibCell(c) => Some(c),
        MasterRef::Module(_) => None,
    }
}

/// Step 2 of a pass: the candidate cells in instance order, each with whether it has a pin on
/// a worst path (it may go up or down) or is only a load of a net of one (it may go down).
/// One unit per path vertex, merged by a sort. Work: the pins of the nets of the paths.
fn path_cells(
    tm: &sc_timing::Timer,
    d: &sc_db::Design,
    libs: &LibSet,
    mu: &Multipliers,
) -> Vec<(InstId, bool)> {
    let graph = tm.graph();
    let found: Vec<Vec<(InstId, bool)>> = map_range(mu.vertex.len(), |k| {
        let v = VertexId(mu.vertex[k]);
        let Some(q) = tm.vertex_pin(v) else {
            return Vec::new();
        };
        let i = *d.pins.inst.get(q.raw());
        let mut cells = vec![(i, true)];
        let drives = lib_cell(d, i).is_some_and(|c| {
            libs.master(c)
                .pins
                .get(usize::from(tm.vertex_info(v).pin))
                .is_some_and(|p| p.direction == PinDirection::Output)
        });
        if drives && let Some(flat) = (*d.pins.net.get(q.raw())).and_then(|n| tm.graph_net(n)) {
            for &sv in graph.nets.sinks.row(flat as usize) {
                if let Some(load) = tm.vertex_pin(VertexId(sv)) {
                    cells.push((*d.pins.inst.get(load.raw()), false));
                }
            }
        }
        cells
    });
    let mut cells: Vec<(InstId, bool)> = found.into_iter().flatten().collect();
    // The entries of one cell are merged: it is on a path when one of them says so.
    cells.sort_unstable();
    cells.dedup_by(|later, first| {
        if later.0 == first.0 {
            first.1 |= later.1;
            true
        } else {
            false
        }
    });
    cells
}

/// Steps 1 to 3 of a pass: the offers with an estimated gain, in the order of the greedy
/// choice.
fn read(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    libs: &LibSet,
    snap: &Snapshot,
    st: &St,
    row: &mut SizePass,
) -> Result<Vec<Offer>, Diagnostic> {
    let _p = cx.env.live.phase("size_read");
    let d = &snap.design;
    let at = DesignPlacement::of(cx.db.id(), snap);
    let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
    let timer = view.timer();
    let marks = timer.dont_touch();
    let guard = timer.timing_ready(Scenario(0))?;
    let tr = guard.ready();
    let tm = tr.timer();
    // 1. The multipliers, the paths read in parallel.
    let below = tr.endpoints_below(El::Late, run.margin_ps);
    row.endpoints = below.len() as u64;
    let eis: Vec<usize> = below.iter().map(|e| e.0).collect();
    let paths = tr.worst_paths(&eis, El::Late)?;
    let walked: Vec<Vec<u32>> = map_range(paths.len(), |k| {
        paths[k]
            .as_ref()
            .map_or_else(Vec::new, |p| pins(p).into_iter().map(|v| v.0).collect())
    });
    let mu = Multipliers::of(&walked);
    drop(walked);
    // 2. The candidate cells.
    let cells = path_cells(tm, d, libs, &mu);
    let faults = st.faults;
    let free = |i: InstId| {
        d.insts.is_alive(i)
            && lib_cell(d, i).is_some_and(|c| libs.master(c).seq.is_none())
            && (*d.insts.status.get(i.raw()) != PlaceStatus::Fixed || faults.fixed_goes)
            && d.insts.origin_of(i) != InstOrigin::Hold
            && (!marks.inst(i) || faults.marked_goes)
            && (faults.clock_goes
                || !d.pins_of(i).iter().any(|&q| {
                    tm.pin_vertex(q)
                        .is_some_and(|v| tm.clock_net().is_member(v))
                }))
    };
    // 3. The offers of each cell with their design-rule trial and their estimate, in parallel.
    let drc = tr.drc()?;
    let ix = drc.drc_index();
    // The design-rule trial reads each cell at the transition limit of its input pins; the
    // estimate reads it at the slews the timer has there.
    let calc = drc.stage()?;
    let inputs = drc.driver_inputs();
    let at_slews = drc.stage()?.with_inputs(&inputs);
    let rc = RuleCx {
        drc,
        ix: &ix,
        calc: &calc,
        snap,
        libs,
        at: &at,
        fallback: run.rules.fanout_fallback,
    };
    // A cell without an area makes no offer (`Sizes` lists none), so no area is assumed.
    let area_of = |c: LibCellId| libs.master(c).area_um2.filter(|a| a.is_finite());
    let (sizes, vt, tabu, margin) = (&run.sizes, &run.vt, &st.tabu, run.margin_ps);
    let reads: Vec<CellRead> = try_map(&cells, |_, &(inst, on_path)| {
        let mut got: CellRead = (Vec::new(), 0, 0, 0);
        let Some(from) = lib_cell(d, inst).filter(|_| free(inst)) else {
            return Ok(got);
        };
        let up = if on_path || faults.load_goes_up {
            next_larger(libs, sizes, vt, from)
        } else {
            None
        };
        for to in up.into_iter().chain(next_smaller(libs, sizes, vt, from)) {
            if tabu.contains(&(inst, to)) {
                continue;
            }
            let Some(added) = area_of(to).zip(area_of(from)).map(|(a, b)| a - b) else {
                continue;
            };
            got.1 += 1;
            if refused(&rc, faults, (inst, from, to))? {
                got.2 += 1;
                continue;
            }
            match local_gain(&rc, &tr, &mu, margin, &at_slews, (inst, from, to))? {
                Some(gain) => got.0.push(Offer {
                    inst,
                    from,
                    to,
                    added,
                    gain,
                }),
                None => got.3 += 1,
            }
        }
        Ok(got)
    })?;
    let mut ranked: Vec<Offer> = Vec::new();
    for (offers, n, refused, unread) in reads {
        row.offers += n;
        row.rules += refused;
        row.unread += unread;
        ranked.extend(
            offers
                .into_iter()
                .filter(|o| o.gain > GAIN_EPS || faults.no_gain_filter),
        );
    }
    row.gaining = ranked.len() as u64;
    rank(&mut ranked, faults.rank_by_gain);
    Ok(ranked)
}

/// The order of the greedy choice: the key, highest first, then the instance and the cell.
fn rank(offers: &mut [Offer], by_gain: bool) {
    offers.sort_by(|a, b| {
        b.key(by_gain)
            .total_cmp(&a.key(by_gain))
            .then(a.inst.cmp(&b.inst))
            .then(a.to.cmp(&b.to))
    });
}

/// The number of picks of a pass with `gaining` offers: [`SHARE`] of them, at least one.
fn quota(gaining: usize) -> usize {
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "a share of a count"
    )]
    let n = (gaining as f64 * SHARE).ceil() as usize;
    n.max(1)
}

/// The picks so far as the independence rule reads them: the cells and the nets on their pins.
#[derive(Debug, Default)]
struct Taken {
    cells: BTreeSet<InstId>,
    nets: BTreeSet<NetId>,
}

impl Taken {
    /// Whether the cell `inst` with the nets `nets` on its pins can be taken: the cell is not
    /// taken and, without `shared` (a test fault), none of the nets is. No two picks have a pin
    /// on one net.
    fn free(&self, inst: InstId, nets: &[NetId], shared: bool) -> bool {
        !self.cells.contains(&inst) && (shared || !nets.iter().any(|n| self.nets.contains(n)))
    }

    /// Takes the cell when it is free ([`Taken::free`]) and says whether it did.
    fn take(&mut self, inst: InstId, nets: &[NetId], shared: bool) -> bool {
        if !self.free(inst, nets, shared) {
            return false;
        }
        self.cells.insert(inst);
        self.nets.extend(nets.iter().copied());
        true
    }
}

/// The verdict of a cone on one offer: the change of the total slack below `margin` over the
/// endpoints of the cone, and the lowest slack an endpoint of the cone ends at.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct ConeSum {
    change: f64,
    lowest: f64,
}

impl ConeSum {
    fn new() -> ConeSum {
        ConeSum {
            change: 0.0,
            lowest: f64::INFINITY,
        }
    }

    /// One endpoint of the cone: its slack before by edge and the change by edge.
    fn add(&mut self, old: [f64; 2], delta: [f64; 2], margin: f64) {
        let before = old[0].min(old[1]);
        let mut after = f64::INFINITY;
        for rf in 0..2 {
            if old[rf].is_finite() {
                after = after.min(old[rf] + delta[rf]);
            }
        }
        if before.is_finite() && after.is_finite() {
            let below = |x: f64| (x - margin).min(0.0);
            self.change += below(after) - below(before);
            self.lowest = self.lowest.min(after);
        }
    }

    /// Whether the offer is picked: the total rises and no endpoint ends below `worst`.
    fn gains(&self, worst: f64, any_low: bool) -> bool {
        self.change > GAIN_EPS && (any_low || self.lowest >= worst)
    }
}

/// Step 4 of a pass: the picks from the ranked offers. Serial: the choice is in rank order,
/// and a cone is written into the one timer and put back.
fn choose(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    snap: &Snapshot,
    st: &St,
    ranked: &[Offer],
    row: &mut SizePass,
) -> Result<Vec<Offer>, Diagnostic> {
    let _p = cx.env.live.phase("size_cones");
    let d = &snap.design;
    let at = DesignPlacement::of(cx.db.id(), snap);
    let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
    let (timer, wires) = view.timer_and_wires();
    let worst = st.base.f.wns_ps.unwrap_or(0.0);
    let want = if st.faults.no_quota {
        ranked.len()
    } else {
        quota(ranked.len())
    };
    let mut taken = Taken::default();
    let mut picks: Vec<Offer> = Vec::new();
    for o in ranked {
        if picks.len() >= want {
            break;
        }
        let nets: Vec<NetId> = d
            .pins_of(o.inst)
            .iter()
            .filter_map(|q| *d.pins.net.get(q.raw()))
            .collect();
        // The test comes before the cone, so no cone is spent on an offer next to a pick.
        let free = taken.free(o.inst, &nets, st.faults.shared_net);
        if !free {
            row.conflicts += 1;
            continue;
        }
        if !st.faults.cone_unchecked {
            cx.env.job.check()?;
            let mut sum = ConeSum::new();
            let margin = run.margin_ps;
            let mut stop = |_: VertexId, old: [f64; 2], delta: [f64; 2]| {
                sum.add(old, delta, margin);
                false
            };
            row.cones += 1;
            let r = timer.evaluate_resizes(
                &[(o.inst, o.to)],
                Scenario(0),
                CONE_LIMIT,
                (&at, &mut *wires),
                &cx.env.job,
                Some(&mut stop),
            );
            match r {
                Ok(delta) if delta.truncated => continue,
                Ok(_) => {}
                Err(e) if UNJUDGEABLE.contains(&e.code().as_str()) => continue,
                Err(e) => return Err(e),
            }
            if !sum.gains(worst, st.faults.cone_no_worst) {
                continue;
            }
        }
        taken.take(o.inst, &nets, st.faults.shared_net);
        picks.push(*o);
    }
    Ok(picks)
}

/// Step 5 for `part`: its resizes in one transaction, one timer sync and the keep rule against
/// the state the last kept part left. A part that loses is taken back through its mark and
/// tried again as two halves, the first half first; a single resize that loses is left out of
/// the later passes.
fn try_part(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    mut hs: Option<&mut HierState>,
    libs: &LibSet,
    st: &mut St,
    part: &[Offer],
) -> Result<(), Diagnostic> {
    cx.env.job.check()?;
    let snap = cx.db.snapshot();
    let at = DesignPlacement::of(cx.db.id(), &snap);
    let insts: Vec<InstId> = part.iter().map(|p| p.inst).collect();
    let around = cx.env.live.phase("around");
    let nets = {
        let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
        nets_around(view.timer(), &snap, libs, &insts)
    };
    let rules_before = run.rules_on(cx, &nets)?;
    drop(around);
    let mark = an.mark(cx.db, &mut []);
    {
        let _p = cx.env.live.phase("edit");
        let resizes: Vec<ResizePlan> = part
            .iter()
            .map(|p| ResizePlan {
                inst: p.inst,
                from: p.from,
                to: p.to,
            })
            .collect();
        commit_resizes(
            cx,
            hs.as_deref_mut(),
            &snap,
            libs,
            resizes,
            run.check,
            "size_setup",
        )?;
    }
    let now = {
        let _p = cx.env.live.phase("sync");
        run.judge(cx, &nets)?
    };
    st.row.syncs += 1;
    let harmed = hold_harm(&st.hold0, &now.hold, run.ripple_ps).endpoints;
    let new_rules = now.rules.difference(&rules_before).count();
    if st.faults.keep_worse || keeps(&now, &st.base, new_rules, harmed) {
        an.release(cx.db, mark, &mut [])?;
        st.base = now;
        st.changed.extend(part.iter().map(|p| p.inst));
        st.row.kept += part.len() as u64;
        st.row.kept_parts += 1;
        st.row.area_added_um2 += part.iter().map(|p| p.added).sum::<f64>();
        return Ok(());
    }
    {
        let _p = cx.env.live.phase("undo");
        an.back_to(cx.db, mark, &mut []).map_err(|e| {
            Diagnostic::new(
                SIZING_UNDO_FAILED,
                format!(
                    "a part of a pass of the setup sizing could not be taken back: {}",
                    e.message
                ),
            )
        })?;
        if let Some(h) = hs.as_deref_mut() {
            h.reset();
        }
    }
    st.row.undone_parts += 1;
    if let [one] = part {
        if !st.faults.no_tabu {
            st.tabu.insert((one.inst, one.to));
        }
        return Ok(());
    }
    if st.faults.no_retry {
        return Ok(());
    }
    let (a, b) = part.split_at(part.len() / 2);
    try_part(cx, an, run, hs.as_deref_mut(), libs, st, a)?;
    try_part(cx, an, run, hs, libs, st, b)
}

/// The keep rule: the total slack below the margin is higher than in `base`, the worst slack
/// is not lower, no design rule is new and no hold endpoint is harmed.
fn keeps(now: &Judged, base: &Judged, new_rules: usize, harmed: u64) -> bool {
    keeps_figures(&now.f, &base.f, new_rules, harmed)
}

/// [`keeps`] on the figures of the two states.
fn keeps_figures(now: &Figures, base: &Figures, new_rules: usize, harmed: u64) -> bool {
    let worst_holds = match (now.wns_fixed, base.wns_fixed) {
        (Some(n), Some(b)) => n >= b,
        (None, _) => true,
        (Some(_), None) => false,
    };
    now.tns_fixed > base.tns_fixed && worst_holds && new_rules == 0 && harmed == 0
}

/// With `legalize`: the cells with a kept resize are placed on free sites in one transaction
/// (the cells around them may move to make room, `place_cells`), the timer is read again, and
/// the keep rule is asked once more against the state before the first pass (`start`), with the
/// design rules of the nets around the cells before and after the placement. When it does not
/// hold, every commit since the mark `all` is taken back, resizes and placement, and the note
/// `OPT0252` says so; a placement that fails is taken back the same way (`OPT0254`). Gives the
/// number of cells placed and of the cells that moved to make room, or `None` after a
/// take-back. The
/// design rules are compared by key on the nets around the resized cells and by count over
/// the whole design, for the nets of the cells that moved to make room. Serial and once per
/// run, and linear in the design: `place_cells` builds the placement model of the design and
/// the count reads every net, as the placement of the changed cells of the other repair
/// steps does. The passes before it stay sized by the failing paths.
fn place_kept(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    hs: Option<&mut HierState>,
    libs: &LibSet,
    st: &mut St,
    all: sc_kernel::Mark,
) -> Result<Option<(u64, u64)>, Diagnostic> {
    let _p = cx.env.live.phase("place");
    let start = st.start;
    let snap = cx.db.snapshot();
    let at = DesignPlacement::of(cx.db.id(), &snap);
    let insts: Vec<InstId> = st.changed.iter().copied().collect();
    let nets = {
        let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
        nets_around(view.timer(), &snap, libs, &insts)
    };
    let rules_before = run.rules_on(cx, &nets)?;
    let all_before = all_rules(cx, run)?;
    let before = st.base.f;
    // A placement that fails (no free site for a larger cell) is a result that is not kept,
    // not a failure of the command; a cancelled or over-budget job still ends the pass.
    let why = match place_cells(cx, &st.changed, false, "size_setup legalize_changed") {
        Ok(pl) => {
            let now = run.judge(cx, &nets)?;
            let harmed = hold_harm(&st.hold0, &now.hold, run.ripple_ps).endpoints;
            // By key around the resized cells, and by count over the design for the nets of
            // the cells that moved to make room.
            let new_rules = now.rules.difference(&rules_before).count();
            let more_rules = all_rules(cx, run)?.saturating_sub(all_before);
            if st.faults.keep_misplaced
                || (more_rules == 0 && keeps_figures(&now.f, &start, new_rules, harmed))
            {
                an.release(cx.db, all, &mut [])?;
                emit_moves(cx, &pl.cells, pl.dbu_per_um);
                st.base = now;
                return Ok(Some((pl.cells.len() as u64, pl.neighbours.len() as u64)));
            }
            Diagnostic::new(
                SIZING_PLACED_WORSE,
                format!(
                    "the setup sizing was taken back: with its {} resized cells placed on free sites the worst setup slack is {} ps and the total negative slack {:.3} ps ({} ps and {:.3} ps before the placement, {} ps and {:.3} ps before the sizing), {new_rules} design-rule violations around the cells are new, the design has {more_rules} more and {harmed} hold endpoints are harmed",
                    pl.cells.len(),
                    show_ps(now.f.wns_ps),
                    now.f.tns_ps,
                    show_ps(before.wns_ps),
                    before.tns_ps,
                    show_ps(start.wns_ps),
                    start.tns_ps,
                ),
            )
        }
        Err(e) if crate::pass_placer::is_job_error(&e) => return Err(e),
        Err(e) => Diagnostic::new(
            SIZING_PLACE_FAILED,
            format!(
                "the setup sizing was taken back: its {} resized cells could not be placed: {}",
                st.changed.len(),
                e.message
            ),
        ),
    };
    an.back_to(cx.db, all, &mut []).map_err(|e| {
        Diagnostic::new(
            SIZING_PLACE_UNDO_FAILED,
            format!(
                "the setup sizing could not be taken back after its placement: {}",
                e.message
            ),
        )
    })?;
    if let Some(h) = hs {
        h.reset();
    }
    cx.env.emit(why);
    st.base = run.judge(cx, &[])?;
    Ok(None)
}

/// The number of design-rule violations of the whole design (`PlacedRegions::
/// all_rule_violations`): one pass over the design, asked twice per run, around the placement.
fn all_rules(cx: &mut Cx<'_>, run: &mut Run<'_>) -> Result<u64, Diagnostic> {
    let (mut view, _) = PlacedRegions::new(&mut *run.timing, cx.db, run.rules, &cx.env.job)?;
    view.all_rule_violations()
}

/// The metrics `opt.sizing.*` of a run.
fn metrics(cx: &mut Cx<'_>, out: &SizeOut) {
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    let n = |v: u64| v as f64;
    let ev = &mut cx.env.events;
    ev.metric(None, "opt.sizing.kept", n(out.kept));
    ev.metric(None, "opt.sizing.passes", n(out.passes.len() as u64));
    ev.metric(None, "opt.sizing.area_added_um2", out.area_added_um2);
    for (k, p) in out.passes.iter().enumerate() {
        let r = Some(u32::try_from(k + 1).unwrap_or(u32::MAX));
        ev.metric(r, "opt.sizing.pass.offers", n(p.offers));
        ev.metric(r, "opt.sizing.pass.gaining", n(p.gaining));
        ev.metric(r, "opt.sizing.pass.cones", n(p.cones));
        ev.metric(r, "opt.sizing.pass.picked", n(p.picked));
        ev.metric(r, "opt.sizing.pass.kept", n(p.kept));
        ev.metric(r, "opt.sizing.pass.undone_parts", n(p.undone_parts));
        ev.metric(r, "opt.sizing.pass.syncs", n(p.syncs));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(inst: u32, added: f64, gain: f64) -> Offer {
        Offer {
            inst: InstId::new(inst),
            from: LibCellId::new(0),
            to: LibCellId::new(1),
            added,
            gain,
        }
    }

    #[test]
    fn a_pin_carries_the_number_of_worst_paths_that_pass_it() {
        let m = Multipliers::of(&[vec![7, 3, 9], vec![3, 9], vec![9, 1]]);
        assert_eq!(m.vertex, [1, 3, 7, 9]);
        assert_eq!(m.count, [1, 2, 1, 3]);
        assert!((m.get(9) - 3.0).abs() < 1e-12);
        assert!(m.get(8).abs() < 1e-12);
        // The memory is the distinct pins of the paths, whatever the size of the design.
        assert_eq!(m.vertex.len(), 4);
    }

    #[test]
    fn a_pin_counts_the_slack_it_gains_or_loses_below_the_margin() {
        // Two paths pass, the slack is 10 ps below the margin, the arrival is 4 ps earlier.
        let g = vertex_gain(2.0, Some([-10.0, -3.0]), [-4.0, -4.0], 0.0);
        assert!((g - 8.0).abs() < 1e-9, "{g}");
        // A gain above the margin does not count: 3 ps of 4 lift the pin to the margin.
        let g = vertex_gain(2.0, Some([-3.0, 5.0]), [-4.0, -4.0], 0.0);
        assert!((g - 6.0).abs() < 1e-9, "{g}");
        // A pin on no worst path that gets slower counts as one endpoint, and gains nothing
        // when it gets faster.
        let g = vertex_gain(0.0, Some([-10.0, -10.0]), [2.0, 0.0], 0.0);
        assert!((g + 2.0).abs() < 1e-9, "{g}");
        assert!(vertex_gain(0.0, Some([-10.0, -10.0]), [-2.0, -2.0], 0.0).abs() < 1e-12);
        // A pin that stays above the margin and an untimed pin count nothing.
        assert!(vertex_gain(3.0, Some([20.0, 30.0]), [5.0, 5.0], 0.0).abs() < 1e-12);
        assert!(vertex_gain(3.0, None, [5.0, 5.0], 0.0).abs() < 1e-12);
    }

    #[test]
    fn a_stage_with_a_delay_on_one_side_only_has_no_estimate() {
        let nan = f64::NAN;
        // Both stages have both edges: the difference.
        assert_eq!(later([10.0, 12.0], [7.0, 13.0]), Some([-3.0, 1.0]));
        // An edge neither stage has is no later; the other edge counts.
        assert_eq!(later([nan, 12.0], [nan, 9.0]), Some([0.0, -3.0]));
        // A cell with no active arc to the pin has no delay on either side: no change.
        assert_eq!(later([nan, nan], [nan, nan]), Some([0.0, 0.0]));
        // An edge only one stage has: no estimate, whichever side lacks it.
        assert_eq!(later([10.0, 12.0], [nan, 9.0]), None);
        assert_eq!(later([nan, 12.0], [5.0, 9.0]), None);
    }

    #[test]
    fn the_offers_are_ranked_by_gain_per_added_area_and_a_smaller_cell_comes_first() {
        let mut v = vec![offer(0, 2.0, 10.0), offer(1, 1.0, 8.0), offer(2, -1.0, 0.5)];
        rank(&mut v, false);
        let got: Vec<u32> = v.iter().map(|o| o.inst.raw()).collect();
        assert_eq!(got, [2, 1, 0]);
        rank(&mut v, true);
        let got: Vec<u32> = v.iter().map(|o| o.inst.raw()).collect();
        assert_eq!(got, [0, 1, 2]);
        // Equal keys keep the order of the instances.
        let mut v = vec![offer(5, 1.0, 3.0), offer(4, 1.0, 3.0)];
        rank(&mut v, false);
        assert_eq!(v[0].inst.raw(), 4);
    }

    #[test]
    fn a_pass_picks_its_share_of_the_gaining_offers_and_at_least_one() {
        assert_eq!(quota(0), 1);
        assert_eq!(quota(1), 1);
        assert_eq!(quota(5), 3);
        assert_eq!(quota(100), 50);
    }

    #[test]
    fn no_two_picks_have_a_pin_on_one_net() {
        let net = |n: u32| NetId::new(n);
        let mut t = Taken::default();
        assert!(t.take(InstId::new(0), &[net(1), net(10)], false));
        // A load of net 10 and the cell itself are refused, a cell elsewhere is taken.
        assert!(!t.take(InstId::new(1), &[net(10), net(11)], false));
        assert!(!t.take(InstId::new(0), &[net(20)], false));
        assert!(t.take(InstId::new(2), &[net(2), net(12)], false));
        // The fault lets the load in, never the same cell twice.
        assert!(t.take(InstId::new(1), &[net(10), net(11)], true));
        assert!(!t.take(InstId::new(1), &[net(30)], true));
    }

    #[test]
    fn a_cone_gains_when_the_total_rises_and_no_endpoint_ends_below_the_worst() {
        let mut s = ConeSum::new();
        s.add([-10.0, -8.0], [3.0, 1.0], 0.0);
        s.add([-2.0, f64::INFINITY], [-1.0, 0.0], 0.0);
        // The first endpoint ends at -7, the second at -3: +3 and -1.
        assert!((s.change - 2.0).abs() < 1e-9, "{}", s.change);
        assert!((s.lowest + 7.0).abs() < 1e-9, "{}", s.lowest);
        assert!(s.gains(-12.0, false));
        assert!(!s.gains(-6.0, false));
        assert!(s.gains(-6.0, true));
        let mut s = ConeSum::new();
        s.add([-10.0, -10.0], [-1.0, 2.0], 0.0);
        assert!(!s.gains(-20.0, false));
        // A cone that reaches no endpoint gains nothing.
        assert!(!ConeSum::new().gains(-20.0, false));
    }

    fn judged(wns: Option<i64>, tns: i64) -> Judged {
        Judged {
            f: Figures {
                wns_fixed: wns,
                tns_fixed: tns,
                wns_ps: None,
                tns_ps: 0.0,
                tns_boundary_ps: 0.0,
                violators: 1,
            },
            rules: BTreeSet::new(),
            hold: Vec::new(),
        }
    }

    #[test]
    fn a_part_is_kept_for_a_higher_total_with_the_worst_slack_the_rules_and_hold_intact() {
        let base = judged(Some(-100), -500);
        assert!(keeps(&judged(Some(-100), -400), &base, 0, 0));
        assert!(keeps(&judged(Some(-90), -400), &base, 0, 0));
        assert!(keeps(&judged(None, 0), &base, 0, 0));
        // An equal total, a lower worst slack, a new rule or a harmed hold endpoint lose.
        assert!(!keeps(&judged(Some(-90), -500), &base, 0, 0));
        assert!(!keeps(&judged(Some(-101), -400), &base, 0, 0));
        assert!(!keeps(&judged(Some(-100), -400), &base, 1, 0));
        assert!(!keeps(&judged(Some(-100), -400), &base, 0, 1));
    }
}
