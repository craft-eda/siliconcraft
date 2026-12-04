//! `opt.repair_timing`: setup repair on the committed placement by the rounds of the optimisation
//! engine (`sc_opt::engine`, page "Optimisation engine"), and hold repair by delay buffers.
//!
//! The setup mode builds the pass `optimize` with the phase of the placed worst slack (resize, pin
//! swap, split), runs it on the netlist of the command and reports its rounds. A round reads the
//! endpoints of the critical range (below `opt.repair_timing.setup_margin`, the target and the
//! range), proposes a move at every stage of their worst paths in parallel, makes the moves that
//! do not conflict in one transaction, places the changed cells with `legalize_changed`, syncs the
//! timer once and judges the state by one cost against the best mark of the journal; the step
//! ends on its best state. The serial parts and the memory bound are on the engine page.
//!
//! The hold mode is the rounds of `hold.rs`: one delay buffer per violating endpoint, kept when
//! the hold figures improve and no endpoint ends below zero and below its slack at the start.
//!
//! Output is identical at any thread count: paths, stages and proposals are made into slots in
//! input order and everything after is serial and keyed.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_api::live::Live;
use sc_api::progress::Kind;
use sc_buffer::Sizes;
use sc_core::id::{InstId, LibCellId};
use sc_db::{DesignPlacement, InstOrigin, MasterRef, PlaceStatus, Snapshot};
use sc_kernel::Ctx;
use sc_opt::area::design_area;
use sc_opt::codes::{RESIZES_REVERTED, TIMING_UNDO};
use sc_opt::engine::{
    ApplyCx, Edit, Optimize, Outcome, Stop as EngineStop, Verdict, apply, fig_of,
};
use sc_opt::{
    HierDelta, Names, OptBufferKnobs, OptKnobs, OptRepairTimingKnobs, ResizePlan, usable_buffers,
};
use sc_pass::{NoCheck, run_pass};
use sc_synth::DontUse;
use sc_timing::SlackFigures;
use sc_timing::path::TNS_SCALE;
use sc_timing::stage::StageWire;
use sc_timing::types::El;
use sc_timing::{HfnKnobs, TimingKnobs, TimingReady, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

mod hold;

pub(crate) use hold::HoldOut;

use super::buffer::undo_commits;
use super::place_changed::{ChangedPlaced, emit_moves, place_cells, require_legal, stats};
use sc_kernel::fail;
use sc_opt::HierState;
use sc_opt::engine::read::site_area;
use sc_opt::pass_placer::{Moved, manhattan};
use sc_timing::Rules;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(RepairTimingCmd));
}

/// The parameters of `opt.repair_timing`. The knobs `opt`, `opt.buffer`, `opt.repair_timing`
/// and `timing` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RepairTimingParams {
    /// Place the cells each pass resized before the pass is judged. The setup mode puts them on
    /// the nearest free sites with the window scope (the cells around them may move to make
    /// room, the repeaters and gates of a live clock tree are held; `OPT0119` once when the
    /// design is not legal at the start, and then no other cell moves), in a second commit of the
    /// pass, and the timer judges the pass on that placement, so a pass is kept or undone with
    /// its placement. After the last
    /// round the whole placement is checked once (`OPT0117`). The hold mode places its buffers and
    /// sized cells at the end of its rounds instead (`OPT0053`, `OPT0057`, `OPT0065`, `OPT0066`).
    /// Not given or false: resized cells stay where they are, for a later `place.legalize`.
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
    /// `OPT0067`. The setup mode has no round limit.
    #[serde(default)]
    pub max_rounds: Option<u32>,
}

/// What `opt.repair_timing` repairs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Mode {
    /// Setup violations, by resizing.
    #[default]
    Setup,
    /// Hold violations, by delay buffers.
    Hold,
}

/// The setup and hold figures of the design.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, JsonSchema)]
pub(crate) struct Figures {
    /// The worst setup slack in ps, `null` without a timed endpoint.
    pub setup_wns_ps: Option<f64>,
    /// The total negative setup slack in ps (below slack 0, as `timing.report`).
    pub setup_tns_ps: f64,
    /// The setup endpoints with a negative slack.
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

/// What one round did.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct RoundOut {
    /// The phase: `wns` for the worst-slack phase of the engine, `hold` for the hold mode.
    pub phase: String,
    /// The endpoints the round worked on.
    pub endpoints: u64,
    /// The stages read (a stage on several paths once).
    pub stages: u64,
    /// The stages with a candidate.
    pub candidates: u64,
    /// The moves committed.
    pub moves: u64,
    /// The move made, in the setup mode: `size_up`, `swap_pins` or `split_load`.
    #[serde(rename = "move", skip_serializing_if = "Option::is_none")]
    pub mv: Option<String>,
    /// What the pass did: `better` (a checkpoint), `worse` (the edit stays while at most 50
    /// passes in a row are not better), `restored` (a last-gasp pass taken back) or `no_move`.
    pub verdict: String,
    /// Whether the verdict of the round was `keep`.
    pub kept: bool,
    /// The figures at the start of the round.
    pub before: Figures,
    /// The figures after the moves (before an undo).
    pub after: Figures,
    /// What undid the round, in the hold mode; absent in the setup mode.
    #[serde(flatten)]
    pub hold: Option<HoldRoundOut>,
}

/// What undid a round of the hold mode.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub(crate) struct HoldRoundOut {
    /// The hold endpoints that made the round be undone (0 when it was kept or undone for
    /// setup): their slack is below zero and below their slack at the start of the command.
    pub hold_endpoints: u64,
    /// The lowest hold slack of those endpoints in ps.
    pub hold_worst_ps: Option<f64>,
    /// The setup endpoints that made the round be undone (0 otherwise): their slack is below
    /// zero and below their slack at the start of the command.
    pub setup_endpoints: u64,
    /// The lowest setup slack of those endpoints in ps.
    pub setup_worst_ps: Option<f64>,
    /// Whether the round was kept by its own figures but taken back because the placement of
    /// the changed cells harmed the design with it (`OPT0066`).
    pub dropped_by_placement: bool,
}

/// The stop code of the progress rows for the stop of the engine.
fn stop_code(stop: EngineStop) -> &'static str {
    match stop {
        EngineStop::Clean => "met",
        EngineStop::FixRate => "fix_rate",
        EngineStop::Done => "no_move",
    }
}

/// Why the command stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stop {
    /// No endpoint is below the margin.
    Clean,
    /// No family has a move at any stage of the critical range (setup), or the hold repair
    /// found no move or no gain.
    NoGain,
    /// The fix rate of the total negative slack stayed below its threshold at two checks in a
    /// row.
    FixRate,
    /// The round limit of the hold mode.
    RoundLimit,
}

/// The stages left out of the candidates.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub(crate) struct LeftOut {
    /// Stages on the clock network or on ideal or constant nets.
    pub clock: u64,
    /// Stages driven by a fixed cell.
    pub fixed: u64,
    /// Stages the timer could not describe.
    pub shape: u64,
    /// Buffer plans refused because they need a new port.
    pub punch: u64,
}

/// The output of `opt.repair_timing`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct RepairTimingOut {
    /// The figures at the start.
    pub start: Figures,
    /// The figures at the end (after the placement of the changed cells, if asked for).
    pub end: Figures,
    /// With `legalize_changed`, the figures after the placement of the changed cells: in the
    /// setup mode the end (each pass is judged after its placement), in the hold mode after the
    /// placement at the end of the rounds. `null` without it.
    pub after_placement: Option<Figures>,
    /// The rounds.
    pub rounds: Vec<RoundOut>,
    /// The rounds with the verdict `keep`.
    pub kept_rounds: u64,
    /// The rounds with the verdict `back`.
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
    /// The hold mode: whether the commits were taken back after the placement of the changed
    /// cells. Always false in the setup mode.
    pub undone: bool,
    /// The placement of the changed cells, measured from their places before their first move
    /// (setup mode: over the kept passes; hold mode: a cell taken back counts with 0).
    pub legalized: Option<ChangedPlaced>,
    /// The hold mode: the first placement of the changed cells, before any resize was taken
    /// back. `null` in the setup mode.
    pub placed_first: Option<ChangedPlaced>,
    /// The hold mode: the figures after the last kept round, before the placement of the
    /// changed cells. `null` in the setup mode, which has no placement after its rounds.
    pub after_rounds: Option<Figures>,
    /// The hold mode: the worst setup slack the placement (and the reverts) lost against the end
    /// of the rounds in ps; negative when it gained. `null` in the setup mode.
    pub placement_loss_wns_ps: Option<f64>,
    /// The hold mode: the total setup slack lost the same way in ps; 0 in the setup mode.
    pub placement_loss_tns_ps: f64,
    /// The hold mode: the hold endpoints that made the placement take back all commits (0 when
    /// it did not): slack below zero and below the slack at the start.
    pub placement_hold_endpoints: u64,
    /// The lowest hold slack of those endpoints in ps.
    pub placement_hold_worst_ps: Option<f64>,
    /// The kept rounds that stay with their placement: in the setup mode all of them, in the
    /// hold mode all of them or the largest prefix whose placement does no harm (`OPT0066`); 0
    /// when none does. `null` without `legalize_changed`.
    pub placement_kept_rounds: Option<u64>,
    /// The placements of the changed cells made: one per pass that resized a cell in the setup
    /// mode, the first one included in the hold mode.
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
                "run.self_check",
                "map",
                "timing",
                "wire",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "Setup repair on the committed placement with the rounds of the optimisation engine. It needs a placed, uniquified design and constraints. The timer reads the knobs `timing.*` and `wire.*` as they are set, so its worst slack is the one `timing.report` gives; `timing.wire = steiner` gives the stages their wire.\n\n\
            The search follows the legacy setup repair of the published resizer (`design/frontend-and-synthesis/timing-driven/engine`). The endpoints with a setup slack below `opt.repair_timing.setup_margin` (0 is no margin) are taken worst first. At each endpoint passes are made: the worst path of the endpoint, its drivers ranked by their load delay (the delay of the arc less its intrinsic delay, the largest first), and at each driver the moves in the order size up, pin swap, split load, until one is made. Size up takes the weakest cell of the same footprint that has both drive resistances no larger and a lower delay, when the nets in front of the inputs keep their capacitance limits. A pin swap takes the equivalent input pin with the fastest arc. A split of a net with more than 8 loads moves the half with the most slack behind the lowest-drive buffer at the driver, resized to the target slew. The edit passes the independent check of the edit (`OPT0004`, with `run.self_check` on), the changed cells are placed, and the timer is brought up to date once. A pass is better when the worst slack rose, or stayed and the slack of the endpoint rose; that is a checkpoint. A pass that is not better stays while at most 50 in a row are not better; then the design goes back to the last checkpoint and the endpoint is left (`OPT0125`). An endpoint with no move at any driver is left (`OPT0126`). The first endpoint follows the worst endpoint of the design. Every 100 passes the total negative slack is read, and after 1000 passes the phase stops when it improved by less than a threshold that doubles every 1000 passes, at two checks in a row (`OPT0127`). A last gasp then runs size up and pin swap, at most 10 passes per endpoint, and keeps a pass only when neither the worst slack nor the total negative slack fell. The result is the same at any thread count.

It never changes a cell of the clock network or a cell on a net of an ideal or constant network, a marked cell (`set_dont_touch`), a fixed cell or a port. With `legalize_changed` each round places the cells it changed before its judgement, on one placement model of the design that the rounds keep up to date: the cells go to the nearest free sites in a window, the cells around them may move to make room, the repeaters and gates of a live clock tree are held, and the placement is a second commit of the round, so the timer judges the round on it and a step that goes back takes both back; when the design is not legal at the start the note `OPT0119` says so once and the cells of each round are placed with no other cell moving, and a window that fails is placed that way too (`OPT0056`). After the last round the whole placement is checked once (`OPT0117`), and the note `OPT0044` and the output `legalized` give the moves of the kept rounds (`neighbours_moved` for the cells around them). The output has the figures at the start and the end and the rounds. A failed run leaves the design as it was.\n\n\
            With `mode = \"hold\"` the command repairs hold violations by minimum padding instead. Each round takes every endpoint with a hold slack below zero, worst first (target slack 0, no margin), walks its worst early path in parallel and gives it one move: a delay buffer in front of its sink pin, put at the midpoint of the driver and the sink, of the smallest delay that covers the deficit by the stage estimate (the buffer and delay cells of the library, `synth.dont_use` and the Liberty flag respected); when the pin is already driven by a buffer this command inserted, that buffer is sized to a slower cell; when no buffer meets the slew and capacitance limits (the output of the buffer and its sink within `opt.buffer.limit_share` of them, and the driver above it) the launch register is sized down. New buffers carry the mark `Hold`, which `opt.repair_design` and `opt.remove_buffers` leave alone. A round is kept only when the hold figures are strictly better, no hold endpoint is below zero and below its slack at the start of the command, and no setup endpoint is below zero and below its slack at the start (`OPT0061`; otherwise the round is undone and the rounds end, `OPT0062` for no gain, `OPT0068` for hold endpoints); `legalize_changed` places the new buffers and the sized cells at the end of the rounds with the window scope, and when that harms a hold or setup endpoint takes the newest half of the kept rounds back and places again, halving what is left, until the largest prefix of the kept rounds whose placement does no harm stays (`OPT0066`), or takes all back when none does (`OPT0065`); with `opt.repair_timing.max_move_um` above 0 a cell that moves farther gets its original cell back at its original place (`OPT0053`, `OPT0057`). At the end the buffers marked `Hold` whose hold slack is above their delay are taken out in one transaction under the same rule. The output has `hold` with the counts, the area added and the list of inserted buffers (name, cell, driver pin, sink pin), and the rows of the rounds carry the hold and setup endpoints that undid them. `max_rounds` (default `opt.repair_timing.hold_rounds`) bounds the rounds (`OPT0064`, `OPT0067`).",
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
        .with_analyses(&["timing"])
        .with_diagnostics(&[
            "OPT0090", "OPT0091",
            "APP1426",
            "OPT0003", "OPT0004", "OPT0044", "OPT0123", "OPT0125", "OPT0126", "OPT0127",
            "OPT0052", "OPT0053", "OPT0061", "OPT0062", "OPT0117", "OPT0119",
            "OPT0063", "OPT0064", "OPT0065", "OPT0066", "OPT0067", "OPT0068", "OPT0069", "OPT0070", "PLC0601", "PLC0602", "PLC0603", "PLC0604", "KRN0002",
            "KRN0003",
        ])
        .with_phases(&["repair"])
        .with_optional_phases(&[
            "build", "timing", "update", "paths", "stages", "rewrite", "resolve", "edit", "sync", "undo", "legalize",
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
        sc_timing::ctx::note_first_scenario(ctx, "opt.repair_timing");
        if p.mode == Mode::Setup && p.max_rounds.is_some() {
            return Err(Diagnostic::new(
                sc_opt::codes::MAX_ROUNDS_MODE,
                "`max_rounds` is given with `mode = \"setup\"`, which reads no round limit",
            ));
        }
        if p.mode == Mode::Setup {
            return setup(ctx, &p, "opt.repair_timing");
        }
        let mut commits = 0_u32;
        let mut an = sc_kernel::take(&mut ctx.env);
        let r = match hold::body(ctx, &mut an, &p, &mut commits) {
            Ok(o) => Ok(o),
            Err(e) => Err(undo_commits(ctx, commits, e)),
        };
        sc_kernel::put_back(&mut ctx.env, an, r)
    }
}

/// The figures of the engine as the figures of the command.
fn fp_of(f: SlackFigures) -> Fp {
    Fp {
        wns: f.wns,
        tns: f.tns,
        violating: f.violating,
        hold_wns: f.hold_wns,
        hold_tns: f.hold_tns,
    }
}

#[allow(
    clippy::too_many_lines,
    reason = "the options, the pass, the report and the output in order"
)]
/// `opt.repair_timing` in setup mode: the placed WNS phase of the engine (`sc_opt::engine`), on
/// the committed placement. The step is the pass `optimize` on the netlist of the command.
pub(crate) fn setup(
    ctx: &mut Ctx,
    p: &RepairTimingParams,
    label: &'static str,
) -> Result<RepairTimingOut, Diagnostic> {
    let ok = OptKnobs::from_values(&ctx.env.knobs)?;
    let bk = OptBufferKnobs::from_values(&ctx.env.knobs)?;
    let rk = OptRepairTimingKnobs::from_values(&ctx.env.knobs)?;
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
    let site = site_area(libs0, ": the area of a move is counted in sites")?;
    let split_ids = match usable_buffers(libs0, &ok.buffers, &dont_use) {
        Ok(ids) => ids,
        Err(diags) => return Err(fail(ctx, diags, "choosing the buffers")),
    };
    let fallback = (ok.max_fanout > 0).then(|| {
        #[allow(clippy::cast_precision_loss, reason = "a limit")]
        let v = ok.max_fanout as f64;
        v
    });
    #[allow(clippy::cast_possible_truncation, reason = "a margin in fs")]
    let margin_fs = (rk.setup_margin * 1000.0).round() as i64;
    // The buffers a removal may take: the clock network and the objects the constraints name
    // stay, as for `opt.remove_buffers` with every buffer.
    let remove_guard = {
        let all = crate::remove::candidates(
            &snap0,
            sc_opt::remove::Scope::All(&sc_opt::remove::Guard::default()),
        )?;
        crate::remove_guard::guard(ctx, &snap0, libs0, &all)?
    };
    let mut pass = Optimize {
        remove_guard,
        sizes: Sizes::new(libs0, |n| dont_use.matches(n)),
        site_um2: site,
        rules: Rules {
            fanout_fallback: fallback,
            margin: sc_timing::drc::LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
        },
        buffers: split_ids,
        legalize: p.legalize_changed,
        margin_fs,
        label,
        out: Outcome::default(),
    };
    let env = &mut ctx.env;
    sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
    let Outcome { report, changes } = std::mem::take(&mut pass.out);
    let (start, end) = (fp_of(report.start_fig), fp_of(report.end_fig));
    let count = |v: Verdict| report.rows.iter().filter(|r| r.verdict == v).count() as u64;
    let kept = |name: &str| {
        report
            .moves
            .iter()
            .find(|f| f.name == name)
            .map_or(0, |f| f.kept)
    };
    let mut out = RepairTimingOut {
        start: start.out(),
        end: end.out(),
        after_placement: None,
        rounds: Vec::new(),
        kept_rounds: count(Verdict::Better),
        undone_rounds: report.restores,
        upsized: changes.upsized,
        downsized: changes.downsized,
        split_loads: kept("split_load"),
        swapped_pins: kept("swap_pins"),
        area_delta_um2: changes.area_delta_um2,
        stop: match report.stop {
            EngineStop::Clean => Stop::Clean,
            EngineStop::FixRate => Stop::FixRate,
            EngineStop::Done => Stop::NoGain,
        },
        left_out: LeftOut {
            clock: report.left.clock,
            fixed: report.left.fixed,
            shape: report.left.shape,
            punch: report.left.punch,
        },
        undone: false,
        legalized: None,
        placed_first: None,
        after_rounds: None,
        placement_loss_wns_ps: None,
        placement_loss_tns_ps: 0.0,
        placement_hold_endpoints: 0,
        placement_hold_worst_ps: None,
        placement_kept_rounds: None,
        placements_tried: 0,
        hold: None,
    };
    let mut rows = Rows::new(
        sc_api::progress::timing_repair_iter(),
        u32::try_from(report.rows.len()).unwrap_or(u32::MAX),
    );
    rows.area0 = design_area(&ctx.db.snapshot())? - changes.area_delta_um2;
    let s0 = out.start;
    rows.bins = report.start_bins;
    rows.row(
        &ctx.env.live,
        0,
        &Round {
            accepted: 0,
            rejected: 0,
            wns_ps: s0.setup_wns_ps,
            tns_ps: s0.setup_tns_ps,
            violators: s0.violating,
            area_added_um2: 0.0,
            moves: &[0, 0],
        },
    );
    for (i, r) in report.rows.iter().enumerate() {
        let (b, a) = (
            fp_of(fig_of(&r.before)).out(),
            fp_of(fig_of(&r.after)).out(),
        );
        let n = u32::try_from(i).unwrap_or(u32::MAX).saturating_add(1);
        out.rounds.push(RoundOut {
            phase: match r.phase {
                sc_opt::engine::Phase::Legacy => "legacy",
                sc_opt::engine::Phase::LastGasp => "last_gasp",
                sc_opt::engine::Phase::CritVtSwap => "crit_vt_swap",
            }
            .to_owned(),
            endpoints: u64::from(r.endpoint),
            stages: u64::from(r.pass),
            candidates: u64::from(r.mv.is_some()),
            moves: u64::from(r.mv.is_some()),
            mv: r.mv.map(str::to_owned),
            verdict: match r.verdict {
                Verdict::Better => "better",
                Verdict::Worse => "worse",
                Verdict::Restored => "restored",
                Verdict::NoMove => "no_move",
            }
            .to_owned(),
            kept: r.verdict == Verdict::Better,
            before: b,
            after: a,
            hold: None,
        });
        rows.row(
            &ctx.env.live,
            n,
            &Round {
                accepted: usize::from(r.verdict == Verdict::Better),
                rejected: usize::from(matches!(r.verdict, Verdict::Worse | Verdict::Restored)),
                wns_ps: a.setup_wns_ps,
                tns_ps: a.setup_tns_ps,
                violators: a.violating,
                area_added_um2: fp_um2(r.area_fp, site),
                moves: &[r.up_down.0 as usize, r.up_down.1 as usize],
            },
        );
    }
    if let Some(dbu) = changes.dbu_per_um {
        out.after_placement = Some(out.end);
        out.placement_kept_rounds = Some(out.kept_rounds);
        out.placements_tried = report.rows.iter().filter(|r| r.mv.is_some()).count() as u64;
        let moves: BTreeMap<InstId, &Moved> = changes.moved.iter().map(|m| (m.inst, m)).collect();
        let touched: BTreeSet<InstId> = changes.changed.iter().copied().collect();
        let neighbours = moves.keys().filter(|i| !touched.contains(i)).count() as u64;
        let snap = ctx.db.snapshot();
        let cells: Vec<Moved> = changes
            .changed
            .iter()
            .map(|&i| {
                moves.get(&i).map_or_else(
                    || {
                        let at = sc_core::geom::Point {
                            x: *snap.design.insts.x.get(i.raw()),
                            y: *snap.design.insts.y.get(i.raw()),
                        };
                        let o = *snap.design.insts.orient.get(i.raw());
                        Moved {
                            inst: i,
                            name: snap
                                .design
                                .names
                                .get(snap.design.insts.name.get(i.raw()).raw())
                                .to_string(),
                            from: at,
                            from_orient: o,
                            to: at,
                            to_orient: o,
                        }
                    },
                    |m| (*m).clone(),
                )
            })
            .collect();
        let dists: Vec<i64> = cells.iter().map(Moved::dist).collect();
        emit_moves(ctx, &cells, dbu);
        let wire = changes.wire.unwrap_or(0.0);
        ctx.env.events.metric(None, "place.hpwl.dbu", wire);
        out.legalized = Some(stats(&dists, neighbours, wire));
    }
    let g = out.end;
    rows.finish(
        &ctx.env.live,
        stop_code(report.stop),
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
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    {
        let ev = &mut ctx.env.events;
        ev.metric(
            None,
            &format!("{label}.rounds_kept"),
            out.kept_rounds as f64,
        );
        ev.metric(
            None,
            &format!("{label}.rounds_undone"),
            out.undone_rounds as f64,
        );
        ev.metric(
            None,
            &format!("{label}.placements"),
            out.placements_tried as f64,
        );
        ev.metric(None, &format!("{label}.upsized"), out.upsized as f64);
        ev.metric(None, &format!("{label}.downsized"), out.downsized as f64);
        ev.metric(None, &format!("{label}.area_delta_um2"), out.area_delta_um2);
        if let Some(w) = out.start.setup_wns_ps {
            ev.metric(None, &format!("{label}.start.wns_ps"), w);
        }
        ev.metric(
            None,
            &format!("{label}.start.tns_ps"),
            out.start.setup_tns_ps,
        );
        if let Some(w) = out.end.setup_wns_ps {
            ev.metric(None, &format!("{label}.end.wns_ps"), w);
        }
        ev.metric(None, &format!("{label}.end.tns_ps"), out.end.setup_tns_ps);
    }
    Ok(out)
}

/// The resizes `plans` in one transaction after the independent check: the take-back of a
/// resize that a placement moved too far.
fn revert_edit(
    ctx: &mut Ctx,
    hs: &mut HierState,
    snap: &Snapshot,
    plans: &[ResizePlan],
    round: u32,
) -> Result<(), Diagnostic> {
    let design = &snap.design;
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let hier = hs.get(snap.epoch, design, libs)?;
    let work = hier.index().work();
    hs.record(&mut ctx.env, "opt.repair_timing", round, work);
    let marks = hs.known_marks();
    let mut cx = ApplyCx {
        libs,
        names: Names::none(),
        guard: sc_opt::Guard::new(design, &marks),
        marks: &marks,
        hier: &hier,
        origin: InstOrigin::Repair,
        place: false,
        check: sc_synth::self_check_on(&ctx.env.knobs)?,
        remove_guard: &sc_opt::remove::Guard::default(),
    };
    let edits: Vec<Edit> = plans.iter().map(|r| Edit::Resize(*r)).collect();
    let mut txn = ctx.db.begin();
    if let Err(e) = apply(&mut txn, &mut cx, &edits) {
        drop(txn);
        return Err(e);
    }
    drop(cx);
    let delta = HierDelta::of(design, txn.design(), txn.ops());
    let change = txn.commit("opt.repair_timing");
    hs.commit = Some((snap.epoch, change.epoch, delta));
    hs.keep(hier, snap.epoch);
    Ok(())
}

/// An area in fixed point (`AREA_UNIT` per site) in um^2, for a site of `site_um2`.
#[allow(clippy::cast_precision_loss, reason = "an area sum, far below 2^52")]
fn fp_um2(fp: i64, site_um2: f64) -> f64 {
    fp as f64 / sc_opt::setup::AREA_UNIT as f64 * site_um2
}

/// The figures of the timer and the endpoints below the margin, worst first.
fn read_figures(tr: TimingReady<'_>, margin: f64) -> Result<(Fp, Vec<(usize, f64)>), Diagnostic> {
    let (f, below) = tr.slack_figures(margin)?;
    Ok((
        Fp {
            wns: f.wns,
            tns: f.tns,
            violating: f.violating,
            hold_wns: f.hold_wns,
            hold_tns: f.hold_tns,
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

/// The bins of the slack of the committed design for the check `el`, without a sweep of the
/// endpoints.
fn bins_of(tr: TimingReady<'_>, el: El) -> [f64; 5] {
    tr.slack_bins(el)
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

/// What the bounded placement of the changed cells did.
struct Bounded {
    /// The first placement.
    first: ChangedPlaced,
    /// The last, measured from the places before the first.
    last: ChangedPlaced,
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
        let dist = |c: &Moved| manhattan(start[&c.inst].0, c.to);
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
            return Ok(Bounded { first, last: now });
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
            revert_edit(ctx, hs, &snap, &plans, round)?;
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
            });
        }
    }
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

fn count(ctx: &mut Ctx, round: u32, name: &str, v: u64) {
    #[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
    ctx.env
        .events
        .metric(Some(round), &format!("opt.repair_timing.{name}"), v as f64);
}

#[cfg(test)]
mod tests {
    use super::*;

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
}

#[cfg(test)]
mod stop_tests {
    use super::*;

    /// The fix-rate stop of the engine has its own code, which the rows of the kind declare.
    #[test]
    fn the_fix_rate_stop_has_its_own_code() {
        assert_eq!(stop_code(EngineStop::FixRate), "fix_rate");
        assert_eq!(stop_code(EngineStop::Clean), "met");
        assert_eq!(stop_code(EngineStop::Done), "no_move");
        assert_eq!(serde_json::to_value(Stop::FixRate).unwrap(), "fix_rate");
    }
}
