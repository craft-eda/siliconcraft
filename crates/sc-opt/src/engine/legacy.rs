//! The legacy setup repair: the endpoint search of the published resizer
//! \[@openroad-rsz-setup-code\] (`SetupLegacyPolicy.cc`, `SetupLastGaspPolicy.cc`,
//! `SetupLegacyBase.cc`) on the journal of the kernel.
//!
//! The endpoints below the margin are walked worst first. At each one a journal is opened (a
//! mark of `Analyses`) and passes are made: the worst path of the endpoint, its drivers ranked
//! by their load delay plus the delay of the wire to the sink of the path, the moves of the
//! sequence tried in order at each driver until one edit is made, the placement of the changed
//! cells, one timer sync, and the one rule that judges the
//! pass: the worst slack rose, or it stayed and the slack of the endpoint rose, or the total
//! negative slack rose while the worst slack stayed in a band below the highest worst slack of
//! the phase (\[@openroad-rsz-batch-code\], `batchImprovesCheckpoint`). A pass that
//! is better is a checkpoint (the journal is released and a new one opened); one that is not
//! stays while at most 50 in a row are not better, then the journal is taken back to the last
//! checkpoint and the endpoint is left. The first endpoint follows the worst endpoint of the
//! design. Each phase keeps its best state (the worst slack, then the total negative slack, then
//! the total below the margin, read at each checkpoint, with the band of the judgement) with a mark of the journal at it, stops
//! when that has not improved for its patience or at its most passes \[@hertz-tabu\]. The main
//! phase ends on its best state: the journal of an endpoint is opened inside that mark, and the
//! phase goes back to it when its last state is not as good. The last gasp then runs the same
//! walk with the sequence Vt swap, size-up-match, size up and pin swap, at most 10 passes per endpoint, and
//! takes a pass only when neither the worst slack nor the total negative slack falls.
//!
//! Serial, as the published search is: each pass reads the state the previous one left, so the
//! chain of passes is inherently ordered. The parallel parts are inside the timer sync and the
//! path walk. Work per pass is the path length, a few library scans and the edit; the memory
//! beyond the timer is one path and the stages of one pass.
//!
//! Deviations from the published search, by their reason: each pass places its changed cells
//! (`PassPlacer`) before the sync, because the flow judges on a legal placement; slacks compare
//! exactly in fixed point, not within a relative tolerance; the load of a driver is the
//! timer's (pins and wire) in the gate delay; the drivers of a latch segment are not ranked;
//! clock buffers are found by name; a buffer on a net with a port is not taken out; the
//! judgement also keeps a pass that raises the total in the band of the worst slack, so a
//! stuck worst endpoint does not block the others; the stop of a phase is the patience on its
//! best state, not the fix rate of the total negative slack; the drivers of a path are ranked
//! by their load delay plus the delay of the wire to the sink of the path, not by the load
//! delay alone, so a driver whose net has a long wire to that sink is worked.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs;
use craft_api::live::Live;
use craft_core::id::{InstId, LibCellId};
use craft_db::dont_touch::DontTouch;
use craft_db::library::MasterClass;
use craft_db::{Db, DesignPlacement, InstOrigin, MasterRef, PlacementOverlay, PlacementView};
use craft_kernel::{Analyses, Env, Lease, Mark, Rollback};
use craft_pass::rewrite::Fail;
use sc_buffer::Sizes;
use sc_timing::path::{PointKind, TNS_SCALE};
use sc_timing::types::{El, Rf, VertexId};
use sc_timing::{HfnKnobs, Rules, Scenario, SlackFigures, Timing, TimingKey, TimingReady};

use super::apply::{ApplyCx, apply, free, modules_of};
use super::crit;
use super::family::Edit;
use super::moves::{
    LAST_GASP, LEGACY, MoveEnv, MoveKind, TARGET_LOAD_FACTOR, Target, generate, room_ok,
};
use super::read::{Basis, Read, edges, pins};
use super::report::{Fig, LeftOut, MoveCount, PassRow, Phase, StepReport, Stop, Verdict};
use super::vt::{VtMap, better_drive, vt_equiv};
use crate::buffers::buffer_set;
use crate::codes::{
    ABOVE_WINDOW, BACK_FAILED, BACK_TO_BEST, ENDPOINT_NO_MOVE, ENDPOINT_STUCK, PASS_BUDGET_STOP,
    PATIENCE_STOP, RETRIES, REVISITS, STALL_PLACED, STALL_TRIAL,
};
use crate::hier_state::HierState;
use crate::hooks::{EngineFault, armed};
use crate::names::Names;
use crate::pass_placer::{Moved, PassPlacer, PlacerNotes, PlacerScope};
use crate::plan::ResizePlan;
use crate::segment::HierDelta;
use crate::setup::Class;

/// The passes at an endpoint that may not improve before it is left
/// (`decreasing_slack_max_passes_`), the default of `opt.repair_timing.stuck_passes`.
pub const DECREASING_MAX: u32 = 50;
/// The passes at one endpoint in the main phase (`max_passes`).
pub const MAX_PASSES: u32 = 10_000;
/// The passes at one endpoint in the last gasp.
pub const LAST_GASP_PASSES: u32 = 10;

/// The stop rule of a phase \[@hertz-tabu\]: a phase stops after `patience` passes in a row
/// that did not improve its best state, or after `max_passes` passes. Both count work, never
/// time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StopRule {
    /// The passes without a better best state that end a phase (`opt.repair_timing.patience`).
    pub patience: u64,
    /// The most passes of a phase (`opt.repair_timing.max_passes`).
    pub max_passes: u64,
}

/// The state a phase judges its progress by, exact at `TNS_SCALE`: the worst slack, the total
/// negative slack and, when that total is 0, the total of the slacks below the margin (0
/// otherwise, and at margin 0).
pub type Best = (Option<i64>, i64, i64);

/// A time in ps as the shortest text that reads back to it, `-0` as `0`.
fn ps(v: f64) -> String {
    format!("{}", v + 0.0)
}

pub(super) fn exact_max(w: Option<i64>) -> i64 {
    w.unwrap_or(i64::MAX)
}

/// The figures a pass of the main phase is judged by, exact at `TNS_SCALE`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Judged {
    /// The slack of the endpoint of the pass.
    pub end: i64,
    /// The worst slack, none without a timed endpoint.
    pub worst: Option<i64>,
    /// The total negative slack.
    pub tns: i64,
}

/// Whether the worst slack `w` stays in the band below `top`, the highest worst slack of the
/// phase: at most `band` below it.
pub(crate) fn in_band(w: Option<i64>, top: Option<i64>, band: i64) -> bool {
    exact_max(w) >= exact_max(top).saturating_sub(band)
}

/// Whether the worst slack `w` is above `prev` by more than `band`: a rise the band rule of the
/// judgement does not read as the same worst slack. No worst slack is above every slack.
#[must_use]
pub fn beyond_band(w: Option<i64>, prev: Option<i64>, band: i64) -> bool {
    exact_max(w) > exact_max(prev).saturating_add(band)
}

/// Whether a pass of the main phase is better than the checkpoint `prev`: the worst slack is
/// strictly greater, or equal with a strictly greater slack of the endpoint (the published
/// legacy rule), or the total negative slack is strictly greater while the worst slack equals
/// that of the checkpoint or stays at most `band` below `top`, the highest worst slack of the
/// phase (the rule of the published batch policy, `batchImprovesCheckpoint`), so a pass that
/// repairs other endpoints is kept while the worst endpoint is stuck.
#[must_use]
pub fn better(now: Judged, prev: Judged, top: Option<i64>, band: i64) -> bool {
    let (w, pw) = (exact_max(now.worst), exact_max(prev.worst));
    if armed(EngineFault::NeverBetter) {
        return false;
    }
    if armed(EngineFault::WnsOnly) {
        return w > pw;
    }
    let legacy = w > pw || (w == pw && now.end > prev.end);
    let total = !armed(EngineFault::NoBand)
        && (w == pw || in_band(now.worst, top, band))
        && now.tns > prev.tns;
    legacy || total
}

/// Whether a last-gasp pass is accepted: neither the worst slack nor the total negative slack
/// is lower than before.
#[must_use]
pub fn last_gasp_better(
    worst: Option<i64>,
    tns: i64,
    prev_worst: Option<i64>,
    prev_tns: i64,
) -> bool {
    exact_max(worst) >= exact_max(prev_worst)
        && (armed(EngineFault::GaspWnsOnly) || tns >= prev_tns)
}

/// Whether the state `now` is better than the best state of the phase: a greater worst slack;
/// or greater totals (the total negative slack, then the total below the margin) at an equal
/// worst slack or one at most `band` below `top`, the highest worst slack of the phase (the
/// band of the judgement, [`better`]). The worst slack comes first, as it is the objective of
/// the step; with no band the totals only break a tie.
#[must_use]
pub fn improves(now: Best, best: Best, top: Option<i64>, band: i64) -> bool {
    let (w, bw) = (exact_max(now.0), exact_max(best.0));
    if armed(EngineFault::ProgressWnsOnly) {
        return w > bw;
    }
    let band = if armed(EngineFault::NoBand) { 0 } else { band };
    w > bw || ((w == bw || in_band(now.0, top, band)) && (now.1, now.2) > (best.1, best.2))
}

/// What the main phase does with a parked worst endpoint after a later endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Due {
    /// Its slack reached the margin: it is no longer parked.
    Repaired,
    /// Its slack moved by no more than the band since it was left: its neighbourhood is as it
    /// was, so the moves that failed there would fail again.
    Wait,
    /// Its slack moved by more than the band: the phase goes back to it.
    Now,
}

/// Whether the phase goes back to a parked worst endpoint whose slack is `now` and was `left`
/// when it was left, with the band `band` and the margin `margin`, all exact at `TNS_SCALE`.
#[must_use]
pub fn revisit_due(now: i64, left: i64, band: i64, margin: i64) -> Due {
    if now >= margin {
        Due::Repaired
    } else if now.abs_diff(left) <= band.unsigned_abs() {
        Due::Wait
    } else {
        Due::Now
    }
}

/// The slack an endpoint is repaired to, exact at `TNS_SCALE`. The endpoint that follows the
/// worst endpoint of the design (`follows`) goes to `margin`. Any other is worked only while
/// it is critical \[@singh88\]: up to `window` above the worst slack `worst`, since the
/// achieved period is set by the worst slack and a repair further above it adds area for no
/// period. With the worst slack within the window of the margin, or with no timed endpoint,
/// the goal is the margin.
#[must_use]
pub fn goal_of(follows: bool, margin: i64, worst: Option<i64>, window: i64) -> i64 {
    if follows || armed(EngineFault::NoCritWindow) {
        return margin;
    }
    worst.map_or(margin, |w| margin.min(w.saturating_add(window)))
}

/// Why a phase stops before its next pass, after `passes` passes of which the last `idle` did
/// not improve its best state: the most passes first, then the patience.
#[must_use]
pub fn stop_before(passes: u64, idle: u64, rule: StopRule) -> Option<Stop> {
    if passes >= rule.max_passes && !armed(EngineFault::NoPassBudget) {
        Some(Stop::Budget)
    } else if idle >= rule.patience && !armed(EngineFault::NoPatience) {
        Some(Stop::Patience)
    } else {
        None
    }
}

/// `pct` percent of the clock period `period` (ps) in the fixed point of the timer, never below
/// zero: the band inside which two worst slacks are the same. No period, or a product the fixed
/// point cannot hold, is no band.
pub(crate) fn band_of(period: Option<f64>, pct: f64) -> i64 {
    period
        .and_then(|p| TNS_SCALE.to_fixed(p * pct / 100.0))
        .unwrap_or(0)
        .max(0)
}

/// The shortest clock period of the constraints in ps: of the clocks with source pins, else of
/// the virtual clocks (`referencePeriod` of the published batch policy); none without a clock.
pub(crate) fn shortest_period(t: &sc_timing::Timer) -> Option<f64> {
    clock_period(t, f64::min)
}

/// The longest clock period of the constraints in ps, chosen as [`shortest_period`] chooses its
/// set of clocks.
pub(crate) fn longest_period(t: &sc_timing::Timer) -> Option<f64> {
    clock_period(t, f64::max)
}

/// The period that `pick` takes from the clocks with source pins, else from the virtual clocks.
fn clock_period(t: &sc_timing::Timer, pick: fn(f64, f64) -> f64) -> Option<f64> {
    let (mut real, mut virt): (Option<f64>, Option<f64>) = (None, None);
    for c in &t.resolved().clocks {
        if !(c.period.is_finite() && c.period > 0.0) {
            continue;
        }
        let slot = if c.sources.is_empty() {
            &mut virt
        } else {
            &mut real
        };
        *slot = Some(slot.map_or(c.period, |p| pick(p, c.period)));
    }
    real.or(virt)
}

/// What a step ends with: its report, its changes and the trial placement it read, with its new
/// cells on it.
pub type Ended = (StepReport, Changes, Option<PlacementOverlay>);

/// What a step reads besides the database and the timer.
pub struct SearchCfg<'a> {
    /// The slack the step works to, in fs: the margin.
    pub margin_fs: i64,
    /// The sizes of the cells.
    pub sizes: &'a Sizes,
    /// The area of one core site in um^2.
    pub site_um2: f64,
    /// What steers the design-rule reads of the timer.
    pub rules: Rules,
    /// The buffers a split may insert.
    pub buffers: &'a [LibCellId],
    /// Whether the changed cells are placed in each pass.
    pub legalize: bool,
    /// Whether the independent check of each edit runs (`run.self_check`).
    pub check: bool,
    /// The label of the commits and the prefix of the metrics of the step.
    pub label: &'static str,
    /// The notes of the placer that an earlier step of the same command raised (the notes of
    /// the model build and `OPT0119`, once per command): the placer of this step leaves them
    /// out.
    pub noted: PlacerNotes,
    /// When a phase stops.
    pub stop: StopRule,
    /// The band of the worst slack in which a pass is judged by the total negative slack, in
    /// percent of the shortest clock period (`opt.repair_timing.wns_band_pct`).
    pub wns_band_pct: f64,
    /// The passes in a row that do not improve an endpoint before it is left
    /// (`opt.repair_timing.stuck_passes`).
    pub stuck_passes: u32,
    /// How often the main phase goes back to a worst endpoint it left stuck
    /// (`opt.repair_timing.revisits`).
    pub revisits: u32,
    /// How often in a row the main phase starts again at a worst endpoint it would leave stuck
    /// (`opt.repair_timing.retries`).
    pub retries: u32,
    /// The window of the worst slack in which the step works while the worst slack is below
    /// the margin, in percent of the shortest clock period
    /// (`opt.repair_timing.crit_window_pct`).
    pub crit_window_pct: f64,
    /// What the main phase does when it leaves the worst endpoint stuck.
    pub stall: Stall,
    /// The clock nets and the objects the constraints name, which no buffer removal touches.
    pub remove_guard: &'a crate::remove::Guard,
}

impl SearchCfg<'_> {
    /// The margin in ps.
    #[allow(clippy::cast_precision_loss, reason = "a margin in fs, far below 2^52")]
    fn margin_ps(&self) -> f64 {
        self.margin_fs as f64 / 1000.0
    }

    /// What the step asks the placer for: its command, and the notes an earlier step raised.
    fn placer_scope(&self) -> PlacerScope {
        PlacerScope {
            label: self.label,
            noted: self.noted,
        }
    }
}

/// The buffers of `ids` the moves use (`findBuffers`): the usable library list, or the list the
/// user gave, pruned by [`super::bufsel::find_buffers`].
pub(crate) fn pruned_buffers(
    tm: &sc_timing::Timer,
    libs: &craft_db::LibSet,
    calc: &sc_timing::stage::StageCalc<'_>,
    ids: &[LibCellId],
) -> Vec<LibCellId> {
    pruned_list(tm, libs, calc, ids, super::bufsel::Faults::default())
        .map_or_else(Vec::new, |p| p.cells)
}

/// [`pruned_buffers`] with what the pruning says of the families of the library.
pub(super) fn pruned_list(
    tm: &sc_timing::Timer,
    libs: &craft_db::LibSet,
    calc: &sc_timing::stage::StageCalc<'_>,
    ids: &[LibCellId],
    faults: super::bufsel::Faults,
) -> Option<super::bufsel::Pruned> {
    let vt = VtMap::new(libs, ids);
    let (bufs, _) = buffer_set(tm, libs, ids);
    let cands: Vec<super::bufsel::BufCand> = bufs
        .iter()
        .map(|b| {
            let m = libs.master(b.cell);
            super::bufsel::BufCand {
                cell: b.cell,
                footprint: m.liberty_footprint.clone().unwrap_or_default(),
                vt: vt.class(b.cell),
                site: m.site.map(|s| u32::try_from(s.index()).unwrap_or(u32::MAX)),
                drive_res: calc.drive_resistance_pin(b.cell, b.timing.out_pin, None),
                in_cap: b.timing.in_cap_ff,
                leak: super::moves::cell_leakage(m),
                area: b.area,
            }
        })
        .collect();
    super::bufsel::find_buffers_with(&cands, faults)
}

/// What the step changed in the design, read at its end.
#[derive(Clone, Debug, Default)]
pub struct Changes {
    /// The cells whose cell changed and the buffers the step inserted, alive at the end.
    pub changed: Vec<InstId>,
    /// The cells whose place the step changed, from their place before to now.
    pub moved: Vec<Moved>,
    /// The cells resized to a larger cell.
    pub upsized: u64,
    /// The cells resized to a smaller cell.
    pub downsized: u64,
    /// The cell area change in um^2.
    pub area_delta_um2: f64,
    /// The whole placement of the changed cells, in database units per micron, when it was
    /// placed.
    pub dbu_per_um: Option<u32>,
    /// The half-perimeter wirelength after the last check, when the cells were placed.
    pub wire: Option<f64>,
    /// What the counts are read from.
    pub(crate) ledger: Ledger,
}

/// What the counts of [`Changes`] are read from: the cell of each resized instance before the
/// step and the buffers the step inserted.
#[derive(Clone, Debug, Default)]
pub(crate) struct Ledger {
    masters0: BTreeMap<InstId, LibCellId>,
    inserted: BTreeSet<InstId>,
}

impl Changes {
    /// Sets the changed cells, the resizes and the area of the resizes and of the inserted
    /// buffers from the ledger and the design as it is.
    fn tally(&mut self, d: &craft_db::Design, libs: &craft_db::LibSet) {
        let um2 = |c: LibCellId| libs.master(c).area_um2.unwrap_or(0.0);
        let alive = |i: InstId| i.raw() < d.insts.len() && d.insts.is_alive(i);
        self.changed.clear();
        (self.upsized, self.downsized, self.area_delta_um2) = (0, 0, 0.0);
        for (&i, &from) in &self.ledger.masters0 {
            if !alive(i) {
                continue;
            }
            let MasterRef::LibCell(now) = *d.insts.master.get(i.raw()) else {
                continue;
            };
            if now == from {
                continue;
            }
            self.changed.push(i);
            let delta = um2(now) - um2(from);
            if delta >= 0.0 {
                self.upsized += 1;
            } else {
                self.downsized += 1;
            }
            self.area_delta_um2 += delta;
        }
        for &b in &self.ledger.inserted {
            if alive(b) {
                self.changed.push(b);
                if let MasterRef::LibCell(c) = *d.insts.master.get(b.raw()) {
                    self.area_delta_um2 += um2(c);
                }
            }
        }
        self.changed.sort();
        self.changed.dedup();
    }

    /// The changes of two steps in a row on one design with no placement of the changed cells:
    /// the cells of the first step's ledger win, the counts are read again from the design as
    /// it is, and the area change is `area_delta_um2`, read by the caller from the design.
    pub(crate) fn then(mut self, next: Changes, db: &Db, area_delta_um2: f64) -> Changes {
        for (i, c) in next.ledger.masters0 {
            self.ledger.masters0.entry(i).or_insert(c);
        }
        self.ledger.inserted.extend(next.ledger.inserted);
        let snap = db.snapshot();
        if let Some(libs) = snap.design.libs.as_deref() {
            self.tally(&snap.design, libs);
        }
        self.area_delta_um2 = area_delta_um2;
        self
    }

    /// Adds to the ledger the cells resized and the instances inserted by the commits of
    /// another body of the step, such as the stall rebuffer, read from their operations: a cell
    /// keeps the master it had before its first change, so the counts read by the next
    /// [`Changes::then`] include them.
    pub(crate) fn note_groups<'g>(
        &mut self,
        groups: impl IntoIterator<Item = &'g craft_db::Group>,
    ) {
        for g in groups {
            for op in &g.ops {
                match *op {
                    craft_db::Op::SetMaster {
                        inst,
                        prev: MasterRef::LibCell(c),
                        ..
                    } => {
                        if !self.ledger.inserted.contains(&inst) {
                            self.ledger.masters0.entry(inst).or_insert(c);
                        }
                    }
                    craft_db::Op::AddInst { id, .. } => {
                        self.ledger.inserted.insert(id);
                    }
                    _ => {}
                }
            }
        }
    }
}

fn held<'x>(
    t: &'x mut Lease<Timing>,
    h: &'x mut Lease<HierState>,
    p: &'x mut Option<Lease<PassPlacer>>,
) -> Vec<&'x mut dyn Rollback> {
    let mut v: Vec<&'x mut dyn Rollback> = vec![&mut **t, &mut **h];
    if let Some(p) = p.as_deref_mut() {
        v.push(p);
    }
    v
}

/// The state of one endpoint search.
struct Endpoint {
    key: u32,
    hint: usize,
    index: u32,
    /// The retries of the endpoint since its last kept pass.
    retries: u32,
    pass: u32,
    decreasing: u32,
    end_slack: i64,
    worst: Option<i64>,
    prev_end: i64,
    prev_worst: Option<i64>,
    /// The total negative slack at the checkpoint.
    prev_tns: i64,
    /// Whether the endpoint follows the worst endpoint of the design: the first of a phase
    /// and each revisit.
    follows: bool,
}

/// What the main phase does when it leaves the worst endpoint stuck.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stall {
    /// It parks the endpoint and goes back to it later: no rounds of
    /// `opt.repair_timing.stall_rounds` are left.
    Park,
    /// It ends, so the caller rebuffers where the repair stalled and starts it again.
    Exit,
    /// Rounds are left, but the step places its changed cells and the rebuffer would put its
    /// buffers off the sites: it says so once (`OPT0149`) and parks the endpoint.
    Placed,
    /// Rounds are left, but the step reads a trial placement, which the rebuffer cannot read
    /// (it reads the committed placement): it says so once (`OPT0152`) and parks the endpoint.
    Trial,
}

/// A worst endpoint the main phase left stuck: its key, index and its slack when it was left.
#[derive(Clone, Copy, Debug)]
struct Parked {
    key: u32,
    hint: usize,
    slack: i64,
}

/// The counters of one phase.
struct Phased {
    /// The passes of the phase.
    passes: u64,
    /// The passes since the best state last improved.
    idle: u64,
    /// The best state of the phase.
    best: Best,
    /// The highest worst slack of the phase, read at its start and at each checkpoint.
    top: Option<i64>,
    /// The mark of the journal at the best state, the outer mark of the phase: the journal of
    /// an endpoint is opened inside it.
    best_mark: Option<Mark>,
    /// The pass of the phase that reached the best state, 0 for the start.
    best_pass: u64,
    /// The area, the moved cells and the swapped instances at the best state.
    best_area: i64,
    best_moved: BTreeMap<InstId, Moved>,
    best_swapped: BTreeSet<InstId>,
    /// Why the phase stopped before it walked every endpoint.
    stopped: Option<Stop>,
    /// The total negative slack the last gasp judges by.
    prev_tns: i64,
    end_index: u32,
    stuck: u64,
    no_move: u64,
    first_stuck: Option<u32>,
    first_no_move: Option<u32>,
    stop: Stop,
    /// The worst endpoint the main phase left stuck last, while it may still go back to it.
    parked: Option<Parked>,
    /// The revisits of the phase, and those that raised the worst slack.
    revisits: u32,
    revisit_gains: u32,
    /// The retries of the phase, and those followed by a kept pass.
    retries: u32,
    retry_gains: u32,
    /// The endpoints left below the margin because their slack is above the window of the
    /// worst slack.
    above_window: u64,
}

/// The step of one command: the leases, the journal and the counts.
pub struct Search<'a> {
    db: &'a mut Db,
    an: &'a mut Analyses,
    env: &'a mut Env,
    timing: Lease<Timing>,
    hier: Lease<HierState>,
    placer: Option<Lease<PassPlacer>>,
    /// The trial placement the step reads and puts its new cells on, in place of the committed
    /// one.
    overlay: Option<PlacementOverlay>,
    cfg: SearchCfg<'a>,
    journal: Option<Mark>,
    tgt: [f64; 2],
    /// The buffers the moves use: the library list pruned as the published resizer does.
    pruned: Vec<LibCellId>,
    vt: VtMap,
    /// The sizes of the buffer move, made at the first pass that needs them.
    rebuf: Option<super::rebuf::Sizes>,
    /// Whether the sizes were made.
    rebuf_made: bool,
    /// The instances swapped at a checkpoint, and those since it.
    swapped: BTreeSet<InstId>,
    swapped_pending: Vec<InstId>,
    /// The instances a swap, clone, split, buffer or size-up move touched, kept after a restore.
    blocked: BTreeSet<InstId>,
    /// The nets a move left whole for a terminal of no known direction (`OPT0028`).
    whole: std::sync::Mutex<BTreeSet<craft_core::id::NetId>>,
    /// The nets a buffer plan left at a block, with the block module (`OPT0156`).
    block_stops: std::sync::Mutex<std::collections::BTreeMap<craft_core::id::NetId, String>>,
    margin: i64,
    /// The band of the judgement in fixed point (`SearchCfg::wns_band_pct` of the shortest
    /// clock period).
    band: i64,
    /// The window of the worst slack in fixed point (`SearchCfg::crit_window_pct` of the
    /// shortest clock period), `i64::MAX` without a clock of a finite period.
    window: i64,
    rows: Vec<PassRow>,
    moves: Vec<MoveCount>,
    pending: Vec<usize>,
    left: LeftOut,
    syncs: u64,
    restores: u64,
    checkpoints: u64,
    start_fig: SlackFigures,
    start_bins: [f64; 5],
    area: i64,
    ckpt_area: i64,
    moved: BTreeMap<InstId, Moved>,
    ckpt_moved: BTreeMap<InstId, Moved>,
    masters0: BTreeMap<InstId, LibCellId>,
    inserted: BTreeSet<InstId>,
    /// The cells of the design a pass took out (buffers), with their area in um2; one an undo
    /// put back is alive again and counts for nothing.
    removed: BTreeMap<InstId, f64>,
    /// The moves of the passes kept since the best state of the phase, by their index in
    /// `moves`: what going back to the best state takes back.
    since_best: Vec<usize>,
    stop: Stop,
    /// The pass of the main phase at which it left the worst endpoint stuck and ended for the
    /// rebuffer of the caller, with the endpoints below 0 then.
    stalled: Option<(u64, u64)>,
    /// Whether `OPT0149` was raised.
    stall_noted: bool,
    /// The moves (kind and driver) of the passes since the last checkpoint that were not better
    /// than the state they were made on.
    no_gain: Vec<(&'static str, InstId)>,
    /// The tabu list \[@hertz-tabu\]: the moves of `no_gain` that the journal took back since
    /// the last kept pass of the phase. The design is as it was when they failed, so `pass`
    /// leaves them out; a kept pass, the return to the best state and a new phase clear the
    /// list. At most one entry per pass since the last kept one, so the patience bounds it.
    tabu: BTreeSet<(&'static str, InstId)>,
}

/// What one pass made.
struct Made {
    kind: MoveKind,
    driver: InstId,
    up: bool,
    down: bool,
}

impl<'a> Search<'a> {
    /// A step on `db`: leases the timer, the hierarchy index and, with `legalize`, the placement
    /// model, and reads the start state. With `overlay` the step reads the trial placement in
    /// place of the committed one and puts its new cells there; it places nothing in the design,
    /// so `legalize` must be off.
    ///
    /// # Errors
    /// The errors of the knobs, of the leases and of the first read of the timer.
    pub fn new(
        db: &'a mut Db,
        an: &'a mut Analyses,
        env: &'a mut Env,
        cfg: SearchCfg<'a>,
        overlay: Option<PlacementOverlay>,
    ) -> Result<Self, Diagnostic> {
        debug_assert!(
            overlay.is_none() || !cfg.legalize,
            "a trial placement is never legalised"
        );
        let mut key = TimingKey::of(env)?;
        key.bound = u32::try_from(HfnKnobs::from_values(&env.knobs)?.threshold).unwrap_or(u32::MAX);
        let mut timing = an.lease::<Timing>(db, env, (), key)?;
        let hier = an.lease::<HierState>(db, env, (), false)?;
        let placer = if cfg.legalize {
            Some(an.lease::<PassPlacer>(db, env, cfg.placer_scope(), ())?)
        } else {
            None
        };
        let margin = TNS_SCALE.to_fixed(cfg.margin_ps()).unwrap_or(0);
        let (start_fig, start_bins, tgt, pruned, period) =
            with_ready(&mut timing, db, overlay.as_ref(), env, cfg.rules, |tr| {
                let (fig, _) = tr.slack_figures(cfg.margin_ps())?;
                let zero = if cfg.margin_fs == 0 {
                    fig
                } else {
                    tr.slack_figures(0.0)?.0
                };
                let snap = db.snapshot();
                let (tgt, pruned) = match snap.design.libs.as_deref() {
                    Some(libs) => {
                        let calc = tr.stage()?;
                        let pruned = pruned_buffers(tr.timer(), libs, &calc, cfg.buffers);
                        let t = calc.target_slews(&pruned, TARGET_LOAD_FACTOR);
                        (t, pruned)
                    }
                    None => ([0.0; 2], Vec::new()),
                };
                Ok((
                    zero,
                    tr.slack_bins(El::Late),
                    tgt,
                    pruned,
                    shortest_period(tr.timer()),
                ))
            })?;
        let band = band_of(period, cfg.wns_band_pct);
        let window = period
            .and_then(|p| TNS_SCALE.to_fixed(p * cfg.crit_window_pct / 100.0))
            .map_or(i64::MAX, |w| w.max(0));
        let vt = {
            let snap = db.snapshot();
            snap.design
                .libs
                .as_deref()
                .map_or_else(VtMap::default, |l| VtMap::new(l, cfg.buffers))
        };
        Ok(Search {
            db,
            an,
            env,
            timing,
            hier,
            placer,
            overlay,
            cfg,
            journal: None,
            tgt,
            pruned,
            vt,
            rebuf: None,
            rebuf_made: false,
            swapped: BTreeSet::new(),
            swapped_pending: Vec::new(),
            blocked: BTreeSet::new(),
            whole: std::sync::Mutex::new(BTreeSet::new()),
            block_stops: std::sync::Mutex::new(std::collections::BTreeMap::new()),
            margin,
            band,
            window,
            rows: Vec::new(),
            moves: Vec::new(),
            pending: Vec::new(),
            left: LeftOut::default(),
            syncs: 0,
            restores: 0,
            checkpoints: 0,
            start_fig,
            start_bins,
            area: 0,
            ckpt_area: 0,
            moved: BTreeMap::new(),
            ckpt_moved: BTreeMap::new(),
            masters0: BTreeMap::new(),
            inserted: BTreeSet::new(),
            removed: BTreeMap::new(),
            since_best: Vec::new(),
            stop: Stop::Clean,
            stalled: None,
            stall_noted: false,
            no_gain: Vec::new(),
            tabu: BTreeSet::new(),
        })
    }

    /// Runs the main phase and then the last gasp, and finishes on the state they leave.
    ///
    /// # Errors
    /// The diagnostics of the passes and of the end of the step.
    pub fn run(mut self, live: &Live) -> Result<Ended, Diagnostic> {
        {
            let _p = live.phase("repair");
            let mut c = self.begin_phase()?;
            self.stop = self
                .phase(Phase::Legacy, &mut c, live)
                .map_err(|mut d| d.remove(0))?;
            // A main phase that ended where it stalled is followed by the rebuffer of the
            // caller and a new step; the last gasp belongs to the last step.
            if self.stalled.is_some() {
                return self.finish();
            }
            // The last gasp has a patience and a most passes of its own. Its patience stop is
            // its usual end (its passes take nothing back); its most passes and a clean end
            // are the stop of the step.
            let mut c = self.begin_phase()?;
            let gasp = self
                .phase(Phase::LastGasp, &mut c, live)
                .map_err(|mut d| d.remove(0))?;
            if matches!(gasp, Stop::Budget | Stop::Clean) {
                self.stop = gasp;
            }
            self.crit_vt_swap(live).map_err(|mut d| d.remove(0))?;
        }
        self.finish()
    }

    fn begin_phase(&mut self) -> Result<Phased, Diagnostic> {
        self.tabu.clear();
        self.no_gain.clear();
        let (_, tns) = self.figures_now()?;
        let best = self.best_now()?;
        Ok(Phased {
            passes: 0,
            idle: 0,
            best,
            top: best.0,
            best_mark: None,
            best_pass: 0,
            best_area: self.area,
            best_moved: self.moved.clone(),
            best_swapped: self.swapped.clone(),
            stopped: None,
            prev_tns: tns.1,
            end_index: 0,
            stuck: 0,
            no_move: 0,
            first_stuck: None,
            first_no_move: None,
            stop: Stop::Done,
            parked: None,
            revisits: 0,
            revisit_gains: 0,
            retries: 0,
            retry_gains: 0,
            above_window: 0,
        })
    }

    fn figures_now(&mut self) -> Result<(Fig, (Option<i64>, i64)), Diagnostic> {
        let f = with_ready(
            &mut self.timing,
            self.db,
            self.overlay.as_ref(),
            self.env,
            self.cfg.rules,
            |tr| {
                let (w, t) = tr.wns_tns_fixed(El::Late)?;
                Ok(Fig {
                    wns: w,
                    tns: t,
                    violating: tr.violating_count(El::Late) as u64,
                })
            },
        )?;
        Ok((f, (f.wns, f.tns)))
    }

    /// The state the stop rule judges by: the worst slack and the total negative slack, kept by
    /// the timer, so the read costs nothing in the size of the design; only when that total is
    /// 0 and the margin is positive, the sum over the endpoints between zero and the margin, the
    /// endpoints the step still works on.
    fn best_now(&mut self) -> Result<Best, Diagnostic> {
        let margin_ps = self.cfg.margin_ps();
        let margin = self.cfg.margin_fs > 0;
        with_ready(
            &mut self.timing,
            self.db,
            self.overlay.as_ref(),
            self.env,
            self.cfg.rules,
            |tr| {
                let (w, t) = tr.wns_tns_fixed(El::Late)?;
                let below = if margin && t == 0 {
                    tr.slack_figures(margin_ps)?.0.tns
                } else {
                    0
                };
                Ok((w, t, below))
            },
        )
    }

    /// The endpoints below the margin, worst first, ties by the key of the pin: their key and
    /// index.
    fn violating(&mut self) -> Result<Vec<(u32, usize)>, Diagnostic> {
        let margin_ps = self.cfg.margin_ps();
        with_ready(
            &mut self.timing,
            self.db,
            self.overlay.as_ref(),
            self.env,
            self.cfg.rules,
            |tr| {
                let t = tr.timer();
                let key = |ei: usize| {
                    t.endpoints()
                        .get(ei)
                        .and_then(|e| t.vertex_key(e.vertex))
                        .unwrap_or(u32::MAX)
                };
                let mut v = tr.endpoints_below(El::Late, margin_ps);
                v.sort_by(|a, b| a.1.total_cmp(&b.1).then_with(|| key(a.0).cmp(&key(b.0))));
                Ok(v.into_iter().map(|(ei, _)| (key(ei), ei)).collect())
            },
        )
    }

    /// Reads the slack of the endpoint and the worst slack into `st`.
    fn refresh(&mut self, st: &mut Endpoint) -> Result<(), Diagnostic> {
        let (key, hint) = (st.key, st.hint);
        let (ei, slack, worst) = with_ready(
            &mut self.timing,
            self.db,
            self.overlay.as_ref(),
            self.env,
            self.cfg.rules,
            |tr| {
                let ei = resolve(tr, key, hint);
                let s = ei
                    .and_then(|e| tr.endpoint_slack(e, El::Late))
                    .and_then(|s| TNS_SCALE.to_fixed(s))
                    .unwrap_or(i64::MAX);
                Ok((ei, s, tr.wns_tns_fixed(El::Late)?.0))
            },
        )?;
        if let Some(e) = ei {
            st.hint = e;
        }
        st.end_slack = slack;
        st.worst = worst;
        Ok(())
    }

    /// The endpoint with the worst slack: its key and index.
    fn worst_endpoint(&mut self) -> Result<Option<(u32, usize)>, Diagnostic> {
        with_ready(
            &mut self.timing,
            self.db,
            self.overlay.as_ref(),
            self.env,
            self.cfg.rules,
            |tr| {
                let Some(w) = tr.wns_tns_fixed(El::Late)?.0 else {
                    return Ok(None);
                };
                // Every endpoint whose fixed-point slack is `w` has an f64 slack below the next
                // fixed value; the choice then compares in fixed point only.
                let limit = TNS_SCALE.to_f64(w.saturating_add(1));
                let t = tr.timer();
                let key = |ei: usize| {
                    t.endpoints()
                        .get(ei)
                        .and_then(|e| t.vertex_key(e.vertex))
                        .unwrap_or(u32::MAX)
                };
                Ok(pick_worst(&tr.endpoints_below(El::Late, limit), w, key))
            },
        )
    }

    fn begin_endpoint(
        &mut self,
        key: u32,
        hint: usize,
        c: &mut Phased,
    ) -> Result<Endpoint, Diagnostic> {
        c.end_index += 1;
        let mut st = Endpoint {
            follows: c.end_index == 1,
            key,
            hint,
            index: c.end_index,
            retries: 0,
            pass: 1,
            decreasing: 0,
            end_slack: 0,
            worst: None,
            prev_end: 0,
            prev_worst: None,
            prev_tns: 0,
        };
        self.refresh(&mut st)?;
        st.prev_end = st.end_slack;
        st.prev_worst = st.worst;
        st.prev_tns = self.figures_now()?.0.tns;
        self.open();
        Ok(st)
    }

    // The journal: a mark of the kernel. Opening takes a mark, accepting releases it, restoring
    // goes back to it.

    fn open(&mut self) {
        let (t, h, pl) = (&mut self.timing, &mut self.hier, &mut self.placer);
        self.journal = Some(self.an.mark(self.db, &mut held(t, h, pl)));
    }

    fn accept(&mut self) -> Result<(), Diagnostic> {
        let Some(m) = self.journal.take() else {
            return Ok(());
        };
        let (t, h, pl) = (&mut self.timing, &mut self.hier, &mut self.placer);
        self.an.release(self.db, m, &mut held(t, h, pl))?;
        self.checkpoints += 1;
        // A kept pass changes the state: the moves taken back before may work on it.
        if !self.pending.is_empty() {
            self.tabu.clear();
        }
        self.no_gain.clear();
        self.swapped.extend(self.swapped_pending.drain(..));
        for i in self.pending.drain(..) {
            self.moves[i].kept += 1;
            self.since_best.push(i);
        }
        self.ckpt_area = self.area;
        self.ckpt_moved = self.moved.clone();
        Ok(())
    }

    fn restore(&mut self, live: &Live) -> Result<(), Diagnostic> {
        let Some(m) = self.journal.take() else {
            return Ok(());
        };
        if armed(EngineFault::SkipRestore) {
            self.pending.clear();
            self.swapped_pending.clear();
            let (t, h, pl) = (&mut self.timing, &mut self.hier, &mut self.placer);
            self.an.release(self.db, m, &mut held(t, h, pl))?;
            return Ok(());
        }
        let _u = live.phase("undo");
        let (t, h, pl) = (&mut self.timing, &mut self.hier, &mut self.placer);
        self.an
            .back_to(self.db, m, &mut held(t, h, pl))
            .map_err(|e| {
                Diagnostic::new(
                    BACK_FAILED,
                    format!("going back to the last checkpoint failed: {}", e.message),
                )
            })?;
        self.restores += 1;
        self.swapped_pending.clear();
        self.tabu.extend(self.no_gain.drain(..));
        for i in self.pending.drain(..) {
            self.moves[i].undone += 1;
        }
        self.area = self.ckpt_area;
        self.moved = self.ckpt_moved.clone();
        Ok(())
    }

    fn checkpoint(&mut self) -> Result<(), Diagnostic> {
        self.accept()?;
        self.open();
        Ok(())
    }

    /// The stop rule before a pass: whether the phase stops, with its note; otherwise the pass
    /// is counted.
    fn out_of_work(&mut self, ph: Phase, c: &mut Phased) -> bool {
        let Some(why) = stop_before(c.passes, c.idle, self.cfg.stop) else {
            c.passes += 1;
            c.idle += 1;
            return false;
        };
        let phase = match ph {
            Phase::LastGasp => "the last gasp",
            Phase::Legacy | Phase::CritVtSwap => "the main phase",
        };
        let best = format!(
            "worst slack {} ps, total negative slack {} ps, total below the margin {} ps",
            c.best
                .0
                .map_or_else(|| "none".to_owned(), |w| ps(TNS_SCALE.to_f64(w))),
            ps(TNS_SCALE.to_f64(c.best.1)),
            ps(TNS_SCALE.to_f64(c.best.2))
        );
        self.env.emit(match why {
            Stop::Budget => Diagnostic::new(
                PASS_BUDGET_STOP,
                format!(
                    "{phase} stopped at its most passes, {}; best: {best}",
                    c.passes
                ),
            ),
            _ => Diagnostic::new(
                PATIENCE_STOP,
                format!(
                    "{phase} stopped after pass {}: {} passes in a row gave no better state; \
                     best: {best}",
                    c.passes, c.idle
                ),
            ),
        });
        c.stopped = Some(why);
        true
    }

    /// A checkpoint of the phase: the best state moves up when this one is better, and the
    /// count of passes without progress starts again. In the main phase the mark of the best
    /// state moves with it; the journal of the endpoint, opened at this checkpoint with nothing in it yet, is
    /// opened again inside the new mark.
    fn progress(&mut self, c: &mut Phased) -> Result<(), Diagnostic> {
        let now = self.best_now()?;
        if exact_max(now.0) > exact_max(c.top) {
            c.top = now.0;
        }
        if improves(now, c.best, c.top, self.band) {
            c.best = now;
            c.idle = 0;
            if c.best_mark.is_none() {
                return Ok(());
            }
            let reopen = match self.journal.take() {
                Some(m) => {
                    let (t, h, pl) = (&mut self.timing, &mut self.hier, &mut self.placer);
                    self.an.release(self.db, m, &mut held(t, h, pl))?;
                    true
                }
                None => false,
            };
            self.mark_best(c)?;
            if reopen {
                self.open();
            }
        }
        Ok(())
    }

    /// Takes the mark of the best state at the state now, when no journal is open: the mark
    /// before it is released, and the counts the best state restores are kept.
    fn mark_best(&mut self, c: &mut Phased) -> Result<(), Diagnostic> {
        let (t, h, pl) = (&mut self.timing, &mut self.hier, &mut self.placer);
        if let Some(m) = c.best_mark.take() {
            self.an.release(self.db, m, &mut held(t, h, pl))?;
        }
        let (t, h, pl) = (&mut self.timing, &mut self.hier, &mut self.placer);
        c.best_mark = Some(self.an.mark(self.db, &mut held(t, h, pl)));
        c.best_pass = c.passes;
        c.best_area = self.area;
        c.best_moved.clone_from(&self.moved);
        c.best_swapped.clone_from(&self.swapped);
        self.since_best.clear();
        Ok(())
    }

    /// Ends a phase on its best state: when the state now is not as good, the journal goes
    /// back to the mark of the best state (`OPT0143`), else the mark is released. No journal of
    /// an endpoint is open.
    fn end_on_best(&mut self, ph: Phase, c: &mut Phased, live: &Live) -> Result<(), Diagnostic> {
        let Some(m) = c.best_mark.take() else {
            return Ok(());
        };
        let now = self.best_now()?;
        let (t, h, pl) = (&mut self.timing, &mut self.hier, &mut self.placer);
        // The state now is kept when it is the best or improves on it (the best state is read
        // at checkpoints only). `engine.skip_restore` goes back to no mark, this one included.
        if now == c.best
            || improves(now, c.best, c.top, self.band)
            || armed(EngineFault::EndOnLast)
            || armed(EngineFault::SkipRestore)
        {
            return self.an.release(self.db, m, &mut held(t, h, pl));
        }
        let _u = live.phase("undo");
        self.an
            .back_to(self.db, m, &mut held(t, h, pl))
            .map_err(|e| {
                Diagnostic::new(
                    BACK_FAILED,
                    format!("going back to the best state failed: {}", e.message),
                )
            })?;
        self.restores += 1;
        self.tabu.clear();
        self.no_gain.clear();
        let taken = self.since_best.len();
        for i in self.since_best.drain(..) {
            self.moves[i].kept -= 1;
            self.moves[i].undone += 1;
        }
        self.area = c.best_area;
        self.ckpt_area = c.best_area;
        self.moved.clone_from(&c.best_moved);
        self.ckpt_moved.clone_from(&c.best_moved);
        self.swapped.clone_from(&c.best_swapped);
        let phase = match ph {
            Phase::LastGasp => "the last gasp",
            Phase::Legacy | Phase::CritVtSwap => "the main phase",
        };
        let fmt = |b: Best| {
            format!(
                "worst slack {} ps, total negative slack {} ps, total below the margin {} ps",
                b.0.map_or_else(|| "none".to_owned(), |w| ps(TNS_SCALE.to_f64(w))),
                ps(TNS_SCALE.to_f64(b.1)),
                ps(TNS_SCALE.to_f64(b.2))
            )
        };
        self.env.emit(Diagnostic::new(
            BACK_TO_BEST,
            format!(
                "{phase} ends on its best state of pass {} of {}: {taken} kept passes taken \
                 back; best: {}; last: {}",
                c.best_pass,
                c.passes,
                fmt(c.best),
                fmt(now)
            ),
        ));
        Ok(())
    }

    fn phase(&mut self, ph: Phase, c: &mut Phased, live: &Live) -> Result<Stop, Fail> {
        let one = |d: Diagnostic| vec![d];
        let ends = self.violating().map_err(one)?;
        if ends.is_empty() {
            return Ok(Stop::Clean);
        }
        if ph == Phase::LastGasp {
            let (_, (_, tns)) = self.figures_now().map_err(one)?;
            if tns >= 0 {
                return Ok(Stop::Clean);
            }
            c.prev_tns = tns;
        }
        let first_worst = self.figures_now().map_err(one)?.1.0;
        let mut gasp_prev_worst = first_worst;
        let mut stop = Stop::Done;
        // The main phase keeps a mark at its best state. The last gasp keeps no pass that lowers
        // the worst slack or the total, so it ends on its best state without one.
        if ph == Phase::Legacy {
            self.mark_best(c).map_err(one)?;
        }
        for (key, hint) in ends {
            let mut st = self.begin_endpoint(key, hint, c).map_err(one)?;
            match ph {
                Phase::Legacy => self.repair_endpoint(&mut st, c, live)?,
                Phase::LastGasp => {
                    self.gasp_endpoint(&mut st, c, &mut gasp_prev_worst, live)?;
                }
                Phase::CritVtSwap => {}
            }
            if ph == Phase::Legacy && c.stopped.is_none() {
                self.revisit(c, live)?;
            }
            if let Some(why) = c.stopped {
                stop = why;
                break;
            }
        }
        self.end_on_best(ph, c, live).map_err(one)?;
        if c.stuck > 0 {
            self.env.emit(Diagnostic::new(
                ENDPOINT_STUCK,
                format!(
                    "{} endpoints were left after {} passes that did not improve, the first is \
                     endpoint {}",
                    c.stuck,
                    u64::from(self.cfg.stuck_passes) + 1,
                    c.first_stuck.unwrap_or(0)
                ),
            ));
        }
        if c.revisits > 0 {
            self.env.emit(Diagnostic::new(
                REVISITS,
                format!(
                    "the main phase went back to a worst endpoint it had left stuck {} times, \
                     after its slack moved by more than the band of {:.3} ps; {} of them raised \
                     the worst slack",
                    c.revisits,
                    TNS_SCALE.to_f64(self.band),
                    c.revisit_gains
                ),
            ));
        }
        self.note_retries(c);
        // The endpoints were counted when they were left; a later walk of the endpoint that
        // follows the worst may have brought the worst slack to the margin since.
        let worst = self.figures_now().map_err(one)?.0.wns;
        if c.above_window > 0 && exact_max(worst) < self.margin {
            self.env.emit(Diagnostic::new(
                ABOVE_WINDOW,
                format!(
                    "{} left {} endpoints below the margin as they are: their slack is more \
                     than the window of {:.3} ps above the worst slack, {} ps at the end of the \
                     phase",
                    match ph {
                        Phase::LastGasp => "the last gasp",
                        Phase::Legacy | Phase::CritVtSwap => "the main phase",
                    },
                    c.above_window,
                    TNS_SCALE.to_f64(self.window),
                    worst.map_or_else(|| "none".to_owned(), |w| ps(TNS_SCALE.to_f64(w))),
                ),
            ));
        }
        if c.no_move > 0 {
            self.env.emit(Diagnostic::new(
                ENDPOINT_NO_MOVE,
                format!(
                    "{} endpoints have no move at any driver of their worst path, the first is \
                     endpoint {}",
                    c.no_move,
                    c.first_no_move.unwrap_or(0)
                ),
            ));
        }
        if self.violating().map_err(one)?.is_empty() {
            stop = Stop::Clean;
        }
        c.stop = stop;
        Ok(stop)
    }

    /// The slack the endpoint is repaired to ([`goal_of`]), from the worst slack of its
    /// checkpoint, not that of a pass that is not kept. A kept pass may lower the worst slack
    /// within the band of the judgement, and the goal with it.
    fn goal(&self, st: &Endpoint) -> i64 {
        goal_of(st.follows, self.margin, st.prev_worst, self.window)
    }

    /// The endpoint finished at the end of a pass: accepted at pass 1, else restored.
    fn finish_endpoint(&mut self, st: &Endpoint, live: &Live) -> Result<(), Diagnostic> {
        if st.pass == 1 {
            self.accept()
        } else {
            self.restore(live)
        }
    }

    fn repair_endpoint(
        &mut self,
        st: &mut Endpoint,
        c: &mut Phased,
        live: &Live,
    ) -> Result<(), Fail> {
        let one = |d: Diagnostic| vec![d];
        while st.pass <= MAX_PASSES {
            // An endpoint at its goal (the margin, or the top of the window of the worst slack)
            // costs no pass.
            if st.end_slack >= self.goal(st) {
                if st.end_slack < self.margin {
                    c.above_window += 1;
                }
                self.finish_endpoint(st, live).map_err(one)?;
                break;
            }
            if self.out_of_work(Phase::Legacy, c) {
                self.restore(live).map_err(one)?;
                break;
            }
            let before = self.figures_now().map_err(one)?.0;
            let end_before = st.end_slack;
            let made = self.pass(st, LEGACY, live)?;
            let Some(made) = made else {
                // A new start that finds every move on the tabu list has nothing else to try:
                // the endpoint is left stuck, as it is with no retries, and not counted as
                // one with no move.
                if st.retries > 0 && !armed(EngineFault::RetryEndsNoMove) {
                    self.row(Phase::Legacy, st, Verdict::NoMove, (before, before), None);
                    self.restore(live).map_err(one)?;
                    self.leave_stuck(st, c).map_err(one)?;
                    break;
                }
                c.no_move += 1;
                c.first_no_move.get_or_insert(st.index);
                self.row(Phase::Legacy, st, Verdict::NoMove, (before, before), None);
                self.finish_endpoint(st, live).map_err(one)?;
                break;
            };
            self.refresh(st).map_err(one)?;
            let after = self.figures_now().map_err(one)?.0;
            let ok = better(
                Judged {
                    end: st.end_slack,
                    worst: st.worst,
                    tns: after.tns,
                },
                Judged {
                    end: st.prev_end,
                    worst: st.prev_worst,
                    tns: st.prev_tns,
                },
                c.top,
                self.band,
            );
            // The pass against the state it started from, by the rule of the judgement: a
            // pass that is not better than that marks its move for the tabu list.
            let own = better(
                Judged {
                    end: st.end_slack,
                    worst: st.worst,
                    tns: after.tns,
                },
                Judged {
                    end: end_before,
                    worst: before.wns,
                    tns: before.tns,
                },
                c.top,
                self.band,
            );
            if !own && !armed(EngineFault::NoTabu) {
                self.no_gain.push((made.kind.name(), made.driver));
            }
            self.row(
                Phase::Legacy,
                st,
                if ok { Verdict::Better } else { Verdict::Worse },
                (before, after),
                Some(&made),
            );
            if ok {
                st.prev_end = st.end_slack;
                st.prev_worst = st.worst;
                st.prev_tns = after.tns;
                st.decreasing = 0;
                c.retry_gains += u32::from(std::mem::take(&mut st.retries) > 0);
                self.checkpoint().map_err(one)?;
                self.progress(c).map_err(one)?;
            } else {
                st.decreasing += 1;
                if st.decreasing > self.cfg.stuck_passes {
                    let listed = !self.no_gain.is_empty();
                    self.restore(live).map_err(one)?;
                    if self.retry(st, c, listed).map_err(one)? {
                        continue;
                    }
                    self.leave_stuck(st, c).map_err(one)?;
                    break;
                }
            }
            self.follow_worst(st, st.follows).map_err(one)?;
            st.pass += 1;
        }
        if self.journal.is_some() {
            if st.decreasing > 0 {
                self.restore(live).map_err(one)?;
            } else {
                self.accept().map_err(one)?;
            }
        }
        Ok(())
    }

    /// Counts an endpoint left stuck, after the restore, and parks it or ends the phase for the
    /// stall step when it follows the worst endpoint ([`Search::leave_worst`]).
    fn leave_stuck(&mut self, st: &mut Endpoint, c: &mut Phased) -> Result<(), Diagnostic> {
        c.stuck += 1;
        c.first_stuck.get_or_insert(st.index);
        if st.follows {
            self.leave_worst(st, c)?;
        }
        Ok(())
    }

    /// Starts again at a worst endpoint that would be left stuck, after the restore; false
    /// when it is left. The restore puts the moves of the passes that were not better than
    /// their own start on the tabu list (`listed`: at least one). With one on it, the same
    /// endpoint from the same checkpoint makes other moves, so the endpoint is not left yet:
    /// the passes are judged against the checkpoint and are not taken back one by one, so one
    /// move that slows the path keeps every pass after it below the checkpoint, whatever
    /// those passes gain. A search that ends here for the stall step is not started again:
    /// the rebuffer is the stronger move and the next search starts at this endpoint anyway.
    fn retry(
        &mut self,
        st: &mut Endpoint,
        c: &mut Phased,
        listed: bool,
    ) -> Result<bool, Diagnostic> {
        if !st.follows
            || !listed
            || st.retries >= self.cfg.retries
            || armed(EngineFault::NoRetry)
            || self.ends_for_stall()?
        {
            return Ok(false);
        }
        st.retries += 1;
        c.retries += 1;
        st.decreasing = 0;
        self.follow_worst(st, true)?;
        self.refresh(st)?;
        self.open();
        st.pass += 1;
        Ok(true)
    }

    /// The note of the retries of a phase (`OPT0231`).
    fn note_retries(&mut self, c: &Phased) {
        if c.retries > 0 {
            self.env.emit(Diagnostic::new(
                RETRIES,
                format!(
                    "the main phase started again {} times at a worst endpoint after {} passes \
                     that did not improve, with the moves it took back left out; {} of them \
                     were followed by a kept pass",
                    c.retries,
                    u64::from(self.cfg.stuck_passes) + 1,
                    c.retry_gains
                ),
            ));
        }
    }

    /// Whether the main phase ends for the stall step when it leaves the worst endpoint stuck
    /// now: rounds are left and the worst slack is below 0.
    fn ends_for_stall(&mut self) -> Result<bool, Diagnostic> {
        Ok(self.cfg.stall == Stall::Exit
            && !armed(EngineFault::NoStallRebuffer)
            && exact_max(self.figures_now()?.0.wns) < 0)
    }

    /// A worst endpoint left stuck is parked: the main phase goes back to it once its slack
    /// has moved by more than the band since now ([`Search::revisit`]).
    fn leave_worst(&mut self, st: &mut Endpoint, c: &mut Phased) -> Result<(), Diagnostic> {
        // The stall step rebuffers the roots below slack 0: with the worst slack between 0 and
        // the margin it would plan nothing, so the endpoint is parked instead.
        let fig = self.figures_now()?.0;
        if self.ends_for_stall()? {
            self.stalled = Some((c.passes, fig.violating));
            c.stopped = Some(Stop::Done);
            return Ok(());
        }
        if self.cfg.stall == Stall::Placed && !self.stall_noted {
            self.stall_noted = true;
            self.env.emit(Diagnostic::new(
                STALL_PLACED,
                format!(
                    "the main phase left the worst endpoint stuck at pass {}, but this step \
                     places the cells it changes, so it does not rebuffer there: the rebuffer \
                     places its buffers off the sites",
                    c.passes
                ),
            ));
        }
        if self.cfg.stall == Stall::Trial && !self.stall_noted {
            self.stall_noted = true;
            self.env.emit(Diagnostic::new(
                STALL_TRIAL,
                format!(
                    "the main phase left the worst endpoint stuck at pass {}, but this step \
                     reads a trial placement, so it does not rebuffer there: the rebuffer reads \
                     the committed placement only",
                    c.passes
                ),
            ));
        }
        self.refresh(st)?;
        c.parked = Some(Parked {
            key: st.key,
            hint: st.hint,
            slack: st.end_slack,
        });
        Ok(())
    }

    /// Goes back to the parked worst endpoint when it is due: its slack moved by more than the
    /// band since it was left, so the edits at the other endpoints changed its neighbourhood,
    /// and the phase has revisits left. The revisit follows the worst endpoint of the design,
    /// as the first endpoint of the phase does, and parks again when it is left stuck.
    fn revisit(&mut self, c: &mut Phased, live: &Live) -> Result<(), Fail> {
        let one = |d: Diagnostic| vec![d];
        while let Some(p) = c.parked {
            if c.revisits >= self.cfg.revisits || armed(EngineFault::NoRevisit) {
                return Ok(());
            }
            let now = self.slack_of(p.key, p.hint).map_err(one)?;
            match revisit_due(now, p.slack, self.band, self.margin) {
                Due::Repaired => {
                    c.parked = None;
                    return Ok(());
                }
                Due::Wait => return Ok(()),
                Due::Now => {}
            }
            c.parked = None;
            c.revisits += 1;
            let before = self.figures_now().map_err(one)?.0.wns;
            let mut st = self.begin_endpoint(p.key, p.hint, c).map_err(one)?;
            st.follows = true;
            self.repair_endpoint(&mut st, c, live)?;
            if exact_max(self.figures_now().map_err(one)?.0.wns) > exact_max(before) {
                c.revisit_gains += 1;
            }
            if c.stopped.is_some() {
                return Ok(());
            }
        }
        Ok(())
    }

    /// The slack of the endpoint with the pin key `key` in fixed point, `i64::MAX` when it is
    /// not timed.
    fn slack_of(&mut self, key: u32, hint: usize) -> Result<i64, Diagnostic> {
        with_ready(
            &mut self.timing,
            self.db,
            self.overlay.as_ref(),
            self.env,
            self.cfg.rules,
            |tr| {
                Ok(resolve(tr, key, hint)
                    .and_then(|e| tr.endpoint_slack(e, El::Late))
                    .and_then(|s| TNS_SCALE.to_fixed(s))
                    .unwrap_or(i64::MAX))
            },
        )
    }

    /// An endpoint that follows the worst takes the worst endpoint of the design when that is
    /// another.
    fn follow_worst(&mut self, st: &mut Endpoint, first: bool) -> Result<(), Diagnostic> {
        if !first {
            return Ok(());
        }
        if let Some((k, ei)) = self.worst_endpoint()?
            && k != st.key
        {
            st.key = k;
            st.hint = ei;
            st.end_slack = st.worst.unwrap_or(i64::MAX);
        }
        Ok(())
    }

    fn gasp_endpoint(
        &mut self,
        st: &mut Endpoint,
        c: &mut Phased,
        prev_worst: &mut Option<i64>,
        live: &Live,
    ) -> Result<(), Fail> {
        let one = |d: Diagnostic| vec![d];
        while st.pass <= LAST_GASP_PASSES {
            if st.end_slack >= self.goal(st) {
                if st.end_slack < self.margin {
                    c.above_window += 1;
                }
                self.accept().map_err(one)?;
                break;
            }
            if self.out_of_work(Phase::LastGasp, c) {
                self.accept().map_err(one)?;
                break;
            }
            let before = self.figures_now().map_err(one)?.0;
            let Some(made) = self.pass(st, LAST_GASP, live)? else {
                self.row(Phase::LastGasp, st, Verdict::NoMove, (before, before), None);
                self.finish_endpoint(st, live).map_err(one)?;
                break;
            };
            self.refresh(st).map_err(one)?;
            let after = self.figures_now().map_err(one)?.0;
            let ok = last_gasp_better(after.wns, after.tns, *prev_worst, c.prev_tns);
            self.row(
                Phase::LastGasp,
                st,
                if ok {
                    Verdict::Better
                } else {
                    Verdict::Restored
                },
                (before, after),
                Some(&made),
            );
            if !ok {
                if !armed(EngineFault::NoTabu) {
                    self.no_gain.push((made.kind.name(), made.driver));
                }
                self.restore(live).map_err(one)?;
                break;
            }
            *prev_worst = after.wns;
            c.prev_tns = after.tns;
            st.prev_worst = after.wns;
            if st.end_slack >= self.goal(st) {
                if st.end_slack < self.margin {
                    c.above_window += 1;
                }
                self.accept().map_err(one)?;
                self.progress(c).map_err(one)?;
                break;
            }
            self.checkpoint().map_err(one)?;
            self.progress(c).map_err(one)?;
            if st.follows
                && let Some((k, ei)) = self.worst_endpoint().map_err(one)?
            {
                st.key = k;
                st.hint = ei;
            }
            st.pass += 1;
        }
        self.accept().map_err(one)?;
        Ok(())
    }

    /// The critical Vt swap, once after the last gasp (`SetupCritVtSwapPolicy`): the cells in the
    /// fan-in cones of the worst endpoints that have a faster Vt class are swapped in one batch,
    /// each kept when its larger input pins fit the capacitance limits of the nets in front
    /// (counting the swaps before it). There is no check that the batch helps: it stays.
    fn crit_vt_swap(&mut self, live: &Live) -> Result<(), Fail> {
        let one = |d: Diagnostic| vec![d];
        if self.vt.classes() < 2 {
            return Ok(());
        }
        let mut ends = self.violating().map_err(one)?;
        ends.truncate(crit::ENDPOINTS);
        if ends.is_empty() {
            return Ok(());
        }
        let before = self.figures_now().map_err(one)?.0;
        let Some((edits, marks)) = self.crit_edits(&ends, live)? else {
            return Ok(());
        };
        if edits.is_empty() {
            return Ok(());
        }
        let n = edits.len() as u64;
        self.open();
        let Some(made) = self.make(&edits, MoveKind::VtSwap, InstId::new(0), &marks, live)? else {
            self.restore(live).map_err(one)?;
            return Ok(());
        };
        if let Some(i) = self.pending.last().copied() {
            self.moves[i].tried += n - 1;
        }
        let after = self.figures_now().map_err(one)?.0;
        self.accept().map_err(one)?;
        self.rows.push(PassRow {
            phase: Phase::CritVtSwap,
            endpoint: 0,
            pass: 1,
            mv: Some(MoveKind::VtSwap.name()),
            verdict: Verdict::Better,
            before,
            after,
            area_fp: self.area,
            up_down: (u32::from(made.up), u32::from(made.down)),
        });
        Ok(())
    }

    /// The swaps of the critical Vt swap: the cones of the endpoints `ends` walked on the timer,
    /// and the cells that fit, in the order found, with the marked objects of the command.
    fn crit_edits(
        &mut self,
        ends: &[(u32, usize)],
        live: &Live,
    ) -> Result<Option<(Vec<Edit>, DontTouch)>, Fail> {
        let one = |d: Diagnostic| vec![d];
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Ok(None);
        };
        let marks;
        let blocked;
        let edits: Vec<Edit>;
        {
            let _p = live.phase("paths");
            let committed = DesignPlacement::of(self.db.id(), &snap);
            let at: &dyn PlacementView = match &self.overlay {
                Some(o) => o,
                None => &committed,
            };
            let (view, notes) = self
                .timing
                .placed(self.db, at, self.cfg.rules, &self.env.job)
                .map_err(one)?;
            for n in notes {
                self.env.emit(n);
            }
            let guard = view.timer().timing_ready(Scenario(0)).map_err(one)?;
            let tr = guard.ready();
            marks = self.hier.marks(|| tr.timer().dont_touch());
            let mut probe = crate::guard::Guard::new(design, &marks);
            let basis =
                Basis::new(tr, design, libs, at, self.cfg.rules.fanout_fallback).map_err(one)?;
            let rd = basis.reader();
            let calc = basis.model().map_err(one)?;
            let margin_ps = self.cfg.margin_ps();
            let mut cone = TimerCone {
                tr,
                rd: &rd,
                design,
                libs,
                calc: &calc,
                vt: &self.vt,
                sizes: self.cfg.sizes,
                probe: &mut probe,
                best: BTreeMap::new(),
            };
            let mut found = crit::Found::default();
            for &(key, hint) in ends {
                let Some(ei) = resolve(&tr, key, hint) else {
                    continue;
                };
                let Some(e) = tr.timer().endpoints().get(ei) else {
                    continue;
                };
                crit::walk(&mut found, &mut cone, e.vertex.0, margin_ps);
            }
            let best = std::mem::take(&mut cone.best);
            edits = fit_swaps(&found.insts, &best, &rd, &calc, &tr).map_err(one)?;
            blocked = probe.finish();
        }
        self.hier.blocked.merge(blocked);
        Ok(Some((edits, marks)))
    }

    fn row(
        &mut self,
        phase: Phase,
        st: &Endpoint,
        verdict: Verdict,
        (before, after): (Fig, Fig),
        made: Option<&Made>,
    ) {
        self.rows.push(PassRow {
            phase,
            endpoint: st.index,
            pass: st.pass,
            mv: made.map(|m| m.kind.name()),
            verdict,
            before,
            after,
            area_fp: self.area,
            up_down: made.map_or((0, 0), |m| (u32::from(m.up), u32::from(m.down))),
        });
    }

    fn move_index(&mut self, name: &'static str) -> usize {
        if let Some(i) = self.moves.iter().position(|m| m.name == name) {
            return i;
        }
        self.moves.push(MoveCount {
            name,
            tried: 0,
            kept: 0,
            undone: 0,
        });
        self.moves.len() - 1
    }

    /// One pass at the endpoint: the worst path, its drivers ranked by load delay plus wire
    /// delay, the moves in sequence order at each until one edit is made; then the edit, the
    /// placement and the sync.
    /// `None` when no driver has a move.
    #[allow(clippy::too_many_lines, reason = "the steps of one pass in order")]
    fn pass(&mut self, st: &Endpoint, seq: &[MoveKind], live: &Live) -> Result<Option<Made>, Fail> {
        let one = |d: Diagnostic| vec![d];
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Err(one(Diagnostic::new(
                sc_timing::codes::NO_LIBRARY,
                "the design has no library set",
            )));
        };
        let chosen: Option<(Edit, MoveKind, InstId)>;
        let marks;
        let blocked;
        let mut left = LeftOut::default();
        {
            let _p = live.phase("paths");
            let committed = DesignPlacement::of(self.db.id(), &snap);
            let at: &dyn PlacementView = match &self.overlay {
                Some(o) => o,
                None => &committed,
            };
            let (view, notes) = self
                .timing
                .placed(self.db, at, self.cfg.rules, &self.env.job)
                .map_err(one)?;
            for n in notes {
                self.env.emit(n);
            }
            let guard = view.timer().timing_ready(Scenario(0)).map_err(one)?;
            let tr = guard.ready();
            marks = self.hier.marks(|| tr.timer().dont_touch());
            let mut probe = crate::guard::Guard::new(design, &marks);
            let mut pick: Option<(Edit, MoveKind, InstId)> = None;
            let hier = self.hier.get(snap.epoch, design, libs).map_err(one)?;
            let ei = resolve(&tr, st.key, st.hint);
            let path = match ei {
                Some(e) => tr.worst_path(e, El::Late).map_err(one)?,
                None => None,
            };
            if let Some(path) = path {
                let pv = pins(&path);
                let pe = edges(&path);
                if pv.len() > 1 {
                    let basis = Basis::new(tr, design, libs, at, self.cfg.rules.fanout_fallback)
                        .map_err(one)?;
                    let rd = basis.reader();
                    let calc = basis.model().map_err(one)?;
                    let (bufs, _) = buffer_set(tr.timer(), libs, &self.pruned);
                    let pts: Vec<&sc_timing::path::PathPoint> = path
                        .points
                        .iter()
                        .filter(|p| p.kind == PointKind::Pin)
                        .collect();
                    let rf = |i: usize| Rf::ALL[pe[i].min(1)];
                    // The delay each driver causes: the delay of its arc less the intrinsic
                    // delay of the arc (the load delay of the published rank), plus the delay
                    // of the wire to the sink of the path, which the same net causes.
                    let no_wire = armed(EngineFault::RankNoWire);
                    let mut ranked: Vec<(f64, super::read::Req)> = rd
                        .requests(&pv)
                        .into_iter()
                        .map(|rq| {
                            let cp = |i: usize| tr.vertex_cell_pin(pv[i]);
                            let intrinsic = match (cp(rq.input), cp(rq.output)) {
                                (Some((_, from)), Some((cell, to))) => calc
                                    .intrinsic_arc_ps(cell, from, to, rf(rq.input), rf(rq.output))
                                    .unwrap_or(0.0),
                                _ => 0.0,
                            };
                            let load = pts[rq.output].incr - intrinsic;
                            let rank = if no_wire {
                                load
                            } else {
                                load + pts[rq.sink].incr
                            };
                            (rank, rq)
                        })
                        .collect();
                    ranked.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.output.cmp(&a.1.output)));
                    if !self.rebuf_made {
                        let (b2, w2) = buffer_set(tr.timer(), libs, &self.pruned);
                        let g = sc_timing::drc::GenericLimits {
                            cap: None,
                            fanout: None,
                            transition: None,
                        };
                        let cells = crate::buffers::cells_of(&basis.drc, &g, &b2, &w2, None);
                        self.rebuf =
                            super::rebuf::Sizes::new(&calc, &b2, &cells, self.tgt).map_err(one)?;
                        self.rebuf_made = true;
                    }
                    let menv = MoveEnv {
                        rd: &rd,
                        calc: &calc,
                        sizes: self.cfg.sizes,
                        bufs: &bufs,
                        tgt: self.tgt,
                        swapped: &self.swapped,
                        swapped_pending: &self.swapped_pending,
                        blocked: &self.blocked,
                        design,
                        libs,
                        vt: &self.vt,
                        rebuf: self.rebuf.as_ref(),
                        hier: Some(&hier),
                        margin_ps: self.cfg.margin_ps(),
                        faults: super::moves::MoveFaults {
                            bidir_moves: armed(EngineFault::BidirMoves),
                            bidir_clone: armed(EngineFault::BidirClone),
                            bidir_split: armed(EngineFault::BidirSplit),
                            through_clone: armed(EngineFault::ThroughClone),
                        },
                        whole: &self.whole,
                        block_stops: &self.block_stops,
                        guard: self.cfg.remove_guard,
                    };
                    'drivers: for (k, (_, rq)) in ranked.iter().enumerate() {
                        let id = u32::try_from(k).unwrap_or(u32::MAX);
                        let (stage, extra) = match rd.stage(id, &path, &pv, &pe, *rq) {
                            Read::Left(Class::Clock) => {
                                left.clock += 1;
                                continue;
                            }
                            Read::Left(Class::Fixed) => {
                                left.fixed += 1;
                                continue;
                            }
                            Read::Left(Class::Data | Class::Port) | Read::Shape => {
                                left.shape += 1;
                                continue;
                            }
                            Read::Stage(b) => *b,
                        };
                        let t = Target {
                            stage: &stage,
                            extra: &extra,
                            in_rf: rf(rq.input),
                            out_rf: rf(rq.output),
                        };
                        let rev: Vec<MoveKind> = seq.iter().rev().copied().collect();
                        let order: &[MoveKind] = if armed(EngineFault::ReverseMoves) {
                            &rev
                        } else {
                            seq
                        };
                        for &kind in order {
                            if self.tabu.contains(&(kind.name(), t.stage.inst)) {
                                continue;
                            }
                            let Some(edit) = generate(kind, &menv, &t).map_err(one)? else {
                                continue;
                            };
                            if free(&mut probe, &edit) {
                                pick = Some((edit, kind, t.stage.inst));
                                break 'drivers;
                            }
                        }
                    }
                }
            }
            self.hier.keep(hier, snap.epoch);
            blocked = probe.finish();
            chosen = pick;
        }
        self.left.clock += left.clock;
        self.left.fixed += left.fixed;
        self.left.shape += left.shape;
        self.hier.blocked.merge(blocked);
        let Some((edit, kind, driver)) = chosen else {
            return Ok(None);
        };
        self.make(&[edit], kind, driver, &marks, live)
    }

    /// Makes `edits` in one transaction, places the changed cells and syncs the timer; `None`
    /// when the guard leaves one out.
    fn make(
        &mut self,
        edits: &[Edit],
        kind: MoveKind,
        driver: InstId,
        marks: &DontTouch,
        live: &Live,
    ) -> Result<Option<Made>, Fail> {
        let one = |d: Diagnostic| vec![d];
        let snap = self.db.snapshot();
        let design = &snap.design;
        let Some(libs) = design.libs.as_deref() else {
            return Ok(None);
        };
        let edit_phase = live.phase("edit");
        let hier = self.hier.get(snap.epoch, design, libs).map_err(one)?;
        let work = hier.index().work();
        self.hier.record(
            self.env,
            self.cfg.label,
            u32::try_from(self.rows.len()).unwrap_or(u32::MAX),
            work,
        );
        let modules = modules_of(edits);
        let names = if modules.is_empty() {
            Names::none()
        } else {
            Names::scan(design, &modules)
        };
        let mut cx = ApplyCx {
            libs,
            names,
            guard: crate::guard::Guard::new(design, marks),
            marks,
            hier: &hier,
            origin: InstOrigin::Repair,
            place: self.overlay.is_none(),
            check: self.cfg.check,
            remove_guard: self.cfg.remove_guard,
        };
        let mut txn = self.db.begin();
        let applied = match apply(&mut txn, &mut cx, edits) {
            Ok(a) => a,
            Err(e) => {
                drop(txn);
                return Err(one(e));
            }
        };
        let crate::engine::apply::ApplyCx { guard, .. } = cx;
        if let Some(o) = self.overlay.as_mut() {
            for &(inst, at) in &applied.buffers {
                o.place(inst, at, craft_core::geom::Orient::N);
            }
        }
        let delta = HierDelta::of(design, txn.design(), txn.ops());
        let change = txn.commit(self.cfg.label);
        self.hier.commit = Some((snap.epoch, change.epoch, delta));
        let blocked = guard.finish();
        self.hier.keep(hier, snap.epoch);
        self.hier.blocked.merge(blocked);
        drop(edit_phase);
        if !applied.left_out.is_empty() {
            return Ok(None);
        }
        let buffers: Vec<InstId> = applied.buffers.iter().map(|b| b.0).collect();
        let resized: Vec<InstId> = applied.resizes.iter().map(|r| r.inst).collect();
        for r in &applied.resizes {
            self.masters0.entry(r.inst).or_insert(r.from);
        }
        self.inserted.extend(buffers.iter().copied());
        let um2 = |c: LibCellId| libs.master(c).area_um2.unwrap_or(0.0);
        let fp = |a: f64| super::pass::fixed_sites(a, self.cfg.site_um2);
        let (mut up, mut down) = (false, false);
        for r in &applied.resizes {
            self.area += fp(um2(r.to) - um2(r.from));
            if um2(r.to) > um2(r.from) {
                up = true;
            } else {
                down = true;
            }
        }
        let now_design = self.db.snapshot().design;
        for &b in &buffers {
            if let MasterRef::LibCell(c) = *now_design.insts.master.get(b.raw()) {
                self.area += fp(um2(c));
            }
        }
        self.note_removed(design, libs, &applied.removed);
        for s in &applied.swaps {
            self.swapped_pending.push(s.inst);
        }
        let new: Vec<InstId> = applied.buffers.iter().map(|b| b.0).collect();
        block(&mut self.blocked, kind, driver, &new);
        let mi = self.move_index(kind.name());
        self.moves[mi].tried += 1;
        self.pending.push(mi);
        self.place_and_sync(&resized, &buffers, &applied.removed, live)
            .map_err(one)?;
        Ok(Some(Made {
            kind,
            driver,
            up,
            down,
        }))
    }

    /// Takes the area of the buffers a commit deleted off the area of the step, and notes the
    /// ones that were in the design (the others were inserted by the step and count by
    /// being gone).
    fn note_removed(
        &mut self,
        design: &craft_db::Design,
        libs: &craft_db::LibSet,
        removed: &[InstId],
    ) {
        for &r in removed {
            let MasterRef::LibCell(c) = *design.insts.master.get(r.raw()) else {
                continue;
            };
            let um2 = libs.master(c).area_um2.unwrap_or(0.0);
            self.area -= super::pass::fixed_sites(um2, self.cfg.site_um2);
            if !self.inserted.contains(&r) {
                self.removed.insert(r, um2);
            }
        }
    }

    /// Places the changed cells, before the judgement, and syncs the timer.
    fn place_and_sync(
        &mut self,
        resized: &[InstId],
        buffers: &[InstId],
        removed: &[InstId],
        live: &Live,
    ) -> Result<(), Diagnostic> {
        // The placement of the changed cells, before the judgement.
        if let Some(pl) = self.placer.as_deref_mut() {
            let _lg = live.phase("legalize");
            pl.take_out(removed);
            pl.add(self.db, buffers)?;
            let cells: Vec<InstId> = resized.iter().chain(buffers).copied().collect();
            let epoch0 = self.db.snapshot().epoch;
            let r = pl.place(
                self.db,
                self.env,
                &cells,
                &format!("{} place the cells of a pass", self.cfg.label),
            )?;
            if r.did {
                // A placement moves no pin: the hierarchy index goes on to its epoch.
                self.hier.advance(epoch0, self.db.snapshot().epoch);
            }
            for m in r.touched_moves() {
                self.moved.entry(m.inst).or_insert(m);
            }
        }
        let _sync = live.phase("sync");
        self.syncs += 1;
        with_ready(
            &mut self.timing,
            self.db,
            self.overlay.as_ref(),
            self.env,
            self.cfg.rules,
            |_| Ok(()),
        )?;
        self.timing.record(
            self.env,
            &format!("{}.sync", self.cfg.label),
            u32::try_from(self.rows.len()).unwrap_or(u32::MAX),
        );
        Ok(())
    }

    /// Ends the step on the state it has and reports it.
    ///
    /// # Errors
    /// The errors of the last read of the timer.
    fn finish(mut self) -> Result<Ended, Diagnostic> {
        self.accept()?;
        let whole = self.whole.lock().map_or(0, |w| w.len());
        if whole > 0 {
            self.env.emit(Diagnostic::new(
                crate::codes::SKIP_SHAPE,
                format!("{whole} nets with a terminal of no known direction get no buffers"),
            ));
        }
        if let Ok(b) = self.block_stops.lock()
            && !b.is_empty()
            && !armed(EngineFault::NoBlockNote)
        {
            let modules: BTreeSet<String> = b.values().cloned().collect();
            self.env
                .emit(super::cross::block_stop_note(b.len(), &modules));
        }
        let fig = with_ready(
            &mut self.timing,
            self.db,
            self.overlay.as_ref(),
            self.env,
            self.cfg.rules,
            |tr| {
                let (f, _) = tr.slack_figures(self.cfg.margin_ps())?;
                if self.cfg.margin_fs == 0 {
                    Ok(f)
                } else {
                    Ok(tr.slack_figures(0.0)?.0)
                }
            },
        )?;
        let changes = self.changes()?;
        let report = StepReport {
            rows: std::mem::take(&mut self.rows),
            moves: std::mem::take(&mut self.moves),
            stop: self.stop,
            syncs: self.syncs,
            restores: self.restores,
            checkpoints: self.checkpoints,
            start_fig: self.start_fig,
            end_fig: fig,
            area_fp: self.area,
            left: self.left,
            start_bins: self.start_bins,
            stalled: self.stalled,
            placer: self
                .placer
                .as_ref()
                .map_or(self.cfg.noted, |p| p.notes_after(self.cfg.noted)),
        };
        let Search {
            an,
            db,
            timing,
            hier,
            placer,
            overlay,
            ..
        } = self;
        an.give_back(db, timing);
        an.give_back(db, hier);
        if let Some(pl) = placer {
            an.discard(pl);
        }
        Ok((report, changes, overlay))
    }

    /// What the step changed, read from the design as it is.
    fn changes(&mut self) -> Result<Changes, Diagnostic> {
        let snap = self.db.snapshot();
        let d = &snap.design;
        let Some(libs) = d.libs.as_deref() else {
            return Ok(Changes::default());
        };
        let mut out = Changes {
            ledger: Ledger {
                masters0: self.masters0.clone(),
                inserted: self.inserted.clone(),
            },
            ..Changes::default()
        };
        out.tally(d, libs);
        for (&i, &a) in &self.removed {
            if !(i.raw() < d.insts.len() && d.insts.is_alive(i)) {
                out.area_delta_um2 -= a;
            }
        }
        if let Some(pl) = self.placer.as_ref() {
            out.dbu_per_um = Some(pl.dbu_per_um());
            out.wire = Some(pl.finish(self.db, self.env)?);
            let at = |i: InstId| craft_core::geom::Point {
                x: *d.insts.x.get(i.raw()),
                y: *d.insts.y.get(i.raw()),
            };
            for (&i, m) in &self.moved {
                if i.raw() >= d.insts.len() || !d.insts.is_alive(i) {
                    continue;
                }
                let mut m = m.clone();
                m.to = at(i);
                m.to_orient = *d.insts.orient.get(i.raw());
                if m.to != m.from || m.to_orient != m.from_orient {
                    out.moved.push(m);
                }
            }
        }
        Ok(out)
    }
}

/// The index of the endpoint with the pin key `key`: `hint` when it still has it, else a scan.
/// Notes the instances a move touched that the removal of a buffer must not take out
/// (`MoveCommitter::recordAcceptedResult`): the driver of a size-up, a swap, a buffer move and a
/// clone, the copy of a clone and the buffers of a split. Vt swaps and the others touch none.
pub fn block(blocked: &mut BTreeSet<InstId>, kind: MoveKind, driver: InstId, new: &[InstId]) {
    match kind {
        MoveKind::SizeUp | MoveKind::SwapPins | MoveKind::Buffer => {
            blocked.insert(driver);
        }
        MoveKind::Clone => {
            blocked.insert(driver);
            blocked.extend(new.iter().copied());
        }
        MoveKind::SplitLoad => blocked.extend(new.iter().copied()),
        _ => {}
    }
}

/// The endpoint whose slack rounds to the fixed-point worst slack `w`, ties by key: its key and
/// index. Slacks compare in fixed point, as the worst slack itself does.
/// The swaps of `insts` in the order given: a swap that no longer fits the capacitance limits of
/// the nets in front after the ones before it is left out.
fn fit_swaps(
    insts: &[InstId],
    best: &BTreeMap<InstId, Option<(LibCellId, LibCellId)>>,
    rd: &super::read::Reader<'_>,
    calc: &sc_timing::stage::StageCalc<'_>,
    tr: &TimingReady<'_>,
) -> Result<Vec<Edit>, Diagnostic> {
    let mut edits = Vec::new();
    let mut extra: BTreeMap<u32, f64> = BTreeMap::new();
    for &inst in insts {
        let Some(Some((from, to))) = best.get(&inst).copied() else {
            continue;
        };
        let sc = Scenario(0);
        let deltas: Vec<(u32, f64, f64, f64)> = rd
            .in_rooms(inst, calc)?
            .iter()
            .filter_map(|r| {
                let old = tr.pin_cap_ff(sc, from, r.lib_pin)?;
                let now = tr.pin_cap_ff(sc, to, r.lib_pin)?;
                Some((r.flat, now - old, r.load_ff, r.limit_ff))
            })
            .collect();
        let fits = deltas.iter().all(|&(f, d, load, limit)| {
            room_ok(d, load + extra.get(&f).copied().unwrap_or(0.0), limit)
        });
        if !fits {
            continue;
        }
        for &(f, d, _, _) in &deltas {
            if d > 0.0 {
                *extra.entry(f).or_insert(0.0) += d;
            }
        }
        edits.push(Edit::Resize(ResizePlan { inst, from, to }));
    }
    Ok(edits)
}

/// The timer graph as the cone of the critical Vt swap walks it.
struct TimerCone<'a, 'g> {
    tr: TimingReady<'a>,
    rd: &'a super::read::Reader<'a>,
    design: &'a craft_db::Design,
    libs: &'a craft_db::LibSet,
    calc: &'a sc_timing::stage::StageCalc<'a>,
    vt: &'a VtMap,
    sizes: &'a Sizes,
    probe: &'a mut crate::guard::Guard<'g>,
    /// Per cell instance reached: the cell and the Vt swap it gets, if any and not marked.
    best: BTreeMap<InstId, Option<(LibCellId, LibCellId)>>,
}

impl crit::Cone for TimerCone<'_, '_> {
    fn fanin(&self, v: u32) -> Vec<u32> {
        use sc_timing::graph::ArcKind;
        let g = self.tr.timer().graph();
        g.fanin
            .row(v as usize)
            .iter()
            .filter(|a| {
                let i = a.0 as usize;
                !g.arcs.disabled[i]
                    && !g.arcs.cut[i]
                    && !matches!(g.arcs.kind[i], ArcKind::Check(_))
            })
            .map(|a| g.arcs.from[a.0 as usize])
            .collect()
    }

    fn slack(&self, v: u32) -> f64 {
        self.tr
            .slack(VertexId(v), El::Late)
            .map_or(f64::INFINITY, |s| s[0].min(s[1]))
    }

    fn swappable(&mut self, v: u32) -> Option<(InstId, f64)> {
        let pin = self.tr.vertex_pin(VertexId(v))?;
        let inst = *self.design.pins.inst.get(pin.raw());
        if !self.best.contains_key(&inst) {
            let swap = match *self.design.insts.master.get(inst.raw()) {
                MasterRef::LibCell(c) if self.libs.master(c).class == MasterClass::Core => {
                    let list = vt_equiv(
                        self.libs,
                        self.sizes.group(c),
                        self.vt,
                        super::moves::cell_leakage,
                        c,
                    );
                    better_drive(&list, c, |x| super::moves::drives(self.calc, self.libs, x))
                        .filter(|&to| {
                            free(self.probe, &Edit::Resize(ResizePlan { inst, from: c, to }))
                        })
                        .map(|to| (c, to))
                }
                _ => None,
            };
            self.best.insert(inst, swap);
        }
        self.best[&inst].map(|_| (inst, self.rd.inst_slack(inst)))
    }
}

fn pick_worst(cands: &[(usize, f64)], w: i64, key: impl Fn(usize) -> u32) -> Option<(u32, usize)> {
    cands
        .iter()
        .filter(|(_, s)| TNS_SCALE.to_fixed(*s) == Some(w))
        .map(|&(ei, _)| (key(ei), ei))
        .min()
}

fn resolve(tr: &TimingReady<'_>, key: u32, hint: usize) -> Option<usize> {
    let t = tr.timer();
    let has = |ei: usize| {
        t.endpoints()
            .get(ei)
            .and_then(|e| t.vertex_key(e.vertex))
            .is_some_and(|k| k == key)
    };
    if has(hint) {
        return Some(hint);
    }
    (0..t.endpoints().len()).find(|&i| has(i))
}

/// Runs `f` on the read view of the timer at the latest state of `db`, at the trial placement
/// `overlay` or, with none, at the committed one.
pub(super) fn with_ready<T>(
    timing: &mut Lease<Timing>,
    db: &Db,
    overlay: Option<&PlacementOverlay>,
    env: &mut Env,
    rules: Rules,
    f: impl FnOnce(&TimingReady<'_>) -> Result<T, Diagnostic>,
) -> Result<T, Diagnostic> {
    let snap = db.snapshot();
    let committed = DesignPlacement::of(db.id(), &snap);
    let at: &dyn PlacementView = match overlay {
        Some(o) => o,
        None => &committed,
    };
    with_ready_at(timing, db, at, env, rules, f)
}

/// [`with_ready`] on the placement `at`: the committed one, or a trial overlay.
pub(super) fn with_ready_at<T>(
    timing: &mut Lease<Timing>,
    db: &Db,
    at: &dyn craft_db::PlacementView,
    env: &mut Env,
    rules: Rules,
    f: impl FnOnce(&TimingReady<'_>) -> Result<T, Diagnostic>,
) -> Result<T, Diagnostic> {
    let (view, notes) = timing.placed(db, at, rules, &env.job)?;
    for n in notes {
        env.emit(n);
    }
    let guard = view.timer().timing_ready(Scenario(0))?;
    f(&guard.ready())
}

fn placed_view<'t>(
    timing: &'t mut Lease<Timing>,
    db: &Db,
    at: &dyn craft_db::PlacementView,
    env: &mut Env,
    rules: Rules,
) -> Result<&'t mut sc_timing::PlacedView, Diagnostic> {
    let (view, notes) = timing.placed(db, at, rules, &env.job)?;
    for n in notes {
        env.emit(n);
    }
    Ok(view)
}

/// Syncs `timing` at `at` and runs `f` on `DrcReady` (forward frontier only, no required times).
pub(super) fn with_drc_ready_at<T>(
    timing: &mut Lease<Timing>,
    db: &Db,
    at: &dyn craft_db::PlacementView,
    env: &mut Env,
    rules: Rules,
    f: impl FnOnce(&sc_timing::drc::DrcReady<'_>) -> Result<T, Diagnostic>,
) -> Result<T, Diagnostic> {
    let view = placed_view(timing, db, at, env, rules)?;
    let guard = crate::buffering::drc_view::Ready::guard(view.timer(), &env.job)?;
    f(&guard.ready())
}

/// Syncs `timing` at `at`, advances the forward frontier up to `end_of(timer)` (partial when below
/// `u32::MAX`), and runs `f` on `DrcReady`. Caller must end partial mode before leaving the pass.
pub(super) fn with_drc_ready_until_at<T>(
    timing: &mut Lease<Timing>,
    db: &Db,
    at: &dyn craft_db::PlacementView,
    env: &mut Env,
    rules: Rules,
    end_of: impl FnOnce(&sc_timing::Timer) -> u32,
    f: impl FnOnce(&sc_timing::drc::DrcReady<'_>) -> Result<T, Diagnostic>,
) -> Result<T, Diagnostic> {
    let sync = env.live.phase("sync");
    let view = placed_view(timing, db, at, env, rules)?;
    drop(sync);
    let tm = view.timer();
    let end = end_of(tm);
    let update = env.live.phase("update");
    tm.forward_partial_until(end, &Timing::meter(&env.job))?;
    drop(update);
    let guard = tm.drc_ready(Scenario(0))?;
    f(&guard.ready())
}

/// Syncs `timing` at `at` and runs `f` on the timer without driving a propagation pass.
pub(super) fn with_placed_at<T>(
    timing: &mut Lease<Timing>,
    db: &Db,
    at: &dyn craft_db::PlacementView,
    env: &mut Env,
    rules: Rules,
    f: impl FnOnce(&mut sc_timing::Timer) -> Result<T, Diagnostic>,
) -> Result<T, Diagnostic> {
    let view = placed_view(timing, db, at, env, rules)?;
    f(view.timer())
}

/// The slack figures as the command reads them.
#[must_use]
pub fn fig_of(f: &Fig) -> SlackFigures {
    SlackFigures {
        wns: f.wns,
        tns: f.tns,
        violating: f.violating,
        hold_wns: None,
        hold_tns: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The resizes and the buffers of commits outside the search (the stall rebuffer) join the
    /// counts of the step.
    #[test]
    fn the_changes_take_the_resizes_and_buffers_of_other_commits() {
        let (mut db, _, u2) = crate::rewrite::fixtures::chain(2);
        let libs = crate::rewrite::fixtures::sky130();
        let cell = |n: &str| libs.cell(&format!("sky130_fd_sc_hd__{n}")).unwrap();
        let snap = db.snapshot();
        let (e0, top) = (snap.epoch, snap.design.top.unwrap());
        drop(snap);
        let mut t = db.begin();
        t.set_master(u2, MasterRef::LibCell(cell("inv_4"))).unwrap();
        let b = t
            .add_inst(
                craft_db::ROOT_SCOPE,
                "nb",
                top,
                MasterRef::LibCell(cell("buf_1")),
            )
            .unwrap();
        let _ = t.commit("rebuffer");
        let mut other = Changes::default();
        other.note_groups(db.history().iter().filter(|g| g.epoch > e0));
        let ch = Changes::default().then(other, &db, 0.0);
        assert_eq!((ch.upsized, ch.downsized), (1, 0));
        let mut want = vec![u2, b];
        want.sort();
        assert_eq!(ch.changed, want);
    }

    #[test]
    fn a_buffer_that_a_move_touched_is_blocked_for_the_removal() {
        let (d, n) = (InstId::new(1), InstId::new(2));
        let blocked = |k| {
            let mut b = BTreeSet::new();
            block(&mut b, k, d, &[n]);
            b
        };
        assert_eq!(blocked(MoveKind::SizeUp), [d].into());
        assert_eq!(blocked(MoveKind::SwapPins), [d].into());
        assert_eq!(blocked(MoveKind::Buffer), [d].into());
        assert_eq!(blocked(MoveKind::Clone), [d, n].into());
        assert_eq!(blocked(MoveKind::SplitLoad), [n].into());
        assert!(blocked(MoveKind::VtSwap).is_empty());
        assert!(blocked(MoveKind::Unbuffer).is_empty());
    }

    fn j(end: i64, worst: i64, tns: i64) -> Judged {
        Judged {
            end,
            worst: Some(worst),
            tns,
        }
    }

    #[test]
    fn a_pass_is_better_by_the_worst_slack_then_by_the_endpoint() {
        let top = Some(10);
        assert!(better(j(0, 11, -9), j(0, 10, 0), top, 0));
        assert!(better(j(6, 10, -9), j(5, 10, -5), top, 0));
        assert!(!better(j(5, 10, -5), j(5, 10, -5), top, 0));
        // The worst slack falls while the endpoint rises: not better without a band.
        assert!(!better(j(9, 9, -4), j(5, 10, -5), top, 0));
    }

    #[test]
    fn a_greater_total_is_better_while_the_worst_slack_stays_in_its_band() {
        let top = Some(10);
        // One below the highest worst slack with a band of 1, and the total rises.
        assert!(better(j(5, 9, -4), j(5, 10, -5), top, 1));
        // Two below: out of the band.
        assert!(!better(j(5, 8, -4), j(5, 10, -5), top, 1));
        // In the band but the total does not rise.
        assert!(!better(j(5, 9, -5), j(5, 10, -5), top, 1));
        // At the worst slack of the checkpoint the total decides whatever the band.
        assert!(better(j(4, 7, -4), j(5, 7, -5), top, 0));
    }

    #[test]
    fn the_worst_endpoint_is_found_when_its_slack_lies_above_the_rounded_value() {
        let w = 3_i64;
        let above = TNS_SCALE.to_f64(w) + 0.4 / 1_048_576.0;
        assert_eq!(TNS_SCALE.to_fixed(above), Some(w));
        assert!(above > TNS_SCALE.to_f64(w) && above < TNS_SCALE.to_f64(w + 1));
        let cands = [(0, TNS_SCALE.to_f64(w + 5)), (1, above), (2, above)];
        // Endpoint 2 has the smaller key.
        let key = |ei: usize| [9, 8, 7][ei];
        assert_eq!(pick_worst(&cands, w, key), Some((7, 2)));
        assert_eq!(pick_worst(&cands[..1], w, key), None);
    }

    #[test]
    fn the_last_gasp_needs_both_figures_not_lower() {
        assert!(last_gasp_better(Some(5), -10, Some(5), -10));
        assert!(!last_gasp_better(Some(6), -11, Some(5), -10));
        assert!(!last_gasp_better(Some(4), -9, Some(5), -10));
    }

    #[test]
    fn the_best_state_rises_by_the_worst_slack_then_by_the_totals() {
        let top = Some(10);
        assert!(improves((Some(11), -50, 0), (Some(10), -10, 0), top, 0));
        assert!(improves((Some(10), -9, 0), (Some(10), -10, 0), top, 0));
        assert!(!improves((Some(10), -10, 0), (Some(10), -10, 0), top, 0));
        // The total rises while the worst slack falls: no progress without a band.
        assert!(!improves((Some(9), 0, 0), (Some(10), -10, 0), top, 0));
        // At no negative slack, the total below the margin decides.
        assert!(improves((Some(10), 0, -4), (Some(10), 0, -5), top, 0));
        assert!(!improves((Some(10), 0, -6), (Some(10), 0, -5), top, 0));
        // No timed endpoint is the highest worst slack.
        assert!(improves((None, 0, 0), (Some(10), 0, 0), top, 0));
        // In the band below the highest worst slack the total decides.
        assert!(improves((Some(9), 0, 0), (Some(10), -10, 0), top, 1));
        assert!(!improves((Some(8), 0, 0), (Some(10), -10, 0), top, 1));
    }

    #[test]
    fn a_parked_endpoint_is_taken_up_again_when_its_slack_moved_beyond_the_band() {
        // At or above the margin it is repaired, whatever moved.
        assert_eq!(revisit_due(0, -50, 3, 0), Due::Repaired);
        assert_eq!(revisit_due(-50, -50, 3, -60), Due::Repaired);
        // Within the band, up or down: nothing changed around it.
        assert_eq!(revisit_due(-47, -50, 3, 0), Due::Wait);
        assert_eq!(revisit_due(-53, -50, 3, 0), Due::Wait);
        // Beyond it, up or down.
        assert_eq!(revisit_due(-46, -50, 3, 0), Due::Now);
        assert_eq!(revisit_due(-54, -50, 3, 0), Due::Now);
        // With no band any change counts.
        assert_eq!(revisit_due(-50, -50, 0, 0), Due::Wait);
        assert_eq!(revisit_due(-49, -50, 0, 0), Due::Now);
    }

    #[test]
    fn an_endpoint_is_repaired_to_the_window_above_the_worst_slack() {
        // The endpoint that follows the worst goes to the margin.
        assert_eq!(goal_of(true, 0, Some(-400), 10), 0);
        // Any other goes to the top of the window while that is below the margin.
        assert_eq!(goal_of(false, 0, Some(-400), 10), -390);
        assert_eq!(goal_of(false, 0, Some(-400), 0), -400);
        // With the worst slack within the window of the margin the goal is the margin.
        assert_eq!(goal_of(false, 0, Some(-10), 10), 0);
        assert_eq!(goal_of(false, 5, Some(-3), 10), 5);
        // No timed endpoint, and no window (no clock period): the margin.
        assert_eq!(goal_of(false, 0, None, 10), 0);
        assert_eq!(goal_of(false, 0, Some(-400), i64::MAX), 0);
    }

    #[test]
    fn a_phase_stops_at_its_most_passes_then_at_its_patience() {
        let rule = StopRule {
            patience: 3,
            max_passes: 10,
        };
        assert_eq!(stop_before(0, 0, rule), None);
        assert_eq!(stop_before(9, 2, rule), None);
        assert_eq!(stop_before(9, 3, rule), Some(Stop::Patience));
        assert_eq!(stop_before(10, 0, rule), Some(Stop::Budget));
        assert_eq!(stop_before(10, 3, rule), Some(Stop::Budget));
    }
}
