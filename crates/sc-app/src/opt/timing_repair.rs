//! `opt.repair_timing`: setup repair on the committed placement, one endpoint at a time, in
//! passes with a journal.
//!
//! A pass is one commit and its judgement. It reads the setup-violating endpoints (slack below
//! `opt.repair_timing.setup_margin`), worst first, walks the worst path of the endpoint of the
//! pass in parallel on the read view of the timer (`TimingReady`), reads the stages of the path
//! in parallel (one unit per stage, `timing_stage.rs`), takes the candidates of `sc_opt::setup`
//! (resizes; the worst-slack phase also the split of a load and, with `swap_pins`, the swap of
//! two input pins) and keeps the best candidate of a
//! stage and [`MOVES_PER_PATH`] of the path. A stage on several paths belongs to the worst of
//! them. `sc_kernel::commit_round` keeps the lowest key (endpoint slack, endpoint, position on
//! the path) of each conflict on the driver instance and the nets of its flat net; a resize also
//! reads the nets of its input pins, which `drop_read_conflicts` holds against the nets an
//! earlier winner owns. The winners are one transaction (`sc_opt::apply`, `verify`) and the timer
//! syncs once.
//!
//! The worst-slack phase works on the worst endpoint that is not given up, pass after pass, the
//! published way: a pass that improves the endpoint (its slack, with the worst slack not lower)
//! records the state as the best of the endpoint, a pass that does not is kept as well (the next
//! pass may recover) and counts; after `opt.repair_timing.endpoint_patience` passes in a row
//! without gain the endpoint is given up (`OPT0115`) and its best state comes back, by undoing
//! the kept passes after it (`put_back_to`). A pass with a harmed hold endpoint is undone at
//! once (`OPT0058`). The phase has a budget of `opt.repair_timing.stage_budget` passes per stage
//! of the first path. Then the total phase: all violating endpoints, one batch of moves per pass,
//! kept only when the total is better and the worst slack is not lower; a batch that fails is
//! judged again in halves, at most `2 * ceil(log2(n)) + 1` judgements for n moves
//! ([`max_judged`]), so a batch with one bad move keeps all the others. The total phase ends
//! after `opt.repair_timing.total_patience` kept batches without gain (`OPT0114`).
//!
//! Serial parts: the passes are a chain (each reads the design the one before made), like the
//! passes of the published method; reading the endpoint list (follows the violators), the stage
//! dedupe (follows the stages of the pass), `commit_round` and the edit (follow the moves of the
//! pass), the timer sync (follows the edit). The work inside a pass (paths, stages, candidates)
//! is parallel. The command builds one hierarchy index and one timer. The index of the SDC
//! limits (`DrcIndex`) is made once per pass (twice with the driver inputs) and costs the pins
//! that have an SDC limit, never the nets of the design (metric `opt.repair_timing.limit_pins`).
//! Peak memory beyond those: the paths of the pass, the kept passes (their moves) and, per
//! thread, the stage being read.
//!
//! Output is identical at any thread count: paths, stages and candidates are made into slots in
//! input order and everything after is serial and keyed.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Registry as _, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_api::live::Live;
use sc_api::progress::Kind;
use sc_buffer::Sizes;
use sc_core::id::{Epoch, InstId, LibCellId};
use sc_db::{DesignPlacement, InstOrigin, MasterRef, PlaceStatus, Snapshot};
use sc_kernel::{CommitKey, Ctx, commit_round, map_range, try_map};
use sc_opt::codes::{
    BATCH_UNDONE, ENDPOINT_GIVEN_UP, PASS_LIMIT, PLACEMENT_COST, PLACEMENT_HOLD_ENDPOINTS,
    PLACEMENT_LOST, PLACEMENT_PREFIX, RESIZES_REVERTED, ROUND_HOLD_ENDPOINTS, TIMING_UNDO,
    TOTAL_NO_MOVE, TOTAL_PATIENCE, WNS_PHASE_END,
};
use sc_opt::setup::{Candidate, Class, Dir, Dirs, Env, Move, candidates, rank};
use sc_opt::{BufferPlan, NetRef as PlanNet, NewBuffer, PinMove};
use sc_opt::{
    HierDelta, Names, OptBufferKnobs, OptKnobs, OptRepairTimingKnobs, ResizePlan, usable_buffers,
    verify,
};
use sc_synth::DontUse;
use sc_timing::path::TNS_SCALE;
use sc_timing::stage::StageWire;
use sc_timing::types::El;
use sc_timing::{HfnKnobs, TimingKnobs, TimingReady, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod hold;

pub use hold::HoldOut;

use super::buffer::undo_commits;
use super::drc_view::{TimerCfg, Timers};
use super::place_changed::{
    ChangedPlaced, emit_moves, manhattan, place_cells, require_legal, stats,
};
use super::repair::HierState;
use super::timing_stage::{Read, Reader, StageCells, edges, pins};
use super::timing_swap::{SwapPlan, best_swap};
use crate::builtin::fail;
use crate::registry::Registry;

pub(super) fn add(reg: &mut Registry) {
    reg.add(Box::new(RepairTimingCmd));
}

/// The parameters of `opt.repair_timing`. The knobs `opt`, `opt.buffer`, `opt.repair_timing`
/// and `timing` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RepairTimingParams {
    /// Put the cells the command resized on the nearest free sites at the end; the cells around
    /// them may move to make room, the repeaters and gates of a live clock tree are held (notes
    /// `OPT0044`, `OPT0056`). With `opt.repair_timing.max_move_um` above 0 (default 0, off), a
    /// cell that moves farther than that gets its original cell back at its original place
    /// (note `OPT0053`). If the setup
    /// figures after this placement are worse than at the start of the command, or a hold
    /// endpoint is below zero and below its slack at the start, the command takes back the
    /// newest half of its kept rounds and places again, halving what is left, until the largest
    /// prefix of the kept rounds whose placement does no harm stays (`OPT0060`), and all its
    /// commits only when no prefix does (`OPT0051` for setup, `OPT0059` for hold); otherwise
    /// they stay and the loss against the end of the rounds is in the output and a note
    /// (`OPT0054`). Cells taken back return to
    /// their start, so that placement must be legal. Not given or false: resized cells stay
    /// where they are, for a later `place.legalize`.
    #[serde(default)]
    pub legalize_changed: bool,
    /// `setup` (the default) repairs setup violations by resizing; `hold` repairs hold
    /// violations by delay buffers on the sink pins of the violating endpoints, then register
    /// sizing, and takes out surplus buffers it inserted (`InstOrigin::Hold`). The hold mode
    /// keeps a round only when the hold figures improve and no hold or setup endpoint ends below
    /// zero and below its slack at the start of the command. Target hold slack 0, no margin.
    #[serde(default)]
    pub mode: Mode,
    /// The most rounds of the hold mode; not given: `opt.repair_timing.hold_rounds`. 0 is
    /// `OPT0067`. The setup mode reads `opt.repair_timing.passes` only.
    #[serde(default)]
    pub max_rounds: Option<u32>,
}

/// What `opt.repair_timing` repairs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Setup violations, by resizing.
    #[default]
    Setup,
    /// Hold violations, by delay buffers.
    Hold,
}

/// The setup and hold figures of the design.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub struct Figures {
    /// The worst setup slack in ps, `null` without a timed endpoint.
    pub setup_wns_ps: Option<f64>,
    /// The total setup slack below `opt.repair_timing.setup_margin` in ps.
    pub setup_tns_ps: f64,
    /// The setup endpoints below the margin.
    pub violating: u64,
    /// The worst hold slack in ps.
    pub hold_wns_ps: Option<f64>,
    /// The total negative hold slack in ps.
    pub hold_tns_ps: f64,
}

/// The same in fixed point, the figures two states compare by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fp {
    wns: Option<i64>,
    tns: i64,
    violating: u64,
    hold_wns: Option<i64>,
    hold_tns: i64,
}

impl Fp {
    fn out(self) -> Figures {
        let ps = |v: i64| TNS_SCALE.to_f64(v);
        Figures {
            setup_wns_ps: self.wns.map(ps),
            setup_tns_ps: ps(self.tns),
            violating: self.violating,
            hold_wns_ps: self.hold_wns.map(ps),
            hold_tns_ps: ps(self.hold_tns),
        }
    }
}

/// The two phases of the command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// One endpoint at a time, worst first, passes of one move each; an endpoint is kept at its
    /// best state.
    Wns,
    /// All violating endpoints; better is the total, then the worst slack.
    Tns,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Wns => "wns",
            Phase::Tns => "tns",
        }
    }
}

/// Whether `new` is strictly better than `old` for the total phase: the total first, then the
/// worst slack.
fn total_better(new: &Fp, old: &Fp) -> bool {
    let w = |f: &Fp| f.wns.unwrap_or(i64::MAX);
    (new.tns, w(new)) > (old.tns, w(old))
}

/// Whether the total phase keeps a batch: the total is strictly better, the worst slack is not
/// lower than before the batch, and no hold endpoint is harmed.
fn total_keeps(new: &Fp, old: &Fp, hold_harmed: u64) -> bool {
    let w = |f: &Fp| f.wns.unwrap_or(i64::MAX);
    total_better(new, old) && w(new) >= w(old) && hold_harmed == 0
}

/// The endpoints with a hold violation at the start of the command, by endpoint index, with
/// their slack. An endpoint that is not here had a slack of zero or more (or none): its floor is
/// zero, so only the violators are read, which costs their number.
fn hold_base(violating: &[(usize, f64)]) -> Vec<(usize, f64)> {
    let mut base = violating.to_vec();
    base.sort_by_key(|&(i, _)| i);
    base
}

/// The endpoints that hold judges: those whose hold slack is below zero and below their slack at
/// the start of the command (a new violation, or a worse one). A violation that is not worse
/// than at the start, and a positive slack that stays positive, never count.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct HoldHarm {
    /// The endpoints that got worse.
    endpoints: u64,
    /// The lowest hold slack among them in ps.
    worst_ps: Option<f64>,
}

/// The endpoints of `now` (index, slack) that are harmed against `base`: below their floor by
/// more than `ripple` ps (`opt.repair_timing.ripple_ps`, 0 is strict).
fn hold_harm(base: &[(usize, f64)], now: &[(usize, f64)], ripple: f64) -> HoldHarm {
    let mut h = HoldHarm::default();
    for &(i, s) in now {
        let floor = base
            .binary_search_by_key(&i, |&(j, _)| j)
            .map_or(0.0, |k| base[k].1.min(0.0));
        if s + ripple < floor {
            h.endpoints += 1;
            h.worst_ps = Some(h.worst_ps.map_or(s, |w| w.min(s)));
        }
    }
    h
}

/// Whether the figures after the placement of the changed cells are worse than at the start:
/// the setup worst slack or total, or a hold endpoint.
fn placement_worse(after: &Fp, start: &Fp, hold: &HoldHarm) -> bool {
    setup_worse(after, start) || hold.endpoints > 0
}

/// Whether the setup worst slack or total is worse than at the start.
fn setup_worse(after: &Fp, start: &Fp) -> bool {
    after.wns.unwrap_or(i64::MAX) < start.wns.unwrap_or(i64::MAX) || after.tns < start.tns
}

/// What one round did.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RoundOut {
    /// `wns` or `tns`.
    pub phase: String,
    /// The endpoints the round worked on.
    pub endpoints: u64,
    /// The stages read (a stage on several paths once).
    pub stages: u64,
    /// The stages with a candidate.
    pub candidates: u64,
    /// The moves committed.
    pub moves: u64,
    /// Whether the round was kept.
    pub kept: bool,
    /// Whether the round was kept at first and taken back with the passes after the best state
    /// of its endpoint, when the endpoint was given up.
    pub restored: bool,
    /// The hold endpoints that made the round be undone (0 when it was kept or undone for
    /// setup): their slack is below zero and below their slack at the start of the command.
    pub hold_endpoints: u64,
    /// The lowest hold slack of those endpoints in ps.
    pub hold_worst_ps: Option<f64>,
    /// The setup endpoints that made a hold round be undone (0 otherwise; always 0 in the setup
    /// mode): their slack is below zero and below their slack at the start of the command.
    pub setup_endpoints: u64,
    /// The lowest setup slack of those endpoints in ps.
    pub setup_worst_ps: Option<f64>,
    /// Whether the round was kept by its own figures but taken back because the placement of the
    /// changed cells harmed the design with it (`OPT0060`).
    pub dropped_by_placement: bool,
    /// The figures at the start of the round.
    pub before: Figures,
    /// The figures after the moves (before an undo).
    pub after: Figures,
}

/// Why the command stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    /// No endpoint is below the margin.
    Clean,
    /// A batch and its parts were undone in the total phase, or no move was left there.
    NoGain,
    /// The total phase kept `opt.repair_timing.total_patience` batches without gain.
    Patience,
    /// `opt.repair_timing.passes`.
    RoundLimit,
}

/// The stages left out of the candidates.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct LeftOut {
    /// Stages on the clock network or on ideal or constant nets.
    pub clock: u64,
    /// Stages driven by a sequential cell.
    pub sequential: u64,
    /// Stages driven by a fixed cell.
    pub fixed: u64,
    /// Stages the timer could not describe.
    pub shape: u64,
}

/// The output of `opt.repair_timing`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct RepairTimingOut {
    /// The figures at the start.
    pub start: Figures,
    /// The figures at the end (after the placement of the changed cells, if asked for).
    pub end: Figures,
    /// The figures after the placement of the changed cells.
    pub after_placement: Option<Figures>,
    /// The rounds.
    pub rounds: Vec<RoundOut>,
    /// The rounds kept.
    pub kept_rounds: u64,
    /// The rounds undone.
    pub undone_rounds: u64,
    /// The cells resized to a larger cell.
    pub upsized: u64,
    /// The cells resized to a smaller cell.
    pub downsized: u64,
    /// The splits of the load of a driver behind a new buffer.
    pub split_loads: u64,
    /// The swaps of two input pins of a driver.
    pub swapped_pins: u64,
    /// The cell area change of the kept moves in um^2.
    pub area_delta_um2: f64,
    /// Why the command stopped.
    pub stop: Stop,
    /// The stages left out, over the rounds.
    pub left_out: LeftOut,
    /// Whether the commits were taken back after the placement of the changed cells.
    pub undone: bool,
    /// The placement of the changed cells at the end, measured from their places before the
    /// first placement (a cell taken back counts with 0).
    pub legalized: Option<ChangedPlaced>,
    /// The first placement of the changed cells, before any resize was taken back.
    pub placed_first: Option<ChangedPlaced>,
    /// The figures after the last kept round, before the placement of the changed cells.
    pub after_rounds: Option<Figures>,
    /// The worst setup slack the placement (and the reverts) lost against the end of the
    /// rounds in ps; negative when it gained.
    pub placement_loss_wns_ps: Option<f64>,
    /// The total setup slack lost the same way in ps.
    pub placement_loss_tns_ps: f64,
    /// The cells whose resize was taken back because the placement moved them farther than
    /// `opt.repair_timing.max_move_um` (they have their original cell at their original place).
    /// `upsized`, `downsized` and `area_delta_um2` count the resizes that stay.
    pub reverted: u64,
    /// The hold endpoints that made the placement take back all commits (0 when it did not):
    /// slack below zero and below the slack at the start.
    pub placement_hold_endpoints: u64,
    /// The lowest hold slack of those endpoints in ps.
    pub placement_hold_worst_ps: Option<f64>,
    /// The kept rounds that stay after the placement of the changed cells: all of them, or the
    /// largest prefix whose placement does no harm (`OPT0060`); 0 when none does. `null`
    /// without `legalize_changed`.
    pub placement_kept_rounds: Option<u64>,
    /// The placements of the changed cells made, the first one included.
    pub placements_tried: u64,
    /// The hold mode: the buffers, sizes and removals. `null` in the setup mode.
    pub hold: Option<HoldOut>,
}

struct RepairTimingCmd;

impl Command<Ctx> for RepairTimingCmd {
    type Params = RepairTimingParams;
    type Output = RepairTimingOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "opt.repair_timing",
            "Repair setup violations on the placement by resizing cells on the worst paths, or hold violations by delay buffers",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "opt",
                "opt.buffer",
                "opt.repair_timing",
                "synth",
                "map",
                "timing",
                "wire",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "Setup repair on the committed placement, first mode: resize rounds. It needs a placed, uniquified design and constraints. The timer reads the knobs `timing.*` and `wire.*` as they are set, so its worst slack is the one `timing.report` gives; `timing.wire = steiner` gives the stages their wire.\n\n\
            A pass is one commit and its judgement. The worst-slack phase takes the endpoint with the worst setup slack below `opt.repair_timing.setup_margin` (0 is no margin) that is not given up and repairs it pass after pass; the total phase takes all violating endpoints. For an endpoint the worst path is walked in parallel, and for each stage of it (a driver pin and its net) the candidates are the cells of the same family, larger and smaller, that the stage estimate shows to gain on the path (the delay of the edges of the path, counting the change of the stage in front of it from the new input capacitance), and that keep the stage within `opt.buffer.limit_share` of the design-rule limits. A stage on several paths belongs to the worst of them. The best candidate by gain per added area is the move of the pass, one per path. Moves on the same driver or net are decided by the worst endpoint slack (`sc_kernel::commit_round`), and the winners are one transaction after the independent check of the edit (`OPT0004`). The result is the same at any thread count.\n\n\
            The timer is brought up to date once for the pass. In the worst-slack phase a pass is kept unless a hold endpoint is harmed (an endpoint is harmed when its hold slack is below zero and below its slack at the start of the command, so a new violation or a worse one counts and a violation that is not worse never does; the pass is undone, `OPT0058`); a pass that improves the slack of the endpoint, with the worst slack not lower, is its best state. After `opt.repair_timing.endpoint_patience` passes in a row without an improvement, or when no stage has a move, the endpoint is given up (`OPT0115`) and its best state is put back. The phase ends (`OPT0113`) when every endpoint is fixed or given up or its budget of `opt.repair_timing.stage_budget` passes per stage of the first path is spent. The total phase keeps a batch only when the total negative slack is strictly better and the worst slack is not lower, and no hold endpoint is harmed; otherwise the batch is undone (`OPT0111`) and tried again in halves, at most `2 * ceil(log2(n)) + 1` judgements for a batch of n moves. It ends after `opt.repair_timing.total_patience` kept batches without a gain (`OPT0114`), when no stage has a move (`OPT0112`) or when a batch and its parts make nothing better. The command ends at `opt.repair_timing.passes` (`OPT0110`). An instance changes its size in one direction only in a command.\n\n\
            It never changes a cell of the clock network or a cell on a net of an ideal or constant network, a sequential cell, a fixed cell or a port. With `legalize_changed` the cells it resized go to the nearest free sites; the cells around them may move to make room (the output `neighbours_moved`), the repeaters and gates of a live clock tree are held, and when the design is not legal apart from the changed cells the note `OPT0056` says the changed cells were placed with no other cell moving. With `opt.repair_timing.max_move_um` above 0 (default 0, off), a cell that moves farther than that gets its original cell back at its original place, and the rest is placed again with these cells as obstacles, in at most three such passes (`OPT0053`; what is still farther after the last pass stays; after a take-back the whole placement is checked and an illegal one fails the command, `OPT0057`). The design is timed again, and if its setup worst slack or total negative slack is worse than at the start of the command (`OPT0051`), or a hold endpoint is harmed as above, the newest half of the kept rounds is taken back and the cells are placed again, halving what is left (bisection, at most about log2 of the kept rounds extra placements) until the largest prefix of the kept rounds whose placement does no harm stays (`OPT0060`); all commits are taken back (`OPT0051` for setup, `OPT0059` for hold) only when no prefix does; otherwise they stay, and the output and a note (`OPT0054`) give the loss against the end of the rounds. The output has the figures at the start and the end and the rounds. A failed run leaves the design as it was.\n\n\
            With `mode = \"hold\"` the command repairs hold violations by minimum padding instead. Each round takes every endpoint with a hold slack below zero, worst first (target slack 0, no margin), walks its worst early path in parallel and gives it one move: a delay buffer in front of its sink pin, put at the midpoint of the driver and the sink, of the smallest delay that covers the deficit by the stage estimate (the buffer and delay cells of the library, `synth.dont_use` and the Liberty flag respected); when the pin is already driven by a buffer this command inserted, that buffer is sized to a slower cell; when no buffer meets the slew and capacitance limits (the output of the buffer and its sink within `opt.buffer.limit_share` of them, and the driver above it) the launch register is sized down. New buffers carry the mark `Hold`, which `opt.repair_design` and `opt.remove_buffers` leave alone. A round is kept only when the hold figures are strictly better, no hold endpoint is below zero and below its slack at the start of the command, and no setup endpoint is below zero and below its slack at the start (`OPT0061`; otherwise the round is undone and the rounds end, `OPT0062` for no gain, `OPT0068` for hold endpoints); `legalize_changed` places the new buffers and the sized cells as in the setup mode, with the same bisection over the kept rounds (`OPT0065`, `OPT0066`). At the end the buffers marked `Hold` whose hold slack is above their delay are taken out in one transaction under the same rule. The output has `hold` with the counts, the area added and the list of inserted buffers (name, cell, driver pin, sink pin), and the rows of the rounds carry the hold and setup endpoints that undid them. `max_rounds` (default `opt.repair_timing.hold_rounds`) bounds the rounds (`OPT0064`, `OPT0067`).",
        )
        .with_examples(const { &[Example::flow(
            "Repair the setup slack of a small placed design",
            r#"[knobs]
"timing.wire" = "steiner"
"timing.hfn.threshold" = 2

[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "netlist"
command = "io.read_verilog"
params = { files = ["crates/sc-io/testdata/verilog/sky130_flat.v"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/flat.sdc"] }

[[step]]
path = "floorplan"
command = "floorplan.init"
params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, site = "unithd", io_layers_horizontal = ["met3"], io_layers_vertical = ["met2"] }

[[step]]
path = "global"
command = "place.global"
params = { init = "center" }

[[step]]
path = "repair"
command = "opt.repair_timing"
params = {}
"#,
        )] })
        .with_see_also(&["opt.repair_design", "place.legalize", "timing.report"])
        .with_diagnostics(&[
            "OPT0090", "OPT0091",
            "APP1426",
            "OPT0003", "OPT0004", "OPT0044", "OPT0058", "OPT0110", "OPT0111", "OPT0112", "OPT0113",
            "OPT0114", "OPT0115",
            "OPT0051", "OPT0052", "OPT0053", "OPT0054", "OPT0059", "OPT0060", "OPT0061", "OPT0062",
            "OPT0063", "OPT0064", "OPT0065", "OPT0066", "OPT0067", "OPT0068", "OPT0069", "OPT0070", "PLC0601", "PLC0602", "PLC0603", "PLC0604", "KRN0002",
            "KRN0003",
        ])
        .with_phases(&["repair"])
        .with_optional_phases(&[
            "timing", "update", "paths", "stages", "resolve", "edit", "sync", "undo", "legalize",
        ])
        .with_progress(&[("repair", "rounds")])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: RepairTimingParams) -> Result<RepairTimingOut, Diagnostic> {
        crate::timing::note_first_scenario(ctx, "opt.repair_timing");
        let mut commits = 0_u32;
        if p.mode == Mode::Setup && p.max_rounds.is_some() {
            return Err(Diagnostic::new(
                sc_opt::codes::MAX_ROUNDS_MODE,
                "`max_rounds` is given with `mode = \"setup\"`, which reads `opt.repair_timing.passes`",
            ));
        }
        let r = match p.mode {
            Mode::Setup => body(ctx, &p, &mut commits),
            Mode::Hold => hold::body(ctx, &p, &mut commits),
        };
        match r {
            Ok(o) => Ok(o),
            Err(e) => Err(undo_commits(ctx, commits, e)),
        }
    }
}

/// The key of endpoint `ei` of the timer that `tr` reads: the number of its source pin, which
/// survives a renumbering of the graph and a rebuild, where the index of the endpoint does not.
fn ep_key(tr: TimingReady<'_>, ei: usize) -> usize {
    let t = tr.timer();
    t.endpoints()
        .get(ei)
        .and_then(|e| t.vertex_key(e.vertex))
        .map_or(usize::MAX, |k| k as usize)
}

/// `list` (endpoint index, slack) with the keys of the endpoints, in key order: the form that
/// is kept from one pass to the next.
fn keyed(tr: TimingReady<'_>, list: &[(usize, f64)]) -> Vec<(usize, f64)> {
    let mut v: Vec<(usize, f64)> = list.iter().map(|&(i, s)| (ep_key(tr, i), s)).collect();
    v.sort_by_key(|&(k, _)| k);
    v
}

/// The figures of the timer and the endpoints below the margin, worst first.
fn read_figures(tr: TimingReady<'_>, margin: f64) -> Result<(Fp, Vec<(usize, f64)>), Diagnostic> {
    let below = tr.endpoints_below(El::Late, margin);
    let (wns, kept_tns) = tr.wns_tns_fixed(El::Late)?;
    let tns = if margin == 0.0 {
        kept_tns
    } else {
        // The total below the margin: the kept total counts only the negative slacks.
        let mut sum = 0_i64;
        for &(_, s) in &below {
            let v = TNS_SCALE.to_fixed(s - margin).ok_or_else(|| {
                Diagnostic::new(
                    sc_timing::codes::INVARIANT,
                    format!("a slack of {s} ps does not fit the fixed-point sum"),
                )
            })?;
            sum = sum.checked_add(v).ok_or_else(|| {
                Diagnostic::new(
                    sc_timing::codes::INVARIANT,
                    "the total slack does not fit the fixed-point sum",
                )
            })?;
        }
        sum
    };
    let (hw, ht) = tr.wns_tns_fixed(El::Early)?;
    Ok((
        Fp {
            wns,
            tns,
            violating: below.len() as u64,
            hold_wns: hw,
            hold_tns: ht,
        },
        below,
    ))
}

/// `opt.repair_timing.ripple_ps`, refused when negative.
fn check_ripple(v: f64) -> Result<f64, Diagnostic> {
    if v < 0.0 || v.is_nan() {
        return Err(Diagnostic::new(
            sc_opt::codes::NEGATIVE_RIPPLE,
            format!("`opt.repair_timing.ripple_ps` is {v}: give 0 or more"),
        ));
    }
    Ok(v)
}

/// The bins of the slack histogram of a repair row, from the kept figures of the timer: `below`
/// are the endpoints with a slack below 100 ps (the cost follows their number) and `timed` is the
/// number of timed endpoints. The edges in ps are -200, -100, 0 and 100 (the labels of the kind in
/// ns); a slack on an edge goes to the bin above it, so the last bin is every endpoint of 100 ps
/// and more.
fn slack_bins(below: &[(usize, f64)], timed: usize) -> [f64; 5] {
    let mut bins = [0.0; 5];
    for &(_, s) in below {
        let i = if s < -200.0 {
            0
        } else if s < -100.0 {
            1
        } else if s < 0.0 {
            2
        } else {
            3
        };
        bins[i] += 1.0;
    }
    #[allow(clippy::cast_precision_loss, reason = "a count")]
    {
        bins[4] = timed.saturating_sub(below.len()) as f64;
    }
    bins
}

/// The bins of the slack of the committed design for the check `el`, without a sweep of the
/// endpoints.
fn bins_of(tr: TimingReady<'_>, el: El) -> [f64; 5] {
    slack_bins(&tr.endpoints_below(el, 100.0), tr.timed_endpoints(el))
}

/// The values of one row of a repair loop.
#[derive(Clone, Copy)]
struct Round<'a> {
    /// The moves kept by the round.
    accepted: usize,
    /// The moves of the round that was undone.
    rejected: usize,
    /// The worst slack in ps after the round.
    wns_ps: Option<f64>,
    /// The total slack in ps after the round.
    tns_ps: f64,
    /// The endpoints below the goal after the round.
    violators: u64,
    /// The cell area added by the kept moves so far in um^2.
    area_added_um2: f64,
    /// The moves of the round by kind (the group of the kind).
    moves: &'a [usize],
}

/// The rows of a repair loop (`timing_repair.iter`, `timing_repair.hold_iter`), from the serial
/// round loop of the command in program order: the start as iteration 0, one row and one
/// histogram per round, and the stop. A row shows the figures after the round (the figures
/// before it when the round was undone or made no move). The cost of a row is the bin edges
/// (`bins_of`), not the endpoints. The stop comes after the placement of the changed cells; when
/// that changed the figures, one more row with the final figures and the iteration of the last
/// round comes before it (no detail: the histogram is that of the round).
struct Rows {
    kind: &'static Kind,
    /// The iteration limit shown with the row.
    limit: u32,
    /// The cell area of the design at the start in um^2, read when the first round is made.
    area0: f64,
    /// The bins of the slack of the committed design.
    bins: [f64; 5],
    /// The last row sent: the figures after its round and the counts of its round.
    shown: Option<Shown>,
}

/// The last row of a loop: the figures (worst slack, total, violators, area), the iteration
/// and the counts of the round of that iteration.
struct Shown {
    figures: [f64; 4],
    iter: u32,
    accepted: usize,
    rejected: usize,
    moves: Vec<usize>,
}

impl Rows {
    fn new(kind: &'static Kind, limit: u32) -> Self {
        Self {
            kind,
            limit,
            area0: 0.0,
            bins: [0.0; 5],
            shown: None,
        }
    }

    /// Emits the values of `r` as the row of `iter`, with the histogram when `detail`.
    fn put(&mut self, live: &Live, iter: u32, r: &Round<'_>, detail: bool) {
        #[allow(clippy::cast_precision_loss, reason = "counts of a row")]
        let n = |v: usize| v as f64;
        #[allow(clippy::cast_precision_loss, reason = "a count")]
        let violators = r.violators as f64;
        let area = self.area0 + r.area_added_um2;
        let wns = r.wns_ps.unwrap_or(0.0) + 0.0;
        let tns = r.tns_ps + 0.0;
        let mut values = vec![n(r.accepted), n(r.rejected), wns, tns, violators, area];
        values.extend(r.moves.iter().map(|&m| n(m)));
        live.row(self.kind, iter, Some(self.limit), &values);
        if detail {
            live.detail(self.kind, iter, None, &self.bins);
        }
        self.shown = Some(Shown {
            figures: [wns, tns, violators, area],
            iter,
            accepted: r.accepted,
            rejected: r.rejected,
            moves: r.moves.to_vec(),
        });
    }

    /// Emits the row of round `iter` (0 is the start) and its histogram.
    fn row(&mut self, live: &Live, iter: u32, r: &Round<'_>) {
        self.put(live, iter, r, true);
    }

    /// Says how the loop stopped (`code` is a stop of the kind), after the figures of the end:
    /// `end` has the figures and the area of the command at its end. One more row of the last
    /// iteration comes first when they are not those of the last row; it keeps the counts of
    /// the round it replaces and has the figures of the end. A loop that sent no row sends no
    /// stop.
    fn finish(&mut self, live: &Live, code: &'static str, end: &Round<'_>) {
        if let Some(Shown {
            figures: shown,
            iter,
            accepted,
            rejected,
            moves,
        }) = self.shown.take()
        {
            let last = Round {
                accepted,
                rejected,
                moves: &moves,
                ..*end
            };
            let now = [
                last.wns_ps.unwrap_or(0.0) + 0.0,
                last.tns_ps + 0.0,
                #[allow(clippy::cast_precision_loss, reason = "a count")]
                {
                    last.violators as f64
                },
                self.area0 + last.area_added_um2,
            ];
            let same = now[..3] == shown[..3] && (now[3] - shown[3]).abs() <= 1e-6;
            if !same {
                self.put(live, iter, &last, false);
            }
            live.stop(self.kind, code);
        }
    }
}

/// The instances per partial sum of `design_area`.
const CHUNK: u32 = 4096;

/// The cell area of the design in um^2: a fixed-tree sum over the live leaf cells, in parallel
/// by chunks of instances (one partial sum per chunk, added in order), the same at any thread
/// count. Read once, when the first round is made.
pub(super) fn design_area(snap: &Snapshot) -> Result<f64, Diagnostic> {
    let design = &snap.design;
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let n = design.insts.len();
    let chunks = n.div_ceil(CHUNK) as usize;
    let parts = map_range(chunks, |c| {
        let lo = u32::try_from(c).unwrap_or(u32::MAX).saturating_mul(CHUNK);
        (lo..n.min(lo.saturating_add(CHUNK)))
            .map(InstId::new)
            .filter(|&i| design.insts.is_alive(i))
            .map(|i| match *design.insts.master.get(i.raw()) {
                MasterRef::LibCell(m) => libs.master(m).area_um2.unwrap_or(0.0),
                MasterRef::Module(_) => 0.0,
            })
            .sum::<f64>()
    });
    Ok(parts.into_iter().sum())
}

/// The most moves a pass takes from one path: the default of `-max_repairs_per_pass` of the
/// reference repair command \[@openroad-rsz\]. A pass of the worst-slack phase works on one endpoint,
/// so this is the moves of one pass; a knob would only trade one move per pass for fewer passes.
const MOVES_PER_PATH: usize = 1;

/// The knobs and tables a round reads, fixed over the rounds.
struct RoundIn<'a> {
    margin: f64,
    sizes: &'a Sizes,
    limit_share: f64,
    site_um2: f64,
    fallback: Option<f64>,
    /// The buffers a split may use; empty for no split.
    buffers: &'a [LibCellId],
    /// Whether a pass may swap input pins.
    swap: bool,
    /// Whether a sequential driver may be resized.
    sequential: bool,
}

/// What changes from round to round.
#[derive(Clone, Copy)]
struct RoundState<'a> {
    phase: Phase,
    /// The endpoints below the margin, worst first.
    below: &'a [(usize, f64)],
    /// The directions of the sizes changed so far.
    dirs: &'a Dirs,
    /// The objects `set_dont_touch` marks.
    marks: &'a sc_db::dont_touch::DontTouch,
    /// The worst-slack phase works on this endpoint alone.
    only: Option<usize>,
    /// The instances a swap was proposed for in this command: a swap is made once.
    swapped: &'a BTreeSet<InstId>,
}

/// A move chosen for a stage, with its claims.
struct Prop {
    cand: Candidate,
    /// Held exclusively: the nets of the driver's flat net, then the instance.
    excl: Vec<u32>,
    /// The design nets of the flat net.
    own: Vec<u32>,
    /// The nets the move reads (input nets), not held.
    reads: Vec<u32>,
    /// The edit of a split: the plan and the area of its buffer in um^2.
    split: Option<(BufferPlan, f64)>,
    /// The swap of two input pins.
    swap: Option<SwapPlan>,
}

/// The result of the proposals of a round.
struct Proposed {
    /// The fixes the marked instances stopped.
    blocked: sc_opt::Blocked,
    moves: Vec<(ResizePlan, Dir, f64)>,
    /// The splits of the load of a driver, in net order, with the area of the buffer.
    splits: Vec<(BufferPlan, f64)>,
    /// The swaps of input pins.
    swaps: Vec<SwapPlan>,
    endpoints: u64,
    stages: u64,
    with_candidate: u64,
    left: LeftOut,
    /// The pins with an SDC limit the index of the round visited.
    limit_pins: u64,
}

/// Keeps the winners, in key order, that do not read a net that an earlier one holds as its own
/// and do not hold one that an earlier one reads. Resizes that load the same input net may share
/// it only while the load share and the slew share of its limits, each the share the net uses now
/// plus the rises of the kept resizes, stay within 1 ([`sc_opt::setup::FanLoad`], the two kept
/// apart: the largest of them is not additive). Each resize was judged alone against the net as
/// it is now, so several larger input pins on one net could break its limits together. A rise
/// of 0 is never refused.
fn drop_read_conflicts(won: Vec<Prop>) -> Vec<Prop> {
    let mut owned: BTreeSet<u32> = BTreeSet::new();
    let mut read: BTreeSet<u32> = BTreeSet::new();
    // The load and slew shares of the limits of each input net (by the handle of its driver)
    // that the kept moves use.
    let mut used: BTreeMap<u32, (f64, f64)> = BTreeMap::new();
    let mut out = Vec::new();
    for p in won {
        if p.reads.iter().any(|n| owned.contains(n)) || p.own.iter().any(|n| read.contains(n)) {
            continue;
        }
        let over = |f: &sc_opt::setup::FanLoad| {
            used.get(&f.driver).is_some_and(|&(cap, slew)| {
                (f.rise_cap() > 0.0 && cap + f.rise_cap() > 1.0)
                    || (f.rise_slew() > 0.0 && slew + f.rise_slew() > 1.0)
            })
        };
        if p.cand.fanin.iter().any(over) {
            continue;
        }
        for f in &p.cand.fanin {
            let (cap, slew) = used
                .get(&f.driver)
                .copied()
                .unwrap_or((f.before.cap, f.before.slew));
            used.insert(f.driver, (cap + f.rise_cap(), slew + f.rise_slew()));
        }
        owned.extend(p.own.iter().copied());
        read.extend(p.reads.iter().copied());
        out.push(p);
    }
    out
}

/// The site area in um^2: the smallest core site of the library set, `None` without one.
fn site_um2(libs: &sc_db::LibSet) -> Option<f64> {
    let dbu = f64::from(libs.dbu_per_micron());
    libs.sites()
        .iter()
        .filter(|s| s.class == sc_db::library::SiteClass::Core)
        .map(|s| f64::from(s.size.x) * f64::from(s.size.y) / (dbu * dbu))
        .filter(|a| a.is_finite() && *a > 0.0)
        .min_by(f64::total_cmp)
}

/// The edit of a split of the stage `stage`: the sinks `sinks` (indices into its loads) move
/// behind a new buffer `buffer` with its origin at `at`. `None` when a pin is not on the net of
/// the driver in the module of that net (the edit makes one new net in that module).
fn split_plan(
    design: &sc_db::Design,
    stage: &sc_opt::setup::Stage,
    extra: &super::timing_stage::Extra,
    sinks: &[u32],
    buffer: LibCellId,
    at: sc_core::geom::Point,
) -> Option<BufferPlan> {
    let module = *design.nets.parent.get(stage.net.raw());
    let mut moves = Vec::with_capacity(sinks.len());
    for &i in sinks {
        let pin = (*extra.sink_pins.get(i as usize)?)?;
        let inst = *design.pins.inst.get(pin.raw());
        if *design.pins.net.get(pin.raw()) != Some(stage.net)
            || *design.insts.parent.get(inst.raw()) != module
        {
            return None;
        }
        moves.push(PinMove {
            pin,
            to: PlanNet::New(0),
        });
    }
    Some(BufferPlan {
        net: Some(stage.net),
        nets: vec![module],
        buffers: vec![NewBuffer {
            module,
            cell: buffer,
            at,
            input: PlanNet::Existing(stage.net),
            output: PlanNet::New(0),
        }],
        moves,
        punches: Vec::new(),
    })
}

/// The proposals of a round.
#[allow(clippy::too_many_lines, reason = "the steps of a proposal in order")]
fn propose(
    ctx: &mut Ctx,
    tr: TimingReady<'_>,
    snap: &Snapshot,
    at: &dyn sc_db::PlacementView,
    rd_in: &RoundState<'_>,
    inp: &RoundIn<'_>,
) -> Result<Proposed, Diagnostic> {
    let RoundState {
        phase,
        below,
        dirs,
        only,
        swapped: done_swaps,
        marks,
    } = *rd_in;
    let design = &snap.design;
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let sel: Vec<usize> = match only {
        Some(e) => vec![e],
        None => below.iter().map(|&(e, _)| e).collect(),
    };
    let paths_phase = ctx.env.live.phase("paths");
    let paths = tr.worst_paths(&sel, El::Late)?;
    drop(paths_phase);
    let drc = tr.drc()?;
    let ix = drc.drc_index();
    let limit_pins = ix.visited();
    let rd = Reader {
        tr,
        drc,
        ix: &ix,
        design,
        libs,
        at,
        fallback: inp.fallback,
        sequential: inp.sequential,
    };
    // The stages, a stage once, on the worst path that has it.
    let pvs: Vec<Vec<sc_timing::types::VertexId>> = paths
        .iter()
        .map(|p| p.as_ref().map(pins).unwrap_or_default())
        .collect();
    let pes: Vec<Vec<usize>> = paths
        .iter()
        .map(|p| p.as_ref().map(edges).unwrap_or_default())
        .collect();
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut work: Vec<(usize, super::timing_stage::Req)> = Vec::new();
    for (pi, pv) in pvs.iter().enumerate() {
        for rq in rd.requests(pv) {
            if seen.insert(pv[rq.output].0) {
                work.push((pi, rq));
            }
        }
    }
    let inputs = drc.driver_inputs();
    let model = tr
        .timer()
        .stage_calc(sc_timing::Scenario(0), StageWire::of(!tr.has_wire_model()))?
        .with_inputs(&inputs);
    let stages_phase = ctx.env.live.phase("stages");
    let n_nets = design.nets.len() as usize;
    // The moves that rewire the net of a driver are made by the passes of the worst-slack phase
    // only: a failed batch of the total phase is halved by its resizes.
    let rewire = phase == Phase::Wns;
    let (bufs, widths) = if inp.buffers.is_empty() {
        (Vec::new(), Vec::new())
    } else {
        let (bufs, _) = super::repair::buffer_list(tr.timer(), libs, inp.buffers);
        // A buffer whose width is no whole number of sites has no width for the cost of the
        // dynamic program; a split does not use that cost, so it takes the width of one site.
        let widths: Vec<u32> = bufs
            .iter()
            .map(|b| super::rebuffer::sites_of(libs, b.cell).unwrap_or(1))
            .collect();
        (bufs, widths)
    };
    let items = try_map(&work, |i, &(pi, rq)| {
        let Some(path) = paths[pi].as_ref() else {
            return Ok((Some(Class::Data), None));
        };
        let id = u32::try_from(i).unwrap_or(u32::MAX);
        match rd.stage(id, path, &pvs[pi], &pes[pi], rq) {
            Read::Left(c) => Ok((Some(c), None)),
            Read::Shape => Ok((None, None)),
            Read::Stage(b) => {
                let (stage, extra) = *b;
                let cells = StageCells {
                    rd: &rd,
                    extra: &extra,
                };
                let blist = if bufs.is_empty() || !rewire {
                    Vec::new()
                } else {
                    super::rebuffer::cells_of(&drc, &extra.nl.generic, &bufs, &widths, None)
                };
                let env = Env {
                    model: &model,
                    sizes: inp.sizes,
                    cells: &cells,
                    buffers: &blist,
                    limit_share: inp.limit_share,
                    split_margin_ps: 0.0,
                    site_um2: inp.site_um2,
                };
                // The best candidate that can be made: a split only moves pins that sit on the
                // net of the driver in the module of that net.
                let mut split = None;
                let found = candidates(&stage, &env, dirs)?
                    .into_iter()
                    .find(|c| match &c.mv {
                        Move::Resize { .. } | Move::Swap { .. } => true,
                        Move::Split {
                            buffer, sinks, at, ..
                        } => {
                            split =
                                split_plan(design, &stage, &extra, sinks, *buffer, *at).map(|p| {
                                    let area = bufs
                                        .iter()
                                        .find(|b| b.cell == *buffer)
                                        .map_or(0.0, |b| b.area);
                                    (p, area)
                                });
                            split.is_some()
                        }
                    });
                let pin_trade = if rewire && inp.swap && !done_swaps.contains(&stage.inst) {
                    best_swap(&env, libs, &stage, &extra)?
                } else {
                    None
                };
                let (cand, trade) = match (found, pin_trade) {
                    (Some(best), Some((by_swap, plan))) if by_swap.gain_fs > best.gain_fs => {
                        (by_swap, Some(plan))
                    }
                    (Some(best), _) => (best, None),
                    (None, Some((by_swap, plan))) => (by_swap, Some(plan)),
                    (None, None) => return Ok((Some(Class::Data), None)),
                };
                if trade.is_some() {
                    split = None;
                }
                let inst = match cand.mv {
                    Move::Resize { inst, .. }
                    | Move::Split { inst, .. }
                    | Move::Swap { inst, .. } => inst,
                };
                let mut own: Vec<u32> = rd
                    .tr
                    .design_nets(extra.flat)
                    .iter()
                    .map(|n| n.raw())
                    .collect();
                if let Some(sp) = &trade {
                    // The sink lists of both input nets change.
                    for ip in extra
                        .in_pins
                        .iter()
                        .filter(|p| p.pin == sp.pin_a || p.pin == sp.pin_b)
                    {
                        own.extend(rd.tr.design_nets(ip.flat).iter().map(|n| n.raw()));
                    }
                }
                own.sort_unstable();
                own.dedup();
                let mut reads: Vec<u32> = Vec::new();
                for &f in &extra.in_flats {
                    if f != extra.flat {
                        reads.extend(rd.tr.design_nets(f).iter().map(|n| n.raw()));
                    }
                }
                reads.sort_unstable();
                reads.dedup();
                reads.retain(|n| own.binary_search(n).is_err());
                let mut excl = own.clone();
                excl.push(
                    u32::try_from(n_nets)
                        .unwrap_or(u32::MAX)
                        .saturating_add(inst.raw()),
                );
                Ok((
                    Some(Class::Data),
                    Some((
                        pi,
                        rq.output,
                        Prop {
                            cand,
                            excl,
                            own,
                            reads,
                            split,
                            swap: trade,
                        },
                    )),
                ))
            }
        }
    })?;
    drop(stages_phase);
    let mut left = LeftOut::default();
    let mut by_path: Vec<Vec<(usize, Prop)>> = (0..paths.len()).map(|_| Vec::new()).collect();
    let mut with_candidate = 0_u64;
    for (class, prop) in items {
        match class {
            Some(Class::Clock) => left.clock += 1,
            Some(Class::Sequential) => left.sequential += 1,
            Some(Class::Fixed) => left.fixed += 1,
            Some(Class::Port) | None => left.shape += 1,
            Some(Class::Data) => {}
        }
        if let Some((pi, pos, p)) = prop {
            with_candidate += 1;
            by_path[pi].push((pos, p));
        }
    }
    let resolve = ctx.env.live.phase("resolve");
    let mut keyed: Vec<(CommitKey, Prop)> = Vec::new();
    for (pi, mut v) in by_path.into_iter().enumerate() {
        v.sort_by(|a, b| rank(&a.1.cand, &b.1.cand).then(a.0.cmp(&b.0)));
        v.truncate(MOVES_PER_PATH);
        let Some(path) = paths[pi].as_ref() else {
            continue;
        };
        #[allow(clippy::cast_possible_truncation, reason = "a ps slack in fs, finite")]
        let priority = (path.slack * 1000.0).round() as i64;
        for (pos, p) in v {
            keyed.push((
                CommitKey {
                    priority,
                    id: ((sel[pi] as u64) << 32) | pos as u64,
                },
                p,
            ));
        }
    }
    let resources = n_nets + design.insts.len() as usize;
    let won = commit_round(keyed, resources, |p| p.excl.as_slice())?.won;
    drop(resolve);
    let won = drop_read_conflicts(won);
    let mut moves = Vec::with_capacity(won.len());
    let mut blocked = sc_opt::Blocked::default();
    let mut splits: Vec<(BufferPlan, f64)> = Vec::new();
    let mut swaps: Vec<SwapPlan> = Vec::new();
    // A rewiring move that changes a marked net is left out: the nets of a swap, the nets of a
    // split and the nets its sinks leave. A marked instance stays as it is when its pin moves.
    let mut guard = sc_opt::Guard::new(design, marks);
    for p in won {
        if let Some(sw) = p.swap {
            if guard.net_free(sw.net_a, sc_opt::Fix::Swap)
                & guard.net_free(sw.net_b, sc_opt::Fix::Swap)
            {
                swaps.push(sw);
            }
        } else if let Some(sp) = p.split {
            if guard
                .plans(std::slice::from_ref(&sp.0), sc_opt::Fix::Buffer)
                .len()
                == 1
            {
                splits.push(sp);
            }
        } else if let Move::Resize {
            inst,
            from,
            to,
            dir,
        } = p.cand.mv
        {
            if marks.inst(inst) {
                blocked.add(sc_opt::Object::Inst(inst), sc_opt::Fix::Resize);
                continue;
            }
            let area = |c| libs.master(c).area_um2.unwrap_or(0.0);
            moves.push((ResizePlan { inst, from, to }, dir, area(to) - area(from)));
        }
    }
    blocked.merge(guard.finish());
    moves.sort_by_key(|m| m.0.inst);
    splits.sort_by_key(|s| s.0.net);
    swaps.sort_by_key(|s| s.pin_a);
    Ok(Proposed {
        moves,
        splits,
        swaps,
        endpoints: sel.len() as u64,
        stages: work.len() as u64,
        with_candidate,
        left,
        limit_pins,
        blocked,
    })
}

/// The edit of a round: the resizes in one transaction after the independent check. Returns the
/// epoch of the commit.
fn edit(
    ctx: &mut Ctx,
    hs: &mut HierState,
    snap: &Snapshot,
    plans: &[ResizePlan],
    splits: &[BufferPlan],
    swaps: &[SwapPlan],
    round: u32,
) -> Result<Epoch, Diagnostic> {
    let design = &snap.design;
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let hier = hs.get(snap.epoch, design, libs)?;
    let work = hier.index().work();
    hs.record(ctx, "opt.repair_timing", round, work);
    let mut names = if splits.is_empty() {
        Names::none()
    } else {
        let modules: Vec<sc_core::id::ModuleId> =
            splits.iter().flat_map(|p| p.nets.iter().copied()).collect();
        Names::scan(design, &modules)
    };
    let mut txn = ctx.db.begin();
    if let Err(e) = super::repair::apply_placed(
        &mut txn,
        libs,
        &mut names,
        splits,
        plans,
        true,
        false,
        &hs.known_marks(),
    ) {
        drop(txn);
        return Err(e);
    }
    // The pins of a swap trade their nets. The independent check of the edit reads the swap from
    // the operation log (check g: the same instance, symmetric pins by the Liberty function), so
    // every edit is verified.
    for sw in swaps {
        let r = txn
            .connect(sw.pin_a, Some(sw.net_b))
            .and_then(|()| txn.connect(sw.pin_b, Some(sw.net_a)));
        if let Err(e) = r {
            drop(txn);
            return Err(e.into());
        }
    }
    if let Err(e) = verify(&hier, &txn) {
        drop(txn);
        return Err(e);
    }
    let delta = HierDelta::of(design, txn.design(), txn.ops());
    let change = txn.commit("opt.repair_timing");
    hs.commit = Some((snap.epoch, change.epoch, delta));
    hs.keep(hier, snap.epoch);
    Ok(change.epoch)
}

/// Takes the last commit back. A commit that added buffers or moved pins (read from its own
/// operations before the undo) leaves the index to be built again at the next use; the resizes
/// change no pin of the hierarchy index, so after them the index goes on to the epoch of the
/// undo. `at` is the epoch of the design the commit made.
fn undo_round(ctx: &mut Ctx, hs: &mut HierState, at: Epoch) -> Result<(), Diagnostic> {
    let pins_moved = ctx.db.history().last().is_some_and(|g| {
        let d = sc_opt::HierDelta::of(&g.before, &g.after, Some(&g.ops));
        d != sc_opt::HierDelta::default()
    });
    let change = ctx.db.undo().map_err(|e| {
        Diagnostic::new(
            TIMING_UNDO,
            format!("a round of the timing repair could not be taken back: {e}"),
        )
    })?;
    ctx.db.discard_redo();
    if pins_moved {
        hs.reset();
        return Ok(());
    }
    let snap = ctx.db.snapshot();
    if let Some(libs) = snap.design.libs.as_deref() {
        let hier = hs.get(at, &snap.design, libs)?;
        hs.commit = Some((at, change.epoch, HierDelta::default()));
        hs.keep(hier, at);
    }
    Ok(())
}

/// Whether the state of the passes of a switch of the target endpoint is put back to the best
/// state of the endpoint before: passes were kept after it and the worst slack is lower now.
fn switch_puts_back(
    now_wns: Option<i64>,
    best_wns: Option<i64>,
    kept: usize,
    best_kept: usize,
) -> bool {
    kept > best_kept && now_wns.unwrap_or(i64::MAX) < best_wns.unwrap_or(i64::MAX)
}

/// The parts of a batch of the total phase that failed as a whole and are still to be judged.
/// Every judgement counts against the bound, the failed and the kept ones.
struct Halving<T> {
    /// The most judgements the batch takes ([`max_judged`]).
    cap: u32,
    /// The judgements made so far, the whole batch included.
    judged: u32,
    /// The parts to judge, the next one last.
    chunks: Vec<Vec<T>>,
}

impl<T> Default for Halving<T> {
    fn default() -> Self {
        Self {
            cap: 0,
            judged: 0,
            chunks: Vec::new(),
        }
    }
}

impl<T: Clone> Halving<T> {
    /// A new batch of `n` moves.
    fn start(&mut self, n: usize) {
        self.cap = max_judged(n);
        self.judged = 0;
        self.chunks.clear();
    }

    /// The next part of the batch, if one is left.
    fn next(&mut self) -> Option<Vec<T>> {
        self.chunks.pop()
    }

    /// One judgement of `moves` (the whole batch or a part): a part that failed and has more
    /// than one move is split in halves to judge, while the bound allows; at the bound the
    /// parts left are dropped.
    fn record(&mut self, moves: &[T], kept: bool, split: bool) {
        self.judged += 1;
        if !kept && split && moves.len() > 1 && self.judged < self.cap {
            let mut first = moves.to_vec();
            let second = first.split_off(first.len() / 2);
            self.chunks.push(second);
            self.chunks.push(first);
        }
        if self.judged >= self.cap {
            self.chunks.clear();
        }
    }
}

/// The most judgements one batch of `n` moves of the total phase takes: the whole batch and the
/// parts it is halved into. Finding one move that makes a batch fail takes the two halves of a
/// level, once per level of the halving: `2 * ceil(log2(n)) + 1` judgements. A batch with more
/// bad moves than that keeps the good parts found so far and drops the rest of it.
fn max_judged(n: usize) -> u32 {
    2 * n.max(1).next_power_of_two().trailing_zeros() + 1
}

/// The best state of the endpoint of the worst-slack phase: its figures, its slack and the kept
/// rounds that made it.
struct Best {
    fp: Fp,
    ep: f64,
    kept_len: usize,
}

/// The slack of endpoint `e` in `below` (worst first); endpoints not in it are at or above the
/// margin.
fn slack_of(below: &[(usize, f64)], e: usize) -> f64 {
    below
        .iter()
        .find(|b| b.0 == e)
        .map_or(f64::INFINITY, |b| b.1)
}

/// What the kept rounds changed: the state a command derives from them.
struct Tally {
    origin: BTreeMap<InstId, LibCellId>,
    changed: BTreeSet<InstId>,
    dirs: Dirs,
}

fn tally_of(kept: &[Kept]) -> Tally {
    let mut t = Tally {
        origin: BTreeMap::new(),
        changed: BTreeSet::new(),
        dirs: Dirs::new(),
    };
    for k in kept {
        for (plan, dir, _) in &k.moves {
            t.origin.entry(plan.inst).or_insert(plan.from);
            t.dirs.record(plan.inst, *dir);
            t.changed.insert(plan.inst);
        }
    }
    t
}

/// Puts the design back to its first `to` kept rounds (the commits after `base` are the kept
/// rounds): the later rounds are taken back, newest first, and their rows say so. The counters
/// of the output follow the rounds that stay.
fn put_back_to(
    ctx: &mut Ctx,
    hs: &mut HierState,
    commits: &mut u32,
    base: u32,
    kept: &mut Vec<Kept>,
    out: &mut RepairTimingOut,
    to: usize,
) -> Result<Tally, Diagnostic> {
    roll_to(
        ctx,
        hs,
        commits,
        base.saturating_add(u32::try_from(to).unwrap_or(u32::MAX)),
    )?;
    for k in &kept[to..] {
        out.rounds[k.row].kept = false;
        out.rounds[k.row].restored = true;
    }
    out.undone_rounds += (kept.len() - to) as u64;
    kept.truncate(to);
    out.kept_rounds = to as u64;
    let t = tally_of(kept);
    out.upsized = 0;
    out.downsized = 0;
    out.area_delta_um2 = 0.0;
    out.split_loads = 0;
    out.swapped_pins = 0;
    for k in kept.iter() {
        out.area_delta_um2 += k.extra_area;
        out.split_loads += k.splits;
        out.swapped_pins += k.swaps;
        for (_, dir, area) in &k.moves {
            match dir {
                Dir::Up => out.upsized += 1,
                Dir::Down => out.downsized += 1,
            }
            out.area_delta_um2 += area;
        }
    }
    Ok(t)
}

/// What the bounded placement of the changed cells did.
struct Bounded {
    /// The first placement.
    first: ChangedPlaced,
    /// The last, measured from the places before the first.
    last: ChangedPlaced,
    /// The cells taken back, with the cell they had before.
    reverted: u64,
    reverted_from: Vec<InstId>,
}

/// The most passes that take cells back.
const REVERT_PASSES: u32 = 3;

/// Places the changed cells and takes back the resize of each cell that moved farther than
/// `bound_um`: it gets its original cell at its original place, and the rest is placed again with
/// the cells taken back as obstacles. A placement that moved neighbours is undone as a whole
/// with the take-back (a neighbour may stand on the place of a cell taken back), so the next one
/// starts from the state before it; the whole placement is checked after the last one
/// (`OPT0057`). At most [`REVERT_PASSES`] passes take cells back; the
/// last placement keeps what is still farther than the bound.
#[allow(
    clippy::too_many_lines,
    reason = "the passes of the bounded placement in order"
)]
fn place_bounded(
    ctx: &mut Ctx,
    hs: &mut HierState,
    changed: &BTreeSet<InstId>,
    origin: &BTreeMap<InstId, LibCellId>,
    bound_um: f64,
    round: u32,
    commits: &mut u32,
) -> Result<Bounded, Diagnostic> {
    let mut active = changed.clone();
    let mut start: BTreeMap<InstId, (sc_core::geom::Point, sc_core::geom::Orient)> =
        BTreeMap::new();
    let mut first = None;
    let mut reverted_from: Vec<InstId> = Vec::new();
    let mut largest_before = 0_i64;
    let mut pass = 0_u32;
    let mut neighbours = 0_u64;
    loop {
        let pl = place_cells(
            ctx,
            &active,
            pass == 0,
            "opt.repair_timing legalize_changed",
        )?;
        neighbours += pl.neighbours.len() as u64;
        *commits += u32::from(pl.did);
        if pass == 0 {
            for c in &pl.cells {
                start.insert(c.inst, (c.from, c.from_orient));
            }
            emit_moves(ctx, &pl.cells, pl.dbu_per_um);
        }
        let dist = |c: &super::place_changed::Moved| manhattan(start[&c.inst].0, c.to);
        // The cells taken back count with 0: they stand on their start.
        let mut dists: Vec<i64> = pl.cells.iter().map(dist).collect();
        dists.extend(std::iter::repeat_n(0, reverted_from.len()));
        let now = stats(&dists, neighbours, pl.hpwl_dbu);
        if pass == 0 {
            largest_before = now.max_move_dbu;
            first = Some(now.clone());
        }
        #[allow(clippy::cast_possible_truncation, reason = "a bound in database units")]
        let bound = (bound_um * f64::from(pl.dbu_per_um)).round() as i64;
        // A bound of 0 is off.
        let far: Vec<InstId> = pl
            .cells
            .iter()
            .filter(|c| bound_um > 0.0 && dist(c) > bound)
            .map(|c| c.inst)
            .collect();
        if far.is_empty() || pass >= REVERT_PASSES {
            if !reverted_from.is_empty() {
                require_legal(ctx)?;
                #[allow(clippy::cast_precision_loss, reason = "a distance for a message")]
                let um = |d: i64| d as f64 / f64::from(pl.dbu_per_um.max(1));
                ctx.env.emit(Diagnostic::new(
                    RESIZES_REVERTED,
                    format!(
                        "{} of {} resized cells moved farther than {bound_um} um and got their \
                         original cell back at their original place after {pass} placements of the rest: the \
                         largest move went from {:.1} um to {:.1} um",
                        reverted_from.len(),
                        changed.len(),
                        um(largest_before),
                        um(now.max_move_dbu)
                    ),
                ));
            }
            let first = first.unwrap_or_else(|| now.clone());
            ctx.env.events.metric(None, "place.hpwl.dbu", pl.hpwl_dbu);
            return Ok(Bounded {
                first,
                last: now,
                reverted: reverted_from.len() as u64,
                reverted_from,
            });
        }
        // Take the far cells back: the original cell and the original place.
        let snap = ctx.db.snapshot();
        let mut plans = Vec::new();
        for &inst in &far {
            let MasterRef::LibCell(cur) = *snap.design.insts.master.get(inst.raw()) else {
                continue;
            };
            let from = origin[&inst];
            if cur != from {
                plans.push(ResizePlan {
                    inst,
                    from: cur,
                    to: from,
                });
            }
            reverted_from.push(inst);
        }
        if !plans.is_empty() {
            edit(ctx, hs, &snap, &plans, &[], &[], round)?;
            *commits += 1;
        }
        let mut t = ctx.db.begin();
        // A window placement that moved neighbours is undone as a whole: a neighbour may stand
        // on the place of a cell taken back. The placement of the rest then starts from the
        // state before this placement.
        let mut back: Vec<(InstId, sc_core::geom::Point, sc_core::geom::Orient)> = Vec::new();
        if !pl.neighbours.is_empty() {
            back.extend(
                pl.neighbours
                    .iter()
                    .map(|c| (c.inst, c.from, c.from_orient)),
            );
            back.extend(pl.cells.iter().map(|c| (c.inst, c.from, c.from_orient)));
        }
        back.extend(far.iter().map(|i| (*i, start[i].0, start[i].1)));
        for (inst, at, orient) in back {
            if let Err(e) = t.place(inst, at, orient, PlaceStatus::Placed) {
                drop(t);
                return Err(Diagnostic::from(e));
            }
        }
        for inst in &far {
            active.remove(inst);
        }
        let _ = t.commit("opt.repair_timing take back resizes");
        *commits += 1;
        pass += 1;
        if active.is_empty() {
            // Nothing is left to place.
            require_legal(ctx)?;
            let dists = vec![0_i64; reverted_from.len()];
            let now = stats(&dists, neighbours, pl.hpwl_dbu);
            ctx.env.emit(Diagnostic::new(
                RESIZES_REVERTED,
                format!(
                    "all {} resized cells moved farther than {bound_um} um and got their original \
                     cell back at their original place",
                    reverted_from.len()
                ),
            ));
            ctx.env.events.metric(None, "place.hpwl.dbu", pl.hpwl_dbu);
            return Ok(Bounded {
                first: first.unwrap_or_else(|| now.clone()),
                last: now,
                reverted: reverted_from.len() as u64,
                reverted_from,
            });
        }
    }
}

#[allow(clippy::too_many_lines, reason = "the rounds of the command in order")]
/// A round kept by its own figures: what is needed to take it back and to put it again.
struct Kept {
    /// The moves, in plan order.
    moves: Vec<(ResizePlan, Dir, f64)>,
    /// The figures after the round.
    after: Fp,
    /// Its row in `RepairTimingOut::rounds`.
    row: usize,
    /// The area of the buffers of its splits in um^2.
    extra_area: f64,
    /// Its splits.
    splits: u64,
    /// Its swaps.
    swaps: u64,
    /// The instances whose pins it swapped: an instance is swapped once while the pass is kept.
    swap_insts: Vec<InstId>,
}

/// The result of [`bisect_prefix`].
#[derive(Debug, PartialEq, Eq)]
struct Prefix {
    /// The largest prefix of the kept rounds that was judged without harm; 0 when none was.
    kept: usize,
    /// The judgements made (each one is a placement of the changed cells).
    tried: u64,
    /// Whether the last judgement was of `kept` (the state is that of `kept`; with `kept` 0 there
    /// is nothing to judge).
    settled: bool,
}

/// The largest prefix of `k` kept rounds whose placement does no harm, by bisection on the
/// prefix length. The prefix `k` is known to do harm and the empty prefix does none. `ok(n)`
/// puts the first `n` rounds in the design, places the changed cells and says whether that did
/// no harm; the first `n` is half of the rounds (the newer half is taken back), and the search
/// halves the part that is left, the part below the last prefix that did harm or the part above
/// the last that did none, so a call with a larger prefix than the one before puts back what
/// lies between. It makes at most `ceil(log2 k)` judgements and one more when the
/// last one was of a prefix that did harm, and it assumes that a prefix that does harm is not
/// followed by one that does none (what the figures of a command can only make likely).
fn bisect_prefix<E>(k: usize, mut ok: impl FnMut(usize) -> Result<bool, E>) -> Result<Prefix, E> {
    let (mut lo, mut hi) = (0_usize, k);
    let mut tried = 0_u64;
    let mut last = None;
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        tried += 1;
        last = Some(mid);
        if ok(mid)? {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let mut settled = true;
    if lo > 0 && last != Some(lo) {
        tried += 1;
        settled = ok(lo)?;
    }
    Ok(Prefix {
        kept: lo,
        tried,
        settled,
    })
}

/// The cells changed by the first rounds of `kept`, and per cell the moves up and down and the
/// area they changed.
fn prefix_tally(kept: &[Kept]) -> BTreeMap<InstId, (u64, u64, f64)> {
    let mut tally: BTreeMap<InstId, (u64, u64, f64)> = BTreeMap::new();
    for k in kept {
        for (plan, dir, area) in &k.moves {
            let t = tally.entry(plan.inst).or_insert((0, 0, 0.0));
            match dir {
                Dir::Up => t.0 += 1,
                Dir::Down => t.1 += 1,
            }
            t.2 += area;
        }
    }
    tally
}

/// Takes the last commits back until `commits` is `target`.
fn roll_to(
    ctx: &mut Ctx,
    hs: &mut HierState,
    commits: &mut u32,
    target: u32,
) -> Result<(), Diagnostic> {
    while *commits > target {
        let at = ctx.db.snapshot().epoch;
        undo_round(ctx, hs, at)?;
        *commits -= 1;
    }
    Ok(())
}

/// The placement of the changed cells of one prefix of the kept rounds and its judgement.
struct Judged {
    prefix: usize,
    fin: Bounded,
    figures: Fp,
    hold: HoldHarm,
    setup_worse: bool,
}

/// The placements of the prefixes of the kept rounds: the state of the design is the first
/// `cur` rounds and the placements on top of them. The cost is one placement per judgement,
/// at most `ceil(log2 k) + 2` for `k` kept rounds, each through the same `place_bounded`;
/// putting rounds back and taking them back costs their commits and, per judgement, one build of
/// the hierarchy index (the placement commits do not patch it). Serial: a placement is one
/// transaction of the design, and the number of judgements follows the rounds, not the design.
struct PlaceRun<'a, 'c> {
    kept: &'a [Kept],
    origin: &'a BTreeMap<InstId, LibCellId>,
    cfg: &'a TimerCfg<'c>,
    margin: f64,
    bound_um: f64,
    round: u32,
    start: Fp,
    hold0: &'a [(usize, f64)],
    ripple: f64,
    cur: usize,
    /// The commits of the command before its first kept round.
    base: u32,
    tried: u64,
    /// The last prefix that did no harm.
    good: Option<Judged>,
    /// The smallest prefix that did harm.
    rejected: Option<Judged>,
}

impl PlaceRun<'_, '_> {
    /// Puts the first `n` kept rounds in the design, places their changed cells and judges the
    /// figures against the start of the command: true when no setup figure is worse and no hold
    /// endpoint is harmed.
    fn judge(
        &mut self,
        ctx: &mut Ctx,
        hs: &mut HierState,
        timers: &mut Timers,
        commits: &mut u32,
        n: usize,
    ) -> Result<bool, Diagnostic> {
        let at = |n: usize| {
            self.base
                .saturating_add(u32::try_from(n).unwrap_or(u32::MAX))
        };
        roll_to(ctx, hs, commits, at(self.cur))?;
        if n < self.cur {
            roll_to(ctx, hs, commits, at(n))?;
        }
        self.cur = self.cur.min(n);
        while self.cur < n {
            let plans: Vec<ResizePlan> = self.kept[self.cur].moves.iter().map(|m| m.0).collect();
            let snap = ctx.db.snapshot();
            edit(ctx, hs, &snap, &plans, &[], &[], self.round)?;
            *commits += 1;
            self.cur += 1;
        }
        let changed: BTreeSet<InstId> = self.kept[..n]
            .iter()
            .flat_map(|k| k.moves.iter().map(|m| m.0.inst))
            .collect();
        self.tried += 1;
        let fin = place_bounded(
            ctx,
            hs,
            &changed,
            self.origin,
            self.bound_um,
            self.round,
            commits,
        )?;
        let snap = ctx.db.snapshot();
        let committed = DesignPlacement::of(ctx.db.id(), &snap);
        let (tm, _) = timers.get(&ctx.db, &committed, self.cfg, &ctx.env.job)?;
        let guard = tm.timing_ready(sc_timing::Scenario(0))?;
        let tr = guard.ready();
        let (figures, _) = read_figures(tr, self.margin)?;
        let hold = hold_harm(
            self.hold0,
            &keyed(tr, &tr.violating_endpoints(El::Early)),
            self.ripple,
        );
        let setup_bad = setup_worse(&figures, &self.start);
        let bad = placement_worse(&figures, &self.start, &hold);
        let j = Judged {
            prefix: n,
            fin,
            figures,
            hold,
            setup_worse: setup_bad,
        };
        if bad {
            if self.rejected.as_ref().is_none_or(|r| n < r.prefix) {
                self.rejected = Some(j);
            }
        } else {
            self.good = Some(j);
        }
        Ok(!bad)
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "the rounds and the placement of the changed cells in order"
)]
fn body(
    ctx: &mut Ctx,
    p: &RepairTimingParams,
    commits: &mut u32,
) -> Result<RepairTimingOut, Diagnostic> {
    let ok = OptKnobs::from_values(&ctx.env.knobs)?;
    let bk = OptBufferKnobs::from_values(&ctx.env.knobs)?;
    let rk = OptRepairTimingKnobs::from_values(&ctx.env.knobs)?;
    let ripple = check_ripple(rk.ripple_ps)?;
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wk = WireKnobs::from_values(&ctx.env.knobs)?;
    let hk = HfnKnobs::from_values(&ctx.env.knobs)?;
    let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
    };
    let snap0 = ctx.db.snapshot();
    let Some(libs0) = snap0.design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let sizes = Sizes::new(libs0, |n| dont_use.matches(n));
    let Some(site) = site_um2(libs0) else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the library set has no core site: the area of a move is counted in sites",
        ));
    };
    let fallback = (ok.max_fanout > 0).then(|| {
        #[allow(clippy::cast_precision_loss, reason = "a limit")]
        let v = ok.max_fanout as f64;
        v
    });
    let cfg = TimerCfg {
        tk: &tk,
        wk: &wk,
        fanout_fallback: fallback,
        margin: sc_timing::drc::LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
    };
    // A split adds buffers that the placement of the changed cells would not put again, so it
    // runs in the steps without it.
    let split_ids: Vec<LibCellId> = if rk.split_load && !p.legalize_changed {
        match usable_buffers(libs0, &ok.buffers, &dont_use) {
            Ok(ids) => ids,
            Err(diags) => return Err(fail(ctx, diags, "choosing the buffers")),
        }
    } else {
        Vec::new()
    };
    let inp = RoundIn {
        margin: rk.setup_margin,
        sizes: &sizes,
        limit_share: bk.limit_share,
        site_um2: site,
        fallback,
        buffers: &split_ids,
        swap: rk.swap_pins && !p.legalize_changed,
        sequential: rk.size_sequential,
    };
    let passes = u32::try_from(rk.passes).unwrap_or(u32::MAX);
    let stage_budget = u32::try_from(rk.stage_budget).unwrap_or(u32::MAX);
    let patience = u32::try_from(rk.endpoint_patience).unwrap_or(u32::MAX);
    let total_patience = u32::try_from(rk.total_patience).unwrap_or(u32::MAX);
    let mut timers = Timers::new(false, u32::try_from(hk.threshold).unwrap_or(u32::MAX));
    let mut hs = HierState::new(false);
    let mut dirs = Dirs::new();
    let mut changed: BTreeSet<InstId> = BTreeSet::new();
    // The rounds kept by their own figures, in order.
    let mut kept: Vec<Kept> = Vec::new();
    // The cell each changed instance had at the start of the command.
    let mut origin: BTreeMap<InstId, LibCellId> = BTreeMap::new();
    let mut out = RepairTimingOut {
        start: Figures {
            setup_wns_ps: None,
            setup_tns_ps: 0.0,
            violating: 0,
            hold_wns_ps: None,
            hold_tns_ps: 0.0,
        },
        end: Figures {
            setup_wns_ps: None,
            setup_tns_ps: 0.0,
            violating: 0,
            hold_wns_ps: None,
            hold_tns_ps: 0.0,
        },
        after_placement: None,
        rounds: Vec::new(),
        kept_rounds: 0,
        undone_rounds: 0,
        upsized: 0,
        downsized: 0,
        split_loads: 0,
        swapped_pins: 0,
        area_delta_um2: 0.0,
        stop: Stop::Clean,
        left_out: LeftOut::default(),
        undone: false,
        legalized: None,
        placed_first: None,
        after_rounds: None,
        placement_loss_wns_ps: None,
        placement_loss_tns_ps: 0.0,
        reverted: 0,
        placement_hold_endpoints: 0,
        placement_hold_worst_ps: None,
        placement_kept_rounds: None,
        placements_tried: 0,
        hold: None,
    };
    let mut phase = Phase::Wns;
    let mut stale = 0_u32;
    let mut start: Option<Fp> = None;
    // The hold slack of each endpoint at the start of the command.
    let mut hold0: Vec<(usize, f64)> = Vec::new();
    let mut rows = Rows::new(sc_api::progress::timing_repair_iter(), passes);
    let stop_code: &'static str;
    let mut round = 0_u32;
    let mut first = true;
    // The commits before the first pass: the kept rounds are the commits after them.
    let base = *commits;
    // The worst-slack phase: one endpoint at a time, worst first, in passes of a few moves each.
    // The passes are a chain (each reads the design the one before made), so they are serial,
    // like the passes of the published method; the work inside a pass (paths, stages, candidates)
    // is parallel.
    // The endpoint of the worst-slack phase and the endpoints given up, by the key of the
    // endpoint (`ep_key`), which holds from one pass to the next.
    let mut target: Option<usize> = None;
    let mut closed: BTreeSet<usize> = BTreeSet::new();
    let mut nonimp = 0_u32;
    let mut best: Option<Best> = None;
    // The passes left to the phase, set from the stages of its first path.
    let mut wns_left: Option<u32> = None;
    let mut given_up = [0_u64; 2];
    // The total phase: the parts of a batch that did not hold up as a whole, and whether a part
    // of the batch was kept.
    let mut halving: Halving<(ResizePlan, Dir, f64)> = Halving::default();
    let mut batch_kept = false;
    let mut pass_limit = false;
    loop {
        round += 1;
        let live = ctx.env.live.phase("repair");
        ctx.env
            .live
            .progress(u64::from(round), u64::from(passes) + 1);
        let snap = ctx.db.snapshot();
        let committed = DesignPlacement::of(ctx.db.id(), &snap);
        let timing = ctx.env.live.phase("timing");
        let update = ctx.env.live.phase("update");
        let (tm, notes) = timers.get(&ctx.db, &committed, &cfg, &ctx.env.job)?;
        let guard = tm.timing_ready(sc_timing::Scenario(0))?;
        let tr = guard.ready();
        drop(update);
        let (f0, below) = read_figures(tr, inp.margin)?;
        let bk: Vec<usize> = below.iter().map(|b| ep_key(tr, b.0)).collect();
        drop(timing);
        if first {
            for n in notes {
                ctx.env.emit(n);
            }
            start = Some(f0);
            hold0 = hold_base(&keyed(tr, &tr.violating_endpoints(El::Early)));
            out.start = f0.out();
            rows.bins = bins_of(tr, El::Late);
        }
        out.end = f0.out();
        if below.is_empty() {
            out.stop = Stop::Clean;
            stop_code = "met";
            break;
        }
        if round > passes {
            out.stop = Stop::RoundLimit;
            stop_code = "limit";
            // The note comes after the put back of the best state, with the figures of the end.
            pass_limit = true;
            break;
        }
        if first {
            rows.area0 = design_area(&snap)?;
            let g = f0.out();
            rows.row(
                &ctx.env.live,
                0,
                &Round {
                    accepted: 0,
                    rejected: 0,
                    wns_ps: g.setup_wns_ps,
                    tns_ps: g.setup_tns_ps,
                    violators: g.violating,
                    area_added_um2: 0.0,
                    moves: &[0, 0],
                },
            );
        }
        let marks = hs.marks(tr.timer());
        first = false;
        // The endpoint of the pass: the one of the pass before while it is below the margin and
        // not given up, else the worst one that is not given up. A new endpoint starts from the
        // state as it is.
        let mut only: Option<usize> = None;
        if phase == Phase::Wns {
            let sticky = target.filter(|t| !closed.contains(t) && bk.contains(t));
            let want: Option<(usize, usize)> = if wns_left == Some(0) {
                None
            } else {
                let at = |k: usize| bk.iter().position(|x| *x == k).map(|p| (k, below[p].0));
                sticky.and_then(at).or_else(|| {
                    below
                        .iter()
                        .zip(&bk)
                        .find(|(_, k)| !closed.contains(k))
                        .map(|(b, k)| (*k, b.0))
                })
            };
            if let Some((wk, w)) = want {
                if target != Some(wk) {
                    let prev = best.as_ref().map(|b| (b.fp, b.kept_len));
                    if let Some((pfp, plen)) = prev
                        && switch_puts_back(f0.wns, pfp.wns, kept.len(), plen)
                    {
                        // The passes since the best state took the target out of the way but
                        // lowered the worst slack: they go, and the endpoint is given up.
                        if let Some(t) = target.take() {
                            closed.insert(t);
                            given_up[0] += 1;
                            ctx.env.emit(Diagnostic::new(
                                ENDPOINT_GIVEN_UP,
                                format!(
                                    "endpoint {t} was given up: the passes after its best state \
                                     lowered the worst slack to {:?} ps from {:?} ps",
                                    f0.out().setup_wns_ps,
                                    pfp.out().setup_wns_ps
                                ),
                            ));
                        }
                        let t =
                            put_back_to(ctx, &mut hs, commits, base, &mut kept, &mut out, plen)?;
                        (origin, changed, dirs) = (t.origin, t.changed, t.dirs);
                        drop(live);
                        // Not a pass: the iteration count stays that of the passes made.
                        round -= 1;
                        continue;
                    }
                    target = Some(wk);
                    nonimp = 0;
                    best = Some(Best {
                        fp: f0,
                        ep: slack_of(&below, w),
                        kept_len: kept.len(),
                    });
                }
                only = Some(w);
            } else {
                // The phase is over: every endpoint is fixed or given up, or the budget is spent.
                let put_back = best
                    .take()
                    .filter(|b| kept.len() > b.kept_len)
                    .map(|b| b.kept_len);
                target = None;
                phase = Phase::Tns;
                stale = 0;
                ctx.env.emit(Diagnostic::new(
                    WNS_PHASE_END,
                    format!(
                        "the wns phase ended after {} passes: {} endpoints were given up after \
                         {patience} passes in a row without a gain, {} had no move left",
                        round - 1,
                        given_up[0],
                        given_up[1]
                    ),
                ));
                if let Some(to) = put_back {
                    let t = put_back_to(ctx, &mut hs, commits, base, &mut kept, &mut out, to)?;
                    (origin, changed, dirs) = (t.origin, t.changed, t.dirs);
                    drop(live);
                    // Not a pass: the iteration count stays that of the passes made.
                    round -= 1;
                    continue;
                }
            }
        }
        // The instances swapped by the passes that are kept; a pass that was undone or put back
        // gives its instances back.
        let swapped: BTreeSet<InstId> = kept
            .iter()
            .flat_map(|k| k.swap_insts.iter().copied())
            .collect();
        let round_state = RoundState {
            phase,
            below: &below,
            dirs: &dirs,
            marks: &marks,
            only,
            swapped: &swapped,
        };
        let prop = if let Some(moves) = halving.next() {
            Proposed {
                moves,
                splits: Vec::new(),
                swaps: Vec::new(),
                endpoints: 0,
                stages: 0,
                with_candidate: 0,
                left: LeftOut::default(),
                limit_pins: 0,
                blocked: sc_opt::Blocked::default(),
            }
        } else {
            let p = propose(ctx, tr, &snap, &committed, &round_state, &inp)?;
            batch_kept = false;
            halving.start(p.moves.len());
            p
        };
        drop(guard);
        hs.blocked.merge(prop.blocked.clone());
        if phase == Phase::Wns && wns_left.is_none() {
            // The budget follows the stages of the path, not the design.
            wns_left = Some(
                u32::try_from(prop.stages)
                    .unwrap_or(u32::MAX)
                    .saturating_mul(stage_budget),
            );
        }
        if prop.moves.is_empty()
            && prop.splits.is_empty()
            && prop.swaps.is_empty()
            && phase == Phase::Wns
        {
            // No move is left for this endpoint: it is given up, with its best state back.
            given_up[1] += 1;
            if let Some(t) = target.take() {
                closed.insert(t);
                ctx.env.emit(Diagnostic::new(
                    ENDPOINT_GIVEN_UP,
                    format!(
                        "endpoint {t} was given up: no stage of its worst path has a move \
                             left; slack {:.1} ps",
                        slack_of(&below, t)
                    ),
                ));
            }
            let to = best.as_ref().map_or(kept.len(), |b| b.kept_len);
            if kept.len() > to {
                let t = put_back_to(ctx, &mut hs, commits, base, &mut kept, &mut out, to)?;
                (origin, changed, dirs) = (t.origin, t.changed, t.dirs);
            }
            drop(live);
            round -= 1;
            continue;
        }
        out.left_out.clock += prop.left.clock;
        out.left_out.sequential += prop.left.sequential;
        out.left_out.fixed += prop.left.fixed;
        out.left_out.shape += prop.left.shape;
        count(ctx, round, "endpoints", prop.endpoints);
        count(ctx, round, "stages", prop.stages);
        count(ctx, round, "candidates", prop.with_candidate);
        count(ctx, round, "moves", prop.moves.len() as u64);
        count(ctx, round, "limit_pins", prop.limit_pins);
        timers.record(ctx, "opt.repair_timing.timer", round);
        let mut ro = RoundOut {
            phase: phase.name().to_owned(),
            endpoints: prop.endpoints,
            stages: prop.stages,
            candidates: prop.with_candidate,
            moves: (prop.moves.len() + prop.splits.len() + prop.swaps.len()) as u64,
            kept: false,
            restored: false,
            hold_endpoints: 0,
            hold_worst_ps: None,
            setup_endpoints: 0,
            setup_worst_ps: None,
            dropped_by_placement: false,
            before: f0.out(),
            after: f0.out(),
        };
        if prop.moves.is_empty() && prop.splits.is_empty() && prop.swaps.is_empty() {
            ctx.env.emit(Diagnostic::new(
                TOTAL_NO_MOVE,
                format!(
                    "the {} phase found no move: {} stages read, {} with a candidate; left \
                     out: {} clock, {} sequential, {} fixed, {} not described",
                    phase.name(),
                    prop.stages,
                    prop.with_candidate,
                    prop.left.clock,
                    prop.left.sequential,
                    prop.left.fixed,
                    prop.left.shape
                ),
            ));
            out.rounds.push(ro);
            let g = f0.out();
            rows.row(
                &ctx.env.live,
                round,
                &Round {
                    accepted: 0,
                    rejected: 0,
                    wns_ps: g.setup_wns_ps,
                    tns_ps: g.setup_tns_ps,
                    violators: g.violating,
                    area_added_um2: out.area_delta_um2,
                    moves: &[0, 0],
                },
            );
            out.stop = Stop::NoGain;
            stop_code = "no_move";
            break;
        }
        // The edit and the judgement.
        let edit_phase = ctx.env.live.phase("edit");
        let plans: Vec<ResizePlan> = prop.moves.iter().map(|m| m.0).collect();
        let split_plans: Vec<BufferPlan> = prop.splits.iter().map(|s| s.0.clone()).collect();
        let at = edit(
            ctx,
            &mut hs,
            &snap,
            &plans,
            &split_plans,
            &prop.swaps,
            round,
        )?;
        *commits += 1;
        drop(edit_phase);
        let sync = ctx.env.live.phase("sync");
        let snap1 = ctx.db.snapshot();
        let committed1 = DesignPlacement::of(ctx.db.id(), &snap1);
        let update = ctx.env.live.phase("update");
        let (tm, _) = timers.get(&ctx.db, &committed1, &cfg, &ctx.env.job)?;
        let guard = tm.timing_ready(sc_timing::Scenario(0))?;
        let tr1 = guard.ready();
        drop(update);
        let (f1, below1) = read_figures(tr1, inp.margin)?;
        let harm = hold_harm(
            &hold0,
            &keyed(tr1, &tr1.violating_endpoints(El::Early)),
            ripple,
        );
        let bk1: Vec<usize> = below1.iter().map(|b| ep_key(tr1, b.0)).collect();
        let bins1 = bins_of(tr1, El::Late);
        drop(guard);
        drop(sync);
        timers.record(ctx, "opt.repair_timing.sync", round);
        ro.after = f1.out();
        let w = |f: &Fp| f.wns.unwrap_or(i64::MAX);
        // The worst-slack phase keeps every pass without hold harm until the endpoint is given
        // up (the best state comes back then); the total phase keeps a batch only when the
        // total is better and the worst slack is not lower.
        let ep1 = target
            .and_then(|k| bk1.iter().position(|x| *x == k))
            .map_or(f64::INFINITY, |p| below1[p].1);
        let (keep, improved) = match phase {
            Phase::Wns => {
                let better_ep = best.as_ref().is_none_or(|b| {
                    w(&f1) >= w(&b.fp)
                        && (ep1 > b.ep || (ep1.total_cmp(&b.ep).is_eq() && f1.tns > b.fp.tns))
                });
                (harm.endpoints == 0, harm.endpoints == 0 && better_ep)
            }
            Phase::Tns => {
                let ok = total_keeps(&f1, &f0, harm.endpoints);
                (ok, ok)
            }
        };
        let up = prop.moves.iter().filter(|m| matches!(m.1, Dir::Up)).count();
        let by_kind = [up, prop.moves.len() - up];
        halving.record(&prop.moves, keep, phase == Phase::Tns);
        if keep {
            ro.kept = true;
            out.kept_rounds += 1;
            kept.push(Kept {
                moves: prop.moves.clone(),
                after: f1,
                row: out.rounds.len(),
                extra_area: prop.splits.iter().map(|s| s.1).sum(),
                splits: prop.splits.len() as u64,
                swaps: prop.swaps.len() as u64,
                swap_insts: prop.swaps.iter().map(|s| s.inst).collect(),
            });
            out.split_loads += prop.splits.len() as u64;
            out.swapped_pins += prop.swaps.len() as u64;
            out.area_delta_um2 += prop.splits.iter().map(|s| s.1).sum::<f64>();
            for (plan, dir, area) in &prop.moves {
                origin.entry(plan.inst).or_insert(plan.from);
                dirs.record(plan.inst, *dir);
                changed.insert(plan.inst);
                match dir {
                    Dir::Up => out.upsized += 1,
                    Dir::Down => out.downsized += 1,
                }
                out.area_delta_um2 += area;
            }
            out.end = f1.out();
            out.rounds.push(ro);
            rows.bins = bins1;
            let g = f1.out();
            rows.row(
                &ctx.env.live,
                round,
                &Round {
                    accepted: prop.moves.len(),
                    rejected: 0,
                    wns_ps: g.setup_wns_ps,
                    tns_ps: g.setup_tns_ps,
                    violators: g.violating,
                    area_added_um2: out.area_delta_um2,
                    moves: &by_kind,
                },
            );
        } else {
            let undo = ctx.env.live.phase("undo");
            undo_round(ctx, &mut hs, at)?;
            *commits -= 1;
            drop(undo);
            out.undone_rounds += 1;
            let (code, why) = if harm.endpoints > 0 {
                ro.hold_endpoints = harm.endpoints;
                ro.hold_worst_ps = harm.worst_ps;
                (
                    ROUND_HOLD_ENDPOINTS,
                    format!(
                        "{} hold endpoints are below zero and below their slack at the start \
                         of the command, the worst at {:?} ps",
                        harm.endpoints, harm.worst_ps
                    ),
                )
            } else {
                (
                    BATCH_UNDONE,
                    format!(
                        "setup worst slack {:?} -> {:?} ps, total {} -> {} ps",
                        f0.out().setup_wns_ps,
                        f1.out().setup_wns_ps,
                        f0.out().setup_tns_ps,
                        f1.out().setup_tns_ps
                    ),
                )
            };
            if halving.judged == 1 || phase == Phase::Wns {
                ctx.env.emit(Diagnostic::new(
                    code,
                    format!(
                        "round {round} of the {} phase with {} moves was undone: {why}",
                        phase.name(),
                        prop.moves.len()
                    ),
                ));
            }
            out.rounds.push(ro);
            let g = f0.out();
            rows.row(
                &ctx.env.live,
                round,
                &Round {
                    accepted: 0,
                    rejected: prop.moves.len(),
                    wns_ps: g.setup_wns_ps,
                    tns_ps: g.setup_tns_ps,
                    violators: g.violating,
                    area_added_um2: out.area_delta_um2,
                    moves: &[0, 0],
                },
            );
        }
        if phase == Phase::Wns {
            if let Some(l) = wns_left.as_mut() {
                *l = l.saturating_sub(1);
            }
            if improved {
                best = Some(Best {
                    fp: f1,
                    ep: ep1,
                    kept_len: kept.len(),
                });
                nonimp = 0;
            } else {
                nonimp += 1;
                if nonimp >= patience {
                    // The endpoint is given up: the best state of it comes back.
                    given_up[0] += 1;
                    if let Some(t) = target.take() {
                        closed.insert(t);
                        ctx.env.emit(Diagnostic::new(
                            ENDPOINT_GIVEN_UP,
                            format!(
                                "endpoint {t} was given up: {patience} passes in a row did not \
                                 improve it; slack {ep1:.1} ps"
                            ),
                        ));
                    }
                    let to = best.as_ref().map_or(kept.len(), |b| b.kept_len);
                    if kept.len() > to {
                        let t = put_back_to(ctx, &mut hs, commits, base, &mut kept, &mut out, to)?;
                        (origin, changed, dirs) = (t.origin, t.changed, t.dirs);
                    }
                }
            }
        } else {
            batch_kept |= keep;
            if keep {
                if f1.tns > f0.tns {
                    stale = 0;
                } else {
                    stale += 1;
                    if stale >= total_patience {
                        ctx.env.emit(Diagnostic::new(
                            TOTAL_PATIENCE,
                            format!(
                                "the {} phase kept {total_patience} batches in a row without a \
                                 gain in its figure",
                                phase.name()
                            ),
                        ));
                        out.stop = Stop::Patience;
                        stop_code = "stalled";
                        drop(live);
                        break;
                    }
                }
            }
            if halving.chunks.is_empty() && !batch_kept {
                // The whole batch and its parts made nothing better: the same batch would come
                // again.
                out.stop = Stop::NoGain;
                stop_code = "undone";
                drop(live);
                break;
            }
        }
        drop(live);
    }
    // The worst-slack phase puts the best state of its endpoint back before it ends.
    if phase == Phase::Wns
        && let Some(b) = best.take()
        && kept.len() > b.kept_len
    {
        let t = put_back_to(ctx, &mut hs, commits, base, &mut kept, &mut out, b.kept_len)?;
        (origin, changed) = (t.origin, t.changed);
        out.end = b.fp.out();
    }
    if pass_limit {
        ctx.env.emit(Diagnostic::new(
            PASS_LIMIT,
            format!(
                "the timing repair stopped at `opt.repair_timing.passes` = {passes}; left: \
                 worst slack {} ps, total {} ps, {} endpoints below the margin",
                out.end.setup_wns_ps.unwrap_or(f64::NAN),
                out.end.setup_tns_ps,
                out.end.violating
            ),
        ));
    }
    let end = ctx.db.snapshot();
    hs.emit_blocked(ctx, "opt.repair_timing", &end.design);
    let Some(start) = start else {
        // No baseline row was sent, so there is no loop to stop.
        return Ok(out);
    };
    if p.legalize_changed && !changed.is_empty() {
        let _p = ctx.env.live.phase("legalize");
        let k = kept.len();
        let mut run = PlaceRun {
            kept: &kept,
            origin: &origin,
            cfg: &cfg,
            margin: inp.margin,
            bound_um: rk.max_move_um,
            round,
            start,
            hold0: &hold0,
            ripple,
            cur: k,
            base,
            tried: 0,
            good: None,
            rejected: None,
        };
        // All the kept rounds first; when that does harm, the largest prefix of them whose
        // placement does none.
        let mut stays = k;
        let mut ok = run.judge(ctx, &mut hs, &mut timers, commits, k)?;
        if !ok {
            let found = bisect_prefix(k, |n| run.judge(ctx, &mut hs, &mut timers, commits, n))?;
            stays = if found.settled { found.kept } else { 0 };
            ok = stays > 0;
        }
        let tried = run.tried;
        let (good, rejected) = (run.good.take(), run.rejected.take());
        out.placements_tried = tried;
        out.placement_kept_rounds = Some(stays as u64);
        // The endpoints that decided: those of the smallest prefix that did harm.
        if let Some(r) = rejected.as_ref().filter(|r| r.hold.endpoints > 0) {
            out.placement_hold_endpoints = r.hold.endpoints;
            out.placement_hold_worst_ps = r.hold.worst_ps;
        }
        let (shown, rejected) = if ok {
            (good, rejected)
        } else {
            (rejected, None)
        };
        let Some(j) = shown else {
            return Err(Diagnostic::new(
                sc_timing::codes::INVARIANT,
                "the placement of the changed cells was not judged",
            ));
        };
        out.reverted = j.fin.reverted;
        out.placed_first = Some(j.fin.first.clone());
        out.legalized = Some(j.fin.last.clone());
        out.after_placement = Some(j.figures.out());
        out.end = j.figures.out();
        if ok {
            if stays < k {
                // The rounds after the prefix are taken back, newest first, by the search; their
                // rows say so.
                for kr in &kept[stays..] {
                    out.rounds[kr.row].kept = false;
                    out.rounds[kr.row].dropped_by_placement = true;
                }
                out.kept_rounds = stays as u64;
                out.undone_rounds += (k - stays) as u64;
                let why = rejected.as_ref().map_or_else(String::new, |r| {
                    format!(
                        "; the next round made {}, {} hold endpoints below zero and below \
                         their slack at the start, the worst at {:?} ps",
                        if r.setup_worse {
                            "a setup figure worse"
                        } else {
                            "no setup figure worse"
                        },
                        r.hold.endpoints,
                        r.hold.worst_ps
                    )
                });
                ctx.env.emit(Diagnostic::new(
                    PLACEMENT_PREFIX,
                    format!(
                        "the placement of the changed cells of all {k} kept rounds was worse \
                         than the start of the command; the first {stays} rounds stay after \
                         {tried} placements{why}"
                    ),
                ));
            }
            let mut tally = prefix_tally(&kept[..stays]);
            for inst in &j.fin.reverted_from {
                tally.remove(inst);
            }
            out.upsized = tally.values().map(|t| t.0).sum();
            out.downsized = tally.values().map(|t| t.1).sum();
            out.area_delta_um2 = tally.values().map(|t| t.2).sum();
            // The loss of the placement (and of the reverts) against the end of the rounds.
            let rounds_end = if stays == 0 {
                start
            } else {
                kept[stays - 1].after
            };
            let f = j.figures;
            out.after_rounds = Some(rounds_end.out());
            if let (Some(a), Some(b)) = (rounds_end.wns, f.wns) {
                let (lw, lt) = (
                    TNS_SCALE.to_f64(a) - TNS_SCALE.to_f64(b),
                    TNS_SCALE.to_f64(rounds_end.tns) - TNS_SCALE.to_f64(f.tns),
                );
                out.placement_loss_wns_ps = Some(lw);
                out.placement_loss_tns_ps = lt;
            }
            if out.placement_loss_tns_ps > 0.0 || out.placement_loss_wns_ps.is_some_and(|w| w > 0.0)
            {
                ctx.env.emit(Diagnostic::new(
                    PLACEMENT_COST,
                    format!(
                        "the placement of the changed cells{} cost {:.1} ps of worst slack and \
                         {:.1} ps of total slack against the end of the rounds ({:?} ps and {} \
                         ps to {:?} ps and {} ps); the commits stay, the figures are no worse \
                         than at the start ({:?} ps and {} ps)",
                        if out.reverted > 0 {
                            " and the resizes taken back"
                        } else {
                            ""
                        },
                        out.placement_loss_wns_ps.unwrap_or(0.0),
                        out.placement_loss_tns_ps,
                        rounds_end.out().setup_wns_ps,
                        rounds_end.out().setup_tns_ps,
                        f.out().setup_wns_ps,
                        f.out().setup_tns_ps,
                        start.out().setup_wns_ps,
                        start.out().setup_tns_ps
                    ),
                ));
            }
        } else {
            // No prefix of the rounds survives the placement: take all commits back.
            let f = j.figures;
            let (code, what, now, then) = if j.setup_worse {
                (
                    PLACEMENT_LOST,
                    "setup worst slack",
                    (f.out().setup_wns_ps, f.out().setup_tns_ps),
                    (start.out().setup_wns_ps, start.out().setup_tns_ps),
                )
            } else {
                (
                    PLACEMENT_HOLD_ENDPOINTS,
                    "hold worst slack (the endpoints judged are named below)",
                    (f.out().hold_wns_ps, f.out().hold_tns_ps),
                    (start.out().hold_wns_ps, start.out().hold_tns_ps),
                )
            };
            ctx.env.emit(Diagnostic::new(
                code,
                format!(
                    "after the placement of the changed cells of the first round the {what} is \
                     {:?} ps and the total {} ps, against {:?} ps and {} ps at the start of the \
                     command{}: no prefix of the {k} kept rounds survives the placement ({} \
                     placements), all commits are taken back",
                    now.0,
                    now.1,
                    then.0,
                    then.1,
                    if j.hold.endpoints > 0 && !j.setup_worse {
                        format!(
                            "; {} hold endpoints are below zero and below their slack at the \
                             start, the worst at {:?} ps",
                            j.hold.endpoints, j.hold.worst_ps
                        )
                    } else {
                        String::new()
                    },
                    tried
                ),
            ));
            roll_to(ctx, &mut hs, commits, 0)?;
            out.undone = true;
            out.end = start.out();
            // The design is as it was: nothing was resized and no area was added.
            out.upsized = 0;
            out.downsized = 0;
            out.area_delta_um2 = 0.0;
        }
    }
    let g = out.end;
    rows.finish(
        &ctx.env.live,
        stop_code,
        &Round {
            accepted: 0,
            rejected: 0,
            wns_ps: g.setup_wns_ps,
            tns_ps: g.setup_tns_ps,
            violators: g.violating,
            area_added_um2: out.area_delta_um2,
            moves: &[],
        },
    );
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    {
        let ev = &mut ctx.env.events;
        ev.metric(
            None,
            "opt.repair_timing.rounds_kept",
            out.kept_rounds as f64,
        );
        ev.metric(
            None,
            "opt.repair_timing.rounds_undone",
            out.undone_rounds as f64,
        );
        ev.metric(
            None,
            "opt.repair_timing.placements",
            out.placements_tried as f64,
        );
        ev.metric(None, "opt.repair_timing.upsized", out.upsized as f64);
        ev.metric(None, "opt.repair_timing.downsized", out.downsized as f64);
        ev.metric(None, "opt.repair_timing.area_delta_um2", out.area_delta_um2);
        if let Some(w) = out.start.setup_wns_ps {
            ev.metric(None, "opt.repair_timing.start.wns_ps", w);
        }
        ev.metric(
            None,
            "opt.repair_timing.start.tns_ps",
            out.start.setup_tns_ps,
        );
        if let Some(w) = out.end.setup_wns_ps {
            ev.metric(None, "opt.repair_timing.end.wns_ps", w);
        }
        ev.metric(None, "opt.repair_timing.end.tns_ps", out.end.setup_tns_ps);
    }
    Ok(out)
}

fn count(ctx: &mut Ctx, round: u32, name: &str, v: u64) {
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    ctx.env
        .events
        .metric(Some(round), &format!("opt.repair_timing.{name}"), v as f64);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fp(wns: i64, tns: i64, hw: i64, ht: i64) -> Fp {
        Fp {
            wns: Some(wns),
            tns,
            violating: 1,
            hold_wns: Some(hw),
            hold_tns: ht,
        }
    }

    #[test]
    fn slack_bins_put_an_edge_in_the_bin_above() {
        let at = |v: &[f64], timed: usize| {
            let s: Vec<(usize, f64)> = v.iter().map(|&x| (0, x)).collect();
            slack_bins(&s, timed)
        };
        assert_eq!(at(&[-500.0, -200.1], 2), [2.0, 0.0, 0.0, 0.0, 0.0]);
        assert_eq!(at(&[-200.0, -100.1], 2), [0.0, 2.0, 0.0, 0.0, 0.0]);
        assert_eq!(at(&[-100.0, -0.1], 2), [0.0, 0.0, 2.0, 0.0, 0.0]);
        assert_eq!(at(&[0.0, 99.9], 2), [0.0, 0.0, 0.0, 2.0, 0.0]);
        // The endpoints of 100 ps and more are the timed ones that are not below.
        assert_eq!(at(&[-1.0], 5), [0.0, 0.0, 1.0, 0.0, 4.0]);
    }

    #[test]
    fn the_total_phase_orders_by_the_total_then_the_worst_slack() {
        let old = fp(-5, -10, 3, 0);
        assert!(!total_better(&old, &old));
        // A better worst slack with a worse total is no gain.
        assert!(!total_better(&fp(-4, -12, 3, 0), &old));
        // The same worst slack with a better total, and a worse worst slack with a better total.
        assert!(total_better(&fp(-5, -9, 3, 0), &old));
        assert!(total_better(&fp(-6, -1, 3, 0), &old));
        // The same total, a better worst slack.
        assert!(total_better(&fp(-4, -10, 3, 0), &old));
    }

    /// A batch that gains total slack but lowers the worst slack is not kept: the mutation that
    /// drops the worst-slack condition of `total_keeps` makes the second assertion fail.
    #[test]
    fn the_total_phase_never_lowers_the_worst_slack() {
        let old = fp(-5, -10, 3, 0);
        // A better total with the worst slack kept or better: kept.
        assert!(total_keeps(&fp(-5, -9, 3, 0), &old, 0));
        assert!(total_keeps(&fp(-4, -9, 3, 0), &old, 0));
        // A better total with a lower worst slack: not kept.
        assert!(!total_keeps(&fp(-6, -1, 3, 0), &old, 0));
        // A worse total with a better worst slack, and a harmed hold endpoint: not kept.
        assert!(!total_keeps(&fp(-4, -12, 3, 0), &old, 0));
        assert!(!total_keeps(&fp(-5, -9, 3, 0), &old, 1));
    }

    #[test]
    fn a_switch_of_the_target_puts_the_best_state_back_when_the_worst_slack_fell() {
        // Three passes are kept after the best state (2 kept at its time) and the worst slack is
        // lower than at the best state.
        assert!(switch_puts_back(Some(-120), Some(-100), 3, 2));
        // As good, or better: nothing goes back.
        assert!(!switch_puts_back(Some(-100), Some(-100), 3, 2));
        assert!(!switch_puts_back(Some(-90), Some(-100), 3, 2));
        // No pass was kept after the best state: nothing to put back.
        assert!(!switch_puts_back(Some(-120), Some(-100), 2, 2));
    }

    /// Runs the halving loop on `n` moves of which `bad` fail whenever they are in the part
    /// judged; `count_kept` is false for the mutation that counts only the failed judgements.
    fn judgements(n: usize, bad: &[usize], count_kept: bool) -> (u32, u32) {
        let mut h: Halving<usize> = Halving::default();
        h.start(n);
        let mut part: Option<Vec<usize>> = Some((0..n).collect());
        let mut made = 0;
        while let Some(c) = part.take().or_else(|| h.next()) {
            let kept = !c.iter().any(|m| bad.contains(m));
            let before = h.judged;
            h.record(&c, kept, true);
            if kept && !count_kept {
                h.judged = before;
            }
            made += 1;
        }
        (made, max_judged(n))
    }

    #[test]
    fn the_loop_takes_at_most_the_bound_of_judgements_and_counts_every_one() {
        for n in [1_usize, 2, 3, 4, 8, 13] {
            for bad in [
                vec![],
                vec![0],
                vec![1, 3],
                vec![0, 1, 2, 3],
                (0..n).collect(),
            ] {
                let (made, cap) = judgements(n, &bad, true);
                assert!(
                    made <= cap,
                    "n {n} bad {bad:?}: {made} judgements, bound {cap}"
                );
            }
        }
        // One bad move among 4 is found within the bound, and the two bad moves of 1 and 3 stop
        // at it; counting only the failed judgements goes past it.
        assert_eq!(judgements(4, &[1, 3], true), (5, 5));
        assert!(judgements(4, &[1, 3], false).0 > 5);
    }

    #[test]
    fn the_judgements_of_a_batch_follow_the_halving_bound() {
        // One bad move among n is found in two judgements per level of the halving, plus the
        // whole batch.
        assert_eq!(max_judged(1), 1);
        assert_eq!(max_judged(2), 3);
        assert_eq!(max_judged(3), 5);
        assert_eq!(max_judged(4), 5);
        assert_eq!(max_judged(1000), 21);
        assert_eq!(max_judged(0), 1);
    }

    #[test]
    fn the_placement_is_judged_against_the_start_on_setup_and_hold() {
        let start = fp(-5, -10, 3, -4);
        let none = HoldHarm::default();
        let one = HoldHarm {
            endpoints: 1,
            worst_ps: Some(-1.0),
        };
        // As good as the start, and better: kept.
        assert!(!placement_worse(&start, &start, &none));
        assert!(!placement_worse(&fp(-4, -9, 3, -4), &start, &none));
        // Each figure alone.
        assert!(placement_worse(&fp(-6, -9, 3, -4), &start, &none));
        assert!(placement_worse(&fp(-4, -11, 3, -4), &start, &none));
        assert!(placement_worse(&start, &start, &one));
    }

    #[test]
    fn hold_judges_endpoints_that_got_worse_below_zero() {
        // Endpoint 0 violates at the start; 1 had slack, 2 was not timed (neither is listed).
        let base = hold_base(&[(3, -1.0), (0, -5.0)]);
        assert_eq!(base, vec![(0, -5.0), (3, -1.0)]);
        // Nothing changed, or better: no harm, whatever the violation at the start.
        assert_eq!(
            hold_harm(&base, &[(0, -5.0), (3, -1.0)], 0.0),
            HoldHarm::default()
        );
        assert_eq!(hold_harm(&base, &[(0, -2.0)], 0.0), HoldHarm::default());
        assert_eq!(hold_harm(&base, &[], 0.0), HoldHarm::default());
        // A new violation (1, 2, 4), a worse violation (0): harm, worst first.
        let h = hold_harm(&base, &[(0, -5.5), (1, -0.5), (2, -1.0), (4, -0.2)], 0.0);
        assert_eq!(h.endpoints, 4);
        assert_eq!(h.worst_ps, Some(-5.5));
        // The smallest step is harm: no tolerance.
        let step = -5.0 - f64::EPSILON * 8.0;
        assert_eq!(hold_harm(&base, &[(0, step)], 0.0).endpoints, 1);
        // A violation that is not worse than at the start is no harm, in any order of the list.
        assert_eq!(
            hold_harm(&base, &[(3, -1.0), (0, -5.0)], 0.0),
            HoldHarm::default()
        );
    }

    /// The prefixes `bisect_prefix` judges for `k` rounds when the largest prefix with no harm is
    /// `good`, and its result.
    fn search(k: usize, good: usize) -> (Vec<usize>, Prefix) {
        let mut calls = Vec::new();
        let r = bisect_prefix::<()>(k, |n| {
            calls.push(n);
            Ok(n <= good)
        })
        .unwrap();
        (calls, r)
    }

    #[test]
    fn the_bisection_finds_the_largest_prefix_without_harm() {
        for k in 1..=40_usize {
            let bound = u64::from((k - 1).bit_width()) + 1;
            for good in 0..k {
                let (calls, r) = search(k, good);
                assert_eq!(r.kept, good, "k {k} good {good}: {calls:?}");
                assert!(r.settled);
                assert_eq!(r.tried, calls.len() as u64);
                assert!(r.tried <= bound, "k {k} good {good}: {calls:?}");
                // The state ends on the prefix that stays: the last judgement is of it.
                if good > 0 {
                    assert_eq!(*calls.last().unwrap(), good, "k {k} good {good}: {calls:?}");
                }
                // No prefix is judged twice in a row and none beyond the known bad one.
                assert!(calls.iter().all(|&n| n >= 1 && n < k), "{calls:?}");
            }
        }
    }

    #[test]
    fn the_newest_half_goes_first_and_the_halves_between_come_back() {
        // Eight rounds, the first five are fine: 4 is judged first (the newest half is taken back),
        // fine, then 6 (four rounds are put back and two taken) is not, then 5 is.
        let (calls, r) = search(8, 5);
        assert_eq!(calls, vec![4, 6, 5]);
        assert_eq!((r.kept, r.tried), (5, 3));
        // Three rounds, the last one does the harm: 1 is judged first, then 2.
        let (calls, r) = search(3, 2);
        assert_eq!(calls, vec![1, 2]);
        assert_eq!((r.kept, r.tried), (2, 2));
        // No prefix survives: the last judgement is of the one round, and nothing is replayed.
        let (calls, r) = search(5, 0);
        assert_eq!(calls, vec![2, 1]);
        assert_eq!((r.kept, r.tried), (0, 2));
        // One kept round that does harm is not judged again.
        let (calls, r) = search(1, 0);
        assert_eq!(calls, Vec::<usize>::new());
        assert_eq!((r.kept, r.tried), (0, 0));
    }

    #[test]
    fn a_stage_owns_its_claims_and_read_conflicts_drop_in_key_order() {
        let p = |own: &[u32], reads: &[u32]| Prop {
            cand: Candidate {
                stage: 0,
                mv: Move::Resize {
                    inst: InstId::new(0),
                    from: sc_core::id::LibCellId::new(0),
                    to: sc_core::id::LibCellId::new(1),
                    dir: Dir::Up,
                },
                gain_fs: 1,
                area_fp: 0,
                score: 1,
                claims: sc_opt::setup::Claims {
                    inst: InstId::new(0),
                    write_nets: Vec::new(),
                    read_nets: Vec::new(),
                },
                fanin: Vec::new(),
            },
            excl: own.to_vec(),
            own: own.to_vec(),
            reads: reads.to_vec(),
            split: None,
            swap: None,
        };
        // The second reads a net the first owns; the third owns a net the first reads.
        let won = vec![p(&[1], &[7]), p(&[2], &[1]), p(&[7], &[]), p(&[3], &[7])];
        let kept = drop_read_conflicts(won);
        let owns: Vec<Vec<u32>> = kept.iter().map(|x| x.own.clone()).collect();
        assert_eq!(owns, [vec![1], vec![3]]);
    }

    #[test]
    fn resizes_that_share_an_input_net_stay_within_its_limits_together() {
        use sc_opt::setup::{FanLoad, Shares};
        // The counterexample of a summed maximum: a capacitance limit of 10 fF at the share 1, a
        // load of 2 fF, a slew share of 0.75 + 0.0125 C, and resizes of +3.5 fF each. Alone
        // each ends at 5.5 fF (cap 0.55, slew 0.81875); the maximum rises by 0.04375 each, so
        // three seem to fit, but the load is 12.5 fF.
        let shares = |c: f64| Shares {
            cap: c / 10.0,
            slew: 0.75 + 0.0125 * c,
        };
        let p = |own: u32, driver: u32| Prop {
            cand: Candidate {
                stage: 0,
                mv: Move::Resize {
                    inst: InstId::new(own),
                    from: sc_core::id::LibCellId::new(0),
                    to: sc_core::id::LibCellId::new(1),
                    dir: Dir::Up,
                },
                gain_fs: 1,
                area_fp: 0,
                score: 1,
                claims: sc_opt::setup::Claims {
                    inst: InstId::new(own),
                    write_nets: Vec::new(),
                    read_nets: Vec::new(),
                },
                fanin: vec![FanLoad {
                    driver,
                    before: shares(2.0),
                    after: shares(5.5),
                }],
            },
            excl: vec![own],
            own: vec![own],
            // The moves of driver 9 read net 100, the move of driver 8 net 101.
            reads: vec![if driver == 9 { 100 } else { 101 }],
            split: None,
            swap: None,
        };
        let won = vec![p(1, 9), p(2, 9), p(3, 9), p(4, 8)];
        let kept = drop_read_conflicts(won);
        let owns: Vec<Vec<u32>> = kept.iter().map(|x| x.own.clone()).collect();
        // 2 + 3.5 + 3.5 = 9 fF fits, a third makes 12.5 fF; driver 8 is its own net.
        assert_eq!(owns, [vec![1], vec![2], vec![4]]);
    }

    #[test]
    fn the_slew_share_alone_can_refuse_a_resize() {
        use sc_opt::setup::{FanLoad, Shares};
        let p = |own: u32| Prop {
            cand: Candidate {
                stage: 0,
                mv: Move::Resize {
                    inst: InstId::new(own),
                    from: sc_core::id::LibCellId::new(0),
                    to: sc_core::id::LibCellId::new(1),
                    dir: Dir::Up,
                },
                gain_fs: 1,
                area_fp: 0,
                score: 1,
                claims: sc_opt::setup::Claims {
                    inst: InstId::new(own),
                    write_nets: Vec::new(),
                    read_nets: Vec::new(),
                },
                fanin: vec![FanLoad {
                    driver: 9,
                    before: Shares {
                        cap: 0.1,
                        slew: 0.5,
                    },
                    after: Shares {
                        cap: 0.2,
                        slew: 0.75,
                    },
                }],
            },
            excl: vec![own],
            own: vec![own],
            reads: vec![100],
            split: None,
            swap: None,
        };
        let kept = drop_read_conflicts(vec![p(1), p(2), p(3)]);
        let owns: Vec<Vec<u32>> = kept.iter().map(|x| x.own.clone()).collect();
        // The slew share 0.5 + 0.25 + 0.25 = 1.0 fits, a third makes 1.25.
        assert_eq!(owns, [vec![1], vec![2]]);
    }
}
