//! The restructuring of the critical logic of a placed netlist against the placed timer: the
//! phase `restructure` of `optimize` (Singh et al. 1988: remap the epsilon-critical region and
//! judge the whole round, here on the placement and after the repair of the new cells).
//!
//! The other moves of the placed optimisation keep every cell function (a size, a pin swap, a
//! buffer, a copy of a gate). This pass changes the cells that make the logic of a region: a
//! complex gate is split into simpler cells or made from them, an inverter is taken into the
//! cell beside it, and a cell with two outputs is made from single-output cells or the other
//! way round, whatever the cover for delay gives. The cover is structural: it reads the logic
//! of a region in one form and chooses cells for that form. The form is chosen before it: a
//! region whose cover misses a required time is also covered in its arrival-driven form, in
//! which the AND trees are built again with the latest leaf nearest the output
//! (`sc_synth::map::decompose`: the balancing of `craft_logic::balance`, the port of
//! `Abc_NtkBalance` of ABC, with the arrival of each leaf as its level in gate delays of the
//! cover model), and with `opt.restructure.sop` a third time in its sum-of-products form (the
//! SOP balancing of `craft_logic::sop_balance`, which also looks through the complemented edges
//! of a chain of selects), and the cover with the highest worst output slack by its own times
//! is spliced.
//! The region check compares the region as it was with the spliced cells, so it covers the
//! decomposition too.
//!
//! A fresh cover is the smallest cell of each function, and a netlist the setup repair has
//! worked is sized cell by cell. Judged right after its splice, a cover of such a netlist is
//! slower nearly every time, also where its structure is the better one. So a round is a
//! block, the setup repair sizes it, and the judge comes after the repair:
//!
//! 1. the seeds are the gates whose slack on the placed timer is below the margin
//!    (`opt.repair_timing.setup_margin`, 0 by default) and within the band
//!    of the worst setup slack (`opt.restructure.band_pct` percent of the shortest clock
//!    period), so a wall of endpoints near the worst is worked as one set;
//! 2. the regions grow from the seeds by `map.scope_halo` levels of fan-in gates and are cut by
//!    `opt.restructure.region_cost` (the round driver of the synthesis remap,
//!    `sc_synth::rewrite::run_rounds`, one round of it with the critical `RemapGenerator` on
//!    [`sc_timing::PlacedRegions`]);
//! 3. each region is covered for delay and then for area under the required times, with the
//!    arrivals, the required times and the loads the placed timer has at its boundary, the
//!    wires of the placement included (`Reads::boundary` of `sc-timing` says what they hold).
//!    An output of a region whose slack is more than the band above the worst slack is asked
//!    for no more than that slack (`PlacedRegions::hold_required`), so the cover takes the
//!    smallest cells there and the fastest ones on the outputs in the band;
//! 4. all covers are spliced in one commit and the new cells are placed in its transaction
//!    ([`place_created`]): the new driver of an output net of a region where the cell that
//!    drove the net was, every other cell at the centroid of the pins it is connected to, and
//!    each inside the die;
//! 5. the design-rule repair and then the setup repair run on the result (the passes
//!    `repair_design` and `repair_setup` with their knobs, the stall step of the setup repair
//!    included; `crate::RepairDesign`, `crate::engine::RepairSetup`), never a second repair.
//!    The new cells keep the size the cover gave them until then: the design-rule repair
//!    sizes or buffers a cell that breaks a limit, the setup repair sizes the cells its
//!    endpoints need, and a cell off the critical paths stays small. Sizing every new cell to
//!    a gain before the repair costs area the repair does not give back. The setup repair
//!    makes cells larger and moves sinks, and its moves hold the capacitance limit of the net
//!    in front but not the slew at its other loads, so it can put a net it did not edit over
//!    a limit. When the timing after it is a gain and the nets the covers touched or the
//!    design have more design-rule violations than before the round, the design-rule repair
//!    runs once more (`OPT0230`) before the judge;
//! 6. the block is kept when the placed timer after the repair has a worst slack more than
//!    `opt.repair_timing.wns_band_pct` of the shortest clock period above the one before the
//!    round (`gains`, `crate::engine::legacy::beyond_band`: inside that band the setup repair
//!    reads two worst slacks as the same), or the design meets, and neither the nets the
//!    covers touched nor the design as a whole have more design-rule violations than before
//!    (`OPT0167`; the second count is for the sinks the repair moved to a new net). With
//!    `opt.restructure.judge_total` a block whose worst slack ends at most that band below the
//!    highest worst slack at the start of a round of the phase is also kept for a higher total
//!    negative slack (`OPT0298`, `OPT0299` for a repair round). Otherwise the whole
//!    block, the covers and the repair, is taken back through the journal and the rounds end
//!    (`OPT0160`); the notes and metrics of its repairs are dropped with it. A kept round
//!    is followed by the next, up to `opt.restructure.rounds`;
//! 7. a block that is taken back and had a region spliced in an arrival-driven form does not end
//!    the rounds: the round runs once more from the same state with no form (`OPT0234`, steps
//!    1 to 6 with `Setup::again`), because a form is chosen by the times of its cover and the
//!    repair may not confirm them. That second run is kept or ends the rounds like any round.
//!    It costs one more repair, so it never runs beside the first: only after a take-back, at
//!    most once per round number, and it is not counted against `opt.restructure.rounds`.
//!    With `opt.restructure.region_judge` (the default) a block that is taken back and has
//!    regions that ended faster and regions that did not runs once more on the cells of the
//!    faster ones instead (`OPT0292`, `regions_again`, `Setup::only`): the delay through each
//!    spliced region is read before the covers and after the repair (`region_delay`). A
//!    block that is not kept has about as many regions of each kind, because the repair
//!    sizes a path as a whole and gives its gain to some of the regions on it; the run
//!    without the slower ones changes fewer cells and is kept in most cases. A block whose
//!    regions are all of one kind has the second run with no form.
//!
//! The phase does nothing on a design that meets its timing (`OPT0161`), and stops when a
//! round reaches it. A design meets its timing when its worst slack is at or above the margin
//! `opt.repair_timing.setup_margin` (`goal`): the setup repair of a round works every
//! endpoint to the margin, so the start, the judge and the stop of the rounds and of the
//! repair rounds, the seeds and the slack an output above the band is asked for read the same
//! margin. At the default margin of 0 that is a worst slack of zero or more.
//!
//! 8. after the rounds, at most `opt.restructure.repair_rounds` repair rounds (6 by
//!    default, 0 runs none): the design-rule repair and the setup repair run again on the design as it
//!    is, with no cover before them. A call of the setup repair ends on the state of its
//!    search, so a new call can gain where the last one stopped. With
//!    `opt.restructure.repair_rebuffer` (the default) a repair round first builds the buffer
//!    trees of the roots below slack 0 again, with no area bound (the body of the pass
//!    `rebuffer`, [`crate::buffering::rebuffer::run`], never a second builder; `OPT0262`): the
//!    buffer move of the setup repair plans one net and leaves the buffers behind it, so
//!    after a search a tree is a chain of single moves, and the repair that follows sizes
//!    the tree that replaces it. A repair round is a block
//!    with the judge of step 6 and its own notes: kept (`OPT0256`) or taken back, which ends
//!    the repair rounds (`OPT0257`, or `OPT0258` for the design rules after one more
//!    design-rule repair, `OPT0259`). `OPT0260` says the limit ended rounds that still
//!    gained. No repair round runs when the rounds ended on a design that meets its timing
//!    or has no worst slack, and none starts once the worst slack is at or above the margin.
//!    The trees built again are those of the roots below slack 0, whatever the margin: the
//!    pass `rebuffer` reads a failing root as one below zero.
//!
//! The cover model is the gain line of the synthesis remap (`sc_synth::CellLine`) at
//! `timing.gain_target`, without the fanout term: the delay of a cell is that of its family
//! driving `gain` times its input capacitance, since the repair that follows sizes each cell
//! to its load. With `map.cell_gain = load` the line reads the load of a node
//! (`sc_synth::CellGain::Load`): the gain the load gives, between 1 and the target, and the
//! line of the largest cell of the sizing family where that cell cannot reach the target. The Liberty tables at the loads of the placement (`sc_synth::TableLine`) price
//! the smallest cell of a function at a load that cell will not keep. The load of a root of a
//! region is the load the placed timer gives, with its wire; a net inside a cover is its pins
//! only (`sc_synth::NoWire`: the cells of a cover are placed after it). The cover carries no
//! slews. The judge reads the placed timer after the repair, so the model decides the cover
//! only.
//!
//! What a region never holds: a gate `set_dont_touch` marks or with a pin on a marked net
//! ([`crate::guard::exclude_marked`]), a gate on a constant net of the timer, a gate with a pin
//! in the clock network, a cell the hold repair inserted, a cell with a fixed place, and what is
//! no gate for the engine (a sequential cell, a tie cell, a cell the RTL instantiates, a kept
//! cell, a module instance, a cell whose function a region does not read). A gate is known by
//! what it is, not by its name (`FixedCells::with_any_name`): a netlist of another writer has
//! other names than `g<k>`. The combinational cells left out on purpose (kept, instantiated by
//! the RTL, a function a region does not read, an input that is not connected) are counted
//! once per run (`OPT0250`). A pad or a macro block is no gate, whatever its function.
//! `synth.dont_use` cells are no candidates of a cover. A region with a cell whose
//! logic no usable cell covers (one output of a half adder cell in a library with no XOR cell)
//! is left as it is (`SYN0437`).
//!
//! Buffers and inverters are gates here whatever their names
//! (`FixedCells::with_repeaters`), also those a design-rule repair inserted: a region reads a
//! buffer as the wire it is, so the cover sees through it and decides again whether the net
//! needs a cell. A cell a cover makes in the place of a repair buffer has the origin of the
//! netlist.
//!
//! Parallel and serial: the slack reads and the covers and region checks of a round run in
//! parallel (waves of regions, results in region order); the count of `OPT0250` (one pass over
//! the instances, once per run, as the read of the gate list is), the plan, the timer reads of each
//! region, the splices, the placement of the new cells and the syncs are serial and as long
//! as the edit. The guards are one pass over the gates of the design per round and the
//! design-rule counts of the judge two passes over its nets per round, both
//! small beside the repair of the round, which is the cost of the phase and has the parallel
//! structure of `repair_setup`. Peak memory is the wave size times the largest region
//! (`opt.restructure.region_cost`), plus the gate list and net view of `EngineState`, the pin
//! tables of the timer view, the diagnostics of the repairs of one round (held until the
//! round is judged) and the journal of the database. A group of the journal keeps the design
//! before and after its commit, which share every chunk of a column the commit did not write
//! (`craft_db::Column`, 65 536 rows a chunk): a commit costs a copy of each chunk it writes, not
//! its edits, and the setup repair commits once for each move. So the journal of a block that
//! is open is its commits times the chunks one writes (measured on the design page), the
//! working set of its repair, and it is needed until the block is judged, because a block
//! that is not kept is taken back through it. A block that is kept is never taken back in
//! part, so its commits are joined into one group when it is judged (`keep_block`,
//! `Db::release_mark_joined`): that group keeps the two ends of the block, at most two copies
//! of each chunk the block wrote, and the operations, which are as long as the edits. The
//! bound of the phase is the journal of one open block plus, for each kept block (at most
//! `opt.restructure.rounds` plus `opt.restructure.repair_rounds`), one copy of the chunks it
//! wrote, at most the tables of the netlist. The output is the same at any thread count: every
//! parallel step writes one slot per input, in input order.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_bit::{BIT, BitIr};
use craft_core::geom::{Orient, Point};
use craft_core::id::{InstId, ModuleId, NetId};
use craft_core::names::NameLookup as _;
use craft_db::library::PinDirection;
use craft_db::{InstOrigin, MasterRef, PlaceStatus, PortDir};
use craft_kernel::{Analyses, Cx, Env, fail_in};
use craft_pass::{CheckKind, IrKind, Pass, PassMeta};
use craft_sat::SatKnobs;
use sc_check::CheckKnobs;
use sc_synth::NetlistSubject;
use sc_synth::net_region::NetView;
use sc_synth::rewrite::{
    EngineState, Flow, Next, NoopWhy, RemapGenerator, RoundEdit, RoundError, RoundHooks, Rounds,
    ScopeReport, Selector, Verdict, fixed_names,
};
use sc_synth::{
    CellLine, CutRank, Decompose, DontUse, MapKnobs, MatchLib, NoWire, RegionRun, Relax,
};
use sc_timing::path::TNS_SCALE;
use sc_timing::{Figures, HfnKnobs, PlacedRegions, RegionTimer as _, Rules, Timing, TimingKey};
use schemars::JsonSchema;
use serde::Serialize;

use crate::codes::{
    REPAIR_ROUND_KEPT, REPAIR_ROUND_KEPT_TOTAL, REPAIR_ROUND_LIMIT, REPAIR_ROUND_NO_GAIN,
    REPAIR_ROUND_REBUFFERED, REPAIR_ROUND_RULES, REPAIR_ROUND_RULES_AGAIN,
    REPAIR_ROUND_UNDO_FAILED, RESTRUCTURE_AGAIN, RESTRUCTURE_FORM_UNCOVERED, RESTRUCTURE_KEPT,
    RESTRUCTURE_KEPT_TOTAL, RESTRUCTURE_LEFT_OUT, RESTRUCTURE_MET, RESTRUCTURE_NO_GAIN,
    RESTRUCTURE_NO_GATE, RESTRUCTURE_NO_SLACK, RESTRUCTURE_NO_UNIT, RESTRUCTURE_REGIONS_AGAIN,
    RESTRUCTURE_ROUND_LIMIT, RESTRUCTURE_RULES, RESTRUCTURE_RULES_AGAIN, RESTRUCTURE_SIZED,
    RESTRUCTURE_UNDO_FAILED,
};
use crate::engine::legacy::{band_of, beyond_band, in_band, shortest_period};
use crate::hooks::{RestructureFault, armed};
use crate::{OptBufferKnobs, OptKnobs, OptRepairTimingKnobs, OptRestructureKnobs};

/// The name of the model the seeds are picked under, for the notes of the selector.
const PLACED_MODEL: &str = "placed";

/// The figures of the design at a point.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct RestructureFigures {
    /// The worst setup slack in ps on the placed timer, `null` without a timed endpoint.
    pub wns_ps: Option<f64>,
    /// The total negative setup slack in ps.
    pub tns_ps: f64,
    /// The endpoints with a negative setup slack.
    pub violating: u64,
    /// The cell area of the design in um^2.
    pub area_um2: f64,
}

/// One round.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RestructureRound {
    /// The regions the round grew from the critical gates.
    pub found: u32,
    /// The regions covered.
    pub regions: u32,
    /// The regions whose cover is their cells.
    pub unchanged: u32,
    /// The cells replaced by the covers.
    pub replaced: u32,
    /// The cells the covers made.
    pub created: u32,
    /// The regions spliced in an arrival-driven form.
    pub decomposed: u32,
    /// Of those, the regions spliced in their sum-of-products form.
    pub sop_balanced: u32,
    /// Whether the round was kept.
    pub kept: bool,
    /// The figures after the covers, before the setup repair of the round.
    pub covered: RestructureFigures,
    /// The figures after the repair of the round that the judge read (before the round is
    /// taken back): after the setup repair, or after the second design-rule repair of a round
    /// that it mended.
    pub after: RestructureFigures,
}

/// The output of the phase `restructure` of `optimize`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, JsonSchema)]
pub struct RestructureOut {
    /// The band of the worst slack in ps the seeds are taken from.
    pub band_ps: f64,
    /// The gates left out of the last round because they touch a constant net of the timer.
    pub constant_gates: u32,
    /// The gates left out of the last round because they are in the clock network, were
    /// inserted by the hold repair or have a fixed place.
    pub held_gates: u32,
    /// The figures before the first round.
    pub start: RestructureFigures,
    /// The figures at the end.
    pub end: RestructureFigures,
    /// The rounds, kept or undone. A round with an arrival-driven form that was taken back and
    /// ran again with no form has two entries with its number.
    pub rounds: Vec<RestructureRound>,
    /// The rounds kept.
    pub kept_rounds: u64,
    /// The rounds undone.
    pub undone_rounds: u64,
    /// The regions the kept rounds spliced.
    pub regions: u64,
    /// The cells the covers of the kept rounds replaced.
    pub replaced: u64,
    /// The cells the covers of the kept rounds made.
    pub created: u64,
    /// How it stopped: `met`, `no_slack`, `no_gain`, `rules`, `no_gate` or `limit`. A round that
    /// was taken back and runs again with no arrival-driven form is no stop.
    pub stop: String,
    /// The repair rounds that followed the rounds (`opt.restructure.repair_rounds`), kept or
    /// undone.
    pub repair_rounds: Vec<RepairRound>,
    /// The repair rounds kept.
    pub kept_repair_rounds: u64,
    /// How the repair rounds stopped: `off` (none allowed), `none` (the rounds ended on a
    /// design with no slack to gain), `met`, `no_slack` (the placed timer has no worst slack
    /// at the start of a round), `no_gain`, `rules` or `limit`.
    pub repair_stop: String,
}

/// One repair round: the design-rule repair and the setup repair run again on the design the
/// rounds left.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RepairRound {
    /// Whether the round was kept.
    pub kept: bool,
    /// The figures before the round.
    pub before: RestructureFigures,
    /// The figures after the repair of the round that the judge read (before the round is
    /// taken back).
    pub after: RestructureFigures,
    /// What the rebuffer of the round did before its repair; `null` for a round that built no
    /// tree again (`opt.restructure.repair_rebuffer` off).
    pub trees: Option<RoundTrees>,
}

/// What the rebuffer of a repair round did before its repair.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct RoundTrees {
    /// The roots that got a new tree.
    pub rebuffered: u64,
    /// The buffers taken out.
    pub buffers_out: u64,
    /// The buffers put in.
    pub buffers_in: u64,
    /// The drivers that got another cell with their tree.
    pub drivers_resized: u64,
    /// The change of the buffer area in um^2.
    pub area_delta_um2: f64,
}

impl RoundTrees {
    /// Whether the rebuffer changed the design: a root got a new tree or a driver another cell.
    fn changed(&self) -> bool {
        self.rebuffered > 0 || self.drivers_resized > 0
    }
}

/// The pass that restructures the critical logic of a placed netlist against the placed timer,
/// round by round (see the module doc): the figures in `out`.
#[derive(Debug, Default)]
pub struct RestructureTiming {
    /// What the last run did. Before a run, and after a failed one, `None`.
    pub out: Option<RestructureOut>,
    /// Whether the repair of each round runs the pass `size_band` before its setup search.
    /// `optimize` sets it at the stage `placed` with `opt.sizing.band`; a run of the pass
    /// alone (`pass.run`) leaves it off.
    pub band: bool,
}

impl RestructureTiming {
    /// The description of the pass. Its check is exempt: each region is read again after its
    /// splice and compared with the one before it by simulation (`SYN0429`), the self-check of
    /// the pass, and the edits of the repair of a round have the check of `repair_setup`.
    pub const META: PassMeta = PassMeta::new(
        "restructure_timing",
        "Cover the logic within a band of the worst setup slack of a placed netlist again for delay under the times and loads of the placed timer, repair the setup timing of the result and keep it when the placed timer is better, round by round",
        IrKind::Netlist,
    )
    .with_parts(&[Fact::Netlist, Fact::Placed], &[Fact::Netlist])
    .with_knobs(&[
        "opt",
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
        "OPT0160", "OPT0161", "OPT0162", "OPT0163", "OPT0164", "OPT0165", "OPT0166", "OPT0167",
        "OPT0168", "OPT0169", "OPT0230", "OPT0234", "OPT0256", "OPT0257", "OPT0258", "OPT0259",
        "OPT0260", "OPT0261", "OPT0262", "OPT0291", "OPT0292", "OPT0298", "OPT0299", "OPT0090", "SYN0416", "SYN0418", "SYN0429", "SYN0432", "SYN0433", "SYN0436",
        "SYN0437",
    ])
    .with_phases(&["restructure"])
    .with_facts(
        &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
        &[],
        &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
    )
    .with_check(CheckKind::Exempt {
        reason: "each region is read again after its splice and compared with the one before it by simulation",
    });
}

impl Pass<NetlistSubject> for RestructureTiming {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = None;
        // The commits of the rounds, to take back when the pass fails.
        let mut an = craft_kernel::take(env);
        let start = an.mark(subject.db_mut(), &mut []);
        env.analyses = an;
        let r = rounds(subject, env, self.band);
        let mut an = craft_kernel::take(env);
        let r = match r {
            Ok(o) => an.release(subject.db_mut(), start, &mut []).map(|()| o),
            Err(mut e) => {
                if let Err(u) = an.back_to(subject.db_mut(), start, &mut []) {
                    e.message = format!(
                        "{} (and the commits of the earlier rounds could not be taken back: {})",
                        e.message, u.message
                    );
                }
                Err(e)
            }
        };
        self.out = Some(craft_kernel::put_back(env, an, r)?);
        Ok(())
    }
}

/// A slack in ps for a message: three decimals, `none` without one.
fn show_ps(v: Option<f64>) -> String {
    v.map_or_else(|| "none".to_owned(), |x| format!("{:.3}", x + 0.0))
}

/// The figures `f` of the timer with the area `area_um2`.
fn figures(f: &Figures, area_um2: f64) -> RestructureFigures {
    RestructureFigures {
        wns_ps: f.wns_ps,
        tns_ps: f.tns_ps,
        violating: f.violators,
        area_um2,
    }
}

/// How the judge reads the timing of a round.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gain {
    /// Not better.
    No,
    /// The design meets its timing, or the worst slack rose beyond the band.
    Worst,
    /// Only the total negative slack rose, with the worst slack in the band
    /// (`opt.restructure.judge_total`).
    Total,
}

/// The later of two worst slacks; no worst slack is none.
fn higher(a: Option<i64>, b: Option<i64>) -> Option<i64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, None) => a,
        (None, b) => b,
    }
}

/// Whether a round with the figures `now` is a gain against `before`: the design meets its
/// timing (a worst slack at or above `goal`, the margin), or the worst slack rose by more than
/// `band` (`opt.repair_timing.wns_band_pct` of the shortest clock period: inside it the setup
/// repair reads two worst slacks as the same), or, with `total`
/// (`opt.restructure.judge_total`), the worst slack is at most `band` below `top`, the highest
/// worst slack at the start of a round of the phase, and the total negative slack is higher
/// than before the round (the band test of the setup repair, `engine::legacy::in_band`, with
/// its anchor: the kept rounds together never lose more than one band of worst slack). Without
/// `total` the total negative slack keeps no round. The repair of a round is a search, and its
/// worst slack at the end moves by more than the band between two runs that differ in little,
/// so a round that leaves the worst slack where it is and repairs the paths behind it is a
/// gain the worst slack alone does not show. A round after which the timer has no worst slack
/// is no gain: a round starts from a worst slack below zero, and none after it is not a met
/// design.
fn gains(
    now: &Figures,
    (before, top): (&Figures, Option<i64>),
    band: i64,
    goal: i64,
    total: bool,
) -> Gain {
    let band = if armed(RestructureFault::NoLeastGain) {
        0
    } else {
        band
    };
    let total = total && !armed(RestructureFault::JudgeWorstOnly);
    let top = if armed(RestructureFault::TotalBandOfRound) {
        before.wns_fixed
    } else {
        top
    };
    // No worst slack after the repair is not a design that meets: the round started from a
    // worst slack below zero, and nothing shows that it rose.
    let Some(w) = now.wns_fixed else {
        return Gain::No;
    };
    if w >= goal || beyond_band(now.wns_fixed, before.wns_fixed, band) {
        Gain::Worst
    } else if total && in_band(now.wns_fixed, top, band) && now.tns_fixed > before.tns_fixed {
        Gain::Total
    } else {
        Gain::No
    }
}

/// How much later the required time of every root of a region is made for a cover
/// (`PlacedRegions::hold_required`), in ps: the distance of the top of the band of the worst
/// slack `wns_ps` below zero, so a root above the band is asked for the slack of the band only.
/// With a margin `goal_ps` the top of the band may be above zero, up to the margin: the times
/// are then made earlier by it, so a root in the band still misses its time and gets the
/// fastest cover, and no root is asked for more than the margin.
fn held_ps(wns_ps: f64, band_ps: f64, goal_ps: f64) -> f64 {
    -(wns_ps + band_ps).min(goal_ps)
}

/// What a note says of a margin above 0; nothing at no margin.
fn margin_text(goal_ps: f64) -> String {
    if goal_ps > 0.0 {
        format!(", at or above `opt.repair_timing.setup_margin` = {goal_ps} ps")
    } else {
        String::new()
    }
}

/// The slack the phase works to, as the setup repair of its rounds does: the margin
/// `opt.repair_timing.setup_margin`, in ps and in the fixed point of the timer. A worst slack
/// at or above it is a design that meets its timing, for the start, the judge and the stop of
/// a round and for the seeds. The margin is a knob of the session, so it is the same for every
/// round of a run. A margin the fixed point cannot hold is no margin.
fn goal(env: &Env, at_zero: RestructureFault) -> Result<(f64, i64), Diagnostic> {
    if armed(at_zero) {
        return Ok((0.0, 0));
    }
    let ps = OptRepairTimingKnobs::from_values(&env.knobs)?.setup_margin;
    Ok(TNS_SCALE.to_fixed(ps).map_or((0.0, 0), |f| (ps, f)))
}

/// The slack in ps below which a gate is a seed: within `band_ps` of the worst slack `wns_ps`
/// and below the margin `goal_ps` (0 at no margin). The selector takes the slacks strictly
/// below its threshold at a resolution of 1 fs, so the threshold is 1 fs above the band; a
/// gate at or above the margin is never a seed.
fn seed_threshold(wns_ps: f64, band_ps: f64, goal_ps: f64) -> f64 {
    let t = wns_ps + band_ps + 0.001;
    if armed(RestructureFault::StartWhenMet) {
        t
    } else {
        t.min(goal_ps)
    }
}

/// The key and the rules of the timer of the phase: the key of the setup search, so the covers,
/// the repair and the judge of a round share one timer.
pub(crate) fn timer_key(env: &Env) -> Result<(TimingKey, Rules), Diagnostic> {
    let ok = OptKnobs::from_values(&env.knobs)?;
    let bk = OptBufferKnobs::from_values(&env.knobs)?;
    let mut key = TimingKey::of(env)?;
    key.bound = u32::try_from(HfnKnobs::from_values(&env.knobs)?.threshold).unwrap_or(u32::MAX);
    let rules = Rules {
        fanout_fallback: (ok.max_fanout > 0).then(|| {
            #[allow(clippy::cast_precision_loss, reason = "a limit")]
            let v = ok.max_fanout as f64;
            v
        }),
        margin: sc_timing::drc::LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
    };
    Ok((key, rules))
}

/// What the covers of a round left for its repair and its judge.
struct Block {
    /// The figures before the round.
    before: Figures,
    /// The band of the judge in fixed point (`opt.repair_timing.wns_band_pct` of the shortest
    /// clock period).
    judge_band: i64,
    /// `opt.restructure.judge_total`: the judge also keeps a round for its total negative
    /// slack while the worst slack stays in the band.
    judge_total: bool,
    /// The highest worst slack at the start of a round of the phase so far, this one included:
    /// the anchor of the band of the judge with the total. Set by the loop of the rounds.
    judge_top: Option<i64>,
    /// The slack the phase works to in fixed point ([`goal`]).
    goal: i64,
    /// The cell area before the round in um^2.
    area_before: f64,
    /// The figures after the covers.
    covered: RestructureFigures,
    /// The nets the covers touched (the leaf nets of the regions and the nets on the pins of
    /// the cells they made) and the design-rule violations on them before the round.
    rule_nets: Vec<NetId>,
    rules_before: u64,
    /// The design-rule violations of the whole design before the round: the repair of the
    /// round moves sinks to nets the covers did not touch.
    all_rules_before: u64,
    /// The counts of the round.
    found: u32,
    regions: u32,
    unchanged: u32,
    spliced: u32,
    replaced: u32,
    created: u32,
    decomposed: u32,
    sop_balanced: u32,
    /// The spliced regions with their delay before the covers, with
    /// `opt.restructure.region_judge`; empty without.
    region_reads: Vec<RegionRead>,
    /// The note of the sizing of the new cells (`OPT0291`), emitted when the block is kept.
    sized: Option<Diagnostic>,
}

/// One spliced region of a round, for the judge of the regions
/// (`opt.restructure.region_judge`). Sized by the region.
#[derive(Clone, Debug)]
struct RegionRead {
    module: ModuleId,
    roots: Vec<NetId>,
    leaves: Vec<NetId>,
    /// The cells the splice replaced: the gates of the second run when the region ended faster.
    deleted: Vec<InstId>,
    /// The delay through the region before the covers in ps, `None` with no read.
    before: Option<f64>,
}

/// The delay through the region of `roots` and `leaves` on the placed timer in ps: the arrival
/// at the driver of the root of least slack less the arrival at the driver of the leaf of least
/// slack (the first of equals), among the nets that are still there. `None` when no root or no
/// leaf is left with its times. Work: the nets of the region.
fn region_delay(
    view: &mut PlacedRegions<'_>,
    d: &craft_db::Design,
    module: ModuleId,
    roots: &[NetId],
    leaves: &[NetId],
    job: &craft_kernel::Job,
) -> Result<Option<f64>, Diagnostic> {
    // A repair takes out nets with the buffers it removes: the read is of the nets that are left.
    let alive = |n: &&NetId| d.nets.is_alive(**n);
    let roots: Vec<NetId> = roots.iter().filter(alive).copied().collect();
    let leaves: Vec<NetId> = leaves.iter().filter(alive).copied().collect();
    if roots.is_empty() || leaves.is_empty() {
        return Ok(None);
    }
    let nets: Vec<NetId> = roots.iter().chain(&leaves).copied().collect();
    let groups: Vec<&[NetId]> = nets.chunks(1).collect();
    let slack = view.inst_slack(&groups, job)?;
    let some: Vec<Option<NetId>> = nets.iter().map(|n| Some(*n)).collect();
    let arrival = view.boundary(module, &[], &some, &[], job)?.arrival;
    let pick = |range: std::ops::Range<usize>| {
        range
            .filter(|&i| slack[i].is_finite() && arrival[i].is_finite())
            .min_by(|&a, &b| slack[a].total_cmp(&slack[b]).then(a.cmp(&b)))
    };
    let (r, l) = (pick(0..roots.len()), pick(roots.len()..nets.len()));
    Ok(match (r, l) {
        (Some(r), Some(l)) => Some(arrival[r] - arrival[l]),
        _ => None,
    })
}

/// The regions of `block` after its repair: how many ended faster, slower (a rise of the delay
/// by more than [`REGION_TOLERANCE_PS`]) and with no read, and the cells the faster ones
/// replaced.
fn region_verdict(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    block: &Block,
) -> Result<RegionsJudged, Diagnostic> {
    let (key, rules) = timer_key(cx.env)?;
    let mut timing = an.lease::<Timing>(cx.db, cx.env, (), key)?;
    let r = (|| {
        let (mut view, _) = PlacedRegions::new(&mut timing, cx.db, rules, &cx.env.job)?;
        let snap = cx.db.snapshot();
        let mut out = RegionsJudged::default();
        for r in &block.region_reads {
            let after = region_delay(
                &mut view,
                &snap.design,
                r.module,
                &r.roots,
                &r.leaves,
                &cx.env.job,
            )?;
            match (r.before, after) {
                (Some(b), Some(a)) if a <= b + REGION_TOLERANCE_PS => {
                    out.faster += 1;
                    out.keep.extend(&r.deleted);
                }
                (Some(_), Some(_)) => out.slower += 1,
                _ => out.unread += 1,
            }
        }
        Ok(out)
    })();
    an.give_back(cx.db, timing);
    r
}

/// The rise of the delay through a region that the judge of the regions reads as none, in ps:
/// the placed timer after a repair is not the timer before it to the last digit.
const REGION_TOLERANCE_PS: f64 = 0.5;

/// What [`region_verdict`] found.
#[derive(Clone, Debug, Default)]
struct RegionsJudged {
    faster: u32,
    slower: u32,
    unread: u32,
    /// The cells of the regions that ended faster: the only gates of the second run.
    keep: Vec<InstId>,
}

/// What the covers of a round came to.
#[allow(clippy::large_enum_variant, reason = "one value per round")]
enum Covered {
    /// Nothing was spliced and the rounds end with this stop.
    Stop(&'static str),
    /// The covers are committed.
    Block(Block),
}

/// The rounds of the phase: the covers, the repair and the judge of each, and the take-back of
/// a round that is not kept. The caller takes back every round when this fails.
fn rounds(
    subject: &mut NetlistSubject,
    env: &mut Env,
    band: bool,
) -> Result<RestructureOut, Diagnostic> {
    let rk = OptRestructureKnobs::from_values(&env.knobs)?;
    let limit = u32::try_from(rk.rounds).unwrap_or(u32::MAX);
    let mut out = RestructureOut::default();
    let mut stop = "limit";
    let mut round = 1;
    // Whether the round is the second run of its number: a round with an arrival-driven form
    // that was taken back, run once more with no form.
    let mut again = false;
    // The only gates of the second run of a round under `opt.restructure.region_judge`.
    let mut only: Option<Vec<InstId>> = None;
    // The highest worst slack at the start of a round so far ([`Block::judge_top`]).
    let mut top: Option<i64> = None;
    while round <= limit {
        let mut an = craft_kernel::take(env);
        let mark = an.mark(subject.db_mut(), &mut []);
        let r = covers(
            &mut Cx {
                db: subject.db_mut(),
                env,
            },
            &mut an,
            (round, again, only.as_deref()),
            &mut out,
        );
        let mut block = match r {
            Ok(Covered::Block(b)) => b,
            Ok(Covered::Stop(why)) => {
                let r = an.release(subject.db_mut(), mark, &mut []);
                craft_kernel::put_back(env, an, r)?;
                stop = why;
                break;
            }
            Err(e) => return craft_kernel::put_back(env, an, Err(e)),
        };
        env.analyses = an;
        top = higher(top, block.before.wns_fixed);
        block.judge_top = top;
        let mut j = repair_and_judge(subject, env, (round, Kind::Covers, false, band), &block)?;
        let after = figures(&j.f, j.area);
        out.rounds.push(round_row(&block, j.keep, after));
        let what = round_text(round, &block, &j);
        if j.keep || armed(RestructureFault::KeepUndoneNotes) {
            keep_notes(env, &block, &mut j);
        }
        if !j.keep {
            // A round that took a form and is not kept says nothing of the round without one:
            // the form is chosen by the times of its cover, and the repair may not confirm
            // them. One more run of the round with no form; it costs a repair, so it runs
            // only here.
            // With the judge of the regions the second run covers the regions that ended faster.
            if !again && let Some(g) = regions_again(subject, env, &block)? {
                let kind = (round, Kind::Covers);
                take_back(subject, env, mark, kind, &what, &block, (&j, false, true))?;
                env.emit(g.note(&what));
                out.undone_rounds += 1;
                only = Some(g.keep);
                again = true;
                continue;
            }
            let retry = block.decomposed > 0 && !again && !armed(RestructureFault::NoFallback);
            let why = take_back(
                subject,
                env,
                mark,
                (round, Kind::Covers),
                &what,
                &block,
                (&j, retry, false),
            )?;
            out.undone_rounds += 1;
            let Some(why) = why else {
                again = true;
                continue;
            };
            stop = why;
            break;
        }
        let mut an = craft_kernel::take(env);
        let r = keep_block(&mut an, subject.db_mut(), mark);
        craft_kernel::put_back(env, an, r)?;
        env.emit(kept_note(Kind::Covers, &what, j.by_total));
        out.kept_rounds += 1;
        out.regions += u64::from(block.spliced);
        out.replaced += u64::from(block.replaced);
        out.created += u64::from(block.created);
        out.end = after;
        if j.f.wns_fixed.is_some_and(|w| w >= block.goal) {
            stop = "met";
            break;
        }
        if round == limit {
            env.emit(Diagnostic::new(
                RESTRUCTURE_ROUND_LIMIT,
                format!(
                    "the restructuring stopped at `opt.restructure.rounds` = {limit} with the worst slack {} ps, still improving",
                    show_ps(j.f.wns_ps)
                ),
            ));
        }
        round += 1;
        again = false;
        only = None;
    }
    stop.clone_into(&mut out.stop);
    repair_rounds(subject, env, (&rk, band, top), &mut out)?;
    Ok(out)
}

/// The note of a kept round `what` describes: `OPT0168` or `OPT0256`, and `OPT0298` or
/// `OPT0299` for one kept for its total negative slack alone (`by_total`).
fn kept_note(kind: Kind, what: &str, by_total: bool) -> Diagnostic {
    let code = match (kind, by_total) {
        (Kind::Covers, false) => RESTRUCTURE_KEPT,
        (Kind::Covers, true) => RESTRUCTURE_KEPT_TOTAL,
        (Kind::Repair, false) => REPAIR_ROUND_KEPT,
        (Kind::Repair, true) => REPAIR_ROUND_KEPT_TOTAL,
    };
    let why = if by_total {
        "the worst slack stays in the band and the total negative slack is higher: "
    } else {
        ""
    };
    Diagnostic::new(code, format!("{what}; {why}the round is kept"))
}

/// The judge of the regions of a block that is not kept (`opt.restructure.region_judge`): the
/// cells the second run of the round covers, when some regions ended faster and some did not;
/// `None` when the round has no such second run.
fn regions_again(
    subject: &mut NetlistSubject,
    env: &mut Env,
    block: &Block,
) -> Result<Option<RegionsJudged>, Diagnostic> {
    if block.region_reads.is_empty() {
        return Ok(None);
    }
    let mut an = craft_kernel::take(env);
    let r = region_verdict(
        &mut Cx {
            db: subject.db_mut(),
            env,
        },
        &mut an,
        block,
    );
    let g = craft_kernel::put_back(env, an, r)?;
    Ok((g.faster > 0 && g.slower + g.unread > 0).then_some(g))
}

impl RegionsJudged {
    /// The note of the second run (`OPT0292`) of the round `what` describes.
    fn note(&self, what: &str) -> Diagnostic {
        Diagnostic::new(
            RESTRUCTURE_REGIONS_AGAIN,
            format!(
                "{what}; not kept: the round is taken back and runs once more on the cells of the regions that ended faster: {} regions ended faster, {} slower, {} have no read",
                self.faster, self.slower, self.unread
            ),
        )
    }
}

/// The row of a round of covers in the output of the pass.
fn round_row(block: &Block, kept: bool, after: RestructureFigures) -> RestructureRound {
    RestructureRound {
        found: block.found,
        regions: block.regions,
        unchanged: block.unchanged,
        replaced: block.replaced,
        created: block.created,
        decomposed: block.decomposed,
        sop_balanced: block.sop_balanced,
        kept,
        covered: block.covered,
        after,
    }
}

/// Emits what a block held until its judge: the note of the sizing of its new cells and the
/// notes of its repairs. The notes of a block that is taken back describe a design that is
/// gone, so they are dropped with it.
fn keep_notes(env: &mut Env, block: &Block, j: &mut Judgement) {
    if let Some(n) = &block.sized {
        env.emit(n.clone());
    }
    env.events.append(std::mem::take(&mut j.repairs));
}

/// The label of the group of the journal that the commits of a kept block are joined into.
pub const BLOCK_LABEL: &str = "opt.restructure.block";

/// Ends the mark of a block that is kept and joins its commits into one group of the journal
/// ([`BLOCK_LABEL`]). A kept block is never taken back in part: only the pass as a whole, on a
/// failure, or the command goes back over it. Each group keeps the design before and after
/// it, so the commits of a block, one for each move of its setup repair, keep one copy of each
/// chunk they write per commit; the joined group keeps the two ends.
fn keep_block(
    an: &mut Analyses,
    db: &mut craft_db::Db,
    mark: craft_kernel::Mark,
) -> Result<(), Diagnostic> {
    an.release_joined(db, mark, &mut [], BLOCK_LABEL)
        .map(|_| ())
}

/// What a round is, for the notes of its repair and its take-back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// A round of covers.
    Covers,
    /// A repair round.
    Repair,
}

/// The repair rounds of the phase, after its rounds of covers: the design-rule repair and the
/// setup repair run again on the design as it is, as a block with the judge of a round (kept
/// when the worst slack rises by more than the band or the design meets, and the design has no
/// more design-rule violations; otherwise taken back through the journal, and the repair rounds
/// end). Nothing of the netlist is changed before the repair: a call of the setup repair ends
/// on the state of its search (the endpoints it parked, its stall rounds, its best state), and
/// a new call starts that search again from the design the last one left (an iterated local
/// search with a new start and no perturbation). At most `opt.restructure.repair_rounds`
/// rounds. No round runs on a design the rounds left with no slack to gain (`met`,
/// `no_slack`), and a round is not started once the worst slack is at or above zero.
///
/// Serial and inherently ordered (each round starts from the design the last one left); the
/// cost of a round is its repair, which has the parallel structure of `repair_setup`, and the
/// two reads of the judge (one pass over the nets of the design each). Peak memory is that of
/// the repair plus its diagnostics and its commits in the journal, held until the round is
/// judged; a kept round leaves one group in the journal (`keep_block`, the module doc).
fn repair_rounds(
    subject: &mut NetlistSubject,
    env: &mut Env,
    (rk, band, mut top): (&OptRestructureKnobs, bool, Option<i64>),
    out: &mut RestructureOut,
) -> Result<(), Diagnostic> {
    let limit = if armed(RestructureFault::NoRepairRounds) {
        0
    } else {
        u32::try_from(rk.repair_rounds).unwrap_or(u32::MAX)
    };
    let when_met = armed(RestructureFault::RepairRoundsWhenMet);
    let trees = rk.repair_rebuffer && !armed(RestructureFault::RepairRoundKeepsTrees);
    if limit == 0 {
        "off".clone_into(&mut out.repair_stop);
        return Ok(());
    }
    if matches!(out.stop.as_str(), "met" | "no_slack") && !when_met {
        "none".clone_into(&mut out.repair_stop);
        return Ok(());
    }
    let mut stop = "limit";
    let mut round = 1;
    while round <= limit || armed(RestructureFault::NoRepairRoundLimit) {
        let mut an = craft_kernel::take(env);
        let mark = an.mark(subject.db_mut(), &mut []);
        let r = repair_round_start(
            &mut Cx {
                db: subject.db_mut(),
                env,
            },
            &mut an,
            when_met,
        );
        let mut block = match r {
            Ok(Ok(b)) => b,
            Ok(Err(why)) => {
                let r = an.release(subject.db_mut(), mark, &mut []);
                craft_kernel::put_back(env, an, r)?;
                stop = why;
                break;
            }
            Err(e) => return craft_kernel::put_back(env, an, Err(e)),
        };
        env.analyses = an;
        top = higher(top, block.before.wns_fixed);
        block.judge_top = top;
        let mut j = repair_and_judge(subject, env, (round, Kind::Repair, trees, band), &block)?;
        let after = figures(&j.f, j.area);
        out.repair_rounds.push(RepairRound {
            kept: j.keep,
            before: figures(&block.before, block.area_before),
            after,
            trees: j.trees,
        });
        let what = repair_round_text(round, &block, &j);
        if !j.keep {
            let why = take_back(
                subject,
                env,
                mark,
                (round, Kind::Repair),
                &what,
                &block,
                (&j, false, false),
            )?;
            stop = why.unwrap_or("no_gain");
            break;
        }
        env.events.append(std::mem::take(&mut j.repairs));
        let mut an = craft_kernel::take(env);
        let r = keep_block(&mut an, subject.db_mut(), mark);
        craft_kernel::put_back(env, an, r)?;
        env.emit(kept_note(Kind::Repair, &what, j.by_total));
        out.kept_repair_rounds += 1;
        out.end = after;
        if j.f.wns_fixed.is_some_and(|w| w >= block.goal) {
            stop = "met";
            break;
        }
        if round == limit {
            env.emit(Diagnostic::new(
                REPAIR_ROUND_LIMIT,
                format!(
                    "the repair rounds stopped at `opt.restructure.repair_rounds` = {limit} with the worst slack {} ps, still improving",
                    show_ps(j.f.wns_ps)
                ),
            ));
        }
        round += 1;
    }
    stop.clone_into(&mut out.repair_stop);
    Ok(())
}

/// What repair round `round` did, for its note.
fn repair_round_text(round: u32, block: &Block, j: &Judgement) -> String {
    format!(
        "repair round {round} after the restructuring {}ran the design-rule repair and the setup repair again: worst slack {} -> {} ps, total negative slack {} -> {} ps, area {:.3} -> {:.3} um2",
        if j.trees.is_some_and(|t| t.changed()) {
            "built the buffer trees of the roots below slack 0 again and "
        } else {
            ""
        },
        show_ps(block.before.wns_ps),
        show_ps(j.f.wns_ps),
        show_ps(Some(block.before.tns_ps)),
        show_ps(Some(j.f.tns_ps)),
        block.area_before,
        j.area,
    )
}

/// The block of a repair round before its repair: the figures of the placed timer, the band
/// of the judge, the cell area and the design-rule violations of the design. No block and the
/// stop of the repair rounds when the design has no worst slack (`no_slack`) or meets its
/// timing (`met`: a worst slack at or above the margin; with `when_met`, the fault hook, a met design gets a block all the same).
fn repair_round_start(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    when_met: bool,
) -> Result<Result<Block, &'static str>, Diagnostic> {
    let wns_band_pct = OptRepairTimingKnobs::from_values(&cx.env.knobs)?.wns_band_pct;
    let (_, goal) = goal(cx.env, RestructureFault::RepairRoundsMetAtZero)?;
    let (key, rules) = timer_key(cx.env)?;
    let mut timing = an.lease::<Timing>(cx.db, cx.env, (), key)?;
    let r: Result<_, Diagnostic> = (|| {
        let (mut view, _) = PlacedRegions::new(&mut timing, cx.db, rules, &cx.env.job)?;
        let f0 = view.figures()?;
        let period = shortest_period(view.timer()?);
        Ok((f0, period, view.all_rule_violations()?))
    })();
    an.give_back(cx.db, timing);
    let (f0, period, all_rules_before) = r?;
    match f0.wns_fixed {
        None => return Ok(Err("no_slack")),
        Some(w) if w >= goal && !when_met => return Ok(Err("met")),
        Some(_) => {}
    }
    let area0 = crate::area::design_area(&cx.db.snapshot())?;
    let covered = figures(&f0, area0);
    Ok(Ok(Block {
        before: f0,
        judge_band: band_of(period, wns_band_pct),
        judge_total: OptRestructureKnobs::from_values(&cx.env.knobs)?.judge_total,
        judge_top: None,
        goal,
        area_before: area0,
        covered,
        rule_nets: Vec::new(),
        rules_before: 0,
        all_rules_before,
        found: 0,
        regions: 0,
        unchanged: 0,
        spliced: 0,
        replaced: 0,
        created: 0,
        decomposed: 0,
        sop_balanced: 0,
        region_reads: Vec::new(),
        sized: None,
    }))
}

/// What the judge says of a block after its repair.
struct Judgement {
    /// The figures of the placed timer after the repair.
    f: Figures,
    /// The design-rule violations on the nets the covers touched, and of the whole design.
    rules_after: u64,
    all_rules_after: u64,
    /// The cell area after the repair in um^2.
    area: f64,
    /// Whether the timing is better and the design rules are worse.
    for_rules: bool,
    /// Whether the block is kept.
    keep: bool,
    /// Whether the timing is a gain of the total negative slack alone.
    by_total: bool,
    /// What the repairs emitted, held until the block is kept or taken back.
    repairs: craft_api::event::EventBuf,
    /// What the rebuffer of a repair round did, none for a block with no rebuffer.
    trees: Option<RoundTrees>,
}

/// The repair of the covers of a round and the judgement of the block: the design-rule repair
/// of the result, then its setup repair (a cover is judged once its cells are sized), then the
/// placed timer against the figures before the round. The setup repair makes cells larger and
/// moves sinks, which can put a net it did not edit over a limit (a larger input pin on the net
/// of a driver whose loads were at their slew limit). So when the timing is a gain and the
/// design rules are worse than before the round, the design-rule repair runs once more
/// (`OPT0230`) and the placed timer judges the block again. A block the second repair does not
/// mend is taken back for the rules, with the figures it had before that repair: the repair
/// may have given up a size for a limit it could not meet, and the gain with it.
/// With `trees` (a repair round under `opt.restructure.repair_rebuffer`) the buffer trees of the
/// roots below slack 0 are built again before the repairs ([`rebuild_trees`]).
/// What the repairs emit is held until the block is judged: the notes and metrics of a block
/// that is taken back describe a design that no longer exists, so they are dropped with it. A
/// failure here shows what the repairs emitted. Bound: the diagnostics of the three repairs of
/// one round.
fn repair_and_judge(
    subject: &mut NetlistSubject,
    env: &mut Env,
    (round, kind, trees, band): (u32, Kind, bool, bool),
    block: &Block,
) -> Result<Judgement, Diagnostic> {
    let mut repairs = craft_api::event::EventBuf::default();
    let first = if armed(RestructureFault::NoRepair) {
        Ok(None)
    } else {
        held(env, &mut repairs, |env| {
            let built = if trees {
                Some(rebuild_trees(subject, env, round)?)
            } else {
                None
            };
            repair_block(subject, env, band).map(|()| built)
        })
    };
    let read = first.and_then(|built| Ok((built, read_block(subject, env, block)?)));
    let (built, mut j) = match read {
        Ok((built, read)) => (built, verdict(block, read)),
        Err(e) => {
            env.events.append(repairs);
            return Err(e);
        }
    };
    if j.for_rules && !armed(RestructureFault::NoRepair) && !armed(RestructureFault::NoRulesAgain) {
        let again = held(env, &mut repairs, |env| {
            env.emit(match kind {
                Kind::Covers => Diagnostic::new(
                    RESTRUCTURE_RULES_AGAIN,
                    format!(
                        "the setup repair of round {round} of the restructuring left the nets the covers touched with {} design-rule violations, {} before the round, and the design with {}, {} before: the design-rule repair runs again",
                        j.rules_after,
                        block.rules_before,
                        j.all_rules_after,
                        block.all_rules_before
                    ),
                ),
                Kind::Repair => Diagnostic::new(
                    REPAIR_ROUND_RULES_AGAIN,
                    format!(
                        "the setup repair of repair round {round} after the restructuring left the design with {} design-rule violations, {} before the round: the design-rule repair runs again",
                        j.all_rules_after, block.all_rules_before
                    ),
                ),
            });
            let _phase = env.live.phase("repair");
            repair_rules(subject, env, "opt.restructure")
        })
        .and_then(|()| read_block(subject, env, block));
        match again {
            Ok(read) => {
                let second = verdict(block, read);
                // A second repair that does not mend the block leaves the first judgement.
                if second.keep || armed(RestructureFault::SecondJudgementReplaces) {
                    j = second;
                }
            }
            Err(e) => {
                env.events.append(repairs);
                return Err(e);
            }
        }
    }
    j.repairs = repairs;
    j.trees = built;
    Ok(j)
}

/// The rebuffer of repair round `round`: the body of the pass `rebuffer` on the
/// roots below slack 0, with no area bound whatever `opt.rebuffer.area_bound` says, since the
/// judge of the round decides what its area is worth. The other knobs of the body are read as
/// they are (`opt.rebuffer.isolate`, `opt.buffer.dp_sinks`, the buffer list). Each root gets
/// the tree of the dynamic program for the required time at its driver, with the cell of the
/// driver chosen with the tree, or keeps the tree it has. The roots of a level are planned in
/// parallel and committed in net order (the body states its bound: threads times the largest
/// tree), so the result is the same at any thread count.
fn rebuild_trees(
    subject: &mut NetlistSubject,
    env: &mut Env,
    round: u32,
) -> Result<RoundTrees, Diagnostic> {
    let failing_only = !armed(RestructureFault::RebufferAllRoots);
    // No bound, whatever `opt.rebuffer.area_bound` says; the fault reads the knob.
    let bound = (!armed(RestructureFault::RebufferKnobBound)).then_some(0.0);
    let o = crate::buffering::rebuffer::run(
        &mut Cx {
            db: subject.db_mut(),
            env: &mut *env,
        },
        "opt.restructure",
        failing_only,
        bound,
    )?;
    let t = RoundTrees {
        rebuffered: o.rebuffered,
        buffers_out: o.buffers_out,
        buffers_in: o.buffers_in,
        drivers_resized: o.drivers_resized,
        area_delta_um2: o.area_delta_um2,
    };
    env.emit(Diagnostic::new(
        REPAIR_ROUND_REBUFFERED,
        format!(
            "repair round {round} after the restructuring built the buffer trees of the roots below slack 0 again before its repair: {} roots got a new tree, {} buffers out, {} in, {} drivers resized, buffer area {:+.3} um2",
            t.rebuffered, t.buffers_out, t.buffers_in, t.drivers_resized, t.area_delta_um2
        ),
    ));
    Ok(t)
}

/// The judgement of a block from the reads of the placed timer `read` (the figures, the
/// design-rule violations on the nets the covers touched and of the design) and the cell area.
fn verdict(block: &Block, read: ((Figures, u64, u64), f64)) -> Judgement {
    let ((f, rules_after, all_rules_after), area) = read;
    let gain = gains(
        &f,
        (&block.before, block.judge_top),
        block.judge_band,
        block.goal,
        block.judge_total,
    );
    let timing = gain != Gain::No;
    let for_rules = timing
        && worse_rules(block, rules_after, all_rules_after)
        && !armed(RestructureFault::RulesUnchecked);
    Judgement {
        f,
        rules_after,
        all_rules_after,
        area,
        for_rules,
        keep: armed(RestructureFault::KeepWithoutGain) || (timing && !for_rules),
        by_total: gain == Gain::Total,
        repairs: craft_api::event::EventBuf::default(),
        trees: None,
    }
}

/// Runs `f` with the events of `env` going to the end of `into`.
fn held<T>(
    env: &mut Env,
    into: &mut craft_api::event::EventBuf,
    f: impl FnOnce(&mut Env) -> T,
) -> T {
    let outer = std::mem::take(&mut env.events);
    let r = f(env);
    into.append(std::mem::replace(&mut env.events, outer));
    r
}

/// Whether the block has more design-rule violations than before its round, with `on_nets` on
/// the nets the covers touched and `all` in the design: a buffer or a split of the repair
/// moves sinks to a new net, which the first count does not read.
fn worse_rules(block: &Block, on_nets: u64, all: u64) -> bool {
    on_nets > block.rules_before || all > block.all_rules_before
}

/// The judge's reads of a block: the placed timer and the cell area.
fn read_block(
    subject: &mut NetlistSubject,
    env: &mut Env,
    block: &Block,
) -> Result<((Figures, u64, u64), f64), Diagnostic> {
    let mut an = craft_kernel::take(env);
    let r = judge(
        &mut Cx {
            db: subject.db_mut(),
            env,
        },
        &mut an,
        block,
    )
    .and_then(|v| Ok((v, crate::area::design_area(&subject.db_mut().snapshot())?)));
    craft_kernel::put_back(env, an, r)
}

/// What round `round` did, for its note.
fn round_text(round: u32, block: &Block, j: &Judgement) -> String {
    format!(
        "round {round} of the restructuring covered {} regions again ({} cells replaced by {}) and repaired the design rules and the setup timing of the result: worst slack {} -> {} ps after the covers -> {} ps after the repair, total negative slack {} -> {} ps, area {:.3} -> {:.3} um2 after the covers -> {:.3} um2",
        block.spliced,
        block.replaced,
        block.created,
        show_ps(block.before.wns_ps),
        show_ps(block.covered.wns_ps),
        show_ps(j.f.wns_ps),
        show_ps(Some(block.before.tns_ps)),
        show_ps(Some(j.f.tns_ps)),
        block.area_before,
        block.covered.area_um2,
        j.area,
    )
}

/// Takes the block of round `round` back to `mark`, covers and repair, and says why
/// (`OPT0167` for the design rules, else `OPT0160`): the stop of the rounds. With `retry` the
/// rounds do not end: the round runs once more with no arrival-driven form (`OPT0234`).
fn take_back(
    subject: &mut NetlistSubject,
    env: &mut Env,
    mark: craft_kernel::Mark,
    (round, kind): (u32, Kind),
    what: &str,
    block: &Block,
    (j, retry, quiet): (&Judgement, bool, bool),
) -> Result<Option<&'static str>, Diagnostic> {
    let mut an = craft_kernel::take(env);
    let r = an
        .back_to(subject.db_mut(), mark, &mut [])
        .map(|_| ())
        .map_err(|u| {
            Diagnostic::new(
                match kind {
                    Kind::Covers => RESTRUCTURE_UNDO_FAILED,
                    Kind::Repair => REPAIR_ROUND_UNDO_FAILED,
                },
                format!(
                    "{} {round} of the restructuring could not be taken back: {}",
                    match kind {
                        Kind::Covers => "round",
                        Kind::Repair => "repair round",
                    },
                    u.message
                ),
            )
        });
    craft_kernel::put_back(env, an, r)?;
    // The caller says what follows.
    if quiet {
        return Ok(None);
    }
    if retry {
        let why = if j.for_rules {
            format!(
                "the nets the covers touched have {} design-rule violations, {} before, and the design has {}, {} before",
                j.rules_after, block.rules_before, j.all_rules_after, block.all_rules_before
            )
        } else {
            "not better".to_owned()
        };
        env.emit(Diagnostic::new(
            RESTRUCTURE_AGAIN,
            format!(
                "{what}; {why}: the round is taken back, and since {} of its regions were covered in an arrival-driven form it is run once more without the forms",
                block.decomposed
            ),
        ));
        return Ok(None);
    }
    if kind == Kind::Repair {
        return Ok(Some(if j.for_rules {
            env.emit(Diagnostic::new(
                REPAIR_ROUND_RULES,
                format!(
                    "{what}; the design has {} design-rule violations, {} before: the round is taken back and the repair rounds end",
                    j.all_rules_after, block.all_rules_before
                ),
            ));
            "rules"
        } else {
            env.emit(Diagnostic::new(
                REPAIR_ROUND_NO_GAIN,
                format!("{what}; not better: the round is taken back and the repair rounds end"),
            ));
            "no_gain"
        }));
    }
    if j.for_rules {
        env.emit(Diagnostic::new(
            RESTRUCTURE_RULES,
            format!(
                "{what}; the nets the covers touched have {} design-rule violations, {} before, and the design has {}, {} before: the round is taken back and the rounds end",
                j.rules_after, block.rules_before, j.all_rules_after, block.all_rules_before
            ),
        ));
        Ok(Some("rules"))
    } else {
        env.emit(Diagnostic::new(
            RESTRUCTURE_NO_GAIN,
            format!("{what}; not better: the round is taken back and the rounds end"),
        ));
        Ok(Some("no_gain"))
    }
}

/// The repair of the covers of a round: the pass `repair_design`, with `band` the pass
/// `size_band` (the sizing of the band of the worst slack, never a second sizer), then the pass
/// `repair_setup`, each with its own knobs.
fn repair_block(subject: &mut NetlistSubject, env: &mut Env, band: bool) -> Result<(), Diagnostic> {
    let _phase = env.live.phase("repair");
    repair_rules(subject, env, "opt.restructure")?;
    if band {
        crate::size::SizeBand::placing(false).run(subject, env)?;
    }
    let mut repair = crate::engine::RepairSetup::from_knobs(
        &mut Cx {
            db: subject.db_mut(),
            env,
        },
        false,
        "opt.restructure",
    )?;
    repair.run(subject, env)
}

/// The pass `repair_design` on the design of a round, with its own knobs and the label `label`
/// of its commits: the round of the restructuring, and the stall round of the setup repair.
pub(crate) fn repair_rules(
    subject: &mut NetlistSubject,
    env: &mut Env,
    label: &'static str,
) -> Result<(), Diagnostic> {
    let mut rules = crate::RepairDesign::from_knobs(subject.db_mut(), &env.knobs, false)?;
    rules.label = label;
    rules.run(subject, env)
}

/// The placed timer after the repair of a round: its figures, the design-rule violations on
/// the nets the covers touched that are still there and those of the whole design.
fn judge(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    block: &Block,
) -> Result<(Figures, u64, u64), Diagnostic> {
    let (key, rules) = timer_key(cx.env)?;
    let mut timing = an.lease::<Timing>(cx.db, cx.env, (), key)?;
    let r = (|| {
        let (mut view, _) = PlacedRegions::new(&mut timing, cx.db, rules, &cx.env.job)?;
        Ok((
            view.figures()?,
            view.rule_violations(&block.rule_nets)?,
            view.all_rule_violations()?,
        ))
    })();
    an.give_back(cx.db, timing);
    r
}

/// What the covers of a round read from the knobs, the libraries and the design before the
/// round.
struct Setup<'a> {
    /// The design the round reads.
    snap: &'a craft_db::Snapshot,
    libs: &'a craft_db::LibSet,
    /// The usable library.
    /// The cells `synth.dont_use` takes out. The usable library is built from it after the
    /// stop of a design with no slack to gain, so such a design pays nothing for it and does
    /// not fail on a library with no usable inverter (`SYN0304`).
    dont_use: &'a DontUse,
    /// The cells the RTL instantiates, with the buffers and inverters as gates.
    fixed: sc_synth::net_region::FixedCells,
    rk: OptRestructureKnobs,
    map: MapKnobs,
    /// `opt.repair_timing.wns_band_pct`.
    wns_band_pct: f64,
    /// The slack the phase works to, in ps and in fixed point ([`goal`]).
    goal: (f64, i64),
    /// `timing.gain_target`.
    gain_target: f64,
    /// The rules of the timer of the phase.
    rules: Rules,
    /// The second run of a round: no region is covered in an arrival-driven form.
    again: bool,
    /// The second run of a round under `opt.restructure.region_judge`: the only cells that
    /// are gates of it.
    only: Option<&'a [InstId]>,
}

impl Setup<'_> {
    /// Whether this is the first run of its round number: not the run with no form and not
    /// the run on the regions that ended faster. The notes that come once per run of the
    /// phase and the reads of the regions belong to a first run.
    fn first_run(&self) -> bool {
        !self.again && self.only.is_none()
    }

    /// Whether the notes that come once per run of the phase are raised by this run of round
    /// 1: its first run only, unless the fault is armed.
    fn notes_once(&self) -> bool {
        self.first_run() || armed(RestructureFault::NotesInSecondRun)
    }
}

/// The covers of round `round`: the timer, the guards and one round of the round driver. The
/// first round also sets the start figures of `out` and stops on a design with no slack to
/// gain, before the usable library is built: such a design is not changed, pays for the timer
/// only and does not need a library the covers could use.
fn covers(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    (round, again, only): (u32, bool, Option<&[InstId]>),
    out: &mut RestructureOut,
) -> Result<Covered, Diagnostic> {
    let rk = OptRestructureKnobs::from_values(&cx.env.knobs)?;
    let map = MapKnobs::from_values(&cx.env.knobs)?;
    let tk = OptRepairTimingKnobs::from_values(&cx.env.knobs)?;
    let gain_target = sc_timing::TimingKnobs::from_values(&cx.env.knobs)?.gain_target;
    let dont_use = match DontUse::from_knobs(&cx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail_in(cx.env, diags, "reading synth.dont_use")),
    };
    let snap0 = cx.db.snapshot();
    let Some(libs0) = snap0.design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    if armed(RestructureFault::LibraryFirst)
        && let Err(diags) = MatchLib::new(libs0, &dont_use)
    {
        return Err(fail_in(cx.env, diags, "reading the usable library"));
    }
    let fixed = snap0
        .design
        .ext::<BitIr>(&BIT)
        .map(fixed_names)
        .unwrap_or_default()
        // The buffers and inverters of the critical cones are gates of this pass.
        .with_repeaters(!armed(RestructureFault::BuffersNoGates))
        // A gate is known by what it is: a netlist of another writer has other names.
        .with_any_name(!armed(RestructureFault::GatesByName));
    let (key, rules) = timer_key(cx.env)?;
    let goal = goal(cx.env, RestructureFault::RoundsMetAtZero)?;
    let mut timing = an.lease::<Timing>(cx.db, cx.env, (), key)?;
    let setup = Setup {
        snap: &snap0,
        libs: libs0,
        dont_use: &dont_use,
        fixed,
        rk,
        map,
        wns_band_pct: tk.wns_band_pct,
        goal,
        gain_target,
        rules,
        again: again && only.is_none(),
        only,
    };
    let r = covers_on(cx, an, &mut timing, setup, round, out);
    an.give_back(cx.db, timing);
    r
}

/// The figures a round starts from.
struct Start {
    f0: Figures,
    /// The cell area in um^2.
    area0: f64,
    /// The shortest clock period in ps.
    period: Option<f64>,
}

/// The figures before round `round`, or the stop of the rounds on a design with no slack to
/// gain (`OPT0165`, `OPT0161`). The first round sets the start figures and the band of `out`.
fn round_start(
    env: &mut Env,
    view: &mut PlacedRegions<'_>,
    s: &Setup<'_>,
    round: u32,
    out: &mut RestructureOut,
) -> Result<Result<Start, Covered>, Diagnostic> {
    let f0 = view.figures()?;
    let area0 = crate::area::design_area(s.snap)?;
    let period = shortest_period(view.timer()?);
    if round == 1 {
        out.start = figures(&f0, area0);
        out.end = out.start;
        out.band_ps = period.map_or(0.0, |p| p * s.rk.band_pct / 100.0);
    }
    match f0.wns_fixed {
        None => {
            env.emit(Diagnostic::new(
                RESTRUCTURE_NO_SLACK,
                "the design has no worst setup slack on the placed timer: nothing is restructured",
            ));
            return Ok(Err(Covered::Stop("no_slack")));
        }
        Some(w) if w >= s.goal.1 && !armed(RestructureFault::StartWhenMet) => {
            env.emit(Diagnostic::new(
                RESTRUCTURE_MET,
                format!(
                    "the worst setup slack on the placed timer is {} ps{}: nothing is restructured",
                    show_ps(f0.wns_ps),
                    margin_text(s.goal.0)
                ),
            ));
            return Ok(Err(Covered::Stop("met")));
        }
        Some(_) => {}
    }
    Ok(Ok(Start { f0, area0, period }))
}

/// The arrival-driven decomposition of each region before its cover (the balancing of
/// `craft_logic::balance`, the port of `Abc_NtkBalance` of ABC, and with `opt.restructure.sop` the
/// SOP balancing of `craft_logic::sop_balance`, through `sc_synth::map::decompose`), with arrivals
/// in gate delays of the cover model `line`; none when the model has no gate delay (`OPT0166`,
/// once).
fn decomposition(
    env: &mut Env,
    line: &CellLine,
    s: &Setup<'_>,
    lib: &MatchLib,
    round: u32,
) -> Option<Decompose> {
    if armed(RestructureFault::NoDecompose) || s.again {
        return None;
    }
    let d = Decompose::of(line, s.libs, lib)
        .map(|d| d.with_sop(s.rk.sop && !armed(RestructureFault::NoSop)));
    if d.is_none() && round == 1 && s.notes_once() {
        env.emit(Diagnostic::new(
            RESTRUCTURE_NO_UNIT,
            "the cover model has no delay for the reference cell of the library: the regions are not decomposed by the arrivals of their leaves",
        ));
    }
    d
}

/// Says how many combinational cells are in no region on purpose (`OPT0250`), when there are
/// any. One pass over the instances of the design, once per run of the phase.
fn left_out_note(
    env: &mut craft_kernel::Env,
    d: &craft_db::Design,
    fixed: &sc_synth::net_region::FixedCells,
) -> Result<(), Diagnostic> {
    let left = sc_synth::net_region::left_out(d, fixed)?;
    if left.total() > 0 {
        env.emit(Diagnostic::new(
            RESTRUCTURE_LEFT_OUT,
            format!(
                "{} combinational cells are in no region of the restructuring: {} marked keep, {} that the RTL instantiates, {} with a function a region does not read, {} with an input that is not connected",
                left.total(),
                left.kept,
                left.rtl,
                left.unread,
                left.open
            ),
        ));
    }
    Ok(())
}

/// Takes out of the gates of `st` what a region never holds, and counts it in `out`: the
/// marked cells and nets (returned, for their notes), the gates on a constant net of the timer
/// (an edit there makes the timer build again), and the gates of the clock network, the cells
/// the hold repair inserted and the cells with a fixed place. One pass over the gates and
/// their pins.
fn guards(
    st: &mut EngineState,
    view: &mut PlacedRegions<'_>,
    d: &craft_db::Design,
    out: &mut RestructureOut,
) -> Result<crate::guard::Blocked, Diagnostic> {
    let marks = view.timer()?.dont_touch();
    let blocked = crate::guard::exclude_marked(st, d, &marks);
    out.constant_gates = st.exclude_constants(d, |n| view.is_constant(n));
    let mut held: Vec<InstId> = Vec::new();
    for (_, gates) in st.gates() {
        for g in gates {
            let i = g.inst;
            if d.insts.origin_of(i) == InstOrigin::Hold
                || *d.insts.status.get(i.raw()) == PlaceStatus::Fixed
                || view.on_clock_network(i)?
            {
                held.push(i);
            }
        }
    }
    out.held_gates = st.exclude(d, &held);
    Ok(blocked)
}

/// The selector of the seeds: the gates whose slack is below the margin `goal_ps` and within
/// `band_ps` of the worst slack `wns_ps`.
fn selector(wns_ps: f64, band_ps: f64, goal_ps: f64) -> Selector {
    Selector {
        mode: "slack".to_owned(),
        slack_ps: seed_threshold(wns_ps, band_ps, goal_ps),
        percent: 0.0,
        range: 0.0,
        range_given: false,
        narrow: 0.0,
        model: PLACED_MODEL.to_owned(),
        measured: None,
    }
}

/// The cover model: the gain line at `timing.gain_target`, no fanout term (a net of the
/// placement has its buffers), priced as `map.cell_gain` says unless the fault is armed.
fn cover_line(s: &Setup<'_>, lib: &MatchLib) -> CellLine {
    let how = if armed(RestructureFault::CellsAtTargetGain) {
        sc_synth::CellGain::Target
    } else {
        sc_synth::CellGain::of_knob(&s.map.cell_gain)
    };
    CellLine::new(s.libs, lib, s.gain_target, false).priced_at(how, s.libs, lib)
}

/// The job of the reads of the regions, with `opt.restructure.region_judge` and no fault, in
/// the first run of a round: a second run is never followed by another, so its regions are
/// not read.
fn region_job(s: &Setup<'_>, env: &Env) -> Option<craft_kernel::Job> {
    (s.first_run() && s.rk.region_judge && !armed(RestructureFault::NoRegionJudge))
        .then(|| env.job.clone())
}

/// The second run of a round under the judge of the regions: every gate that is not in
/// `only` is out, so the regions grow in the cells that ended faster; with `None` every gate
/// stays. Work: the gates, once.
fn only_gates(st: &mut EngineState, d: &craft_db::Design, only: Option<&[InstId]>) {
    let Some(only) = only else {
        return;
    };
    let keep: std::collections::BTreeSet<InstId> = only.iter().copied().collect();
    let mut others: Vec<InstId> = Vec::new();
    for (_, gates) in st.gates() {
        others.extend(gates.iter().map(|g| g.inst).filter(|i| !keep.contains(i)));
    }
    st.exclude(d, &others);
}

/// With `opt.restructure.size_new`: the families of the sizing among the cells
/// `synth.dont_use` leaves. Work: the cells times the families, once per round that sizes.
fn new_cell_sizes(
    rk: &OptRestructureKnobs,
    libs: &craft_db::LibSet,
    dont_use: &DontUse,
) -> Option<sc_buffer::Sizes> {
    (rk.size_new && !armed(RestructureFault::NewCellsUnsized))
        .then(|| sc_buffer::Sizes::new(libs, |name| dont_use.matches(name)))
}

/// What the covers of a round read besides the region and the library: the cover model
/// `line`, the cuts ranked by arrival, the relaxation of `map.relax` and the cells with two
/// outputs when `groups`.
fn cover_run<'a>(
    line: &'a CellLine,
    wire: &'a NoWire,
    map: &MapKnobs,
    groups: bool,
) -> RegionRun<'a> {
    RegionRun {
        model: line,
        wire,
        rank: CutRank::Arrival { area_slot: true },
        relax: sc_synth::rewrite::Hooks::current().relax(Relax::of_knob(&map.relax)),
        groups,
        group_margin: None,
    }
}

/// The covers of round `round` on the timer `timing` of the phase.
fn covers_on(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    timing: &mut Timing,
    s: Setup<'_>,
    round: u32,
    out: &mut RestructureOut,
) -> Result<Covered, Diagnostic> {
    let (mut view, notes) = PlacedRegions::new(timing, cx.db, s.rules, &cx.env.job)?;
    if round == 1 && s.notes_once() {
        for n in notes {
            cx.env.emit(n);
        }
    }
    let from = match round_start(cx.env, &mut view, &s, round, out)? {
        Ok(v) => v,
        Err(stop) => return Ok(stop),
    };
    let lib = match MatchLib::new(s.libs, s.dont_use) {
        Ok(l) => l,
        Err(diags) => return Err(fail_in(cx.env, diags, "reading the usable library")),
    };
    let line = cover_line(&s, &lib);
    let wire = NoWire;
    let opts = crate::remap::cover_opts(&s.map);
    let run = cover_run(&line, &wire, &s.map, opts.multi_output);
    let decompose = decomposition(cx.env, &line, &s, &lib, round);
    let halo = u32::try_from(s.map.scope_halo).unwrap_or(0);
    let check = CheckKnobs::from_values(&cx.env.knobs)?;
    let sat = SatKnobs::from_values(&cx.env.knobs)?;
    let checks = sc_synth::self_check_on(&cx.env.knobs)?
        .then(|| sc_synth::check_opts(&*cx.env, &check, &sat));
    if round == 1 && s.notes_once() && !armed(RestructureFault::NoLeftOutNote) {
        left_out_note(cx.env, &s.snap.design, &s.fixed)?;
    }
    let job = region_job(&s, cx.env);
    let mut st = an.lease::<EngineState>(cx.db, cx.env, s.fixed, ())?;
    let blocked = guards(&mut st, &mut view, &s.snap.design, out)?;
    only_gates(&mut st, &s.snap.design, s.only);
    #[cfg(feature = "testing")]
    let _corrupt =
        armed(RestructureFault::CorruptSplices).then(sc_synth::rewrite::Hooks::corrupt_splices);
    let ports = port_places(&s.snap.design);
    let (wns_ps, band_ps) = (from.f0.wns_ps.unwrap_or(0.0), out.band_ps);
    // An output of a region above the band is asked for the slack of the band only, and none
    // for more than the margin.
    if !armed(RestructureFault::NoHold) {
        view.hold_required(held_ps(wns_ps, band_ps, s.goal.0));
    }
    // A region with a cell whose logic no usable cell covers stays as it is: the netlist is
    // legal with it.
    let critical = RemapGenerator::critical(run, selector(wns_ps, band_ps, s.goal.0), halo)
        // The range in which the round leaves no cell with two outputs and one drive.
        .guarding_groups(crate::remap::group_range(&s.map))
        .decomposing(decompose)
        .leaving_uncovered(!armed(RestructureFault::UncoveredFails));
    #[cfg(feature = "testing")]
    let critical = critical.taking_the_worse_form(armed(RestructureFault::WorseFormWins));
    let mut one = Rounds {
        limit: 1,
        generator: &critical,
        // The block is judged after its repair, so the two ways of a round are not compared
        // here: the round without the forms runs only after a take-back (`rounds`).
        plain: None,
        lib: &lib,
        opts: &opts,
        region_cost: if armed(RestructureFault::UnboundedRegions) {
            u64::MAX
        } else {
            u64::try_from(s.rk.region_cost).unwrap_or(1)
        },
        widen: 0,
        widened: 0,
        checks: checks.as_ref(),
        phase: Some("restructure"),
        label: "opt.restructure",
        undo: Some((RESTRUCTURE_UNDO_FAILED, "a restructure round")),
    };
    let sizes = new_cell_sizes(&s.rk, s.libs, s.dont_use);
    let mut hooks = CoverRound::new(&ports, &mut view, &mut st);
    hooks.sizing = sizes.as_ref().map(|z| (z, s.gain_target));
    hooks.region_job = job;
    let driven = sc_synth::rewrite::run_rounds(cx, an, &mut one, &mut hooks);
    let read = hooks.finish();
    view.hold_required(0.0);
    {
        let end = cx.db.snapshot();
        for d in blocked.diagnostics("opt.restructure", &end.design, &end.design) {
            cx.env.emit(d);
        }
    }
    an.give_back(cx.db, st);
    match driven {
        Ok(_) => {}
        Err(RoundError::Round(diags)) => {
            return Err(fail_in(cx.env, diags, "restructuring the critical region"));
        }
        Err(RoundError::Hook(d)) => return Err(d),
    }
    // A round with no edit has such regions too: their cover is the cells they have.
    if read.form_uncovered > 0 {
        cx.env.emit(Diagnostic::new(
            RESTRUCTURE_FORM_UNCOVERED,
            format!(
                "round {round} of the restructuring covered {} regions in the form the netlist has: their arrival-driven form has logic no usable cell covers",
                read.form_uncovered
            ),
        ));
    }
    let judge = (s.wns_band_pct, s.goal.1, s.rk.judge_total);
    Ok(block_of(cx.env, out, round, &from, judge, read))
}

/// What the hooks of the driver round read: what it did, or why it made no edit, and the
/// design rules before it.
struct Driven {
    done: Option<Done>,
    noop: Option<((u32, u32, u32), String)>,
    /// The regions covered in their own form because the arrival-driven form has no cover,
    /// of a round with or without an edit.
    form_uncovered: u32,
    rule_nets: Vec<NetId>,
    rules_before: u64,
    all_rules_before: u64,
    region_reads: Vec<RegionRead>,
    sized: Option<Diagnostic>,
}

/// The block of round `round` from what its driver round did, or the stop of the rounds when
/// it made no edit (`OPT0164`, with a row of `out`).
fn block_of(
    env: &mut Env,
    out: &mut RestructureOut,
    round: u32,
    from: &Start,
    (wns_band_pct, goal, judge_total): (f64, i64, bool),
    read: Driven,
) -> Covered {
    let (f0, area0) = (from.f0, from.area0);
    let Some(done) = read.done else {
        let (rep, what) = read.noop.unwrap_or_default();
        out.rounds.push(RestructureRound {
            found: rep.0,
            regions: rep.1,
            unchanged: rep.2,
            replaced: 0,
            created: 0,
            decomposed: 0,
            sop_balanced: 0,
            kept: false,
            covered: figures(&f0, area0),
            after: figures(&f0, area0),
        });
        env.emit(Diagnostic::new(
            RESTRUCTURE_NO_GATE,
            format!("round {round} of the restructuring made no edit: {what}; the rounds end"),
        ));
        return Covered::Stop("no_gate");
    };
    Covered::Block(Block {
        before: f0,
        judge_band: band_of(from.period, wns_band_pct),
        judge_total,
        judge_top: None,
        goal,
        area_before: area0,
        covered: figures(&done.f, area0 + done.area_delta),
        rule_nets: read.rule_nets,
        rules_before: read.rules_before,
        all_rules_before: read.all_rules_before,
        found: done.found,
        regions: done.regions,
        unchanged: done.unchanged,
        spliced: done.spliced,
        replaced: done.replaced,
        created: done.created,
        decomposed: done.decomposed,
        sop_balanced: done.sop_balanced,
        region_reads: read.region_reads,
        sized: read.sized,
    })
}

/// The regions of the round that keep the cover of their own form because their
/// arrival-driven form has logic no usable cell covers (`OPT0169`).
fn form_uncovered(rep: &ScopeReport) -> u32 {
    if armed(RestructureFault::NoFormNote) {
        0
    } else {
        rep.form_uncovered
    }
}

/// What the driver round of the covers did.
struct Done {
    /// The figures after the covers.
    f: Figures,
    /// The area change of the splices in um^2.
    area_delta: f64,
    found: u32,
    regions: u32,
    unchanged: u32,
    spliced: u32,
    replaced: u32,
    created: u32,
    decomposed: u32,
    sop_balanced: u32,
}

/// The hooks of the driver round of the covers: the placement of the new cells and the reads
/// the judge of the block needs. The driver keeps the round always: the block is
/// judged after its repair, by the caller.
struct CoverRound<'a, 'v> {
    /// The places of the I/O pins by net, for the placement of the new cells.
    ports: &'a PortPlaces,
    view: &'a mut PlacedRegions<'v>,
    st: &'a mut EngineState,
    /// The design the round reads, for the places of the cells it replaces.
    before: Option<craft_db::Snapshot>,
    /// The nets the round touched: the leaf nets of its regions and the nets on the pins of
    /// the cells it made (the output nets and the new inner nets). Sized by the round.
    rule_nets: Vec<NetId>,
    /// The design-rule violations on those nets before the round.
    rules_before: u64,
    /// The design-rule violations of the whole design before the round.
    all_rules_before: u64,
    /// What the round did, when it spliced.
    done: Option<Done>,
    /// The counts (found, regions, unchanged) and the reason of a round with no edit.
    noop: Option<((u32, u32, u32), String)>,
    /// The regions covered in their own form because the arrival-driven form has no cover.
    form_uncovered: u32,
    /// With `opt.restructure.size_new`: the sizing families among the usable cells and the
    /// target gain the cells a round makes are sized to at their splice.
    sizing: Option<(&'a sc_buffer::Sizes, f64)>,
    /// The note of that sizing, which the block carries to its judge.
    sized: Option<Diagnostic>,
    /// With `opt.restructure.region_judge`: the job of the reads of the regions.
    region_job: Option<craft_kernel::Job>,
    /// The spliced regions with their delay before the covers.
    region_reads: Vec<RegionRead>,
}

impl<'a, 'v> CoverRound<'a, 'v> {
    /// The hooks of one driver round on `view` and `st`.
    fn new(
        ports: &'a PortPlaces,
        view: &'a mut PlacedRegions<'v>,
        st: &'a mut EngineState,
    ) -> Self {
        CoverRound {
            ports,
            view,
            st,
            before: None,
            rule_nets: Vec::new(),
            rules_before: 0,
            all_rules_before: 0,
            done: None,
            noop: None,
            form_uncovered: 0,
            sizing: None,
            sized: None,
            region_job: None,
            region_reads: Vec::new(),
        }
    }

    /// What the round left in the hooks.
    fn finish(self) -> Driven {
        Driven {
            done: self.done,
            noop: self.noop,
            form_uncovered: self.form_uncovered,
            rule_nets: self.rule_nets,
            rules_before: self.rules_before,
            all_rules_before: self.all_rules_before,
            region_reads: self.region_reads,
            sized: self.sized,
        }
    }
}

impl CoverRound<'_, '_> {
    /// The anchors of the round, read before its commit: the middle of the cell that drove each
    /// output net of a spliced region, by net, where the new driver of that net is placed
    /// ([`place_created`]).
    ///
    /// Serial; work: the pins of the replaced cells.
    fn anchors(&self, rep: &ScopeReport) -> Anchors {
        let mut anchors = Anchors::new();
        let Some(snap) = self.before.as_ref() else {
            return anchors;
        };
        let d = &snap.design;
        let Some(libs) = d.libs.as_deref() else {
            return anchors;
        };
        if armed(RestructureFault::NoAnchor) {
            return anchors;
        }
        let roots: std::collections::BTreeSet<u32> = rep
            .splices
            .iter()
            .flat_map(|s| s.roots.iter().map(|n| n.raw()))
            .collect();
        for &(_, i) in &rep.deleted_ids {
            let MasterRef::LibCell(cell) = *d.insts.master.get(i.raw()) else {
                continue;
            };
            let master = libs.master(cell);
            for p in d.pins_of(i) {
                let name = d.name(*d.pins.port.get(p.raw()));
                let is_output = master
                    .pins
                    .iter()
                    .any(|q| q.name == name && q.direction == PinDirection::Output);
                if !is_output {
                    continue;
                }
                if let Some(n) = *d.pins.net.get(p.raw())
                    && roots.contains(&n.raw())
                    && let Some(at) = middle(d, libs, i)
                {
                    anchors.insert(n.raw(), at);
                }
            }
        }
        anchors
    }
}

impl RoundHooks for CoverRound<'_, '_> {
    fn parts(&mut self) -> (&mut dyn sc_timing::RegionTimer, &mut EngineState) {
        (&mut *self.view, &mut *self.st)
    }

    fn begin(&mut self, cx: &Cx<'_>, _: u32, _: u32) {
        self.before = Some(cx.db.snapshot());
    }

    fn notes(&mut self, env: &mut Env, _: Option<&NoopWhy>, rep: &ScopeReport) {
        for n in &rep.notes {
            env.emit(n.clone());
        }
    }

    /// The new cells of the round are placed in the transaction of the splice, so the timer
    /// reads the round with their wires and a round that is taken back takes them along.
    fn before_commit(
        &mut self,
        t: &mut craft_db::Txn<'_>,
        rep: &ScopeReport,
    ) -> Result<(), Diagnostic> {
        if armed(RestructureFault::CellsUnplaced) {
            return Ok(());
        }
        let created: Vec<InstId> = rep.created_ids.iter().map(|x| x.1).collect();
        // The delay through each region before its cover: the timer is still on the netlist
        // before the round. Work: the nets of the regions.
        if let (Some(job), Some(snap)) = (self.region_job.as_ref(), self.before.as_ref()) {
            let mut at = 0usize;
            for sp in &rep.splices {
                let n = sp.deleted as usize;
                let own = rep.deleted_ids.get(at..at + n).unwrap_or(&[]);
                at += n;
                let Some(&(module, _)) = own.first() else {
                    continue;
                };
                let before =
                    region_delay(self.view, &snap.design, module, &sp.roots, &sp.leaves, job)?;
                self.region_reads.push(RegionRead {
                    module,
                    roots: sp.roots.clone(),
                    leaves: sp.leaves.clone(),
                    deleted: own.iter().map(|x| x.1).collect(),
                    before,
                });
            }
        }
        let anchors = self.anchors(rep);
        place_created(t, self.st.view(), self.ports, &created, &anchors)?;
        // The new cells are sized to the target gain at their pin loads, never a second
        // sizer: the sizing of the synthesis remap. The load of a port is left to the repair
        // of the round, which reads the placed timer. Serial and edit-sized.
        if let Some((sizes, gain)) = self.sizing {
            let port_load = |_: NetId| -> Result<f64, Diagnostic> { Ok(0.0) };
            let view = crate::rewrite::RoundView {
                nets: self.st.view(),
                port_load: &port_load,
            };
            let sized = crate::rewrite::size_by_gain(t, &view, sizes, &created, &[], gain)?;
            self.sized = Some(Diagnostic::new(
                RESTRUCTURE_SIZED,
                format!(
                    "the restructuring sized {} of the {} cells its covers made to gain {} at their splice: {:+.3} um2",
                    sized.resized,
                    created.len(),
                    gain,
                    sized.area_delta_um2
                ),
            ));
        }
        // The design rules of the nets the round touches, read before its commit: the timer
        // is still on the netlist before the round. Work: the pins of those nets.
        let d = t.design();
        let mut nets = rep.leaf_nets.clone();
        for &i in &created {
            nets.extend(d.pins_of(i).iter().filter_map(|p| *d.pins.net.get(p.raw())));
        }
        nets.sort_unstable();
        nets.dedup();
        self.rules_before = self.view.rule_violations(&nets)?;
        self.all_rules_before = self.view.all_rule_violations()?;
        self.rule_nets = nets;
        Ok(())
    }

    fn replan(&mut self, _: &NoopWhy, _: &ScopeReport, _: u64) -> Option<u64> {
        None
    }

    fn no_edit(&mut self, _: &mut Cx<'_>, _: u32, why: Option<&NoopWhy>, rep: &ScopeReport) {
        let what = match why {
            Some(NoopWhy::NoGate(n)) => {
                format!("no gate is within the band of the worst slack ({n} gates)")
            }
            Some(NoopWhy::NoRegion) => format!(
                "none of {} regions was restructured: {} could not be read, {} need a buffer the libraries lack, {} have logic no usable cell covers, {} read a constant net of the timer or have a cover that reads a constant",
                rep.found, rep.unreadable, rep.no_buffer, rep.uncovered, rep.constant_left
            ),
            Some(NoopWhy::Unchanged) | None => format!(
                "every one of {} regions has the cells its cover gives",
                rep.unchanged
            ),
        };
        self.noop = Some(((rep.found, rep.regions, rep.unchanged), what));
        self.form_uncovered = form_uncovered(rep);
    }

    fn after_splice(
        &mut self,
        cx: &mut Cx<'_>,
        _: &mut Analyses,
        edit: &mut RoundEdit<'_>,
    ) -> Result<Flow, Diagnostic> {
        if !edit.spliced {
            return Ok(Flow::NoEdit);
        }
        let _ = cx;
        let rep = edit.rep;
        self.form_uncovered = form_uncovered(rep);
        self.done = Some(Done {
            f: self.view.figures()?,
            area_delta: edit.splice_delta,
            found: rep.found,
            regions: rep.regions,
            unchanged: rep.unchanged,
            spliced: rep.spliced,
            replaced: rep.replaced,
            created: rep.created,
            decomposed: rep.decomposed,
            sop_balanced: rep.sop_balanced,
        });
        Ok(Flow::Judge)
    }

    fn judge(&mut self, _: &mut Cx<'_>, _: &mut Analyses) -> Result<Verdict, Diagnostic> {
        // The block is judged after its repair, by the caller of the driver.
        Ok(Verdict::Keep)
    }

    fn kept(
        &mut self,
        cx: &mut Cx<'_>,
        _: &mut Analyses,
        edit: &mut RoundEdit<'_>,
    ) -> Result<Next, Diagnostic> {
        for n in edit.notes.drain(..) {
            cx.env.emit(n);
        }
        Ok(Next::Stop("block"))
    }

    fn undone(&mut self, _: &mut Cx<'_>, _: &mut RoundEdit<'_>) -> Result<Next, Diagnostic> {
        self.done = None;
        Ok(Next::Stop("no_gain"))
    }
}

/// The middle of the cell of instance `inst` in `design`, when the instance has a place.
fn middle(design: &craft_db::Design, libs: &craft_db::LibSet, inst: InstId) -> Option<(i64, i64)> {
    let insts = &design.insts;
    if *insts.status.get(inst.raw()) == PlaceStatus::Unplaced {
        return None;
    }
    let corner = (
        i64::from(*insts.x.get(inst.raw())),
        i64::from(*insts.y.get(inst.raw())),
    );
    Some(match *insts.master.get(inst.raw()) {
        MasterRef::LibCell(cell) => {
            let size = libs.master(cell).size;
            (
                corner.0 + i64::from(size.x) / 2,
                corner.1 + i64::from(size.y) / 2,
            )
        }
        MasterRef::Module(_) => corner,
    })
}

/// The places of the I/O pins of the ports on each net, with the direction of the port: an
/// input port drives its net, an output port reads it.
pub type PortPlaces = BTreeMap<u32, Vec<(Point, PortDir)>>;

/// The places of the placed I/O pins of `d` by the net of their port. One pass over the I/O
/// pins, once per run: the rounds make and delete no port.
#[must_use]
pub fn port_places(d: &craft_db::Design) -> PortPlaces {
    let mut out = PortPlaces::new();
    for k in 0..d.io_pins.len() {
        if !*d.io_pins.alive.get(k) || *d.io_pins.status.get(k) == PlaceStatus::Unplaced {
            continue;
        }
        let port = *d.io_pins.port.get(k);
        if !d.ports.is_alive(port) {
            continue;
        }
        if let Some(n) = d.ports.net_of(port) {
            out.entry(n.raw())
                .or_default()
                .push((*d.io_pins.at.get(k), *d.ports.dir.get(port.raw())));
        }
    }
    out
}

/// The direction of pin `p` of a library cell of `d`, by the name of its port; `None` for a pin
/// of a module instance or a port the cell does not have.
fn pin_direction(
    d: &craft_db::Design,
    libs: &craft_db::LibSet,
    p: craft_core::id::PinId,
) -> Option<PinDirection> {
    let inst = *d.pins.inst.get(p.raw());
    let MasterRef::LibCell(c) = *d.insts.master.get(inst.raw()) else {
        return None;
    };
    let name = d.name(*d.pins.port.get(p.raw()));
    libs.master(c)
        .pins
        .iter()
        .find(|q| q.name == name)
        .map(|q| q.direction)
}

/// The middle of the cell that drove a net before a round, by net: where the new driver of the
/// net is placed.
pub type Anchors = BTreeMap<u32, (i64, i64)>;

/// Places the cells `created` of the open transaction `t`. A cell that drives a net of
/// `anchors` takes the place of the cell that drove that net before the round (its middle on
/// that middle), so a region whose cover has the same cells keeps its wires. Every other cell
/// is placed with its middle at the centroid of what it is connected to: the driver of the net
/// of each input pin and the sinks of the net of each output pin, a cell at its middle and a
/// port at its I/O pin (`ports`), as `nets` (the net view after the splices) has them. The new
/// cells are taken in creation order twice: the first sweep places a cell by its neighbours
/// that have a place (the old cells, and the new cells before it), the second places it again
/// once every new cell of a chain has one. A chain of new cells whose creation order runs away
/// from every placed cell can still have no place after the sweeps (the order of a cover is not
/// that of its wires): each cell placed so far then offers a place to the new cells next to it
/// that have none, and a cell placed that way does the same, so a cell has a place when any
/// chain of new cells joins it to a placed cell. A cell none of whose new neighbours ever has a
/// place stays unplaced. A cell whose place would reach past the die is moved inside it. The
/// cells are committed `Placed`, not on a site: the legalisation of the flow moves them, as it
/// moves the buffers of the other phases.
///
/// Serial; work: the pins on the nets of the new cells, twice, and a third time when the sweeps
/// leave a cell unplaced.
///
/// # Errors
/// The errors of the database.
pub fn place_created(
    t: &mut craft_db::Txn<'_>,
    nets: &NetView,
    ports: &PortPlaces,
    created: &[InstId],
    anchors: &Anchors,
) -> Result<(), Diagnostic> {
    if t.design().libs.is_none() {
        return Ok(());
    }
    for _sweep in 0..2 {
        for &i in created {
            place_one(t, nets, ports, i, anchors)?;
        }
    }
    let unplaced = |t: &craft_db::Txn<'_>, i: InstId| {
        *t.design().insts.status.get(i.raw()) == PlaceStatus::Unplaced
    };
    let mut left: std::collections::BTreeSet<u32> = created
        .iter()
        .filter(|&&i| unplaced(t, i))
        .map(|i| i.raw())
        .collect();
    if left.is_empty() {
        return Ok(());
    }
    // The placed new cells, in creation order, then each cell this walk places.
    let mut queue: std::collections::VecDeque<InstId> = created
        .iter()
        .copied()
        .filter(|&i| !unplaced(t, i))
        .collect();
    while let Some(c) = queue.pop_front() {
        let d = t.design();
        let mut around: Vec<InstId> = Vec::new();
        for p in d.pins_of(c) {
            let Some(net) = *d.pins.net.get(p.raw()) else {
                continue;
            };
            for &q in nets.pins_on(net) {
                let other = *d.pins.inst.get(q.raw());
                if left.contains(&other.raw()) && !around.contains(&other) {
                    around.push(other);
                }
            }
        }
        for other in around {
            if left.contains(&other.raw()) && place_one(t, nets, ports, other, anchors)? {
                left.remove(&other.raw());
                queue.push_back(other);
            }
        }
    }
    Ok(())
}

/// Places the new cell `inst` of [`place_created`] by its anchor or at the centroid of its
/// neighbours that have a place; `false` when it has neither and stays as it is.
fn place_one(
    txn: &mut craft_db::Txn<'_>,
    nets: &NetView,
    ports: &PortPlaces,
    inst: InstId,
    anchors: &Anchors,
) -> Result<bool, Diagnostic> {
    let d = txn.design();
    let Some(libs) = d.libs.as_deref() else {
        return Ok(false);
    };
    let MasterRef::LibCell(cell) = *d.insts.master.get(inst.raw()) else {
        return Ok(false);
    };
    let master = libs.master(cell);
    let dir = |d: &craft_db::Design, p: craft_core::id::PinId| pin_direction(d, libs, p);
    let (mut sx, mut sy, mut n) = (0_i64, 0_i64, 0_i64);
    let anchor = d.pins_of(inst).into_iter().find_map(|p| {
        let net = (*d.pins.net.get(p.raw()))?;
        (dir(d, p) == Some(PinDirection::Output))
            .then(|| anchors.get(&net.raw()).copied())
            .flatten()
    });
    if let Some((x, y)) = anchor {
        (sx, sy, n) = (x, y, 1);
    }
    for p in d.pins_of(inst) {
        if anchor.is_some() {
            break;
        }
        let Some(net) = *d.pins.net.get(p.raw()) else {
            continue;
        };
        let Some(own) = dir(d, p) else { continue };
        for &(at, port) in ports.get(&net.raw()).map_or(&[][..], Vec::as_slice) {
            // An input port drives the net, an output port reads it.
            let wanted = match own {
                PinDirection::Output => port != PortDir::Input,
                _ => port == PortDir::Input,
            };
            if wanted {
                sx += i64::from(at.x);
                sy += i64::from(at.y);
                n += 1;
            }
        }
        for &q in nets.pins_on(net) {
            let other = *d.pins.inst.get(q.raw());
            if other == inst || !d.insts.is_alive(other) {
                continue;
            }
            // An input pin reads the driver of its net; an output pin drives its sinks.
            let wanted = match (own, dir(d, q)) {
                (PinDirection::Output, Some(o)) => o != PinDirection::Output,
                (_, Some(o)) => o == PinDirection::Output,
                (_, None) => false,
            };
            if !wanted {
                continue;
            }
            if let Some((x, y)) = middle(d, libs, other) {
                sx += x;
                sy += y;
                n += 1;
            }
        }
    }
    if n == 0 {
        return Ok(false);
    }
    let size = master.size;
    let mut at = Point {
        x: i32::try_from(sx / n - i64::from(size.x) / 2).unwrap_or(0),
        y: i32::try_from(sy / n - i64::from(size.y) / 2).unwrap_or(0),
    };
    // A centroid or an anchor near the edge of the die would put a part of the cell
    // outside it: the cell is moved in by the least distance. A cell larger than the
    // die starts at its lower-left corner.
    if let Some(die) = d.die
        && !armed(RestructureFault::NoDieClamp)
    {
        at.x = at.x.min(die.hi.x.saturating_sub(size.x)).max(die.lo.x);
        at.y = at.y.min(die.hi.y.saturating_sub(size.y)).max(die.lo.y);
    }
    txn.place(inst, at, Orient::N, PlaceStatus::Placed)
        .map_err(Diagnostic::from)?;
    Ok(true)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_seeds_are_within_the_band_of_the_worst_slack_and_below_the_margin() {
        // 1 fs above the band, so a gate at the band is a seed.
        assert!((seed_threshold(-100.0, 20.0, 0.0) - -79.999).abs() < 1e-9);
        // A band that reaches past zero ends at zero: a met gate is no seed.
        assert!(seed_threshold(-10.0, 20.0, 0.0).abs() < 1e-12);
        assert!(seed_threshold(5.0, 0.0, 0.0).abs() < 1e-12);
        // With a margin the band ends at the margin: a gate between zero and it is a seed.
        assert!((seed_threshold(-10.0, 20.0, 30.0) - 10.001).abs() < 1e-9);
        assert!((seed_threshold(25.0, 20.0, 30.0) - 30.0).abs() < 1e-12);
    }

    #[test]
    fn the_required_times_are_held_at_the_top_of_the_band_or_at_the_margin() {
        // Below zero: later by the distance of the top of the band.
        assert!((held_ps(-100.0, 20.0, 0.0) - 80.0).abs() < 1e-12);
        assert!((held_ps(-100.0, 20.0, 50.0) - 80.0).abs() < 1e-12);
        // A band that reaches past zero ends at zero with no margin.
        assert!(held_ps(-10.0, 20.0, 0.0).abs() < 1e-12);
        // With a margin the top of the band may be above zero: the times are earlier by it.
        assert!((held_ps(-10.0, 20.0, 50.0) - -10.0).abs() < 1e-12);
        // And never by more than the margin.
        assert!((held_ps(40.0, 20.0, 50.0) - -50.0).abs() < 1e-12);
    }

    #[test]
    fn a_round_is_a_gain_when_the_worst_slack_rises_beyond_the_band_or_the_design_meets() {
        let f = |w: i64, t: i64| Figures {
            wns_fixed: Some(w),
            tns_fixed: t,
            wns_ps: None,
            tns_ps: 0.0,
            tns_boundary_ps: 0.0,
            violators: 1,
        };
        let base = f(-100, -500);
        let gains = |n: &Figures, b: &Figures, band, goal| {
            gains(n, (b, b.wns_fixed), band, goal, false) != Gain::No
        };
        assert!(gains(&f(-90, -500), &base, 0, 0));
        assert!(gains(&f(-94, -500), &base, 5, 0));
        // A rise inside the band is no gain, whatever the total does.
        assert!(!gains(&f(-95, -100), &base, 5, 0));
        assert!(!gains(&f(-100, -400), &base, 0, 0));
        assert!(!gains(&f(-101, -400), &base, 5, 0));
        // A design that meets is kept.
        assert!(gains(&f(0, 0), &f(-3, -3), 5, 0));
        // With a margin a design is met at the margin, not at zero.
        assert!(!gains(&f(0, 0), &f(-3, -3), 5, 4));
        assert!(!gains(&f(3, 0), &f(-1, -1), 5, 4));
        assert!(gains(&f(4, 0), &f(-1, -1), 5, 4));
        // With the total: a higher total keeps a round whose worst slack stays in the band.
        let total =
            |n: &Figures, band| super::gains(n, (&base, base.wns_fixed), band, 0, true) != Gain::No;
        assert!(total(&f(-95, -100), 5));
        assert!(total(&f(-100, -400), 0));
        assert!(total(&f(-105, -400), 5));
        // Below the band the total keeps nothing, and neither does an equal or lower total.
        assert!(!total(&f(-106, -100), 5));
        assert!(!total(&f(-101, -400), 0));
        assert!(!total(&f(-100, -500), 5));
        assert!(!total(&f(-98, -501), 5));
        assert!(total(&f(-94, -501), 5));
        assert_eq!(
            super::gains(&f(-95, -100), (&base, Some(-100)), 5, 0, true),
            Gain::Total
        );
        assert_eq!(
            super::gains(&f(-94, -100), (&base, Some(-100)), 5, 0, true),
            Gain::Worst
        );
        // The band is below the highest worst slack of the phase, not below the round before:
        // the kept rounds together lose at most one band.
        let later = f(-104, -500);
        assert_eq!(
            super::gains(&f(-106, -400), (&later, Some(-100)), 5, 0, true),
            Gain::No
        );
        assert_eq!(
            super::gains(&f(-105, -400), (&later, Some(-100)), 5, 0, true),
            Gain::Total
        );
        // No worst slack after the repair is not a design that meets.
        let none = Figures {
            wns_fixed: None,
            ..f(0, 0)
        };
        assert!(!gains(&none, &base, 5, 0));
        assert!(!gains(&none, &base, 0, 0));
    }
}
