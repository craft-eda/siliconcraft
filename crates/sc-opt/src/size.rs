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
//! # The band
//!
//! The pass `size_band` is the same pass on the band of the worst slack, which the phase
//! `setup` of `optimize` runs before its search at the stage `placed` (`opt.sizing.band`). The
//! worst slack sets the achieved period, and the search works one endpoint and one move at a
//! time, so it leaves the cells of the paths next to the worst one as they are. What differs:
//!
//! - The margin of a pass is the top of the band: `opt.sizing.band_pct` percent of the
//!   shortest clock period above the worst slack, never above the setup margin
//!   (`band_top`; a band of no width is the note `OPT0274` and no pass). The multipliers, the estimate, the cones and the keep rule read the slack
//!   below that top, so a pass is judged on the slack of the band and an endpoint above it
//!   offers nothing. The top is read again before each pass: the band moves up with the worst
//!   slack.
//! - A cell is offered the nearest `opt.sizing.band_rungs` steps up of its size family
//!   (`recover::larger_members`: the cells the size-up of the search may take, in its Vt class), and
//!   the one with the highest estimate is its offer. A size family holds every variant of a
//!   function, so the next member by area is often no faster.
//! - A driver and its sink on a worst path are also offered as one move (`Offer::steps`,
//!   `opt.sizing.band_joint`): the pair of steps up with the highest estimate, kept as an
//!   offer when it is above the estimate of each cell alone (`drop_weak_joints`). Its
//!   estimate reads the net between the two with both new cells (`set_gain`), its cone is the
//!   cone of both resizes, and it is picked, kept and taken back whole. This is the even stage
//!   effort of logical effort (Sutherland, Sproull and Harris) as a move: a larger sink alone
//!   loads its driver.
//! - With `opt.sizing.band_slew` the slew at the input pins of the worst paths is held to a
//!   bound (`slew_bound`: the target slew of the buffers of the library, the one the search
//!   sizes to): a ps of slew above it counts as a ps of slack in the estimate, the cone test
//!   and the keep rule (`Gain`, `slew_excess`).
//! - A net of a worst path with at least `opt.sizing.band_isolate` sinks is also offered a
//!   split (`split_offer`): its sinks whose slack is above the band, and stays above it
//!   behind a buffer, go behind one new buffer at the driver, sized for the target slew of the
//!   buffer list, and the sinks of the band stay on the driver. The estimate reads the stage of
//!   the driver with the buffer in place of those sinks. A split has no cone; it is picked by
//!   its estimate and kept or taken back with its part; the design rules of such a part are
//!   compared by key on the nets around its cells, the nets it splits and the new nets. Not
//!   in a step that places its cells (`OPT0273`); a library with no buffer for it is `OPT0279`.
//!
//! - The passes end at `opt.sizing.band_passes`, when a pass picks or keeps nothing (a pass
//!   whose every gaining move is settled picks nothing, and so would each pass after it), or when the last
//!   `opt.sizing.band_gain_passes` passes together raised the worst slack by less than
//!   `opt.sizing.band_min_gain_pct` percent of the shortest clock period (`small_gain`). The
//!   worst endpoint changes from pass to pass, so the rise of one pass alone says little.
//! - A move whose cone found no gain is settled (`St::settled`): it gets no cone in the later
//!   passes until a resize is kept on one of its cells or on a cell with a pin on one of their
//!   nets (`release`, `recover::cells_around`). The cones are the serial work of a pass, and
//!   without this a pass spends about a third of them on moves it dropped before. It is an
//!   approximation that can only leave a move out: a change further away, or a higher top of
//!   the band, that would let the move pass does not bring it back.
//!
//! Parallel: the paths of step 1, the cells of step 2 and the offers of step 3 are one unit
//! each (`map_range`, `try_map`: one small task per unit, so the threads steal and no thread
//! is left with a long tail), merged in input order, so the output is the same at any
//! thread count. Serial: the merges (sorts of the path pins and of the offers), the cones of
//! step 4 and step 5. A cone is written into the one timer and put back, so one timer computes
//! one cone at a time; a pass asks for cones only for the offers it is about to pick, in rank
//! order, never for the offers it reads. Step 5 is one transaction and one sync of the one
//! timer per part, and a set that loses costs up to two parts for each of its picks: it is
//! tried again in halves with no cone of a half in between. The release of the settled moves
//! of the band reads the nets of the cells a pass kept a resize on, once per pass. The
//! placement of `legalize` is one placement of the changed cells and one sync, once per run.
//!
//! Memory: the pins of the worst paths of the failing endpoints, one offer per candidate
//! cell, the settled moves (one for each cone that found no gain, kept while they stay
//! settled), and per thread the stages of the nets of one cell. The passes size nothing by the
//! design; the one placement of `legalize` builds the placement model of the design.

use std::collections::BTreeSet;

use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs as _;
use craft_core::geom::Point;
use craft_core::id::{InstId, LibCellId, NetId, PinId};
use craft_db::library::PinDirection;
use craft_db::{DesignPlacement, InstOrigin, LibSet, MasterRef, PlaceStatus, Snapshot};
use craft_kernel::{Analyses, Cx, Env, fail_in, map_range, try_map};
use craft_pass::{CheckKind, IrKind, Pass, PassMeta};
use sc_buffer::{Sizes, StageDetail, StageSink};
use sc_synth::{DontUse, NetlistSubject};
use sc_timing::path::TNS_SCALE;
use sc_timing::stage::StageCalc;
use sc_timing::types::{El, Scenario, VertexId};
use sc_timing::{Figures, PlacedRegions, Timing, TimingReady};
use schemars::JsonSchema;
use serde::Serialize;

use crate::buffering::place_changed::{emit_moves, place_cells};
use crate::codes::{
    BAND_NO_SLEW_BOUND, BAND_NO_SPLIT_BUFFER, BAND_NO_WIDTH, BAND_PLACE_FAILED,
    BAND_PLACE_UNDO_FAILED, BAND_PLACED_WORSE, BAND_SIZING_PASS, BAND_SIZING_SUMMARY,
    BAND_SPLIT_PLACED, BAND_UNDO_FAILED, SIZING_PASS, SIZING_PLACE_FAILED,
    SIZING_PLACE_UNDO_FAILED, SIZING_PLACED_WORSE, SIZING_SUMMARY, SIZING_UNDO_FAILED,
};
use crate::engine::legacy::{pruned_buffers, shortest_period};
use crate::engine::moves::{TARGET_LOAD_FACTOR, room_ok};
use crate::engine::read::split_pins;
use crate::engine::read::{driver_of, pins};
use crate::engine::vt::VtMap;
use crate::hold::guard::hold_harm;
use crate::hooks::{BandFault, SizeFault, armed};
use crate::recover::{
    Judged, RuleCx, Run, cells_around, commit_edits, larger_members, nets_around, next_larger,
    next_smaller, rules_hold, show_ps, timer_key,
};
use crate::remap::{CONE_LIMIT, UNJUDGEABLE};
use crate::{
    HierState, OptKnobs, OptRepairTimingKnobs, OptSizingKnobs, ResizePlan, usable_buffers,
};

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
    /// `size_band`: the band has no width (`opt.sizing.band_pct` is 0, or no clock has a
    /// finite period), so no pass ran.
    NoBand,
    /// `size_band`: the last `opt.sizing.band_gain_passes` passes together raised the worst
    /// slack by less than `opt.sizing.band_min_gain_pct` percent of the shortest clock period.
    SmallGain,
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
    /// `size_band`: the offers left out because their cone found no gain in an earlier pass
    /// and no cell next to their cells has changed since.
    pub settled: u64,
    /// The moves picked: a resize, or in the band the resizes of a driver and its sink as one.
    pub picked: u64,
    /// The picked moves of two cells (`size_band`).
    pub joint: u64,
    /// The picked splits of a net (`size_band`).
    pub split: u64,
    /// The splits of a net kept (`size_band`).
    pub splits: u64,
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
    /// `size_band`: the nets split by the slack of their sinks over all passes.
    pub splits: u64,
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

/// The pass `size_band`: the passes of [`SizeSetup`] on the band of the worst slack, with
/// joint moves (module doc, "The band").
#[derive(Debug, Default)]
pub struct SizeBand {
    /// Whether the resized cells are placed on free sites after the passes
    /// (`legalize_changed` of `optimize`).
    pub legalize: bool,
    /// What the last run did.
    pub out: SizeOut,
}

impl SizeBand {
    /// The pass that places the cells it resized when `legalize` is set.
    #[must_use]
    pub fn placing(legalize: bool) -> SizeBand {
        SizeBand {
            legalize,
            out: SizeOut::default(),
        }
    }

    /// The description of the pass. Its check is exempt as that of [`SizeSetup`] is.
    pub const META: PassMeta = PassMeta::new(
        "size_band",
        "Resize the cells on the worst paths of the endpoints in the band of the worst setup slack, a driver and its sink as one move where that gains more, and keep the set when the placed timer says the slack of the band is better and the worst slack no lower",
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
        "OPT0001", "OPT0002", "OPT0004", "OPT0020", "OPT0025", "OPT0026", "OPT0027", "OPT0044",
        "OPT0056", "OPT0270", "OPT0271", "OPT0272", "OPT0273", "OPT0274", "OPT0275", "OPT0276",
        "OPT0277", "OPT0278", "OPT0279", "DB0225", "TIM0108", "TIM0401", "APP1426", "KRN0002", "KRN0003",
    ])
    .with_phases(&[
        "size_band",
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

impl Pass<NetlistSubject> for SizeBand {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        Self::META
    }

    fn run(&mut self, subject: &mut NetlistSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.out = SizeOut::default();
        self.out = run_sizing(subject, env, self.legalize, true)?;
        Ok(())
    }
}

/// What a run works on.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    /// Every endpoint below the setup margin (`size_setup`).
    Total,
    /// The endpoints in the band of the worst slack (`size_band`).
    Band(Band),
}

/// The knobs of the band.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Band {
    /// The width of the band in percent of the shortest clock period.
    pct: f64,
    /// The most steps up a cell is offered.
    rungs: usize,
    /// Whether a driver and its sink are offered as one move.
    joint: bool,
    /// Whether the slew above the bound at the pins of the band counts against a move.
    slew: bool,
    /// The least number of sinks of a net of the band whose sinks above the band are offered
    /// to go behind a buffer; 0 for none.
    isolate: usize,
    /// The least rise of the worst slack over `gain_passes` passes that lets the passes go on, in percent of
    /// the shortest clock period; 0 for none.
    min_gain_pct: f64,
    /// The number of passes that rise is read over.
    gain_passes: usize,
    /// The knob asks for splits and the step places its cells, so no net is split (`OPT0273`).
    placed_split: bool,
}

impl Mode {
    /// The knobs of the band, `None` for [`Mode::Total`].
    fn band(self) -> Option<Band> {
        match self {
            Mode::Band(b) => Some(b),
            Mode::Total => None,
        }
    }
}

/// The run of either pass: the body inside a mark of the journal, which a failure goes back to.
fn run_sizing(
    subject: &mut NetlistSubject,
    env: &mut Env,
    legalize: bool,
    band: bool,
) -> Result<SizeOut, Diagnostic> {
    let mut an = craft_kernel::take(env);
    let start = an.mark(subject.db_mut(), &mut []);
    let mut cx = Cx {
        db: subject.db_mut(),
        env,
    };
    let r = body(&mut cx, &mut an, legalize, band);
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
    craft_kernel::put_back(cx.env, an, r)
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
        self.out = run_sizing(subject, env, self.legalize, false)?;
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
    band_total: bool,
    no_joint: bool,
    one_rung: bool,
    no_slew: bool,
    no_isolate: bool,
    isolate_all: bool,
    no_min_gain: bool,
    gain_of_one_pass: bool,
    cone_again: bool,
    settled_stays: bool,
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
            band_total: armed(BandFault::Total),
            no_joint: armed(BandFault::NoJoint),
            one_rung: armed(BandFault::OneRung),
            no_slew: armed(BandFault::NoSlew),
            no_isolate: armed(BandFault::NoIsolate),
            isolate_all: armed(BandFault::IsolateAll),
            no_min_gain: armed(BandFault::NoMinGain),
            gain_of_one_pass: armed(BandFault::GainOfOnePass),
            cone_again: armed(BandFault::ConeAgain),
            settled_stays: armed(BandFault::SettledStays),
        }
    }
}

/// One resize.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Step {
    inst: InstId,
    from: LibCellId,
    to: LibCellId,
}

/// A move a pass may pick: one resize, or (in the band) the resizes of a driver and its sink
/// taken together, the driver first.
#[derive(Clone, Debug, PartialEq)]
struct Offer {
    steps: Vec<Step>,
    /// The area it adds in um^2; negative for a smaller cell.
    added: f64,
    /// The estimated change of the total slack below the margin in ps; higher is better. In
    /// the band with a slew bound it includes `slew`.
    gain: f64,
    /// The slew above the bound that the move takes off the pins of the band, in ps; 0 with
    /// no slew bound.
    slew: f64,
    /// The split of a net, for a move that resizes no cell.
    split: Option<Isolate>,
}

/// The split of a net of the band by the slack of its sinks: the sinks above the band go
/// behind one new buffer at the driver, the others stay on the driver.
#[derive(Clone, Debug, PartialEq)]
struct Isolate {
    /// The net of the driver.
    net: NetId,
    /// The pins that move behind the buffer.
    pins: Vec<PinId>,
    buffer: LibCellId,
    /// Where the buffer goes: the place of the driver pin.
    at: Point,
}

impl Offer {
    /// The offer of one resize.
    fn one(step: Step, added: f64, gain: Gain) -> Offer {
        Offer {
            steps: vec![step],
            added,
            gain: gain.total(),
            slew: gain.slew,
            split: None,
        }
    }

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
    /// The moves that lost alone.
    tabu: BTreeSet<Vec<Step>>,
    faults: Faults,
    mode: Mode,
    /// The slew bound of the band in ps, when it has one.
    bound: Option<f64>,
    /// The input pins on the worst paths of the band of the pass, with a slew bound.
    slew_pins: Vec<PinId>,
    /// The buffers a split may insert, ascending by area; empty when no net is split.
    bufs: Vec<LibCellId>,
    /// The target slew of those buffers in ps: a split takes the smallest buffer that meets
    /// it on its sinks.
    target: f64,
    /// The nets whose split lost alone.
    split_tabu: BTreeSet<NetId>,
    /// `size_band`: the moves whose cone found no gain. A settled move gets no cone again
    /// until a resize is kept on one of its cells or on a cell next to them ([`release`]).
    settled: BTreeSet<Vec<Step>>,
    /// The cells with a resize kept in the pass that is running.
    kept_now: Vec<InstId>,
    /// The slew above the bound at `slew_pins` in the state the last kept part left, in the
    /// fixed point of the slack figures.
    excess: i64,
    /// The slew above the bound at the pins of the first pass, before it.
    slew_first: i64,
    /// The least rise of the worst slack over the last passes in ps that lets the passes of the band go
    /// on; 0 for no floor.
    min_gain_ps: f64,
    /// The row of the pass whose parts are being tried.
    row: SizePass,
}

impl St {
    /// Notes a part that was taken back: a part of one move lost alone, so the move is left
    /// out of the later passes (a resize or a joint move by its steps, a split by its net).
    /// Says whether the part was such a single move.
    fn lost(&mut self, part: &[Offer]) -> bool {
        let [one] = part else {
            return false;
        };
        if !self.faults.no_tabu {
            match &one.split {
                Some(i) => {
                    self.split_tabu.insert(i.net);
                }
                None => {
                    self.tabu.insert(one.steps.clone());
                }
            }
        }
        true
    }
}

fn body(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    legalize: bool,
    band: bool,
) -> Result<SizeOut, Diagnostic> {
    let _phase = cx
        .env
        .live
        .phase(if band { "size_band" } else { "size_setup" });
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
        max_passes: u32::try_from(if band { sk.band_passes } else { sk.max_passes }).unwrap_or(1),
        check,
        faults: crate::recover::Faults::default(),
        footprint: false,
        timing: &mut timing,
    };
    let mode = if band {
        Mode::Band(Band {
            pct: sk.band_pct,
            rungs: usize::try_from(sk.band_rungs).unwrap_or(1),
            joint: sk.band_joint,
            slew: sk.band_slew,
            // A step that places its cells splits no net: a new buffer is put where its
            // plan says, not on a site.
            isolate: if legalize {
                0
            } else {
                usize::try_from(sk.band_isolate).unwrap_or(0)
            },
            min_gain_pct: sk.band_min_gain_pct,
            gain_passes: usize::try_from(sk.band_gain_passes).unwrap_or(1),
            placed_split: legalize && sk.band_isolate > 0,
        })
    } else {
        Mode::Total
    };
    let r = passes(
        cx,
        an,
        &mut run,
        hs.as_deref_mut(),
        &libs0,
        (legalize, mode),
    );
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
    (legalize, mode): (bool, Mode),
) -> Result<SizeOut, Diagnostic> {
    let mut out = SizeOut::default();
    let setup_margin = run.margin_ps;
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
        mode,
        bound: None,
        slew_pins: Vec::new(),
        bufs: Vec::new(),
        target: 0.0,
        split_tabu: BTreeSet::new(),
        settled: BTreeSet::new(),
        kept_now: Vec::new(),
        excess: 0,
        slew_first: 0,
        min_gain_ps: 0.0,
        base,
    };
    let Start::Passes(band_ps) = band_start(cx, run, libs, &mut st)? else {
        an.release(cx.db, all, &mut [])?;
        out.stop = SizeStop::NoBand;
        return Ok(out);
    };
    let mut pass_no = 0_u32;
    loop {
        if let Some(width) = band_ps
            && !st.faults.band_total
        {
            // The band moves up with the worst slack: the base is read again at its top.
            run.set_margin(band_top(setup_margin, st.base.f.wns_ps, width));
            st.base = run.judge(cx, &[])?;
        }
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
        let (row, lost) = one_pass(cx, an, run, hs.as_deref_mut(), libs, &mut st, pass_no == 1)?;
        out.kept += row.kept;
        out.splits += row.splits;
        out.area_added_um2 += row.area_added_um2;
        note_pass(cx, mode, pass_no, &row);
        out.passes.push(row);
        if row.picked == 0 {
            out.stop = SizeStop::NoPick;
            break;
        }
        // In the band a pass that kept nothing still goes on when it left a move out next to
        // a pick that then lost alone: the pick is not made again, so the move left out gets
        // its turn. Each such pass adds a lost move, so the passes end.
        let again = matches!(mode, Mode::Band(_)) && row.conflicts > 0 && lost;
        if row.kept == 0 && row.splits == 0 && !again {
            out.stop = SizeStop::NoneKept;
            break;
        }
        // The passes of the band end when the last ones together moved the worst slack by
        // less than the floor: the worst slack sets the period, and each pass costs its cones.
        // One pass alone says little: the worst endpoint changes from pass to pass, so a pass
        // that moves the worst slack by a few fs is often followed by one that moves it by a ps.
        if !again
            && small_gain(&out.passes, gain_passes(mode, st.faults), st.min_gain_ps)
            && !st.faults.no_min_gain
        {
            out.stop = SizeStop::SmallGain;
            break;
        }
    }
    if band_ps.is_some() {
        // The figures of the end and of the placement are those below the setup margin.
        run.set_margin(setup_margin);
        st.base = run.judge(cx, &[])?;
    }
    if legalize && out.kept > 0 {
        let placed = place_kept(cx, an, run, hs, libs, &mut st, all)?;
        note_placed(&mut out, placed);
    } else {
        an.release(cx.db, all, &mut [])?;
    }
    note_summary(cx, &out, &st);
    metrics(cx, mode, &out);
    Ok(out)
}

/// The number of passes the floor of the band reads the rise of the worst slack over; 1 for
/// `size_setup`, which has no floor, and with the test fault that reads the last pass alone.
fn gain_passes(mode: Mode, faults: Faults) -> usize {
    match mode {
        Mode::Band(b) if !faults.gain_of_one_pass => b.gain_passes.max(1),
        _ => 1,
    }
}

/// Whether the last `window` passes of `rows` together raised the worst slack by less than
/// `min_ps` (0 for no floor): the worst slack after the last one against the worst slack
/// before the first of them. Fewer passes than `window` have not gained little yet, and
/// neither has a pass after which no endpoint is timed.
fn small_gain(rows: &[SizePass], window: usize, min_ps: f64) -> bool {
    let Some(first) = rows.len().checked_sub(window.max(1)) else {
        return false;
    };
    match (
        rows.get(first).and_then(|r| r.wns_before_ps),
        rows.last().and_then(|r| r.wns_after_ps),
    ) {
        (Some(before), Some(after)) => min_ps > 0.0 && after - before < min_ps,
        _ => false,
    }
}

/// What `band_start` found.
enum Start {
    /// The passes run: the width of the band in ps, `None` for `size_setup`, which has none.
    Passes(Option<f64>),
    /// The band has no width: no pass runs.
    NoBand,
}

/// The start of a run in the band: the width of the band, and in `st` the floor of the rise
/// of a pass, the slew bound and the buffers of the splits. A band of no width raises the
/// note `OPT0274` and no pass runs, since such a band holds no endpoint.
fn band_start(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    libs: &LibSet,
    st: &mut St,
) -> Result<Start, Diagnostic> {
    if st.mode.band().is_some_and(|b| b.placed_split) {
        cx.env.emit(Diagnostic::new(
            BAND_SPLIT_PLACED,
            "the band sizing splits no net in a step that places its cells (`legalize_changed`): a new buffer is put where its plan says, not on a site, so only cells are resized",
        ));
    }
    let band_ps = band_width(cx, run, st.mode.band().map(|b| b.pct))?;
    st.min_gain_ps = band_width(cx, run, st.mode.band().map(|b| b.min_gain_pct))?.unwrap_or(0.0);
    if band_ps.is_some_and(|w| w <= 0.0) {
        cx.env.emit(Diagnostic::new(
            BAND_NO_WIDTH,
            "the band sizing has no band: `opt.sizing.band_pct` is 0 or the constraints have no clock of a finite period, so no cell is sized",
        ));
        return Ok(Start::NoBand);
    }
    let (bound, target, bufs) = slew_bound(cx, run, libs, st)?;
    st.bound = bound;
    st.target = target;
    st.bufs = bufs;
    Ok(Start::Passes(band_ps))
}

/// The summary of a run (`OPT0248`, `OPT0271` in the band).
fn note_summary(cx: &mut Cx<'_>, out: &SizeOut, st: &St) {
    let mode = st.mode;
    cx.env.emit(Diagnostic::new(
        if matches!(mode, Mode::Band(_)) {
            BAND_SIZING_SUMMARY
        } else {
            SIZING_SUMMARY
        },
        format!(
            "the {} kept {} resizes{} in {} passes and added {:.3} um2: worst setup slack {} ps after {} ps, total negative slack {:.3} ps after {:.3} ps{}; it ended {}",
            label(mode),
            out.kept,
            match mode {
                Mode::Total => String::new(),
                Mode::Band(_) => format!(" and {} splits of a net", out.splits),
            },
            out.passes.len(),
            out.area_added_um2,
            show_ps(st.base.f.wns_ps),
            show_ps(st.start.wns_ps),
            st.base.f.tns_ps,
            st.start.tns_ps,
            st.bound.map_or_else(String::new, |b| format!(
                "; slew bound {b:.3} ps, {:.3} ps of slew above it at the pins of the last pass, {:.3} ps at those of the first pass before it",
                TNS_SCALE.to_f64(st.excess) + 0.0,
                TNS_SCALE.to_f64(st.slew_first) + 0.0,
            )),
            match out.stop {
                SizeStop::NoneKept => "when a pass kept no resize",
                SizeStop::NoPick => "when a pass found no resize",
                SizeStop::Met => "with no endpoint below the margin",
                SizeStop::PassLimit => "at the pass limit",
                SizeStop::TakenBack => "with every resize taken back after the placement",
                SizeStop::NoBand => "with no band",
                SizeStop::SmallGain => "when its last passes raised the worst slack by less than their floor",
            },
        ),
    ));
}

/// One pass, steps 1 to 5: its row, and whether a pick of it lost alone. `first` says the pass
/// is the first of the run.
fn one_pass(
    cx: &mut Cx<'_>,
    an: &mut Analyses,
    run: &mut Run<'_>,
    hs: Option<&mut HierState>,
    libs: &LibSet,
    st: &mut St,
    first: bool,
) -> Result<(SizePass, bool), Diagnostic> {
    let mut row = SizePass {
        wns_before_ps: st.base.f.wns_ps,
        tns_before_ps: st.base.f.tns_ps,
        ..SizePass::default()
    };
    let snap = cx.db.snapshot();
    let lost_before = st.tabu.len() + st.split_tabu.len();
    let (ranked, pins) = read(cx, run, libs, &snap, st, &mut row)?;
    st.slew_pins = pins;
    let excess = slew_excess(cx, run, st)?;
    st.excess = excess;
    if first {
        st.slew_first = excess;
    }
    let (picks, no_gain) = choose(cx, run, &snap, st, &ranked, &mut row)?;
    if matches!(st.mode, Mode::Band(_)) {
        st.settled.extend(no_gain);
    }
    row.picked = picks.len() as u64;
    row.joint = picks.iter().filter(|o| o.steps.len() > 1).count() as u64;
    row.split = picks.iter().filter(|o| o.split.is_some()).count() as u64;
    if !picks.is_empty() {
        st.row = row;
        try_part(cx, an, run, hs, libs, st, &picks)?;
        row = st.row;
    }
    row.wns_after_ps = st.base.f.wns_ps;
    row.tns_after_ps = st.base.f.tns_ps;
    // A kept resize changes what the cone of a move next to it would find.
    let kept = std::mem::take(&mut st.kept_now);
    if !st.settled.is_empty() && !kept.is_empty() && !st.faults.settled_stays {
        let snap = cx.db.snapshot();
        let at = DesignPlacement::of(cx.db.id(), &snap);
        let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
        let mut near = cells_around(view.timer(), &snap, &kept);
        near.extend(kept);
        release(&mut st.settled, &near);
    }
    Ok((row, st.tabu.len() + st.split_tabu.len() > lost_before))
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

/// The name of the sizing in a note.
fn label(mode: Mode) -> &'static str {
    match mode {
        Mode::Total => "setup sizing",
        Mode::Band(_) => "band sizing",
    }
}

/// `pct` percent of the shortest clock period in ps (the width of the band for `Band::pct`),
/// 0 with no clock of a finite period. `None` for no `pct` ([`Mode::Total`]).
fn band_width(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    pct: Option<f64>,
) -> Result<Option<f64>, Diagnostic> {
    let Some(pct) = pct else {
        return Ok(None);
    };
    let snap = cx.db.snapshot();
    let at = DesignPlacement::of(cx.db.id(), &snap);
    let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
    Ok(Some(width_of(shortest_period(view.timer()), pct)))
}

/// `pct` percent of the clock period `period` in ps; 0 with no finite period.
fn width_of(period: Option<f64>, pct: f64) -> f64 {
    period
        .filter(|p| p.is_finite())
        .map_or(0.0, |p| p * pct / 100.0)
}

/// What the band reads of the buffers of the library: the slew bound in ps, the target slew
/// of the buffers in ps and the buffers a split may insert, ascending by area. The bound is the target slew of the buffers, as the
/// setup search reads it (`findBufferTargetSlews`: the pruned buffer list, each buffer at
/// [`TARGET_LOAD_FACTOR`] times its input capacitance), the larger edge; `None` when the run
/// holds no slew: another mode, the knob off, or a library that gives no buffer a slew (the
/// note `OPT0272`). The buffers are that pruned list, the one list every step that inserts a
/// buffer chooses from; empty when the run splits no net.
fn slew_bound(
    cx: &mut Cx<'_>,
    run: &mut Run<'_>,
    libs: &LibSet,
    st: &St,
) -> Result<(Option<f64>, f64, Vec<LibCellId>), Diagnostic> {
    let Mode::Band(b) = st.mode else {
        return Ok((None, 0.0, Vec::new()));
    };
    let slew = b.slew && !st.faults.no_slew;
    let isolate = b.isolate > 0 && !st.faults.no_isolate;
    if !slew && !isolate {
        return Ok((None, 0.0, Vec::new()));
    }
    let ok = OptKnobs::from_values(&cx.env.knobs)?;
    let dont_use = match DontUse::from_knobs(&cx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail_in(cx.env, diags, "reading synth.dont_use")),
    };
    let ids = match usable_buffers(libs, &ok.buffers, &dont_use) {
        Ok(ids) => ids,
        Err(diags) => return Err(fail_in(cx.env, diags, "choosing the buffers")),
    };
    let (bound, mut pruned) = {
        let snap = cx.db.snapshot();
        let at = DesignPlacement::of(cx.db.id(), &snap);
        let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
        let timer = view.timer();
        let guard = timer.timing_ready(Scenario(0))?;
        let tr = guard.ready();
        let calc = tr.stage()?;
        let pruned = pruned_buffers(tr.timer(), libs, &calc, &ids);
        let t = calc.target_slews(&pruned, TARGET_LOAD_FACTOR);
        (t[0].max(t[1]), pruned)
    };
    let area = |c: LibCellId| libs.master(c).area_um2.unwrap_or(f64::INFINITY);
    pruned.sort_by(|&a, &b| area(a).total_cmp(&area(b)).then(a.cmp(&b)));
    let bufs = if !isolate {
        Vec::new()
    } else if pruned.is_empty() || bound <= 0.0 {
        // A split sizes its buffer to the target slew: with no buffer or no such slew there
        // is none to choose, so no net is split, and the note says so.
        cx.env.emit(Diagnostic::new(
            BAND_NO_SPLIT_BUFFER,
            "the band sizing splits no net: the library gives the passes no buffer with a target slew to put in front of the sinks above the band",
        ));
        Vec::new()
    } else {
        pruned
    };
    if !slew {
        return Ok((None, bound, bufs));
    }
    if bound > 0.0 {
        return Ok((Some(bound), bound, bufs));
    }
    cx.env.emit(Diagnostic::new(
        BAND_NO_SLEW_BOUND,
        "the band sizing has no slew bound: the library gives no buffer a target slew, so the slew at the pins of the band counts for nothing",
    ));
    Ok((None, bound, bufs))
}

/// The slew above the bound of the band at the pins `St::slew_pins`, the worse edge of each,
/// summed, in the fixed point of the slack figures; 0 with no bound. The timer is up to date
/// for the latest snapshot: the judge of the state ran. Work: the pins.
fn slew_excess(cx: &mut Cx<'_>, run: &mut Run<'_>, st: &St) -> Result<i64, Diagnostic> {
    let Some(bound) = st.bound else {
        return Ok(0);
    };
    let snap = cx.db.snapshot();
    let at = DesignPlacement::of(cx.db.id(), &snap);
    let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
    let timer = view.timer();
    let mut sum = 0.0;
    for &q in &st.slew_pins {
        // By pin: a split renumbers the vertices of the graph.
        let Some(v) = timer.pin_vertex(q) else {
            continue;
        };
        let s = timer.slew_ready(v, Scenario(0))?[El::Late.idx()];
        sum += over_bound(s, bound);
    }
    Ok(TNS_SCALE.to_fixed(sum).unwrap_or(i64::MAX))
}

/// How far the slew `slew` by edge is above `bound`, the worse edge; an edge with no slew
/// (NaN) counts for nothing.
fn over_bound(slew: [f64; 2], bound: f64) -> f64 {
    slew.iter()
        .filter(|s| s.is_finite())
        .fold(0.0_f64, |m, s| m.max(s - bound))
}

/// The top of the band: `width` above the worst slack `wns`, never above the setup margin.
fn band_top(setup_margin: f64, wns: Option<f64>, width: f64) -> f64 {
    wns.map_or(setup_margin, |w| (w + width).min(setup_margin))
}

/// The note of one pass (`OPT0247`, `OPT0270` in the band).
fn note_pass(cx: &mut Cx<'_>, mode: Mode, pass_no: u32, row: &SizePass) {
    cx.env.emit(Diagnostic::new(
        match mode {
            Mode::Total => SIZING_PASS,
            Mode::Band(_) => BAND_SIZING_PASS,
        },
        format!(
            "pass {pass_no} of the {}: {} endpoints below the {}, {} {} offered, {} refused by a design rule, {} with no estimate, {} with an estimated gain, {} cones, {} picked ({}{} left out next to a pick), {}{} kept in {} parts, {} parts taken back, {} timer syncs, {:.3} um2 added; worst setup slack {} ps after {} ps, total negative slack {:.3} ps after {:.3} ps",
            label(mode),
            row.endpoints,
            match mode {
                Mode::Total => "margin",
                Mode::Band(_) => "top of the band",
            },
            row.offers,
            match mode {
                Mode::Total => "resizes",
                Mode::Band(_) => "moves",
            },
            row.rules,
            row.unread,
            row.gaining,
            row.cones,
            row.picked,
            match mode {
                Mode::Total => String::new(),
                Mode::Band(_) => format!(
                    "{} of two cells, {} splits of a net, {} left out for a cone that found no gain before, ",
                    row.joint, row.split, row.settled
                ),
            },
            row.conflicts,
            row.kept,
            match mode {
                Mode::Total => String::new(),
                Mode::Band(_) => format!(" resizes and {} splits", row.splits),
            },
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
    /// Those of the endpoints below `margin`, whose number goes to `row`: the worst path of
    /// each, read in parallel.
    fn read(
        tr: &TimingReady<'_>,
        margin: f64,
        row: &mut SizePass,
    ) -> Result<Multipliers, Diagnostic> {
        let below = tr.endpoints_below(El::Late, margin);
        row.endpoints = below.len() as u64;
        let eis: Vec<usize> = below.iter().map(|e| e.0).collect();
        let paths = tr.worst_paths(&eis, El::Late)?;
        let walked: Vec<Vec<u32>> = map_range(paths.len(), |k| {
            paths[k]
                .as_ref()
                .map_or_else(Vec::new, |p| pins(p).into_iter().map(|v| v.0).collect())
        });
        Ok(Multipliers::of(&walked))
    }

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

/// The estimate of a move: the change of the total slack below the margin in ps, and the slew
/// above the bound of the band that it takes off the pins on the worst paths, in ps.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Gain {
    slack: f64,
    slew: f64,
}

impl Gain {
    /// What a move is ranked and picked by: a ps of slew above the bound counts as a ps of
    /// slack.
    fn total(self) -> f64 {
        self.slack + self.slew
    }
}

/// The slew at sink `k` of a stage by edge.
fn sink_slew(d: &StageDetail, k: usize) -> [f64; 2] {
    [0, 1].map(|rf| d.sink[rf].get(k).map_or(f64::NAN, |w| w.slew_ps))
}

/// The shift of a cell of a move while its estimate is made: how much later its outputs are
/// by the arrival at its input pin of the least slack (`later`), and that slack.
#[derive(Clone, Copy, Debug)]
struct Shift {
    later: f64,
    slack: f64,
}

/// The local estimate of the move `steps` (one resize, or the resizes of a driver and the
/// cells behind it, the driver first): the change of the total slack below `margin`, or `None`
/// when a net of a cell cannot be read. Each net on a pin of a cell of the move is read once,
/// with every new cell and new pin capacitance of the move on it: the nets in front of the
/// input pins of a cell first, then the nets its outputs drive. A sink that is a pin of a cell
/// of the move counts nothing itself: the cell hands the later arrival at its input pin of the
/// least slack to the sinks of its outputs. With a slew bound `bound`, each sink on a worst
/// path (a multiplier above 0) also counts how far its slew is above the bound before and
/// after. Work: the pins of the nets of the cells.
fn set_gain(
    rc: &RuleCx<'_>,
    tr: &TimingReady<'_>,
    mu: &Multipliers,
    margin: (f64, Option<f64>),
    calc: &StageCalc<'_>,
    steps: &[Step],
) -> Result<Option<Gain>, Diagnostic> {
    let est = Estimate {
        rc,
        tr,
        mu,
        margin,
        calc,
        steps,
    };
    let mut walk = Walk {
        gain: Gain::default(),
        shifts: vec![
            Shift {
                later: 0.0,
                slack: f64::INFINITY,
            };
            steps.len()
        ],
        done: Vec::new(),
    };
    for (si, step) in steps.iter().enumerate() {
        for outputs in [false, true] {
            for q in rc.snap.design.pins_of(step.inst) {
                if !est.pin(&mut walk, si, q, outputs)? {
                    return Ok(None);
                }
            }
        }
    }
    Ok(Some(walk.gain))
}

/// What the estimate of a move reads.
struct Estimate<'a, 'b> {
    rc: &'a RuleCx<'b>,
    tr: &'a TimingReady<'b>,
    mu: &'a Multipliers,
    /// The margin and the slew bound.
    margin: (f64, Option<f64>),
    calc: &'a StageCalc<'b>,
    steps: &'a [Step],
}

/// The sinks of a net with the new pins of the cells of a move on it.
struct NewSinks {
    sinks: Vec<StageSink>,
    /// The cell of the move that owns each sink.
    owner: Vec<Option<usize>>,
    /// Whether a sink has a new pin.
    changed: bool,
}

/// The state of the estimate of a move over its nets.
struct Walk {
    gain: Gain,
    /// The shift of each cell of the move.
    shifts: Vec<Shift>,
    /// The nets read so far: a net between two cells of the move is read as the output net of
    /// the first.
    done: Vec<u32>,
}

impl Estimate<'_, '_> {
    /// The index in the move of the cell of the instance `i`.
    fn index_of(&self, i: InstId) -> Option<usize> {
        self.steps.iter().position(|s| s.inst == i)
    }

    /// The sinks of the net `ns` with the new pins of the cells of the move. `None` for a pin
    /// of a new cell with no capacitance: no silent default, such a move has no estimate.
    fn sinks(&self, ns: &sc_timing::stage::NetStage) -> Option<NewSinks> {
        let d = &self.rc.snap.design;
        let tm = self.rc.drc.timer();
        let mut sinks = ns.sinks.clone();
        let mut owner: Vec<Option<usize>> = vec![None; sinks.len()];
        let mut changed = false;
        for (j, &sv) in ns.sink_vertex.iter().enumerate() {
            let Some(k) = tm
                .vertex_pin(VertexId(sv))
                .map(|q| *d.pins.inst.get(q.raw()))
                .and_then(|i| self.index_of(i))
            else {
                continue;
            };
            owner[j] = Some(k);
            let to = self.steps[k].to;
            let sink_pin = tm.vertex_info(VertexId(sv)).pin;
            let c = tm.pin_cap_ff(Scenario(0), to, sink_pin)?;
            sinks[j].pin = Some((to, sink_pin));
            sinks[j].cap_ff = c;
            changed = true;
        }
        Some(NewSinks {
            sinks,
            owner,
            changed,
        })
    }

    /// The net on the pin `q` of the cell `si` of the move, in the sweep of its input pins
    /// (`outputs` false) or of its output pins: the stage of the net before and after, and what
    /// each sink counts. `false` when the move has no estimate.
    fn pin(&self, walk: &mut Walk, si: usize, q: PinId, outputs: bool) -> Result<bool, Diagnostic> {
        let (rc, step) = (self.rc, self.steps[si]);
        let d = &rc.snap.design;
        let tm = rc.drc.timer();
        let Some(vid) = tm.pin_vertex(q) else {
            return Ok(true);
        };
        let lib_pin = tm.vertex_info(vid).pin;
        let Some(pin) = rc.libs.master(step.to).pins.get(usize::from(lib_pin)) else {
            return Ok(false);
        };
        let is_out = match pin.direction {
            PinDirection::Output => true,
            PinDirection::Input => false,
            _ => return Ok(true),
        };
        let Some(net) = (*d.pins.net.get(q.raw())).filter(|_| is_out == outputs) else {
            return Ok(true);
        };
        let Some(flat) = rc.drc.flat_net(net) else {
            return Ok(false);
        };
        if walk.done.contains(&flat) {
            return Ok(true);
        }
        let (Some(ns), Some(nl)) = (
            rc.drc.net_stage(flat, rc.at),
            rc.drc.net_limits(rc.ix, flat),
        ) else {
            return Ok(true);
        };
        // A net a port drives has no driver stage to read.
        let (Some(at), Some((dpin, cell, out_pin))) = (ns.at, ns.driver) else {
            return Ok(true);
        };
        if !is_out {
            if !ns.sink_vertex.contains(&vid.0) {
                return Ok(true);
            }
            // The cells of a move come driver first; a later one in front of this one has
            // no estimate.
            if self.index_of(*d.pins.inst.get(dpin.raw())).is_some() {
                return Ok(false);
            }
        }
        walk.done.push(flat);
        let driver = nl.driver.0;
        let Some(NewSinks {
            sinks,
            owner,
            changed,
        }) = self.sinks(&ns)
        else {
            return Ok(false);
        };
        let calc = self.calc;
        let (old, new) = if is_out {
            let tree = calc.stage_tree(at, &ns.sinks)?;
            let old =
                calc.driver_stage_detail_on(&tree, step.from, out_pin, driver, at, &ns.sinks)?;
            let new = if changed {
                calc.driver_stage_detail(step.to, out_pin, driver, at, &sinks)?
            } else {
                calc.driver_stage_detail_on(&tree, step.to, out_pin, driver, at, &ns.sinks)?
            };
            (old, new)
        } else {
            (
                calc.driver_stage_detail(cell, out_pin, driver, at, &ns.sinks)?,
                calc.driver_stage_detail(cell, out_pin, driver, at, &sinks)?,
            )
        };
        let base = if is_out { walk.shifts[si].later } else { 0.0 };
        Ok(self.count(walk, &ns, (&old, &new), &owner, base))
    }

    /// What the sinks of the net `ns` count for the stages `old` and `new` of its driver: a
    /// sink of a cell of the move (`owner`) hands its later arrival on, any other counts its
    /// slack. `base` is the shift of the driver. `false` when a stage has a delay for an edge
    /// on one side only.
    fn count(
        &self,
        walk: &mut Walk,
        ns: &sc_timing::stage::NetStage,
        (old, new): (&StageDetail, &StageDetail),
        owner: &[Option<usize>],
        base: f64,
    ) -> bool {
        let (margin, bound) = self.margin;
        for (j, &sv) in ns.sink_vertex.iter().enumerate() {
            let Some(later) = later(arrival(old, j), arrival(new, j)) else {
                return false;
            };
            let later = [later[0] + base, later[1] + base];
            if let Some(bound) = bound
                && self.mu.get(sv) > 0.0
            {
                walk.gain.slew +=
                    over_bound(sink_slew(old, j), bound) - over_bound(sink_slew(new, j), bound);
            }
            let slack = self.tr.slack(VertexId(sv), El::Late);
            if let Some(k) = owner[j] {
                let slack = slack.map_or(f64::INFINITY, |s| s[0].min(s[1]));
                if slack < walk.shifts[k].slack {
                    walk.shifts[k] = Shift {
                        later: later[0].max(later[1]),
                        slack,
                    };
                }
            } else {
                walk.gain.slack += vertex_gain(self.mu.get(sv), slack, later, margin);
            }
        }
        true
    }
}

/// Whether the nets in front of the input pins of `inst` take the cell `to` in place of `from`:
/// a pin whose capacitance grows must fit in what the capacitance limit of the driver of its
/// net leaves, and a driver already over its limit takes no more (`room_ok`, the rule of the
/// size-up of the setup search), whether a cell or an input port drives the net. The trial of
/// `rules_hold` holds the output nets and the slew at the input pins; the keep rule compares
/// violations by key, so a net that is over its limit before and more so after is not new
/// there. A pin with no capacitance on either cell, or a net with no driver the timer times,
/// has no load to compare and is not held here. Work: the pins of the nets in front.
pub(crate) fn front_holds(
    rc: &RuleCx<'_>,
    (inst, from, to): (InstId, LibCellId, LibCellId),
    with: Option<InstId>,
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
        // A net that the cell `with` of the same move drives is held by the keep rule: the
        // limit of its new cell is not the one read here.
        if let (Some(with), Some((dpin, _, _))) = (with, ns.driver)
            && *d.pins.inst.get(dpin.raw()) == with
        {
            continue;
        }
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

/// Whether a design rule refuses the resize `step`: the trial of the area recovery
/// ([`rules_hold`]) or, for the nets in front of its input pins, [`front_holds`]. `with` is the
/// driver of the same move, whose net is left to the keep rule.
fn refused(
    rc: &RuleCx<'_>,
    faults: Faults,
    step: Step,
    with: Option<InstId>,
) -> Result<bool, Diagnostic> {
    if faults.rules_unchecked {
        return Ok(false);
    }
    Ok(!rules_hold(rc, step.inst, step.to)?
        || !front_holds(rc, (step.inst, step.from, step.to), with)?)
}

/// What the read of one candidate cell gives: its offers that hold the design rules, the
/// number of offers made, the number a rule refused and the number with no estimate.
type CellRead = (Vec<Offer>, u64, u64, u64);

/// The library cell of instance `i`; `None` for an instance of a module.
pub(crate) fn lib_cell(d: &craft_db::Design, i: InstId) -> Option<LibCellId> {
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
    d: &craft_db::Design,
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
) -> Result<(Vec<Offer>, Vec<PinId>), Diagnostic> {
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
    let mu = Multipliers::read(&tr, run.margin_ps, row)?;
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
    let ox = Offers {
        rc: &rc,
        tr: &tr,
        mu: &mu,
        calc: &at_slews,
        margin: (run.margin_ps, st.bound),
        sizes: &run.sizes,
        vt: &run.vt,
        tabu: &st.tabu,
        faults,
        band: st.mode.band(),
        free: &free,
    };
    ranked_offers(&ox, &cells, st, &marks, row)
}

/// Step 3 of a pass and the rank: the offers of the candidate cells `cells` and, in the band,
/// the splits of the nets of the worst paths, those with an estimated gain in the order of
/// the greedy choice; and the input pins on the worst paths whose slew the bound of the band
/// holds (none with no bound). One unit per cell and per net, in parallel.
fn ranked_offers(
    ox: &Offers<'_, '_>,
    cells: &[(InstId, bool)],
    st: &St,
    marks: &craft_db::dont_touch::DontTouch,
    row: &mut SizePass,
) -> Result<(Vec<Offer>, Vec<PinId>), Diagnostic> {
    let faults = ox.faults;
    let reads: Vec<CellRead> =
        try_map(cells, |_, &(inst, on_path)| cell_offers(ox, inst, on_path))?;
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
    if let Some(b) = ox.band
        && b.isolate > 0
        && !faults.no_isolate
        && !st.bufs.is_empty()
    {
        let sx = SplitCx {
            rc: ox.rc,
            tr: ox.tr,
            mu: ox.mu,
            calc: ox.calc,
            margin: ox.margin,
            bufs: &st.bufs,
            target: st.target,
            min: b.isolate,
            marks,
            tabu: &st.split_tabu,
            all: faults.isolate_all,
        };
        for o in split_offers(&sx)? {
            row.offers += 1;
            if o.gain > GAIN_EPS || faults.no_gain_filter {
                ranked.push(o);
            }
        }
    }
    drop_weak_joints(&mut ranked);
    row.gaining = ranked.len() as u64;
    rank(&mut ranked, faults.rank_by_gain);
    let tm = ox.rc.drc.timer();
    let pins: Vec<PinId> = if st.bound.is_some() {
        path_pins(tm, ox.rc.libs, ox.mu, PinDirection::Input)
            .into_iter()
            .filter_map(|v| tm.vertex_pin(v))
            .collect()
    } else {
        Vec::new()
    };
    Ok((ranked, pins))
}

/// The pins of direction `dir` of library cells on the worst paths, in vertex order.
fn path_pins(
    tm: &sc_timing::Timer,
    libs: &LibSet,
    mu: &Multipliers,
    dir: PinDirection,
) -> Vec<VertexId> {
    mu.vertex
        .iter()
        .map(|&v| VertexId(v))
        .filter(|&v| {
            tm.vertex_cell_pin(v).is_some_and(|(c, p)| {
                libs.master(c)
                    .pins
                    .get(usize::from(p))
                    .is_some_and(|p| p.direction == dir)
            })
        })
        .collect()
}

/// The split offers of a pass: one unit per driver pin of a worst path, in vertex order.
fn split_offers(sx: &SplitCx<'_, '_>) -> Result<Vec<Offer>, Diagnostic> {
    let drivers = path_pins(sx.rc.drc.timer(), sx.rc.libs, sx.mu, PinDirection::Output);
    let offers: Vec<Option<Offer>> = try_map(&drivers, |_, &v| split_offer(sx, v))?;
    Ok(offers.into_iter().flatten().collect())
}

/// What the offers of a cell read: the timer and its stage model, the multipliers, the margin
/// and the slew bound, the size families and the cells the pass may change.
struct Offers<'a, 'b> {
    rc: &'a RuleCx<'b>,
    tr: &'a TimingReady<'b>,
    mu: &'a Multipliers,
    /// The stage model at the slews of the timer.
    calc: &'a StageCalc<'b>,
    /// The margin (in the band its top) and the slew bound.
    margin: (f64, Option<f64>),
    sizes: &'a Sizes,
    vt: &'a VtMap,
    tabu: &'a BTreeSet<Vec<Step>>,
    faults: Faults,
    band: Option<Band>,
    /// Whether a cell may be resized.
    free: &'a (dyn Fn(InstId) -> bool + Sync),
}

impl Offers<'_, '_> {
    /// The steps up a cell is offered: the next one, and in the band the nearest `rungs`.
    fn ups(&self, from: LibCellId) -> Vec<LibCellId> {
        let libs = self.rc.libs;
        match self.band {
            Some(b) if !self.faults.one_rung => larger_members(libs, self.sizes, self.vt, from)
                .into_iter()
                .take(b.rungs)
                .collect(),
            _ => next_larger(libs, self.sizes, self.vt, from)
                .into_iter()
                .collect(),
        }
    }

    /// The area the cell `to` adds in place of `from`. A cell without an area makes no offer
    /// (`Sizes` lists none), so no area is assumed.
    fn added(&self, from: LibCellId, to: LibCellId) -> Option<f64> {
        let area = |c: LibCellId| self.rc.libs.master(c).area_um2.filter(|a| a.is_finite());
        area(to).zip(area(from)).map(|(a, b)| a - b)
    }
}

/// The offers of the candidate cell `inst`: each step up (on a worst path) and the next step
/// down that holds the design rules, with its estimate. In the band a cell offers the size
/// with the highest estimate (the first of equal ones, the nearest in size) and, on a worst
/// path, its joint move ([`joint_offer`]).
fn cell_offers(ox: &Offers<'_, '_>, inst: InstId, on_path: bool) -> Result<CellRead, Diagnostic> {
    let d = &ox.rc.snap.design;
    let libs = ox.rc.libs;
    let mut got: CellRead = (Vec::new(), 0, 0, 0);
    let Some(from) = lib_cell(d, inst).filter(|_| (ox.free)(inst)) else {
        return Ok(got);
    };
    let up = if on_path || ox.faults.load_goes_up {
        ox.ups(from)
    } else {
        Vec::new()
    };
    for to in up
        .into_iter()
        .chain(next_smaller(libs, ox.sizes, ox.vt, from))
    {
        let step = Step { inst, from, to };
        if ox.tabu.contains(&vec![step]) {
            continue;
        }
        let Some(added) = ox.added(from, to) else {
            continue;
        };
        got.1 += 1;
        if refused(ox.rc, ox.faults, step, None)? {
            got.2 += 1;
            continue;
        }
        match set_gain(ox.rc, ox.tr, ox.mu, ox.margin, ox.calc, &[step])? {
            Some(gain) => got.0.push(Offer::one(step, added, gain)),
            None => got.3 += 1,
        }
    }
    if ox.band.is_some() {
        let mut best: Option<Offer> = None;
        for o in got.0.drain(..) {
            if best.as_ref().is_none_or(|b| o.gain > b.gain) {
                best = Some(o);
            }
        }
        got.0.extend(best);
    }
    if ox.band.is_some_and(|b| b.joint) && on_path && !ox.faults.no_joint {
        let (offers, n, refused, unread) = joint_offer(ox, inst, from)?;
        got.0.extend(offers);
        got.1 += n;
        got.2 += refused;
        got.3 += unread;
    }
    Ok(got)
}

/// The joint move of the cell `sink` and the driver of its input pin of the least slack on a
/// worst path: the pair of steps up with the highest estimate, the driver first.
fn joint_offer(
    ox: &Offers<'_, '_>,
    sink: InstId,
    from_s: LibCellId,
) -> Result<CellRead, Diagnostic> {
    let rc = ox.rc;
    let d = &rc.snap.design;
    let tm = rc.drc.timer();
    let mut got: CellRead = (Vec::new(), 0, 0, 0);
    let mut worst: Option<(f64, NetId)> = None;
    for q in d.pins_of(sink) {
        let Some(vid) = tm.pin_vertex(q) else {
            continue;
        };
        let is_input = rc
            .libs
            .master(from_s)
            .pins
            .get(usize::from(tm.vertex_info(vid).pin))
            .is_some_and(|p| p.direction == PinDirection::Input);
        if !is_input || ox.mu.get(vid.0) <= 0.0 {
            continue;
        }
        let (Some(slack), Some(net)) = (
            ox.tr.slack(vid, El::Late).map(|s| s[0].min(s[1])),
            *d.pins.net.get(q.raw()),
        ) else {
            continue;
        };
        if worst.is_none_or(|(w, _)| slack < w) {
            worst = Some((slack, net));
        }
    }
    let Some((dpin, from_d, _)) = worst
        .and_then(|(_, net)| rc.drc.flat_net(net))
        .and_then(|flat| rc.drc.net_stage(flat, rc.at))
        .and_then(|ns| ns.driver)
    else {
        return Ok(got);
    };
    let driver = *d.pins.inst.get(dpin.raw());
    if driver == sink || !(ox.free)(driver) || lib_cell(d, driver) != Some(from_d) {
        return Ok(got);
    }
    let mut best: Option<Offer> = None;
    for to_d in ox.ups(from_d) {
        for to_s in ox.ups(from_s) {
            let steps = vec![
                Step {
                    inst: driver,
                    from: from_d,
                    to: to_d,
                },
                Step {
                    inst: sink,
                    from: from_s,
                    to: to_s,
                },
            ];
            let Some(added) = ox
                .added(from_d, to_d)
                .zip(ox.added(from_s, to_s))
                .map(|(a, b)| a + b)
            else {
                continue;
            };
            if ox.tabu.contains(&steps) {
                continue;
            }
            got.1 += 1;
            if refused(rc, ox.faults, steps[0], None)?
                || refused(rc, ox.faults, steps[1], Some(driver))?
            {
                got.2 += 1;
                continue;
            }
            match set_gain(rc, ox.tr, ox.mu, ox.margin, ox.calc, &steps)? {
                Some(gain) if best.as_ref().is_none_or(|b| gain.total() > b.gain) => {
                    best = Some(Offer {
                        steps,
                        added,
                        gain: gain.total(),
                        slew: gain.slew,
                        split: None,
                    });
                }
                Some(_) => {}
                None => got.3 += 1,
            }
        }
    }
    got.0.extend(best);
    Ok(got)
}

/// What the offer of a split reads.
struct SplitCx<'a, 'b> {
    rc: &'a RuleCx<'b>,
    tr: &'a TimingReady<'b>,
    mu: &'a Multipliers,
    calc: &'a StageCalc<'b>,
    /// The top of the band and the slew bound.
    margin: (f64, Option<f64>),
    /// The buffers, ascending by area, and their target slew in ps.
    bufs: &'a [LibCellId],
    target: f64,
    /// The least number of sinks of a net that is offered a split.
    min: usize,
    marks: &'a craft_db::dont_touch::DontTouch,
    tabu: &'a BTreeSet<NetId>,
    /// A test fault: every sink that can move goes behind the buffer, whatever its slack.
    all: bool,
}

/// The split of the net that the pin `v` of a worst path drives: its sinks whose slack is at
/// or above the top of the band go behind one new buffer at the driver, the sinks of the band
/// stay on the driver, which then drives them and the input pin of the buffer. A sink that
/// the buffer would bring below the top of the band stays too (one more round). The buffer is
/// the smallest of the list that meets the target slew on the sinks it takes, else the
/// largest. The estimate is the change of the arrival at each sink with its multiplier, as for
/// a resize ([`vertex_gain`]), and the slew above the bound at the sinks that stay.
///
/// `None`: a net with fewer than `min` sinks, a net a port drives, a marked net or driver, a
/// net on the clock network, a net whose split lost alone, a sink that is no input pin of a
/// leaf cell and no output port (the net stays whole, as for every edit that moves pins), no
/// sink that can move, or no sink of a worst path that stays. Only pins on the net of the
/// driver pin move, so the edit is one new net in one module. Work: the sinks of the net
/// times the buffers of the list.
fn split_offer(cx: &SplitCx<'_, '_>, v: VertexId) -> Result<Option<Offer>, Diagnostic> {
    let rc = cx.rc;
    let d = &rc.snap.design;
    let tm = rc.drc.timer();
    let Some(flat) = tm.vertex_net(v) else {
        return Ok(None);
    };
    let (Some(ns), Some(nl)) = (
        rc.drc.net_stage(flat, rc.at),
        rc.drc.net_limits(rc.ix, flat),
    ) else {
        return Ok(None);
    };
    let (Some(at), Some((dpin, cell, out_pin))) = (ns.at, ns.driver) else {
        return Ok(None);
    };
    let Some(net) = *d.pins.net.get(dpin.raw()) else {
        return Ok(None);
    };
    if ns.sinks.len() < cx.min
        || cx.tabu.contains(&net)
        || cx.marks.net(net)
        || cx.marks.inst(*d.pins.inst.get(dpin.raw()))
        || tm.clock_net().is_member(v)
    {
        return Ok(None);
    }
    let Some(mut moved) = cx.movable(&ns, net) else {
        return Ok(None);
    };
    let driver = (cell, out_pin, nl.driver.0, at);
    let old = cx
        .calc
        .driver_stage_detail(cell, out_pin, nl.driver.0, at, &ns.sinks)?;
    for round in 0..2 {
        if moved.is_empty() {
            return Ok(None);
        }
        let split = match cx.round(&ns, driver, &old, &moved)? {
            SplitRound::Low(low) if round == 0 => {
                moved.retain(|j| !low.contains(j));
                continue;
            }
            SplitRound::None | SplitRound::Low(_) => return Ok(None),
            SplitRound::Fits(split) => split,
        };
        let (buffer, added, gain) = split;
        let pins: Vec<PinId> = moved
            .iter()
            .filter_map(|&j| tm.vertex_pin(VertexId(ns.sink_vertex[j])))
            .collect();
        return Ok(Some(Offer {
            steps: Vec::new(),
            added,
            gain: gain.total(),
            slew: gain.slew,
            split: Some(Isolate {
                net,
                pins,
                buffer,
                at,
            }),
        }));
    }
    Ok(None)
}

/// One round of the estimate of a split.
enum SplitRound {
    /// The split has no estimate, or no buffer.
    None,
    /// These sinks (indices of the net) would end below the top of the band behind the
    /// buffer: they stay on the driver.
    Low(Vec<usize>),
    /// The buffer, the area it adds and the estimate.
    Fits((LibCellId, f64, Gain)),
}

impl SplitCx<'_, '_> {
    /// The sinks of the net `ns` (the design net `net` at its driver) that may move behind a
    /// buffer, as indices: an input pin of a leaf cell on `net`, not marked, not on the clock
    /// network, with a slack at or above the top of the band and on no worst path. A port
    /// stays on the driver. `None` when a sink is no input pin of a leaf cell (the net stays
    /// whole) or no sink of a worst path stays on the driver.
    fn movable(&self, ns: &sc_timing::stage::NetStage, net: NetId) -> Option<Vec<usize>> {
        let rc = self.rc;
        let d = &rc.snap.design;
        let tm = rc.drc.timer();
        let top = self.margin.0;
        let mut moved: Vec<usize> = Vec::new();
        let mut on_path_stays = false;
        for (j, &sv) in ns.sink_vertex.iter().enumerate() {
            if ns.sink_ports.get(j).copied().flatten().is_some() {
                continue;
            }
            let q = tm.vertex_pin(VertexId(sv))?;
            let (c, p) = tm.vertex_cell_pin(VertexId(sv))?;
            let input = rc
                .libs
                .master(c)
                .pins
                .get(usize::from(p))
                .is_some_and(|p| p.direction == PinDirection::Input);
            if !input {
                return None;
            }
            let on_path = self.mu.get(sv) > 0.0;
            let above = self
                .tr
                .slack(VertexId(sv), El::Late)
                .is_none_or(|s| s[0].min(s[1]) >= top);
            // A pin on the net and in its module: the plan of the split (`split_pins`) moves
            // no other pin.
            let inst = *d.pins.inst.get(q.raw());
            let free = *d.pins.net.get(q.raw()) == Some(net)
                && *d.insts.parent.get(inst.raw()) == *d.nets.parent.get(net.raw())
                && !self.marks.inst(inst)
                && !tm.clock_net().is_member(VertexId(sv));
            if free && (self.all || (above && !on_path)) {
                moved.push(j);
            } else {
                on_path_stays |= on_path;
            }
        }
        (on_path_stays || self.all).then_some(moved)
    }

    /// The estimate of the split of the net `ns` with the sinks `moved` behind a buffer: the
    /// smallest buffer that meets the target slew on its sinks (else the largest), reading the
    /// slew the driver gives its input pin, the stage of the driver (`driver`: cell, output
    /// pin, vertex, place) with the buffer in place of those sinks against the stage `old`,
    /// and what each sink counts.
    fn round(
        &self,
        ns: &sc_timing::stage::NetStage,
        (cell, out_pin, driver, at): (LibCellId, u16, u32, Point),
        old: &StageDetail,
        moved: &[usize],
    ) -> Result<SplitRound, Diagnostic> {
        let (top, bound) = self.margin;
        let behind: Vec<StageSink> = moved.iter().map(|&j| ns.sinks[j]).collect();
        let stay: Vec<usize> = (0..ns.sinks.len()).filter(|j| !moved.contains(j)).collect();
        let mut pick = None;
        for &b in self.bufs {
            let Some(bt) = self.calc.buffer_timing(b) else {
                continue;
            };
            let mut sinks: Vec<StageSink> = stay.iter().map(|&j| ns.sinks[j]).collect();
            sinks.push(StageSink {
                at,
                cap_ff: bt.in_cap_ff,
                pin: Some((b, bt.in_pin)),
            });
            let new = self
                .calc
                .driver_stage_detail(cell, out_pin, driver, at, &sinks)?;
            let in_slew = sink_slew(&new, stay.len())
                .iter()
                .filter(|s| s.is_finite())
                .fold(0.0_f64, |m, s| m.max(*s));
            let stage = self.calc.stage_detail(b, at, &behind, in_slew)?;
            let meets = stage.est().worst_slew_ps <= self.target;
            pick = Some((b, new, stage));
            if meets {
                break;
            }
        }
        let Some((buffer, new, stage)) = pick else {
            return Ok(SplitRound::None);
        };
        let Some(added) = self
            .rc
            .libs
            .master(buffer)
            .area_um2
            .filter(|a| a.is_finite())
        else {
            return Ok(SplitRound::None);
        };
        let slack_of = |sv: u32| self.tr.slack(VertexId(sv), El::Late);
        let mut gain = Gain::default();
        // The sinks behind the buffer: the driver to the buffer, the buffer, its wire.
        let to_buffer = arrival(&new, stay.len());
        let mut low: Vec<usize> = Vec::new();
        for (m, &j) in moved.iter().enumerate() {
            let through = [0, 1].map(|rf| {
                to_buffer[rf]
                    + stage.delay_ps[rf]
                    + stage.sink[rf].get(m).map_or(0.0, |w| w.delay_ps)
            });
            let Some(l) = later(arrival(old, j), through) else {
                return Ok(SplitRound::None);
            };
            let sv = ns.sink_vertex[j];
            let slack = slack_of(sv);
            if !self.all && slack.is_some_and(|s| (s[0] - l[0]).min(s[1] - l[1]) < top) {
                low.push(j);
            }
            gain.slack += vertex_gain(self.mu.get(sv), slack, l, top);
        }
        if !low.is_empty() {
            return Ok(SplitRound::Low(low));
        }
        for (k, &j) in stay.iter().enumerate() {
            let Some(l) = later(arrival(old, j), arrival(&new, k)) else {
                return Ok(SplitRound::None);
            };
            let sv = ns.sink_vertex[j];
            gain.slack += vertex_gain(self.mu.get(sv), slack_of(sv), l, top);
            if let Some(bound) = bound
                && self.mu.get(sv) > 0.0
            {
                gain.slew +=
                    over_bound(sink_slew(old, j), bound) - over_bound(sink_slew(&new, k), bound);
            }
        }
        Ok(SplitRound::Fits((buffer, added, gain)))
    }
}

/// Drops each joint move whose estimate is not above that of the single resize of each of its
/// cells: the single resizes then say all the estimate knows. Work: a sort of the offers.
fn drop_weak_joints(offers: &mut Vec<Offer>) {
    let mut single: Vec<(InstId, f64)> = offers
        .iter()
        .filter_map(|o| match o.steps[..] {
            [s] => Some((s.inst, o.gain)),
            _ => None,
        })
        .collect();
    single.sort_by_key(|a| a.0);
    let of = |i: InstId| {
        single
            .binary_search_by(|p| p.0.cmp(&i))
            .map_or(0.0, |k| single[k].1)
    };
    offers.retain(|o| o.steps.len() != 2 || o.steps.iter().all(|s| o.gain > of(s.inst)));
}

/// The order of the greedy choice: the key, highest first, then the instance and the cell.
fn rank(offers: &mut [Offer], by_gain: bool) {
    offers.sort_by(|a, b| {
        b.key(by_gain).total_cmp(&a.key(by_gain)).then_with(|| {
            let key = |o: &Offer| -> (Vec<(InstId, LibCellId)>, Option<NetId>) {
                (
                    o.steps.iter().map(|s| (s.inst, s.to)).collect(),
                    o.split.as_ref().map(|i| i.net),
                )
            };
            key(a).cmp(&key(b))
        })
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
    /// Whether the cells `insts` of a move with the nets `nets` on their pins can be taken: no
    /// cell is taken and, without `shared` (a test fault), none of the nets is. No two picks
    /// have a pin on one net.
    fn free(&self, insts: &[InstId], nets: &[NetId], shared: bool) -> bool {
        !insts.iter().any(|i| self.cells.contains(i))
            && (shared || !nets.iter().any(|n| self.nets.contains(n)))
    }

    /// Takes the cells when they are free ([`Taken::free`]) and says whether it did.
    fn take(&mut self, insts: &[InstId], nets: &[NetId], shared: bool) -> bool {
        if !self.free(insts, nets, shared) {
            return false;
        }
        self.cells.extend(insts.iter().copied());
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

    /// Whether the offer is picked: the total rises, with the slew above the bound of the band
    /// that the estimate says it takes off (`slew`, 0 with no bound) counted as slack, and no
    /// endpoint ends below `worst`.
    fn gains(&self, worst: f64, any_low: bool, slew: f64) -> bool {
        self.change + slew > GAIN_EPS && (any_low || self.lowest >= worst)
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
) -> Result<(Vec<Offer>, Vec<Vec<Step>>), Diagnostic> {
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
    let mut no_gain: Vec<Vec<Step>> = Vec::new();
    for o in ranked {
        if picks.len() >= want {
            break;
        }
        // A split takes the net it splits: no resize of its driver or of a sink of it is
        // picked beside it.
        let nets: Vec<NetId> = o
            .steps
            .iter()
            .flat_map(|s| d.pins_of(s.inst))
            .filter_map(|q| *d.pins.net.get(q.raw()))
            .chain(o.split.as_ref().map(|i| i.net))
            .collect();
        let insts: Vec<InstId> = o.steps.iter().map(|s| s.inst).collect();
        // The test comes before the cone, so no cone is spent on an offer next to a pick.
        let free = taken.free(&insts, &nets, st.faults.shared_net);
        if !free {
            row.conflicts += 1;
            continue;
        }
        // A move whose cone found no gain before gets no cone again while the cells around
        // it are as they were: its cone is the serial work of a pass.
        if st.settled.contains(&o.steps) && !st.faults.cone_again {
            row.settled += 1;
            continue;
        }
        // A split has no cone: it is picked by its estimate and judged with its part.
        if !st.faults.cone_unchecked && o.split.is_none() {
            cx.env.job.check()?;
            let mut sum = ConeSum::new();
            let margin = run.margin_ps;
            let mut stop = |_: VertexId, old: [f64; 2], delta: [f64; 2]| {
                sum.add(old, delta, margin);
                false
            };
            row.cones += 1;
            let resizes: Vec<(InstId, LibCellId)> =
                o.steps.iter().map(|s| (s.inst, s.to)).collect();
            let r = timer.evaluate_resizes(
                &resizes,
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
            if !sum.gains(worst, st.faults.cone_no_worst, o.slew) {
                no_gain.push(o.steps.clone());
                continue;
            }
        }
        taken.take(&insts, &nets, st.faults.shared_net);
        picks.push(o.clone());
    }
    Ok((picks, no_gain))
}

/// Takes out of `settled` every move with a cell in `near`: the cells with a kept resize and
/// the cells next to them. The state its cone read is gone, so it gets a cone again.
fn release(settled: &mut BTreeSet<Vec<Step>>, near: &BTreeSet<InstId>) {
    settled.retain(|steps| !steps.iter().any(|s| near.contains(&s.inst)));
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
    let steps: Vec<Step> = part.iter().flat_map(|p| p.steps.iter().copied()).collect();
    let insts: Vec<InstId> = steps.iter().map(|s| s.inst).collect();
    let around = cx.env.live.phase("around");
    let mut nets = {
        let (view, _) = run.timing.placed(cx.db, &at, run.rules, &cx.env.job)?;
        nets_around(view.timer(), &snap, libs, &insts)
    };
    // The splits of the part. Every split has a plan: `SplitCx::movable` takes only pins on
    // the net and in its module. A split adds a buffer and a net; the key of a violation is
    // its pin, so the rules are compared by key across the commit: before on the nets around
    // the resized cells and the nets that are split, after on those and the new nets of the
    // pins that moved.
    let (plans, moved) = split_plans(&snap, part, &mut nets);
    let splits = plans.len() as u64;
    let rules_before = run.rules_on(cx, &nets)?;
    drop(around);
    let mark = an.mark(cx.db, &mut []);
    {
        let _p = cx.env.live.phase("edit");
        let resizes: Vec<ResizePlan> = steps
            .iter()
            .map(|p| ResizePlan {
                inst: p.inst,
                from: p.from,
                to: p.to,
            })
            .collect();
        let label = match st.mode {
            Mode::Total => "size_setup",
            Mode::Band(_) => "size_band",
        };
        let edits = (plans, resizes);
        commit_edits(cx, hs.as_deref_mut(), &snap, libs, edits, run.check, label)?;
    }
    let now = {
        let _p = cx.env.live.phase("sync");
        if !moved.is_empty() {
            let after = cx.db.snapshot();
            let new = moved
                .iter()
                .filter_map(|q| *after.design.pins.net.get(q.raw()));
            add_nets(&mut nets, new);
        }
        run.judge(cx, &nets)?
    };
    st.row.syncs += 1;
    let harmed = hold_harm(&st.hold0, &now.hold, run.ripple_ps).endpoints;
    let new_rules = now.rules.difference(&rules_before).count();
    let excess = slew_excess(cx, run, st)?;
    if st.faults.keep_worse || keeps(&now, &st.base, (excess, st.excess), new_rules, harmed) {
        an.release(cx.db, mark, &mut [])?;
        st.base = now;
        st.excess = excess;
        st.changed.extend(insts.iter().copied());
        st.kept_now.extend(insts.iter().copied());
        // A kept split changes the load of its driver and the arrival at the sinks it moved:
        // those sinks count as changed, and their driver is next to them.
        st.kept_now.extend(
            part.iter()
                .filter_map(|p| p.split.as_ref())
                .flat_map(|i| i.pins.iter())
                .map(|q| *snap.design.pins.inst.get(q.raw())),
        );
        st.row.kept += steps.len() as u64;
        st.row.splits += splits;
        st.row.kept_parts += 1;
        st.row.area_added_um2 += part.iter().map(|p| p.added).sum::<f64>();
        return Ok(());
    }
    {
        let _p = cx.env.live.phase("undo");
        an.back_to(cx.db, mark, &mut []).map_err(|e| {
            Diagnostic::new(
                match st.mode {
                    Mode::Total => SIZING_UNDO_FAILED,
                    Mode::Band(_) => BAND_UNDO_FAILED,
                },
                format!(
                    "a part of a pass of the {} could not be taken back: {}",
                    label(st.mode),
                    e.message
                ),
            )
        })?;
        if let Some(h) = hs.as_deref_mut() {
            h.reset();
        }
    }
    st.row.undone_parts += 1;
    if st.lost(part) || st.faults.no_retry {
        return Ok(());
    }
    let (a, b) = part.split_at(part.len() / 2);
    try_part(cx, an, run, hs.as_deref_mut(), libs, st, a)?;
    try_part(cx, an, run, hs, libs, st, b)
}

/// The keep rule: the total slack below the margin is higher than in `base`, the worst slack
/// is not lower, no design rule is new and no hold endpoint is harmed. `excess` is the slew
/// above the bound of the band now and in `base` (0 and 0 with no bound): it counts against
/// the total.
fn keeps(now: &Judged, base: &Judged, excess: (i64, i64), new_rules: usize, harmed: u64) -> bool {
    keeps_figures(&now.f, &base.f, excess, new_rules, harmed)
}

/// [`keeps`] on the figures of the two states.
fn keeps_figures(
    now: &Figures,
    base: &Figures,
    (excess, excess_base): (i64, i64),
    new_rules: usize,
    harmed: u64,
) -> bool {
    let worst_holds = match (now.wns_fixed, base.wns_fixed) {
        (Some(n), Some(b)) => n >= b,
        (None, _) => true,
        (Some(_), None) => false,
    };
    now.tns_fixed.saturating_sub(excess) > base.tns_fixed.saturating_sub(excess_base)
        && worst_holds
        && new_rules == 0
        && harmed == 0
}

/// The plans of the splits of `part` and the pins they move; the nets that are split join
/// `nets`, the nets whose design rules the part is judged on.
fn split_plans(
    snap: &Snapshot,
    part: &[Offer],
    nets: &mut Vec<NetId>,
) -> (Vec<crate::BufferPlan>, Vec<PinId>) {
    let isolates: Vec<&Isolate> = part.iter().filter_map(|p| p.split.as_ref()).collect();
    let plans: Vec<crate::BufferPlan> = isolates
        .iter()
        .filter_map(|i| split_pins(&snap.design, i.net, &i.pins, i.buffer, i.at))
        .collect();
    debug_assert_eq!(plans.len(), isolates.len(), "a split with no plan");
    add_nets(nets, isolates.iter().map(|i| i.net));
    let moved = isolates
        .iter()
        .flat_map(|i| i.pins.iter().copied())
        .collect();
    (plans, moved)
}

/// Adds `new` to the sorted set of nets `nets`.
fn add_nets(nets: &mut Vec<NetId>, new: impl Iterator<Item = NetId>) {
    nets.extend(new);
    nets.sort_unstable();
    nets.dedup();
}

/// The keep rule of the band sizing after the placement of its cells, on the figures below the
/// setup margin: the worst slack is higher than in `start`, or equal with a higher total, no
/// design rule is new and no hold endpoint is harmed. The passes are judged on the band, so
/// the total below the setup margin may be lower where the worst slack rose.
fn band_end_keeps(now: &Figures, start: &Figures, new_rules: usize, harmed: u64) -> bool {
    let better = match (now.wns_fixed, start.wns_fixed) {
        (Some(n), Some(b)) => n > b || (n == b && now.tns_fixed > start.tns_fixed),
        (None, _) => true,
        (Some(_), None) => false,
    };
    better && new_rules == 0 && harmed == 0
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
    all: craft_kernel::Mark,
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
    let band = matches!(st.mode, Mode::Band(_));
    let name = label(st.mode);
    let commit = if band {
        "size_band legalize_changed"
    } else {
        "size_setup legalize_changed"
    };
    let why = match place_cells(cx, &st.changed, false, commit) {
        Ok(pl) => {
            let now = run.judge(cx, &nets)?;
            let harmed = hold_harm(&st.hold0, &now.hold, run.ripple_ps).endpoints;
            // By key around the resized cells, and by count over the design for the nets of
            // the cells that moved to make room.
            let new_rules = now.rules.difference(&rules_before).count();
            let more_rules = all_rules(cx, run)?.saturating_sub(all_before);
            let kept = match st.mode {
                Mode::Total => keeps_figures(&now.f, &start, (0, 0), new_rules, harmed),
                Mode::Band(_) => band_end_keeps(&now.f, &start, new_rules, harmed),
            };
            if st.faults.keep_misplaced || (more_rules == 0 && kept) {
                an.release(cx.db, all, &mut [])?;
                emit_moves(cx, &pl.cells, pl.dbu_per_um);
                st.base = now;
                return Ok(Some((pl.cells.len() as u64, pl.neighbours.len() as u64)));
            }
            Diagnostic::new(
                if band {
                    BAND_PLACED_WORSE
                } else {
                    SIZING_PLACED_WORSE
                },
                format!(
                    "the {name} was taken back: with its {} resized cells placed on free sites the worst setup slack is {} ps and the total negative slack {:.3} ps ({} ps and {:.3} ps before the placement, {} ps and {:.3} ps before the sizing), {new_rules} design-rule violations around the cells are new, the design has {more_rules} more and {harmed} hold endpoints are harmed",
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
            if band {
                BAND_PLACE_FAILED
            } else {
                SIZING_PLACE_FAILED
            },
            format!(
                "the {name} was taken back: its {} resized cells could not be placed: {}",
                st.changed.len(),
                e.message
            ),
        ),
    };
    an.back_to(cx.db, all, &mut []).map_err(|e| {
        Diagnostic::new(
            if band {
                BAND_PLACE_UNDO_FAILED
            } else {
                SIZING_PLACE_UNDO_FAILED
            },
            format!(
                "the {name} could not be taken back after its placement: {}",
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
pub(crate) fn all_rules(cx: &mut Cx<'_>, run: &mut Run<'_>) -> Result<u64, Diagnostic> {
    let (mut view, _) = PlacedRegions::new(&mut *run.timing, cx.db, run.rules, &cx.env.job)?;
    view.all_rule_violations()
}

/// The metrics of a run: `opt.sizing.*` for `size_setup` and `opt.sizing.band.*` for
/// `size_band`, which also counts its splits and, per pass, the settled moves it left out.
fn metrics(cx: &mut Cx<'_>, mode: Mode, out: &SizeOut) {
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    let n = |v: u64| v as f64;
    let band = matches!(mode, Mode::Band(_));
    let name = |key: &str| {
        if band {
            format!("opt.sizing.band.{key}")
        } else {
            format!("opt.sizing.{key}")
        }
    };
    let ev = &mut cx.env.events;
    ev.metric(None, &name("kept"), n(out.kept));
    ev.metric(None, &name("passes"), n(out.passes.len() as u64));
    ev.metric(None, &name("area_added_um2"), out.area_added_um2);
    if band {
        ev.metric(None, &name("splits"), n(out.splits));
    }
    for (k, p) in out.passes.iter().enumerate() {
        let r = Some(u32::try_from(k + 1).unwrap_or(u32::MAX));
        ev.metric(r, &name("pass.offers"), n(p.offers));
        ev.metric(r, &name("pass.gaining"), n(p.gaining));
        ev.metric(r, &name("pass.cones"), n(p.cones));
        ev.metric(r, &name("pass.picked"), n(p.picked));
        ev.metric(r, &name("pass.kept"), n(p.kept));
        ev.metric(r, &name("pass.undone_parts"), n(p.undone_parts));
        ev.metric(r, &name("pass.syncs"), n(p.syncs));
        if band {
            ev.metric(r, &name("pass.settled"), n(p.settled));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(inst: u32, added: f64, gain: f64) -> Offer {
        Offer::one(
            Step {
                inst: InstId::new(inst),
                from: LibCellId::new(0),
                to: LibCellId::new(1),
            },
            added,
            Gain {
                slack: gain,
                slew: 0.0,
            },
        )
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
        let got: Vec<u32> = v.iter().map(|o| o.steps[0].inst.raw()).collect();
        assert_eq!(got, [2, 1, 0]);
        rank(&mut v, true);
        let got: Vec<u32> = v.iter().map(|o| o.steps[0].inst.raw()).collect();
        assert_eq!(got, [0, 1, 2]);
        // Equal keys keep the order of the instances.
        let mut v = vec![offer(5, 1.0, 3.0), offer(4, 1.0, 3.0)];
        rank(&mut v, false);
        assert_eq!(v[0].steps[0].inst.raw(), 4);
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
        let i = |n: u32| [InstId::new(n)];
        assert!(t.take(&i(0), &[net(1), net(10)], false));
        // A load of net 10 and the cell itself are refused, a cell elsewhere is taken.
        assert!(!t.take(&i(1), &[net(10), net(11)], false));
        assert!(!t.take(&i(0), &[net(20)], false));
        assert!(t.take(&i(2), &[net(2), net(12)], false));
        // The fault lets the load in, never the same cell twice.
        assert!(t.take(&i(1), &[net(10), net(11)], true));
        assert!(!t.take(&i(1), &[net(30)], true));
        // A move of two cells is taken whole or not at all.
        assert!(!t.take(&[InstId::new(7), InstId::new(2)], &[net(40)], false));
        assert!(t.take(
            &[InstId::new(7), InstId::new(8)],
            &[net(40), net(41)],
            false
        ));
        assert!(!t.take(&i(8), &[net(50)], false));
    }

    #[test]
    fn a_cone_gains_when_the_total_rises_and_no_endpoint_ends_below_the_worst() {
        let mut s = ConeSum::new();
        s.add([-10.0, -8.0], [3.0, 1.0], 0.0);
        s.add([-2.0, f64::INFINITY], [-1.0, 0.0], 0.0);
        // The first endpoint ends at -7, the second at -3: +3 and -1.
        assert!((s.change - 2.0).abs() < 1e-9, "{}", s.change);
        assert!((s.lowest + 7.0).abs() < 1e-9, "{}", s.lowest);
        assert!(s.gains(-12.0, false, 0.0));
        assert!(!s.gains(-6.0, false, 0.0));
        assert!(s.gains(-6.0, true, 0.0));
        let mut s = ConeSum::new();
        s.add([-10.0, -10.0], [-1.0, 2.0], 0.0);
        assert!(!s.gains(-20.0, false, 0.0));
        // A cone that reaches no endpoint gains nothing.
        assert!(!ConeSum::new().gains(-20.0, false, 0.0));
    }

    #[test]
    fn the_top_of_the_band_follows_the_worst_slack_up_to_the_setup_margin() {
        // 5 % of a period of 1000 ps above the worst slack.
        let width = width_of(Some(1000.0), 5.0);
        assert!((width - 50.0).abs() < 1e-9);
        assert!((band_top(0.0, Some(-200.0), width) + 150.0).abs() < 1e-9);
        // Never above the setup margin, and at it with no worst slack.
        assert!(band_top(0.0, Some(-20.0), width).abs() < 1e-9);
        assert!((band_top(10.0, None, width) - 10.0).abs() < 1e-9);
        // No finite period: no width, so there is no band (the note `OPT0274`).
        assert!(width_of(None, 5.0).abs() < 1e-12);
        assert!(width_of(Some(f64::INFINITY), 5.0).abs() < 1e-12);
    }

    #[test]
    fn a_settled_move_is_released_when_one_of_its_cells_is_near_a_kept_resize() {
        let step = |i: u32| Step {
            inst: InstId::new(i),
            from: LibCellId::new(0),
            to: LibCellId::new(1),
        };
        let mut settled: BTreeSet<Vec<Step>> =
            [vec![step(1)], vec![step(2), step(3)], vec![step(4)]].into();
        // Cell 3 is next to a kept resize: the move of two cells goes, the others stay.
        release(&mut settled, &[InstId::new(3), InstId::new(9)].into());
        assert_eq!(settled, [vec![step(1)], vec![step(4)]].into());
        release(&mut settled, &BTreeSet::new());
        assert_eq!(settled.len(), 2);
    }

    #[test]
    fn a_pass_gains_little_when_the_worst_slack_rises_by_less_than_the_floor() {
        let row = |before: Option<f64>, after: Option<f64>| SizePass {
            wns_before_ps: before,
            wns_after_ps: after,
            ..SizePass::default()
        };
        assert!(small_gain(&[row(Some(-100.0), Some(-99.5))], 1, 1.0));
        assert!(small_gain(&[row(Some(-100.0), Some(-100.0))], 1, 1.0));
        assert!(!small_gain(&[row(Some(-100.0), Some(-98.0))], 1, 1.0));
        // No floor, or no timed endpoint after the pass: the passes go on.
        assert!(!small_gain(&[row(Some(-100.0), Some(-99.5))], 1, 0.0));
        assert!(!small_gain(&[row(Some(-100.0), None)], 1, 1.0));
        // Over two passes the rise of both together counts, and one pass alone is too few.
        let two = [
            row(Some(-100.0), Some(-99.2)),
            row(Some(-99.2), Some(-98.8)),
        ];
        assert!(small_gain(&two, 1, 1.0));
        assert!(!small_gain(&two, 2, 1.0));
        assert!(small_gain(&two, 2, 1.5));
        assert!(!small_gain(&two[..1], 2, 1.5));
        assert!(!small_gain(&two, 3, 1.5));
        // A window of 0 reads one pass.
        assert!(small_gain(&two, 0, 1.0));
    }

    #[test]
    fn slew_counts_by_how_far_its_worse_edge_is_above_the_bound() {
        assert!((over_bound([30.0, 42.0], 25.0) - 17.0).abs() < 1e-9);
        assert!(over_bound([10.0, 20.0], 25.0).abs() < 1e-12);
        // An edge with no slew counts for nothing.
        assert!((over_bound([f64::NAN, 31.0], 25.0) - 6.0).abs() < 1e-9);
        assert!(over_bound([f64::NAN, f64::NAN], 25.0).abs() < 1e-12);
        // A ps of slew above the bound counts as a ps of slack.
        let g = Gain {
            slack: -1.0,
            slew: 4.0,
        };
        assert!((g.total() - 3.0).abs() < 1e-12);
    }

    #[test]
    fn a_joint_move_stays_only_above_the_single_resize_of_each_of_its_cells() {
        let step = |inst: u32| Step {
            inst: InstId::new(inst),
            from: LibCellId::new(0),
            to: LibCellId::new(1),
        };
        let joint = |a: u32, b: u32, gain: f64| Offer {
            steps: vec![step(a), step(b)],
            added: 2.0,
            gain,
            slew: 0.0,
            split: None,
        };
        let mut v = vec![
            offer(1, 1.0, 5.0),
            offer(2, 1.0, 3.0),
            // Above both singles: stays. Not above the single of cell 1: goes.
            joint(1, 2, 6.0),
            joint(1, 3, 5.0),
            // A cell with no single offer counts as a gain of 0.
            joint(4, 5, 0.5),
        ];
        drop_weak_joints(&mut v);
        let kept: Vec<Vec<u32>> = v
            .iter()
            .map(|o| o.steps.iter().map(|s| s.inst.raw()).collect())
            .collect();
        assert_eq!(kept, [vec![1], vec![2], vec![1, 2], vec![4, 5]]);
    }

    #[test]
    fn the_placed_band_is_kept_for_a_higher_worst_slack_or_an_equal_one_with_a_higher_total() {
        let f = |wns: Option<i64>, tns: i64| judged(wns, tns).f;
        let start = f(Some(-100), -500);
        // The total below the setup margin may be lower where the worst slack rose.
        assert!(band_end_keeps(&f(Some(-90), -600), &start, 0, 0));
        assert!(band_end_keeps(&f(Some(-100), -400), &start, 0, 0));
        assert!(band_end_keeps(&f(None, 0), &start, 0, 0));
        assert!(!band_end_keeps(&f(Some(-100), -500), &start, 0, 0));
        assert!(!band_end_keeps(&f(Some(-101), -100), &start, 0, 0));
        assert!(!band_end_keeps(&f(Some(-90), -400), &start, 1, 0));
        assert!(!band_end_keeps(&f(Some(-90), -400), &start, 0, 1));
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
            below: Vec::new(),
        }
    }

    #[test]
    fn a_part_is_kept_for_a_higher_total_with_the_worst_slack_the_rules_and_hold_intact() {
        let base = judged(Some(-100), -500);
        assert!(keeps(&judged(Some(-100), -400), &base, (0, 0), 0, 0));
        assert!(keeps(&judged(Some(-90), -400), &base, (0, 0), 0, 0));
        assert!(keeps(&judged(None, 0), &base, (0, 0), 0, 0));
        // Slew above the bound of the band counts against the total: 150 more of it than in
        // the base lose a gain of 100, 50 fewer keep an equal total.
        assert!(!keeps(&judged(Some(-100), -400), &base, (150, 0), 0, 0));
        assert!(keeps(&judged(Some(-100), -500), &base, (0, 50), 0, 0));
        // An equal total, a lower worst slack, a new rule or a harmed hold endpoint lose.
        assert!(!keeps(&judged(Some(-90), -500), &base, (0, 0), 0, 0));
        assert!(!keeps(&judged(Some(-101), -400), &base, (0, 0), 0, 0));
        assert!(!keeps(&judged(Some(-100), -400), &base, (0, 0), 1, 0));
        assert!(!keeps(&judged(Some(-100), -400), &base, (0, 0), 0, 1));
    }
}
