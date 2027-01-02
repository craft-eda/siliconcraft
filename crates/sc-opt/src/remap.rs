//! The remap of a netlist against the timer, step 2 of the synthesis flow: the round loop of the
//! critical remap (Singh et al. 1988: remap the epsilon-critical region and judge the whole
//! round), its area remap and recovery, the gates a `set_dont_touch` mark takes out of a remap
//! ([`crate::guard::exclude_marked`]) and the model of the step ([`GAIN_MODEL`]).
//!
//! The timer is [`Timing`] in the gain regime (model [`GAIN_MODEL`]): no wire, no buffered-net
//! model. A round is one round of the round driver (`sc_synth::rewrite::run_rounds`) with the critical `RemapGenerator` (the gates within
//! epsilon of the worst slack, grown by `map.scope_halo`, covered for delay and then for area
//! under the required times, with cells that have two outputs as candidates beside
//! single-output cells), then the gain sizing of the cells the round created and of the cells
//! it left (the drivers of the leaf nets of its regions and the cells of the regions left as
//! they are; they only grow), in one reverse topological order. A round is two commits, the
//! splice and the sizing, each followed by a timer sync, so the round reports the figures after
//! the remap alone and after the sizing. It is kept only when the worst setup slack after the
//! sizing is strictly better in fixed point; otherwise both commits are undone and the rounds
//! end. A kept round is followed by the area recovery (`recover_area`: the cells it made or
//! sized take the next smaller drive while the cone of the move keeps the endpoints met, the
//! net is not in the tree regime of M1 and a cell that only grew stays at or above the master
//! it had). After the rounds, one area remap of the cells the kept rounds made that are outside
//! the critical band (the area `RemapGenerator`, Chen and Chu 2004; with groups and two-output seeds under
//! `map.multi_output`, so it can put back a half or full adder the delay remap split) takes a
//! region only when its cover is smaller than its cells, and is kept only when the figures are
//! no worse by the rule of the recovery (`no_worse`) and the cell area is smaller.
//!
//! Hold is never read before the clock tree. Per round: the slack reads run in parallel
//! (`net_slack_ready`), the covers and region checks run in parallel (waves of regions), the
//! splices, the sizing and the sync are serial and as long as the edit. The number of rounds is
//! `opt.remap_timing.rounds`. Peak memory is the wave size times the largest region
//! (`map.region_cost`), plus the gate list and net view of `EngineState`. The output is the same
//! at any thread count: every parallel step writes one slot per input, in input order.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::{Code, Diagnostic};
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_api::progress::{Kind, remap_timing_iter};
use craft_bit::{BIT, BitIr};
use craft_core::id::{InstId, LibCellId};
use craft_db::MasterRef;
use craft_kernel::{Analyses, Cx, Env, Job, fail_in};
use craft_pass::{CheckKind, IrKind, Pass, PassMeta};
use craft_sat::SatKnobs;
use sc_buffer::Sizes;
use sc_check::CheckKnobs;
use sc_synth::NetlistSubject;
use sc_synth::rewrite::{
    Contest, EngineState, Flow, Next, NoopWhy, RemapGenerator, RoundEdit, RoundError, RoundHooks,
    RoundScore, Rounds, ScopeReport, Selector, Verdict, fixed_names,
};
use sc_synth::{
    CellLine, CutRank, Decompose, DontUse, MapKnobs, MapOpts, MatchLib, NoWire, RegionRun, Relax,
    TimerError,
};
use sc_timing::regime::{GAIN_MODEL, fixed_notes};
use sc_timing::{Figures, GainView, Regime, Timing, TimingKnobs};
use schemars::JsonSchema;
use serde::Serialize;

use crate::OptRemapTimingKnobs;
use crate::codes::{
    REMAP_AREA_UNDONE, REMAP_BOTH_WAYS, REMAP_MET, REMAP_NO_GAIN, REMAP_NO_GATE, REMAP_NO_SLACK,
    REMAP_NO_UNIT, REMAP_RECOVER_UNDO_FAILED, REMAP_ROUND_LIMIT, REMAP_UNDO_FAILED, REMAP_WIDENED,
};
use crate::hooks::{RemapUnitFault, armed};
use crate::rewrite::{RoundView, Sized, drivers_of, in_tree_regime, size_by_gain, topo_order};

/// The cone of a move that [`downsize_fits`] follows, in vertices.
pub(crate) const CONE_LIMIT: u32 = 100_000;

/// The codes of a move that the timer cannot judge: the move is refused, the run goes on.
pub(crate) const UNJUDGEABLE: [&str; 8] = [
    "TIM0604", "TIM0605", "TIM0606", "TIM0607", "TIM0611", "TIM0612", "TIM0615", "TIM0806",
];

/// The change of the setup slack that the downsizing moves of a pass have taken so far, by
/// scenario and endpoint vertex and by edge: a move may use what is left of an endpoint's
/// slack after them (their losses are added, which is the bound when the moves share a path).
#[derive(Debug, Default)]
pub struct SlackBudget {
    used: BTreeMap<(u16, u32), [f64; 2]>,
}

/// The timer a downsizing move is judged on ([`downsize_fits_on`]): the timer with the
/// scenarios whose late side is read, the placement of its last sync, the estimator of its
/// wires and the slack an endpoint is held to.
pub struct FitTimer<'a> {
    /// The timer. Nothing of it differs after a judgement.
    pub timer: &'a mut sc_timing::Timer,
    /// The scenarios the move is judged in, in order.
    pub scenarios: &'a [sc_timing::types::Scenario],
    /// The placement of the last sync of the timer.
    pub place: &'a dyn craft_db::PlacementView,
    /// The estimator of the wires of the timer (its scratch masters are put back).
    pub wires: &'a mut sc_timing::Estimator,
    /// The setup slack in ps an endpoint is held to: one at or above it stays at or above it,
    /// one below it gets no worse. 0 holds every met endpoint met.
    pub floor_ps: f64,
}

/// Judges the downsizing of `inst` to `to` against the slack that is left: the cone of the
/// move ([`sc_timing::Timer::evaluate`], in each scenario) must keep every endpoint it reaches met, or
/// no worse than it is when it is not met, counting the changes of the moves `budget` already holds.
/// A move that passes is added to `budget`; the timer is not changed (nothing is
/// committed). A move the timer cannot judge (another shape, a cone cut at the limit) is
/// refused. Work: the cone of the move, never the design.
///
/// # Errors
/// The errors of the timer other than those that make a move unjudgeable; `KRN0002` and
/// `KRN0003` from the job.
///
/// Serial: `Timer::evaluate` takes `&mut Timer` (it writes the cone into the timer and
/// puts it back), so one timer judges one move at a time, and the budget makes the answer of
/// a move depend on the moves accepted before it.
pub fn downsize_fits(
    timing: &mut GainView,
    place: &dyn craft_db::PlacementView,
    inst: InstId,
    to: craft_core::id::LibCellId,
    budget: &mut SlackBudget,
    job: &Job,
) -> Result<bool, Diagnostic> {
    let scenarios = timing.scenarios();
    let mut on = FitTimer {
        timer: timing.timer_mut(),
        scenarios: &scenarios,
        place,
        wires: &mut sc_timing::Estimator::new(),
        floor_ps: 0.0,
    };
    downsize_fits_on(&mut on, inst, to, budget, job)
}

/// What the judgement of a downsizing move found ([`downsize_judged_on`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fit {
    /// Every endpoint of the cone keeps its slack: the move is in the budget now.
    Fits,
    /// The move fits alone and is refused for the losses the budget already holds.
    Budget,
    /// The move is refused whatever the budget holds: an endpoint of its cone falls below
    /// what it must keep, or the timer cannot judge the move.
    Alone,
}

/// [`downsize_fits`] on any timer: the gain view of the remap and the placed timer of the
/// phases of `optimize` judge a move by this one rule. An endpoint at or above
/// [`FitTimer::floor_ps`] stays at or above it, one below it gets no worse.
///
/// # Errors
/// As [`downsize_fits`].
pub fn downsize_fits_on(
    on: &mut FitTimer<'_>,
    inst: InstId,
    to: craft_core::id::LibCellId,
    budget: &mut SlackBudget,
    job: &Job,
) -> Result<bool, Diagnostic> {
    Ok(downsize_judged_on(on, inst, to, budget, job)? == Fit::Fits)
}

/// [`downsize_fits_on`] with the reason of a refusal: whether the move is refused alone or
/// only for the losses of the moves `budget` holds. The cone ends at the first endpoint that
/// refuses the move, in the order of the cone, and that endpoint gives the reason: one that
/// the budget alone refuses hides a later one that refuses the move alone. No scenario after
/// a refusal is read.
///
/// # Errors
/// As [`downsize_fits`].
pub fn downsize_judged_on(
    on: &mut FitTimer<'_>,
    inst: InstId,
    to: craft_core::id::LibCellId,
    budget: &mut SlackBudget,
    job: &Job,
) -> Result<Fit, Diagnostic> {
    Ok(downsize_set_room_on(on, &[(inst, to)], budget, job)?.0)
}

/// [`downsize_judged_on`] for a set of downsizing moves taken together: one cone for the set
/// ([`sc_timing::Timer::evaluate_resizes`]), so the answer is that of all of them at once (a
/// loss two of them cause together on a path neither slows enough alone is seen) and the work
/// is the cone of the set, not the sum of the cones of its members. [`Fit::Fits`] takes the
/// losses of the set into the budget; [`Fit::Alone`] and [`Fit::Budget`] say the set as a whole
/// does not fit, with nothing taken. A set of one move is that move.
///
/// With the fit comes the room a set that fits leaves: the least, over the endpoints it costs
/// slack, of the slack left above what the endpoint is held to (with the budget counted) over
/// the loss, so a room of 1 says the loss would fit once more at every endpoint. `INFINITY`
/// when the set costs no endpoint anything; meaningless for a set that does not fit.
///
/// # Errors
/// As [`downsize_fits`].
pub fn downsize_set_room_on(
    on: &mut FitTimer<'_>,
    moves: &[(InstId, craft_core::id::LibCellId)],
    budget: &mut SlackBudget,
    job: &Job,
) -> Result<(Fit, f64), Diagnostic> {
    let mut added: Vec<((u16, u32), [f64; 2])> = Vec::new();
    let mut room = f64::INFINITY;
    let floor_ps = on.floor_ps;
    for &sc in on.scenarios {
        // The first endpoint that refuses the set ends its cone: a refusal costs the cone up
        // to that endpoint.
        let mut refused: Option<Fit> = None;
        let used = &budget.used;
        let mut stop = |v: sc_timing::types::VertexId, old: [f64; 2], [dr, df]: [f64; 2]| {
            // An endpoint with no constrained path never refuses a move.
            if !old[0].is_finite() && !old[1].is_finite() {
                return false;
            }
            let floor = [old[0].min(floor_ps), old[1].min(floor_ps)];
            // An endpoint that is met stays met; one that is not stays as bad as it is,
            // never worse (its worst path is another one). An infinite old slack (no
            // constraint) never refuses a move.
            if old[0] + dr < floor[0] || old[1] + df < floor[1] {
                refused = Some(Fit::Alone);
                return true;
            }
            let u = used.get(&(sc.0, v.0)).copied().unwrap_or([0.0; 2]);
            let left = [old[0] + u[0] + dr - floor[0], old[1] + u[1] + df - floor[1]];
            if left[0] < 0.0 || left[1] < 0.0 {
                refused = Some(Fit::Budget);
                return true;
            }
            for (l, d) in left.into_iter().zip([dr, df]) {
                if d < 0.0 && l.is_finite() {
                    room = room.min(l / -d);
                }
            }
            // Only a loss is taken: a gain on one path is no slack for another.
            added.push(((sc.0, v.0), [dr.min(0.0), df.min(0.0)]));
            false
        };
        let evaluated = on.timer.evaluate_resizes(
            moves,
            sc,
            CONE_LIMIT,
            (on.place, on.wires),
            job,
            Some(&mut stop),
        );
        let delta = match evaluated {
            Ok(d) => d,
            Err(e) if UNJUDGEABLE.contains(&e.code().as_str()) => return Ok((Fit::Alone, 0.0)),
            Err(e) => return Err(e),
        };
        if let Some(fit) = refused {
            return Ok((fit, 0.0));
        }
        if delta.truncated {
            return Ok((Fit::Alone, 0.0));
        }
    }
    for (k, [dr, df]) in added {
        let u = budget.used.entry(k).or_insert([0.0; 2]);
        u[0] += dr;
        u[1] += df;
    }
    Ok((Fit::Fits, room))
}

/// The error of the timer of the model as one distance in ps: `None`. The error of the model
/// against the judge is a bias that grows with the path (the design page gives the
/// measurements); a fixed band of its largest value takes whole designs into one region and
/// loses area and period, so the epsilon of `wns_range` is a share of the path: the registered
/// `map.critical_range` times the delay of the worst path (`SYN0465`).
#[must_use]
pub fn measured_error() -> Option<TimerError> {
    None
}

/// Where a round starts: met worst slacks are done (`OPT0081`), nothing is remapped. A worst
/// slack that is met leaves no critical region: the epsilon-critical set is the gates within
/// epsilon of a negative worst slack.
const START_RULE: StartRule = StartRule::MetIsDone;

/// What a met worst slack at the start means.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StartRule {
    /// A met worst slack at the start is `OPT0081` and no change.
    MetIsDone,
}

impl StartRule {
    /// Whether a design with the worst slack `wns_fs` (fixed point) needs no round.
    fn done(self, wns_fs: i64) -> bool {
        match self {
            StartRule::MetIsDone => wns_fs >= 0,
        }
    }
}

/// Whether a round is kept: the worst slack is strictly better.
fn round_kept(before_wns_fs: i64, after_wns_fs: i64) -> bool {
    after_wns_fs > before_wns_fs
}

/// Whether the area remap is kept: the figures `now` are no worse than `base` by the rule of
/// the recovery ([`no_worse`]: the worst slack at or above the smaller of its value and zero, the
/// total negative slack and the number of violating endpoints no worse, so a met design may
/// spend its slack but no endpoint goes from met to violating while the worst path is elsewhere)
/// and the area is smaller.
fn area_kept(now: &Figures, base: &Figures, before_area_fp: i64, after_area_fp: i64) -> bool {
    no_worse(now, base) && after_area_fp < before_area_fp
}

/// The area in thousandths of um^2, the figure that two areas compare by.
#[allow(
    clippy::cast_possible_truncation,
    reason = "an area in um^2 times 1000 is far below 2^63"
)]
fn area_fp(area_um2: f64) -> i64 {
    (area_um2 * 1000.0).round() as i64
}

/// The figures of the design at a point.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RemapFigures {
    /// The worst setup slack in ps under the step model, `null` without a timed endpoint.
    pub wns_ps: Option<f64>,
    /// The total negative setup slack in ps.
    pub tns_ps: f64,
    /// The cell area of the design in um^2.
    pub area_um2: f64,
    /// The cells with two outputs.
    pub two_output_cells: u64,
}

/// One remap round.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RemapRound {
    /// The regions covered.
    pub regions: u32,
    /// The gates replaced.
    pub replaced: u32,
    /// The gates made.
    pub created: u32,
    /// The regions spliced in an arrival-driven form (`opt.remap_timing.decompose`).
    pub decomposed: u32,
    /// Of those, the regions spliced in their sum-of-products form.
    pub sop_balanced: u32,
    /// The cells whose master the sizing changed.
    pub resized: u32,
    /// The cells the area recovery after the sizing made smaller again.
    pub recovered: u32,
    /// The change of the cell area of the recovery in um^2 (zero or negative).
    pub recovered_area_um2: f64,
    /// The regions whose cover is their cells.
    pub unchanged: u32,
    /// The regions left as they are because their cover drives an output from a constant or
    /// reads one.
    pub constant_left: u32,
    /// Of those, the regions whose cover drives an output from a constant or reads one (the
    /// others read a constant net of the timer).
    pub constant_cover: u32,
    /// The regions the round grew from the critical gates.
    pub found: u32,
    /// The regions that could not be read (`SYN0432`, `SYN0433`).
    pub unreadable: u32,
    /// The regions left as they are because their cover needs a buffer and the libraries have
    /// none.
    pub no_buffer: u32,
    /// The regions left as they are because their cover is not smaller than their cells.
    pub skipped_larger: u32,
    /// The cells with two outputs taken out, net of those made.
    pub multi_output_replaced: u32,
    /// Whether the round was kept.
    pub kept: bool,
    /// The figures after the critical remap and before the gain sizing (the worst slack over the
    /// scenarios, the area of the design with the remap alone); those at the start of the round
    /// when nothing was spliced.
    pub after_remap: RemapFigures,
    /// The figures after the round (before it is taken back).
    pub after: RemapFigures,
}

/// The round that made no edit, with what the scope found: the figures are those of the start of
/// the round.
fn no_edit_round(rep: &ScopeReport, cur: RemapFigures) -> RemapRound {
    RemapRound {
        regions: rep.regions,
        replaced: 0,
        created: 0,
        decomposed: 0,
        sop_balanced: 0,
        resized: 0,
        recovered: 0,
        recovered_area_um2: 0.0,
        unchanged: rep.unchanged,
        constant_left: rep.constant_left,
        constant_cover: rep.constant_cover,
        found: rep.found,
        unreadable: rep.unreadable,
        no_buffer: rep.no_buffer,
        skipped_larger: rep.skipped_larger,
        multi_output_replaced: 0,
        kept: false,
        after_remap: cur,
        after: cur,
    }
}

/// The area remap.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct AreaRemapOut {
    /// The regions covered.
    pub regions: u32,
    /// The regions whose smaller cover was spliced.
    pub regions_kept: u32,
    /// The regions left as they are because their cover was not smaller than their cells.
    pub regions_skipped: u32,
    /// The gates replaced.
    pub replaced: u32,
    /// The gates made.
    pub created: u32,
    /// Whether it was kept.
    pub kept: bool,
    /// The area change of the remap in um^2 (negative: smaller), before it is taken back.
    pub area_delta_um2: f64,
}

/// The output of the stage `remap` of `synthesize`.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RemapTimingOut {
    /// Whether the command remapped (`opt.remap_timing.enabled`).
    pub enabled: bool,
    /// The gates left out of every round because they touch a constant net of the timer.
    pub constant_gates: u32,
    /// The step model the timer and the covers read.
    pub model: String,
    /// The figures before the first round.
    pub start: RemapFigures,
    /// The figures at the end.
    pub end: RemapFigures,
    /// The rounds, kept or undone.
    pub rounds: Vec<RemapRound>,
    /// The rounds kept.
    pub kept_rounds: u64,
    /// The rounds undone.
    pub undone_rounds: u64,
    /// The area remap, when it ran.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub area_remap: Option<AreaRemapOut>,
    /// The builds of the pin tables after the first.
    pub table_rebuilds: u64,
    /// The rebuilds of the timer by reason.
    pub timer_rebuilds: BTreeMap<String, u64>,
    /// How it stopped: `disabled`, `met`, `no_slack`, `no_gain`, `no_gate` or `limit`.
    pub stop: String,
    /// The units of a design with blocks that several instances use, blocks ascending then the
    /// top; empty for any other design. The figures above are then over the units like a
    /// summary: `start` and `end` have the least worst slack of the units, the total negative
    /// slack of the top plus that of each block times its instances, and the area and the
    /// two-output cells of the design; the rounds are those of the units in that order, the
    /// counts their sums, and `stop` is that of the unit with the least worst slack at the end
    /// (the first of equal ones). The total negative slack of a unit counts no endpoint of the
    /// kind boundary (a pin that ends at the required times of the other side of a cut), so a
    /// path across a block is counted once, where it ends. The blocks run on the design as it
    /// is and the top on the design with the blocks written back, so the `start` of the top
    /// already holds the remapped blocks and the summary `start` is no figure of the design
    /// before the stage.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<UnitRemap>,
}

/// The remap of one unit of a design with blocks: a block, run alone on a copy, or the top with
/// its blocks cut.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct UnitRemap {
    /// The module of the unit: the definition of the block or the top.
    pub module: String,
    /// The instances of the module in the design (1 for the top).
    pub instances: u32,
    /// What the remap did in the unit, with the figures of the unit alone.
    pub out: RemapTimingOut,
}

/// The remap of the critical region on the design of `cx` with the analyses `an`: the rows of
/// `remap_timing.iter`, the rounds, the area remap, and the take-back of every commit when it
/// fails.
///
/// # Errors
/// The errors of the remap rounds; the design is as it was.
pub fn run(cx: &mut Cx<'_>, an: &mut Analyses) -> Result<RemapTimingOut, Diagnostic> {
    if let Some(defs) = unit_defs(cx)? {
        return run_units(cx, an, &defs);
    }
    let mut rows = Rows::new(0);
    // The commits of the rounds, to take back when the command fails.
    let start = an.mark(cx.db, &mut []);
    match body(cx, an, &mut rows, true, &UnitRun::WHOLE) {
        Ok(o) => an.release(cx.db, start, &mut []).map(|()| o),
        Err(mut e) => {
            rows.fail(cx);
            Err(undo_run(cx, an, start, &mut e))
        }
    }
}

/// Goes back to `start` and gives `e` back, with what the failed undo says added.
fn undo_run(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    start: craft_kernel::Mark,
    e: &mut Diagnostic,
) -> Diagnostic {
    if let Err(u) = an.back_to(cx.db, start, &mut []) {
        e.message = format!(
            "{} (and the commits of the earlier rounds could not be taken back: {})",
            e.message, u.message
        );
    }
    e.clone()
}

/// The definitions of the blocks when the design is remapped as units: the remap is enabled and a
/// module has several instances, each such module being a block (`sc_synth::block_units`).
/// The check of `opt.remap_timing.enabled` comes first, so a disabled remap builds nothing.
fn unit_defs(cx: &Cx<'_>) -> Result<Option<Vec<craft_core::id::ModuleId>>, Diagnostic> {
    if !OptRemapTimingKnobs::from_values(&cx.env.knobs)?.enabled {
        return Ok(None);
    }
    let snap = cx.db.snapshot();
    if !sc_synth::needs_copies(&snap.design) {
        return Ok(None);
    }
    Ok(sc_synth::block_units(&snap.design).ok())
}

/// The remap of each block alone on a copy, the blocks written back, then the top with its
/// blocks cut on the times the remapped blocks give (module doc of `datapath/trial.rs` for the
/// units).
///
/// The blocks run one after the other, each on the seeds of the exchange of the design as it
/// is (the times of the top at its ports): one pass, a stated departure from rounds of the remap
/// and the exchange alternating. All blocks are then written back in one transaction
/// (`BlockCopy::write_back`, each module of a block once whatever the number of instances), the
/// times are exchanged again on the edited design, and the top is remapped on those: blocks on
/// the old top, the top on the new blocks. The members of the blocks are frozen in the top (no
/// gate of theirs is a gate of a region). One mark takes everything back on an error.
///
/// Memory: one remap state at a time (the timer, gate lists and undo records of one unit) on
/// top of the copies of the blocks (their edited rows) and the seeds (port times only).
fn run_units(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    defs: &[craft_core::id::ModuleId],
) -> Result<RemapTimingOut, Diagnostic> {
    let start = an.mark(cx.db, &mut []);
    match units_body(cx, an, defs) {
        Ok(o) => an.release(cx.db, start, &mut []).map(|()| o),
        Err(mut e) => Err(undo_run(cx, an, start, &mut e)),
    }
}

fn units_body(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    defs: &[craft_core::id::ModuleId],
) -> Result<RemapTimingOut, Diagnostic> {
    use craft_core::names::NameLookup as _;
    let unseeded = armed(RemapUnitFault::Unseeded);
    let top_keeps_blocks = armed(RemapUnitFault::TopKeepsBlocks);
    let stale_top_seeds = armed(RemapUnitFault::StaleTopSeeds);
    let snap0 = cx.db.snapshot();
    let before = (
        crate::area::design_area(&snap0)?,
        two_output_cells(&snap0.design),
    );
    let name_of = |d: &craft_db::Design, m: craft_core::id::ModuleId| {
        d.name(*d.modules.name.get(m.raw())).to_owned()
    };
    let counts = crate::units::definition_instance_counts(&snap0.design);
    let instances = |m: craft_core::id::ModuleId| counts.get(&m).copied().unwrap_or(0);
    let mut units = crate::units::Units::build(cx.env, cx.db, defs, false)
        .map_err(crate::units::needs_copies_first)?;
    let mut rows_out: Vec<UnitRemap> = Vec::with_capacity(defs.len() + 1);
    for (copy, &def) in units.copies.iter_mut().zip(defs) {
        let seeding = (!unseeded).then(|| (false, units.block_seed.clone()));
        let out = run_rounds_on(
            &mut Cx {
                db: copy.db_mut(),
                env: &mut *cx.env,
            },
            an,
            &UnitRun {
                unit: seeding,
                frozen: &[],
            },
        )?;
        rows_out.push(UnitRemap {
            module: name_of(&snap0.design, def),
            instances: instances(def),
            out,
        });
    }
    if rows_out.iter().any(|u| u.out.kept_rounds > 0) {
        let mut t = cx.db.begin();
        for c in &units.copies {
            if let Err(e) = c.write_back(&mut t) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
        }
        let _ = t.commit("opt.remap_timing blocks");
    }
    let second = units
        .exchange(cx.env, &cx.db.snapshot())
        .map_err(crate::units::needs_copies_first)?;
    for n in &second.notes {
        cx.env.emit(n.clone());
    }
    let top_seed = if stale_top_seeds {
        units.top_seed.clone()
    } else {
        second.for_top
    };
    let frozen: Vec<craft_core::id::ModuleId> = if top_keeps_blocks {
        Vec::new()
    } else {
        let mut f: Vec<_> = units
            .copies
            .iter()
            .flat_map(|c| c.members().to_vec())
            .collect();
        f.sort_unstable();
        f.dedup();
        f
    };
    let out = run_rounds_on(
        cx,
        an,
        &UnitRun {
            unit: Some((true, top_seed)),
            frozen: &frozen,
        },
    )?;
    let end = cx.db.snapshot();
    let top = end
        .design
        .top
        .map_or_else(String::new, |m| name_of(&end.design, m));
    rows_out.push(UnitRemap {
        module: top,
        instances: 1,
        out,
    });
    let after = (
        crate::area::design_area(&end)?,
        two_output_cells(&end.design),
    );
    Ok(combine(rows_out, before, after))
}

/// The output of the stage over its units, as the field `units` of [`RemapTimingOut`] says.
fn combine(
    units: Vec<UnitRemap>,
    (area0, two0): (f64, u64),
    (area1, two1): (f64, u64),
) -> RemapTimingOut {
    let figures = |pick: fn(&RemapTimingOut) -> RemapFigures, area: f64, two: u64| {
        let mut wns: Option<f64> = None;
        let mut tns = 0.0;
        for u in &units {
            let f = pick(&u.out);
            wns = match (wns, f.wns_ps) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            tns += f.tns_ps * f64::from(u.instances);
        }
        RemapFigures {
            wns_ps: wns,
            tns_ps: tns,
            area_um2: area,
            two_output_cells: two,
        }
    };
    let start = figures(|o| o.start, area0, two0);
    let end = figures(|o| o.end, area1, two1);
    let mut out = RemapTimingOut {
        enabled: true,
        model: GAIN_MODEL.to_owned(),
        start,
        end,
        rounds: Vec::new(),
        constant_gates: 0,
        kept_rounds: 0,
        undone_rounds: 0,
        area_remap: None,
        table_rebuilds: 0,
        timer_rebuilds: BTreeMap::new(),
        stop: String::new(),
        units: Vec::new(),
    };
    let mut worst: Option<(f64, &str)> = None;
    for u in &units {
        let o = &u.out;
        out.rounds.extend(o.rounds.iter().cloned());
        out.constant_gates += o.constant_gates;
        out.kept_rounds += o.kept_rounds;
        out.undone_rounds += o.undone_rounds;
        out.table_rebuilds += o.table_rebuilds;
        for (k, v) in &o.timer_rebuilds {
            *out.timer_rebuilds.entry(k.clone()).or_insert(0) += v;
        }
        if let Some(a) = &o.area_remap {
            let t = out.area_remap.get_or_insert(AreaRemapOut {
                regions: 0,
                regions_kept: 0,
                regions_skipped: 0,
                replaced: 0,
                created: 0,
                kept: false,
                area_delta_um2: 0.0,
            });
            t.regions += a.regions;
            t.regions_kept += a.regions_kept;
            t.regions_skipped += a.regions_skipped;
            t.replaced += a.replaced;
            t.created += a.created;
            t.kept |= a.kept;
            t.area_delta_um2 += a.area_delta_um2;
        }
        if let Some(w) = o.end.wns_ps
            && worst.is_none_or(|(b, _)| w < b)
        {
            worst = Some((w, &o.stop));
        }
    }
    out.stop = worst
        .map(|(_, s)| s.to_owned())
        .or_else(|| units.last().map(|u| u.out.stop.clone()))
        .unwrap_or_default();
    out.units = units;
    out
}

/// The pass that remaps the critical region of a mapped netlist against the timer, round by
/// round (see the module doc): `run` on the netlist of the subject, the figures in `out`.
#[derive(Debug, Default)]
pub struct RemapTiming {
    /// What the last run did. Before a run, and after a failed one, `None`.
    pub out: Option<RemapTimingOut>,
}

impl RemapTiming {
    /// The description of the pass. Its check is exempt: each region is read again after its
    /// splice and compared with the one before it by simulation (`SYN0429`), the self-check of
    /// the pass.
    pub const META: PassMeta = PassMeta::new(
        "remap_timing",
        "Remap the critical region of a mapped netlist under the gain model and size the cells it touched, round by round, before placement",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist], &[Fact::Netlist])
    .with_knobs(&[
        "opt.remap_timing",
        "map",
        "synth",
        "run.self_check",
        "timing",
        "wire",
        "check",
        "sat",
        "kernel.backend.sta",
    ])
    .with_codes(&[
        "OPT0080", "OPT0081", "OPT0082", "OPT0083", "OPT0084", "OPT0085", "OPT0086", "OPT0087",
        "OPT0232", "OPT0233", "OPT0241", "SYN0436",
        "SYN0429", "SYN0432", "SYN0433", "SYN0461", "SYN0465",
    ])
    .with_phases(&["remap"])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints],
        &[],
        &[],
    )
    .with_check(CheckKind::Exempt {
        reason: "each region is read again after its splice and compared with the one before it by simulation",
    });
}

impl Pass<NetlistSubject> for RemapTiming {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = None;
        let mut an = craft_kernel::take(env);
        let r = run(
            &mut Cx {
                db: subject.db_mut(),
                env,
            },
            &mut an,
        );
        self.out = Some(craft_kernel::put_back(env, an, r)?);
        Ok(())
    }
}

/// The remap of the critical region on the design of `cx`, rounds included, for a caller that
/// reads the times of the result. The gate state of the rounds is dropped at the end; the timer view is leased from `an`, so a caller that leases it
/// again from `an` for the same design finds it built and follows the edits of the rounds
/// (`Timer::sync`) instead of building a second one.
///
/// # Errors
/// The errors of the remap rounds.
pub fn run_rounds(cx: &mut Cx<'_>, an: &mut Analyses) -> Result<(), Diagnostic> {
    run_rounds_on(cx, an, &UnitRun::WHOLE).map(|_| ())
}

/// The part of a design that a run of the remap rounds works on, when the design is timed as
/// units (the top with its blocks cut, or one block, see `datapath/trial.rs`).
pub struct UnitRun<'a> {
    /// The boundary of the timer of the run: the side of the cut and the times of the other side
    /// (`TimingKey::unit`); `None` times the design whole.
    pub unit: Option<(bool, sc_timing::Seeding)>,
    /// The modules whose gates no round may change, ascending: the members of the blocks that the top unit
    /// cuts. The timer of that unit has no gate of them.
    pub frozen: &'a [craft_core::id::ModuleId],
}

impl UnitRun<'_> {
    /// The whole design, nothing frozen.
    pub const WHOLE: UnitRun<'static> = UnitRun {
        unit: None,
        frozen: &[],
    };
}

/// [`run_rounds`] on one unit of a design: the timer of the unit is the one of `unit.unit`, and
/// the gates of the modules in `unit.frozen` are no gate of a region. Gives what the rounds did,
/// with the figures of the unit alone.
///
/// # Errors
/// The errors of the remap rounds.
pub fn run_rounds_on(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    unit: &UnitRun<'_>,
) -> Result<RemapTimingOut, Diagnostic> {
    let mut rows = Rows::new(0);
    body(cx, an, &mut rows, false, unit).inspect_err(|_| rows.fail(cx))
}

/// The rows of the loop (`remap_timing.iter`): the start as iteration 0, one row per round and
/// one for the area remap, and the stop; one more row of the last iteration carries the
/// figures of the end when they are not those of the last row (an undone round shows its own
/// figures, and the end is those before it).
struct Rows {
    kind: &'static Kind,
    limit: u32,
    shown: Option<Shown>,
}

struct Shown {
    figures: [f64; 3],
    iter: u32,
    kept: f64,
    moves: [f64; 5],
}

impl Rows {
    fn new(limit: u32) -> Rows {
        Rows {
            kind: remap_timing_iter(),
            limit,
            shown: None,
        }
    }

    fn put(&mut self, ctx: &Cx<'_>, iter: u32, kept: f64, f: &RemapFigures, moves: [f64; 5]) {
        let wns = f.wns_ps.unwrap_or(0.0) + 0.0;
        let tns = f.tns_ps + 0.0;
        let mut v = vec![kept, wns, tns, f.area_um2];
        v.extend(moves);
        ctx.env.live.row(self.kind, iter, Some(self.limit), &v);
        self.shown = Some(Shown {
            figures: [wns, tns, f.area_um2],
            iter,
            kept,
            moves,
        });
    }

    /// The run failed after its first row: its edits are taken back, and the loop stops with
    /// `failed`. A loop that sent no row sends no stop.
    fn fail(&mut self, ctx: &Cx<'_>) {
        if self.shown.take().is_some() {
            ctx.env.live.stop(self.kind, "failed");
        }
    }

    /// The stop, after one more row with the figures of the end when they differ from the last
    /// row. A loop that sent no row sends no stop.
    fn finish(&mut self, ctx: &Cx<'_>, code: &'static str, end: &RemapFigures) {
        if let Some(s) = self.shown.take() {
            let now = [
                end.wns_ps.unwrap_or(0.0) + 0.0,
                end.tns_ps + 0.0,
                end.area_um2,
            ];
            let same = now[..2] == s.figures[..2] && (now[2] - s.figures[2]).abs() <= 1e-6;
            if !same {
                let mut v = vec![s.kept, now[0], now[1], now[2]];
                v.extend(s.moves);
                ctx.env.live.row(self.kind, s.iter, Some(self.limit), &v);
            }
            ctx.env.live.stop(self.kind, code);
        }
    }
}

/// A slack in ps for a message: three decimals, `none` without one.
fn show_ps(v: Option<f64>) -> String {
    v.map_or_else(|| "none".to_owned(), |x| format!("{:.3}", x + 0.0))
}

/// The count of cells with two outputs in the design.
fn two_output_cells(d: &craft_db::Design) -> u64 {
    let Some(libs) = d.libs.as_deref() else {
        return 0;
    };
    let mut n = 0u64;
    for i in 0..d.insts.len() {
        if d.insts.is_alive(InstId::new(i))
            && let MasterRef::LibCell(c) = *d.insts.master.get(i)
            && libs
                .master(c)
                .pins
                .iter()
                .filter(|p| p.direction == craft_db::library::PinDirection::Output)
                .count()
                > 1
        {
            n += 1;
        }
    }
    n
}

/// The arrival-driven forms of the critical rounds for `opt.remap_timing.decompose` = `mode`
/// (`sc_synth::map::decompose`), with arrivals in gate delays of the step model `line`; none
/// for `none`, and none with the warning `OPT0232` when the model has no gate delay.
fn forms(
    env: &mut Env,
    mode: &str,
    line: &CellLine,
    libs: &craft_db::LibSet,
    lib: &MatchLib,
) -> Option<Decompose> {
    if mode == "none" || sc_synth::rewrite::Hooks::current().no_forms() {
        return None;
    }
    let d = Decompose::of(line, libs, lib).map(|d| d.with_sop(mode == "sop"));
    if d.is_none() {
        env.emit(Diagnostic::new(
            REMAP_NO_UNIT,
            "the step model has no delay for the reference cell of the library: the regions are covered in the form their cells have only",
        ));
    }
    d
}

#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "the rounds and the area remap in order; counts of a row"
)]
fn body(
    ctx: &mut Cx<'_>,
    an: &mut Analyses,
    rows: &mut Rows,
    keep_state: bool,
    unit: &UnitRun<'_>,
) -> Result<RemapTimingOut, Diagnostic> {
    let rk = OptRemapTimingKnobs::from_values(&ctx.env.knobs)?;
    let map = MapKnobs::from_values(&ctx.env.knobs)?;
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    let zero = RemapFigures {
        wns_ps: None,
        tns_ps: 0.0,
        area_um2: 0.0,
        two_output_cells: 0,
    };
    let mut out = RemapTimingOut {
        enabled: rk.enabled,
        model: GAIN_MODEL.to_owned(),
        start: zero,
        end: zero,
        rounds: Vec::new(),
        constant_gates: 0,
        kept_rounds: 0,
        undone_rounds: 0,
        area_remap: None,
        table_rebuilds: 0,
        timer_rebuilds: BTreeMap::new(),
        stop: "disabled".to_owned(),
        units: Vec::new(),
    };
    if !rk.enabled {
        return Ok(out);
    }
    let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail_in(ctx.env, diags, "reading synth.dont_use")),
    };
    for n in fixed_notes(
        GAIN_MODEL,
        &ctx.env.knobs,
        &Regime::cover_fixed(tk.gain_target),
    ) {
        ctx.env.emit(n);
    }
    let snap0 = ctx.db.snapshot();
    let Some(libs0) = snap0.design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let lib = match MatchLib::new(libs0, &dont_use) {
        Ok(l) => l,
        Err(diags) => return Err(fail_in(ctx.env, diags, "reading the usable library")),
    };
    let sizes = Sizes::new(libs0, |n| dont_use.matches(n));
    let fixed = snap0
        .design
        .ext::<BitIr>(&BIT)
        .map(fixed_names)
        .unwrap_or_default();
    let key = sc_timing::TimingKey {
        unit: unit.unit.clone(),
        ..sc_timing::TimingKey::of(ctx.env)?
    };
    let mut prov = an.lease::<Timing>(ctx.db, ctx.env, (), key)?;
    let view = prov.gain(ctx.db, ctx.env)?;
    let timing_notes: Vec<Diagnostic> = view.notes().to_vec();
    for n in timing_notes {
        ctx.env.emit(n);
    }
    let f0 = view.figures()?;
    let area0 = crate::area::design_area(&snap0)?;
    let two0 = two_output_cells(&snap0.design);
    let cur = RemapFigures {
        wns_ps: f0.wns_ps,
        tns_ps: f0.tns_ps,
        area_um2: area0,
        two_output_cells: two0,
    };
    // The figures of the summary count no endpoint on a block boundary (a path across it ends in
    // the unit that owns its end, so it is counted once); a timer with no seeds has none.
    out.start = RemapFigures {
        tns_ps: f0.tns_ps - f0.tns_boundary_ps,
        ..cur
    };
    out.end = out.start;
    // The figures after the last kept round: what the area remap is judged against.
    let base_figs = f0;
    let Some(wns_fs) = f0.wns_fixed else {
        ctx.env.emit(Diagnostic::new(
            REMAP_NO_SLACK,
            "the design has no worst setup slack under the step model: nothing is remapped",
        ));
        "no_slack".clone_into(&mut out.stop);
        end_timer(an, ctx.db, unit, prov);
        return Ok(out);
    };
    let rounds = u32::try_from(rk.rounds).unwrap_or(u32::MAX);
    rows.limit = rounds;
    rows.put(ctx, 0, 1.0, &cur, [0.0; 5]);
    if START_RULE.done(wns_fs) {
        ctx.env.emit(Diagnostic::new(
            REMAP_MET,
            format!(
                "the worst setup slack under the step model is {} ps: nothing is remapped",
                show_ps(cur.wns_ps)
            ),
        ));
        "met".clone_into(&mut out.stop);
        rows.finish(ctx, "met", &cur);
        end_timer(an, ctx.db, unit, prov);
        return Ok(out);
    }
    // The epsilon of `wns_range` is the measured error of the timer of the model, or the
    // registered range with `SYN0465`, noted once per command.
    let wire = NoWire;
    let line = CellLine::gain(libs0, &lib, &tk)
        .priced_at(
            sc_synth::rewrite::Hooks::current()
                .cell_gain(sc_synth::CellGain::of_knob(&map.cell_gain)),
            libs0,
            &lib,
        )
        .with_identity_incumbent(sc_synth::rewrite::Hooks::current().identity_incumbent());
    let run = |groups: bool| RegionRun {
        model: &line,
        wire: &wire,
        rank: CutRank::Arrival { area_slot: true },
        relax: sc_synth::rewrite::Hooks::current().relax(Relax::of_knob(&map.relax)),
        groups,
        group_margin: None,
    };
    // The range in which a round leaves no cell with two outputs.
    let guard = group_range(&map);
    let measured: Option<TimerError> = measured_error();
    let select = Selector {
        mode: map.critical.clone(),
        slack_ps: map.critical_slack,
        percent: map.critical_percent,
        range: map.critical_range,
        range_given: ctx.env.knobs.is_given("map.critical_range"),
        narrow: map.critical_narrow,
        model: GAIN_MODEL.to_owned(),
        measured,
    };
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "the knob registry keeps map.scope_halo in 0..=8 and map.region_cost above 0"
    )]
    let (halo, bound) = (map.scope_halo as u32, map.region_cost as u64);
    let opts = cover_opts(&map);
    let check = CheckKnobs::from_values(&ctx.env.knobs)?;
    let sat = SatKnobs::from_values(&ctx.env.knobs)?;
    let checks = sc_synth::self_check_on(&ctx.env.knobs)?
        .then(|| sc_synth::check_opts(&*ctx.env, &check, &sat));
    let decompose = forms(ctx.env, &rk.decompose, &line, libs0, &lib);
    // The same rounds with no arrival-driven form: a round that takes a form is run this way
    // too and the timer of the step picks the one that stays (`OPT0233`).
    let plain = decompose.is_some().then(|| {
        RemapGenerator::critical(run(opts.multi_output), select.clone(), halo)
            .guarding_groups(guard)
    });
    let critical = RemapGenerator::critical(run(opts.multi_output), select.clone(), halo)
        .guarding_groups(guard)
        .decomposing(decompose);
    let mut st = an.lease::<EngineState>(ctx.db, ctx.env, fixed, ())?;
    // The marked cells and nets are no gates of a region and are not sized.
    let marks = view.dont_touch();
    let mut blocked = crate::guard::exclude_marked(&mut st, &snap0.design, &marks);
    // The gates of the blocks that a top unit cuts are no gates of its regions: the timer of the
    // unit has none of them, and the blocks are remapped in units of their own.
    let cut: Vec<InstId> = st
        .gates()
        .iter()
        .filter(|(m, _)| unit.frozen.binary_search(m).is_ok())
        .flat_map(|(_, g)| g.iter().map(|g| g.inst))
        .collect();
    st.exclude(&snap0.design, &cut);
    // The gates that touch a constant net of the timer (a tie, a case analysis, a value
    // propagated from them) stay as they are: the net is never folded and no edit makes the
    // timer build again. The regions grow from the other gates, so the constants of a design do
    // not stop the remap.
    out.constant_gates = st.exclude_constants(&snap0.design, |n| view.is_constant(n));
    // The band of `wns_range` is the one with a width to double.
    #[allow(
        clippy::cast_sign_loss,
        clippy::cast_possible_truncation,
        reason = "the knob registry keeps opt.remap_timing.widen in 0..=8"
    )]
    let widen = if map.critical == "wns_range" {
        rk.widen as u32
    } else {
        0
    };
    let mut rounds_of = Rounds {
        limit: rounds,
        generator: &critical,
        plain: plain.as_ref(),
        lib: &lib,
        opts: &opts,
        region_cost: bound,
        widen,
        widened: 0,
        checks: checks.as_ref(),
        phase: Some("remap"),
        label: "opt.remap_timing remap",
        undo: Some((REMAP_UNDO_FAILED, "a remap round")),
    };
    let mut noted_epsilon = false;
    let tie_band_fs = {
        let pct = crate::OptRepairTimingKnobs::from_values(&ctx.env.knobs)?.wns_band_pct;
        crate::engine::legacy::band_of(
            crate::engine::legacy::shortest_period(view.timer_mut()),
            pct,
        )
    };
    let (ended, cur, made, base_figs) = {
        let mut hooks = RemapRounds {
            prov: &mut *view,
            st: &mut st,
            rows: &mut *rows,
            out: &mut out,
            cur,
            base_figs,
            wns_fs,
            made: BTreeSet::new(),
            blocked: &mut blocked,
            noted_epsilon: &mut noted_epsilon,
            marks: &marks,
            sizes: &sizes,
            gain_target: tk.gain_target,
            tie_band_fs,
            pending: None,
        };
        let ended = match sc_synth::rewrite::run_rounds(ctx, an, &mut rounds_of, &mut hooks) {
            Ok(e) => e,
            Err(RoundError::Round(diags)) => {
                return Err(fail_in(ctx.env, diags, "remapping the critical region"));
            }
            Err(RoundError::Hook(d)) => return Err(d),
        };
        (ended, hooks.cur, hooks.made, hooks.base_figs)
    };
    let (stop, round) = (ended.stop, ended.rounds);
    let bound = rounds_of.region_cost;
    let mut cur = cur;
    if stop == "limit" && out.kept_rounds > 0 {
        ctx.env.emit(Diagnostic::new(
            REMAP_ROUND_LIMIT,
            format!(
                "the remap stopped at `opt.remap_timing.rounds` = {rounds} with the worst slack {} ps, still improving",
                show_ps(cur.wns_ps)
            ),
        ));
    }
    // The area remap of the cells the kept rounds made.
    if rk.area_remap && out.kept_rounds > 0 {
        let now = ctx.db.snapshot();
        let alive: BTreeSet<InstId> = made
            .iter()
            .copied()
            .filter(|&i| now.design.insts.is_alive(i))
            .collect();
        let area = RemapGenerator::area(
            run(opts.multi_output),
            select,
            Some(&alive),
            opts.multi_output,
            true,
        )
        .guarding_groups(guard);
        let mut area_rounds = Rounds {
            limit: 1,
            generator: &area,
            plain: None,
            lib: &lib,
            opts: &opts,
            region_cost: bound,
            widen: 0,
            widened: 0,
            checks: checks.as_ref(),
            phase: Some("remap"),
            label: "opt.remap_timing",
            undo: Some((REMAP_UNDO_FAILED, "a remap round")),
        };
        let mut hooks = AreaRemap {
            prov: &mut *view,
            st: &mut st,
            rows: &mut *rows,
            out: &mut out,
            cur,
            base_figs,
            noted_epsilon: &mut noted_epsilon,
            round,
            pending: None,
        };
        match sc_synth::rewrite::run_rounds(ctx, an, &mut area_rounds, &mut hooks) {
            Ok(_) => {}
            Err(RoundError::Round(diags)) => return Err(fail_in(ctx.env, diags, "the area remap")),
            Err(RoundError::Hook(d)) => return Err(d),
        }
        cur = hooks.cur;
    }
    out.end = cur;
    if unit.unit.is_some() {
        view.sync(ctx.db, &ctx.env.job)?;
        let f = view.figures()?;
        out.end.tns_ps = f.tns_ps - f.tns_boundary_ps;
    }
    {
        let end = ctx.db.snapshot();
        for d in blocked.diagnostics("opt.remap_timing", &end.design, &end.design) {
            ctx.env.emit(d);
        }
    }
    stop.clone_into(&mut out.stop);
    out.table_rebuilds = view.table_rebuilds();
    out.timer_rebuilds = view
        .timer_rebuilds()
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
    rows.finish(ctx, stop, &cur);
    // The gate state of a scratch run goes with it; the timer stays in the store for the caller.
    if keep_state {
        an.give_back(ctx.db, st);
    } else {
        an.discard(st);
    }
    end_timer(an, ctx.db, unit, prov);
    Ok(out)
}

/// The end of the lease of the timer of a run: it stays in `an` for a caller that leases it
/// again for the same design, but a unit run drops it (the next read of the unit has other
/// seeds, so it would hold a stale timer of the unit).
fn end_timer(
    an: &mut Analyses,
    db: &craft_db::Db,
    unit: &UnitRun<'_>,
    prov: craft_kernel::Lease<Timing>,
) {
    if unit.unit.is_some() {
        an.discard(prov);
    } else {
        an.give_back(db, prov);
    }
}

/// What the sizing and the figures of a round left for its judge.
struct Pending {
    created: Vec<InstId>,
    resized: Sized,
    after_remap: RemapFigures,
    after: RemapFigures,
    /// The figures of the timer after the sizing.
    f: Figures,
}

/// The rounds of the critical remap: what they keep across rounds and the sizing, the judge and
/// the bookkeeping of a round, for the round driver.
struct RemapRounds<'a> {
    prov: &'a mut GainView,
    st: &'a mut EngineState,
    rows: &'a mut Rows,
    out: &'a mut RemapTimingOut,
    cur: RemapFigures,
    /// The figures after the last kept round: what the area remap is judged against.
    base_figs: Figures,
    wns_fs: i64,
    /// The cells the kept rounds made.
    made: BTreeSet<InstId>,
    blocked: &'a mut crate::Blocked,
    noted_epsilon: &'a mut bool,
    marks: &'a craft_db::dont_touch::DontTouch,
    sizes: &'a Sizes,
    gain_target: f64,
    /// The band inside which the two ways of a round have the same worst slack
    /// (`opt.repair_timing.wns_band_pct` of the shortest clock period, the band of the setup
    /// repair), in the fixed point of the timer.
    tie_band_fs: i64,
    pending: Option<Pending>,
}

impl RemapRounds<'_> {
    fn push_round(
        &mut self,
        rep: &ScopeReport,
        p: &Pending,
        recovery: &Recovery,
        kept: bool,
    ) -> RemapFigures {
        let mut after = p.after;
        if recovery.cells > 0 {
            after.area_um2 += recovery.area_delta_um2;
            after.wns_ps = recovery.figures.wns_ps;
            after.tns_ps = recovery.figures.tns_ps;
        }
        self.out.rounds.push(RemapRound {
            regions: rep.regions,
            replaced: rep.replaced,
            created: rep.created,
            decomposed: rep.decomposed,
            sop_balanced: rep.sop_balanced,
            resized: p.resized.resized,
            recovered: recovery.cells,
            recovered_area_um2: recovery.area_delta_um2,
            unchanged: rep.unchanged,
            constant_left: rep.constant_left,
            constant_cover: rep.constant_cover,
            found: rep.found,
            unreadable: rep.unreadable,
            no_buffer: rep.no_buffer,
            skipped_larger: rep.skipped_larger,
            multi_output_replaced: rep.multi_output_replaced(),
            kept,
            after_remap: p.after_remap,
            after,
        });
        after
    }
}

impl RoundHooks for RemapRounds<'_> {
    fn parts(&mut self) -> (&mut dyn sc_timing::RegionTimer, &mut EngineState) {
        (&mut *self.prov, &mut *self.st)
    }

    fn begin(&mut self, cx: &Cx<'_>, round: u32, limit: u32) {
        cx.env.live.progress(u64::from(round), u64::from(limit) + 1);
    }

    fn sizes_unchanged(&self) -> bool {
        true
    }

    fn notes(&mut self, env: &mut craft_kernel::Env, _: Option<&NoopWhy>, rep: &ScopeReport) {
        emit_notes(env, rep, self.noted_epsilon);
    }

    fn replan(&mut self, _: &NoopWhy, rep: &ScopeReport, region_cost: u64) -> Option<u64> {
        // A region whose cover reads a constant is left as it is. When that stops the round,
        // the regions are cut four times smaller and the round is planned again (no commit), so
        // only the parts that read a constant are left: at most log4 of `map.region_cost`
        // retries, and the smaller bound stays for the rest.
        (rep.constant_left > 0 && region_cost > 1).then(|| (region_cost / 4).max(1))
    }

    fn no_edit(&mut self, cx: &mut Cx<'_>, round: u32, why: Option<&NoopWhy>, rep: &ScopeReport) {
        let what = no_edit_text(why, rep);
        self.out.rounds.push(no_edit_round(rep, self.cur));
        cx.env.emit(Diagnostic::new(
            REMAP_NO_GATE,
            format!("round {round} of the remap made no edit: {what}; the rounds end"),
        ));
    }

    fn after_splice(
        &mut self,
        cx: &mut Cx<'_>,
        _: &mut Analyses,
        edit: &mut RoundEdit<'_>,
    ) -> Result<Flow, Diagnostic> {
        let rep = edit.rep;
        let created: Vec<InstId> = rep.created_ids.iter().map(|x| x.1).collect();
        let after_two = (self.cur.two_output_cells + u64::from(rep.multi_after))
            .saturating_sub(u64::from(rep.multi_before));
        // The remap alone is the first commit of the round: its figures are read before the
        // sizing. A round with nothing spliced has the figures of the start of the round.
        let remap_f = if edit.spliced {
            let _sync = cx.env.live.phase("sync");
            Some(self.prov.figures()?)
        } else {
            None
        };
        let after_remap = match remap_f {
            Some(f0) => RemapFigures {
                wns_ps: f0.wns_ps,
                tns_ps: f0.tns_ps,
                area_um2: self.cur.area_um2 + edit.splice_delta,
                two_output_cells: after_two,
            },
            None => self.cur,
        };
        // Size what the round touched: the second commit of the round.
        let size_phase = cx.env.live.phase("size");
        let mut t = cx.db.begin();
        // The cells of the regions left as they are and the drivers of the leaf nets only grow.
        let mut grow_only: Vec<InstId> = rep.unchanged_ids.clone();
        let st = &*self.st;
        grow_only.extend(drivers_of(t.design(), st.view(), &rep.leaf_nets, &|i| {
            st.is_gate(i)
        }));
        let (marks, blocked) = (self.marks, &mut *self.blocked);
        // Every cell of `grow_only` is a gate of the state, and `exclude_marked` took the
        // marked gates out before the first round, so this guard holds no cell back and adds
        // nothing to `blocked`: a way of a round that is taken back (the judge, or the
        // comparison of the two ways) leaves no entry for the notes at the end of the run.
        grow_only.retain(|&i| {
            let free = !marks.inst(i);
            debug_assert!(free, "a marked cell is a gate of a region");
            if !free {
                blocked.add(crate::Object::Inst(i), crate::Fix::Resize);
            }
            free
        });
        let resized = {
            let prov = &*self.prov;
            let pl = |n| prov.port_load_ff(n);
            let rv = RoundView {
                nets: st.view(),
                port_load: &pl,
            };
            match size_by_gain(
                &mut t,
                &rv,
                self.sizes,
                &created,
                &grow_only,
                self.gain_target,
            ) {
                Ok(s) => s,
                Err(e) => {
                    drop(t);
                    return Err(e);
                }
            }
        };
        drop(size_phase);
        let f = if resized.resized > 0 {
            let change = t.commit("opt.remap_timing size");
            self.st.at(cx.db.snapshot().epoch);
            edit.notes.extend(change.notes);
            let _sync = cx.env.live.phase("sync");
            self.prov.sync(cx.db, &cx.env.job)?;
            self.prov.figures()?
        } else if let Some(f0) = remap_f {
            // Nothing to size: the figures after the remap are those of the round.
            drop(t);
            f0
        } else {
            drop(t);
            return Ok(Flow::NoEdit);
        };
        let after = RemapFigures {
            wns_ps: f.wns_ps,
            tns_ps: f.tns_ps,
            area_um2: self.cur.area_um2 + edit.splice_delta + resized.area_delta_um2,
            two_output_cells: after_two,
        };
        self.pending = Some(Pending {
            created,
            resized,
            after_remap,
            after,
            f,
        });
        Ok(Flow::Judge)
    }

    fn judge(&mut self, _: &mut Cx<'_>, _: &mut Analyses) -> Result<Verdict, Diagnostic> {
        let Some(p) = &self.pending else {
            return Ok(Verdict::TakeBack);
        };
        // The round is judged on its figures after the sizing, once.
        Ok(match p.f.wns_fixed {
            Some(a) if round_kept(self.wns_fs, a) => Verdict::Keep,
            _ => Verdict::TakeBack,
        })
    }

    fn kept(
        &mut self,
        cx: &mut Cx<'_>,
        an: &mut Analyses,
        edit: &mut RoundEdit<'_>,
    ) -> Result<Next, Diagnostic> {
        let Some(p) = self.pending.take() else {
            return Ok(Next::Stop("no_gate"));
        };
        let rep = edit.rep;
        for n in edit.notes.drain(..) {
            cx.env.emit(n);
        }
        // A kept round gives back the area that the sizing spent where there is slack.
        let mut cands = p.created.clone();
        cands.extend(p.resized.changed.iter().copied());
        // A cell that only grew has the master it had before the round as its floor.
        let made_now: BTreeSet<InstId> = p.created.iter().copied().collect();
        let floors: BTreeMap<InstId, LibCellId> = p
            .resized
            .changed
            .iter()
            .filter(|i| !made_now.contains(i))
            .filter_map(|&i| match *edit.snap.design.insts.master.get(i.raw()) {
                MasterRef::LibCell(c) => Some((i, c)),
                MasterRef::Module(_) => None,
            })
            .collect();
        let input = RecoverIn {
            sizes: self.sizes,
            floors: &floors,
            gain_target: self.gain_target,
            base: p.f,
        };
        let recovery = recover_area(cx, an, self.prov, self.st, &cands, &input, self.blocked)?;
        let f_wns = if recovery.cells > 0 {
            recovery.figures.wns_fixed
        } else {
            p.f.wns_fixed
        };
        let after = self.push_round(rep, &p, &recovery, true);
        let moves = [
            f64::from(rep.regions),
            f64::from(rep.replaced),
            f64::from(rep.created),
            f64::from(p.resized.resized),
            f64::from(rep.multi_output_replaced()),
        ];
        self.rows.put(cx, edit.round, 1.0, &after, moves);
        self.out.kept_rounds += 1;
        self.wns_fs = f_wns.unwrap_or(self.wns_fs);
        self.base_figs = if recovery.cells > 0 {
            recovery.figures
        } else {
            p.f
        };
        self.cur = after;
        for (_, i) in &rep.deleted_ids {
            self.made.remove(i);
        }
        self.made.extend(p.created);
        Ok(if START_RULE.done(self.wns_fs) {
            Next::Stop("met")
        } else {
            Next::Go
        })
    }

    fn undone(&mut self, cx: &mut Cx<'_>, edit: &mut RoundEdit<'_>) -> Result<Next, Diagnostic> {
        let Some(p) = self.pending.take() else {
            return Ok(Next::Stop("no_gain"));
        };
        let rep = edit.rep;
        let after = self.push_round(rep, &p, &Recovery::default(), false);
        let moves = [
            f64::from(rep.regions),
            f64::from(rep.replaced),
            f64::from(rep.created),
            f64::from(p.resized.resized),
            f64::from(rep.multi_output_replaced()),
        ];
        self.rows.put(cx, edit.round, 0.0, &after, moves);
        self.out.undone_rounds += 1;
        cx.env.emit(Diagnostic::new(
            REMAP_NO_GAIN,
            format!(
                "round {} of the remap was undone: worst slack {} -> {} ps",
                edit.round,
                show_ps(self.cur.wns_ps),
                show_ps(after.wns_ps)
            ),
        ));
        Ok(Next::Stop("no_gain"))
    }

    fn score(&self) -> Option<RoundScore> {
        let p = self.pending.as_ref()?;
        Some(RoundScore {
            wns_fs: p.f.wns_fixed?,
            area_fp: area_fp(p.after.area_um2),
        })
    }

    fn tie_band(&self) -> i64 {
        self.tie_band_fs
    }

    fn contested(&mut self, env: &mut craft_kernel::Env, round: u32, c: &Contest) {
        env.emit(Diagnostic::new(REMAP_BOTH_WAYS, both_ways_text(round, c)));
    }

    fn widened(
        &mut self,
        cx: &mut Cx<'_>,
        round: u32,
        doublings: u32,
        no_edit: Option<&ScopeReport>,
    ) {
        // A round with no edit has its row here; a round that was undone got it in `undone`.
        let what = if let Some(rep) = no_edit {
            self.out.rounds.push(no_edit_round(rep, self.cur));
            format!("made no edit: {}", no_edit_text(None, rep))
        } else {
            "was undone".to_owned()
        };
        cx.env.emit(Diagnostic::new(
            REMAP_WIDENED,
            format!(
                "round {round} of the remap {what}; the worst slack is {} ps and the next round reads {} times the critical band",
                show_ps(self.cur.wns_ps),
                1u64 << doublings.min(63)
            ),
        ));
    }
}

/// The mapping options of the covers of a round, from the knobs `map`: those of the remap rounds
/// and of the rounds of the placed restructuring.
pub(crate) fn cover_opts(map: &MapKnobs) -> MapOpts {
    MapOpts {
        cut_size: u8::try_from(map.cut_size).unwrap_or(4),
        priority_cuts: u16::try_from(map.priority_cuts).unwrap_or(8),
        node_limit: craft_bit::MAX_NODES,
        multi_output: map.multi_output == "on",
        scan: None,
        exact_passes: 2,
        exact_stop: false,
    }
}

/// The critical range in which a round leaves no cell with two outputs and one drive
/// (`map.multi_output_critical`, with `map.multi_output` on): the band of
/// `map.critical_range`, or none.
pub(crate) fn group_range(map: &MapKnobs) -> Option<sc_synth::rewrite::GroupRange> {
    let on = map.multi_output == "on" && map.multi_output_critical;
    sc_synth::rewrite::Hooks::current().group_range(on.then_some(sc_synth::rewrite::GroupRange {
        share: map.critical_range,
        narrow: map.critical_narrow,
        any_family: false,
        no_seeds: false,
    }))
}

/// Why a round of the remap made no edit, for its note.
fn no_edit_text(why: Option<&NoopWhy>, rep: &ScopeReport) -> String {
    match why {
        Some(NoopWhy::NoGate(n)) => format!("no gate is in the scope ({n} gates)"),
        Some(NoopWhy::NoRegion) => format!(
            "none of {} regions was remapped: {} could not be read, {} need a buffer the libraries lack, {} read a constant net of the timer or have a cover that reads a constant ({} of them the cover)",
            rep.found, rep.unreadable, rep.no_buffer, rep.constant_left, rep.constant_cover
        ),
        Some(NoopWhy::Unchanged) => String::new(),
        None => format!(
            "every one of {} regions has the cells its cover gives and no cell needs another size",
            rep.unchanged
        ),
    }
}

/// The text of `OPT0233` for round `round`.
#[allow(
    clippy::cast_precision_loss,
    reason = "figures of a note, far below 2^53"
)]
fn both_ways_text(round: u32, c: &Contest) -> String {
    let show = |s: &RoundScore| {
        format!(
            "worst slack {} ps and area {:.3} um2",
            show_ps(Some(sc_timing::path::TNS_SCALE.to_f64(s.wns_fs))),
            s.area_fp as f64 / 1000.0
        )
    };
    let plain = c.plain.as_ref().map_or_else(
        || "the round without them makes no edit".to_owned(),
        |p| format!("{} without them", show(p)),
    );
    format!(
        "round {round} of the remap took an arrival-driven form in {} regions and was run without the forms too: {} with the forms, {plain}; the round {} the forms stays",
        c.decomposed,
        show(&c.forms),
        if c.forms_kept { "with" } else { "without" }
    )
}

/// What the area remap decided about its round.
struct AreaPending {
    kept: bool,
    after: RemapFigures,
    after_area: f64,
}

/// The one round of the area remap, for the round driver: kept only when the figures are no
/// worse and the area is smaller.
struct AreaRemap<'a> {
    prov: &'a mut GainView,
    st: &'a mut EngineState,
    rows: &'a mut Rows,
    out: &'a mut RemapTimingOut,
    cur: RemapFigures,
    base_figs: Figures,
    noted_epsilon: &'a mut bool,
    /// The rounds of the loop before it: the area remap is the row after them.
    round: u32,
    pending: Option<AreaPending>,
}

impl RoundHooks for AreaRemap<'_> {
    fn parts(&mut self) -> (&mut dyn sc_timing::RegionTimer, &mut EngineState) {
        (&mut *self.prov, &mut *self.st)
    }

    fn notes(&mut self, env: &mut craft_kernel::Env, _: Option<&NoopWhy>, rep: &ScopeReport) {
        emit_notes(env, rep, self.noted_epsilon);
    }

    fn replan(&mut self, _: &NoopWhy, _: &ScopeReport, _: u64) -> Option<u64> {
        None
    }

    fn no_edit(&mut self, _: &mut Cx<'_>, _: u32, _: Option<&NoopWhy>, rep: &ScopeReport) {
        if rep.skipped_larger > 0 {
            self.out.area_remap = Some(AreaRemapOut {
                regions: rep.regions,
                regions_kept: 0,
                regions_skipped: rep.skipped_larger,
                replaced: 0,
                created: 0,
                kept: false,
                area_delta_um2: 0.0,
            });
        }
    }

    fn after_splice(
        &mut self,
        cx: &mut Cx<'_>,
        _: &mut Analyses,
        edit: &mut RoundEdit<'_>,
    ) -> Result<Flow, Diagnostic> {
        let rep = edit.rep;
        let f = self.prov.figures()?;
        let after_area = self.cur.area_um2 + edit.splice_delta;
        let kept = area_kept(
            &f,
            &self.base_figs,
            area_fp(self.cur.area_um2),
            area_fp(after_area),
        );
        let after = RemapFigures {
            wns_ps: f.wns_ps,
            tns_ps: f.tns_ps,
            area_um2: after_area,
            two_output_cells: (self.cur.two_output_cells + u64::from(rep.multi_after))
                .saturating_sub(u64::from(rep.multi_before)),
        };
        let moves = [
            f64::from(rep.regions),
            f64::from(rep.replaced),
            f64::from(rep.created),
            0.0,
            0.0,
        ];
        self.rows.put(
            cx,
            self.round + 1,
            if kept { 1.0 } else { 0.0 },
            &after,
            moves,
        );
        self.out.area_remap = Some(AreaRemapOut {
            regions: rep.regions,
            regions_kept: rep.spliced,
            regions_skipped: rep.skipped_larger,
            replaced: rep.replaced,
            created: rep.created,
            kept,
            area_delta_um2: edit.splice_delta,
        });
        self.pending = Some(AreaPending {
            kept,
            after,
            after_area,
        });
        Ok(Flow::Judge)
    }

    fn judge(&mut self, _: &mut Cx<'_>, _: &mut Analyses) -> Result<Verdict, Diagnostic> {
        Ok(if self.pending.as_ref().is_some_and(|p| p.kept) {
            Verdict::Keep
        } else {
            Verdict::TakeBack
        })
    }

    fn kept(
        &mut self,
        cx: &mut Cx<'_>,
        _: &mut Analyses,
        edit: &mut RoundEdit<'_>,
    ) -> Result<Next, Diagnostic> {
        if let Some(p) = self.pending.take() {
            self.cur = p.after;
        }
        for n in edit.notes.drain(..) {
            cx.env.emit(n);
        }
        Ok(Next::Go)
    }

    fn undone(&mut self, cx: &mut Cx<'_>, _: &mut RoundEdit<'_>) -> Result<Next, Diagnostic> {
        if let Some(p) = self.pending.take() {
            cx.env.emit(Diagnostic::new(
                REMAP_AREA_UNDONE,
                format!(
                    "the area remap was undone: worst slack {} -> {} ps, area {:.3} -> {:.3} um2",
                    show_ps(self.cur.wns_ps),
                    show_ps(p.after.wns_ps),
                    self.cur.area_um2,
                    p.after_area
                ),
            ));
        }
        Ok(Next::Go)
    }
}

/// Emits the notes of a round, the note about the epsilon (`SYN0461`, `SYN0465`) once.
fn emit_notes(env: &mut craft_kernel::Env, rep: &ScopeReport, noted_epsilon: &mut bool) {
    for n in &rep.notes {
        let epsilon = matches!(n.code().as_str(), "SYN0461" | "SYN0465");
        if epsilon && *noted_epsilon {
            continue;
        }
        *noted_epsilon |= epsilon;
        env.emit(n.clone());
    }
}

/// What the area recovery after a kept round did.
#[derive(Default)]
struct Recovery {
    /// The cells made smaller.
    cells: u32,
    /// The change of the cell area, in um^2.
    area_delta_um2: f64,
    /// The figures after the last pass that was kept.
    figures: Figures,
}

/// What the area recovery reads besides the design and the timer.
struct RecoverIn<'a> {
    sizes: &'a Sizes,
    /// For a cell that only grew (a leaf driver, a cell of a region left as it is), the master it
    /// had before the round: its lower bound.
    floors: &'a BTreeMap<InstId, LibCellId>,
    /// `timing.gain_target`: a driver whose net is in the tree regime of the step model (a load
    /// above it times the input capacitance of the largest cell of its family) does not shrink.
    gain_target: f64,
    /// The figures after the round: a pass is kept only when none of them gets worse.
    base: Figures,
}

/// Whether the figures `now` are no worse than `base`: the worst slack at or above the smaller
/// of the base and zero (a met design may spend its slack), the total negative slack not more
/// negative, the number of violating endpoints not larger.
fn no_worse(now: &Figures, base: &Figures) -> bool {
    no_worse_above(now, base, 0)
}

/// `no_worse` with the worst slack held to `floor_fixed` (in the fixed point of the figures)
/// in place of zero: the worst slack at or above the smaller of the base and the floor.
#[must_use]
pub fn no_worse_above(now: &Figures, base: &Figures, floor_fixed: i64) -> bool {
    let wns_ok = match (now.wns_fixed, base.wns_fixed) {
        (Some(n), Some(b)) => n >= b.min(floor_fixed),
        (None, _) => false,
        (Some(_), None) => true,
    };
    wns_ok && now.tns_fixed >= base.tns_fixed && now.violators <= base.violators
}

/// Whether the drive `to` is below `floor`, the master a cell that only grows had before the
/// round (none for a cell the round made): smaller by area.
fn below_floor(libs: &craft_db::LibSet, floor: Option<LibCellId>, to: LibCellId) -> bool {
    floor.is_some_and(|f| {
        let area = |c: LibCellId| libs.master(c).area_um2.unwrap_or(0.0);
        area(to) < area(f) - 1e-9
    })
}

/// Area recovery under the required times (Chen and Chu 2004), after the sizing of a kept
/// round: the cells `cands` (the cells the round made and the cells its sizing changed), in
/// topological order, each take the next smaller drive of their family when
/// - the drive is not below the master the cell had before the round, for a cell that only grows
///   (a leaf driver, a cell of a region left as it is);
/// - its output nets are not in the tree regime of the step model ([`in_tree_regime`]: a load
///   above `timing.gain_target` times the input capacitance of the largest cell of its family,
///   which the timer prices as an ideal tree with no area); and
/// - the cone of the move keeps every endpoint it reaches met, or no worse than it is
///   ([`crate::remap::downsize_fits`], which counts the losses of the moves of the pass).
///
/// The moves of a pass are one transaction and one sync. The pass is kept only when none of the
/// worst slack, the total negative slack and the number of violating endpoints is worse than
/// after the last kept pass ([`no_worse`]); else it is undone (without its notes) and the
/// recovery ends. The passes end when one takes no cell.
///
/// Serial: `Timer::evaluate` takes `&mut Timer`, so one timer judges one move at a time, and the
/// acceptance of a move depends on the budget of the moves accepted before it. The work of a
/// pass is the candidates times the cone of a move (at most `CONE_LIMIT` vertices each) and one
/// sync of the edit; the passes are at most the number of drives of a family.
///
/// # Errors
/// The errors of the timer and the transaction.
fn recover_area(
    ctx: &mut Cx<'_>,
    an: &mut Analyses,
    prov: &mut GainView,
    st: &mut EngineState,
    cands: &[InstId],
    input: &RecoverIn<'_>,
    blocked: &mut crate::Blocked,
) -> Result<Recovery, Diagnostic> {
    let _phase = ctx.env.live.phase("recover");
    let mut out = Recovery::default();
    let marks = prov.dont_touch();
    let mut base = input.base;
    loop {
        let snap = ctx.db.snapshot();
        let d = &snap.design;
        let Some(libs) = d.libs.as_deref() else {
            break;
        };
        // One placement view for the pass: the committed design as it is now.
        let place = craft_db::DesignPlacement::of(ctx.db.id(), &snap);
        let area = |c: LibCellId| libs.master(c).area_um2.unwrap_or(0.0);
        let mut budget = SlackBudget::default();
        let mut picks: Vec<(InstId, LibCellId)> = Vec::new();
        let mut saved = 0.0;
        for i in topo_order(d, cands) {
            if !d.insts.is_alive(i) {
                continue;
            }
            let MasterRef::LibCell(cur) = *d.insts.master.get(i.raw()) else {
                continue;
            };
            if marks.inst(i) {
                blocked.add(crate::Object::Inst(i), crate::Fix::Resize);
                continue;
            }
            let Some(to) = input.sizes.smaller(cur).next() else {
                continue;
            };
            if below_floor(libs, input.floors.get(&i).copied(), to) {
                continue;
            }
            let tree = {
                let pl = |n| prov.port_load_ff(n);
                let unit = |c| prov.tree_unit_ff(c);
                let rv = RoundView {
                    nets: st.view(),
                    port_load: &pl,
                };
                in_tree_regime(d, &rv, &unit, i, input.gain_target)?
            };
            if !tree && downsize_fits(prov, &place, i, to, &mut budget, &ctx.env.job)? {
                saved += area(to) - area(cur);
                picks.push((i, to));
            }
        }
        if picks.is_empty() {
            break;
        }
        let mark = an.mark(ctx.db, &mut []);
        let mut t = ctx.db.begin();
        for &(i, to) in &picks {
            if let Err(e) = t.set_master(i, MasterRef::LibCell(to)) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
        }
        let change = t.commit("opt.remap_timing recover");
        st.at(ctx.db.snapshot().epoch);
        prov.sync(ctx.db, &ctx.env.job)?;
        let f = prov.figures()?;
        if !no_worse(&f, &base) {
            take_back(
                ctx,
                an,
                mark,
                prov,
                &mut [],
                &REMAP_RECOVER_UNDO_FAILED,
                "a pass of the area recovery",
            )?;
            break;
        }
        an.release(ctx.db, mark, &mut [])?;
        for n in change.notes {
            ctx.env.emit(n);
        }
        out.cells += u32::try_from(picks.len()).unwrap_or(u32::MAX);
        out.area_delta_um2 += saved;
        out.figures = f;
        base = f;
    }
    Ok(out)
}

/// Takes the commits since `mark` back (the database and the hooks of `held`, then one sync of
/// the timer view); `code` is the error when the database cannot take them back and `what` names
/// them.
fn take_back(
    ctx: &mut Cx<'_>,
    an: &mut Analyses,
    mark: craft_kernel::Mark,
    prov: &mut GainView,
    held: &mut [&mut dyn craft_kernel::Rollback],
    code: &Code,
    what: &str,
) -> Result<(), Diagnostic> {
    an.back_to(ctx.db, mark, held).map_err(|e| {
        Diagnostic::new(
            code.clone(),
            format!("{what} could not be taken back: {}", e.message),
        )
    })?;
    prov.sync(ctx.db, &ctx.env.job)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_round_is_kept_only_when_the_worst_slack_is_strictly_better() {
        assert!(round_kept(-300_000, -250_000));
        assert!(!round_kept(-300_000, -300_000));
        assert!(!round_kept(-300_000, -300_001));
    }

    #[test]
    fn the_area_remap_is_kept_only_with_no_worse_figures_and_less_area() {
        let neg = |w: i64| figures(Some(w), w.min(0), u64::from(w < 0));
        assert!(area_kept(&neg(-100_000), &neg(-100_000), 1000, 990));
        assert!(!area_kept(&neg(-100_001), &neg(-100_000), 1000, 900));
        // A met design keeps the area remap while it stays met, and not when it is not.
        assert!(area_kept(&neg(1_000), &neg(500_000), 1000, 900));
        assert!(area_kept(&neg(0), &neg(500_000), 1000, 900));
        assert!(!area_kept(&neg(-1), &neg(500_000), 1000, 900));
        assert!(!area_kept(&neg(-90_000), &neg(-100_000), 1000, 1000));
        // The worst path is elsewhere and unchanged, but an endpoint that was met goes
        // negative: the total negative slack and the violators grow, so it is undone.
        let before = figures(Some(-50_000), -50_000, 1);
        let pushed = figures(Some(-50_000), -80_000, 2);
        assert!(!area_kept(&pushed, &before, 1000, 900));
        assert!(area_kept(&before, &before, 1000, 900));
    }

    /// The floor of a cell that only grew: no drive below the master it had, by area.
    #[test]
    fn a_cell_that_only_grew_is_not_taken_below_the_master_it_had() {
        let libs = crate::rewrite::fixtures::sky130();
        let cell = |n: &str| libs.cell(&format!("sky130_fd_sc_hd__{n}")).unwrap();
        let floor = Some(cell("nand2_2"));
        assert!(below_floor(libs, floor, cell("nand2_1")));
        assert!(!below_floor(libs, floor, cell("nand2_2")));
        assert!(!below_floor(libs, floor, cell("nand2_4")));
        // A cell the round made has no floor.
        assert!(!below_floor(libs, None, cell("nand2_1")));
    }

    fn figures(wns: Option<i64>, tns: i64, violators: u64) -> Figures {
        Figures {
            wns_fixed: wns,
            tns_fixed: tns,
            wns_ps: None,
            tns_ps: 0.0,
            tns_boundary_ps: 0.0,
            violators,
        }
    }

    #[test]
    fn a_recovery_pass_is_kept_only_when_no_figure_gets_worse() {
        let base = figures(Some(-100), -500, 4);
        assert!(no_worse(&base, &base));
        assert!(no_worse(&figures(Some(-100), -400, 3), &base));
        // Each figure alone refuses it.
        assert!(!no_worse(&figures(Some(-101), -500, 4), &base));
        assert!(!no_worse(&figures(Some(-100), -501, 4), &base));
        assert!(!no_worse(&figures(Some(-100), -500, 5), &base));
        assert!(!no_worse(&figures(None, -500, 4), &base));
        // A met design may spend its slack while it stays met, and no further.
        let met = figures(Some(900), 0, 0);
        assert!(no_worse(&figures(Some(0), 0, 0), &met));
        assert!(!no_worse(&figures(Some(-1), 0, 0), &met));
        // Not worse by the worst slack, worse by the number of violators.
        assert!(!no_worse(&figures(Some(900), 0, 1), &met));
    }

    #[test]
    fn a_cell_that_only_grows_keeps_the_master_it_had_as_its_floor() {
        let libs = crate::rewrite::fixtures::sky130();
        let cell = |n: &str| libs.cell(&format!("sky130_fd_sc_hd__{n}")).unwrap();
        // It had a `nand2_2`: `nand2_1` is below the floor, `nand2_2` and larger are not; a cell
        // the round made has none.
        let floor = Some(cell("nand2_2"));
        assert!(below_floor(libs, floor, cell("nand2_1")));
        assert!(!below_floor(libs, floor, cell("nand2_2")));
        assert!(!below_floor(libs, floor, cell("nand2_4")));
        assert!(!below_floor(libs, None, cell("nand2_1")));
    }

    #[test]
    fn the_start_rule_decides_a_met_start() {
        assert!(START_RULE.done(5_000));
        assert!(START_RULE.done(0));
        assert!(!START_RULE.done(-1));
    }
}

#[cfg(test)]
mod model_tests {
    use super::*;
    use craft_api::knob::{KnobValue, KnobValues};
    use sc_synth::WireModel as _;

    #[test]
    fn m1_has_no_model_wire() {
        assert_eq!(GAIN_MODEL, "m1");
        assert_eq!(NoWire.name(), "none");
        assert!(measured_error().is_none());
    }

    #[test]
    fn a_knob_at_the_value_of_the_model_gets_no_note() {
        let mut k = KnobValues::new();
        k.insert("timing.gain_target".into(), KnobValue::Float(4.0));
        k.insert("map.gain".into(), KnobValue::Float(4.0));
        k.insert("map.fanout_term".into(), KnobValue::Bool(true));
        k.insert("timing.buffered".into(), KnobValue::Str("off".into()));
        let notes = fixed_notes(
            GAIN_MODEL,
            &k,
            &Regime::cover_fixed(TimingKnobs::default().gain_target),
        );
        assert_eq!(notes, Vec::<Diagnostic>::new());
    }
}
