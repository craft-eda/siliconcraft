//! `optimize`: the one optimisation command. It picks, for a flow stage, which passes run
//! and in which order: unbuffer, trees, design rules, rebuffer, setup, restructure, hold, recovery. Every optimisation
//! stays its own pass (`sc_opt::buffering::RemoveBuffers`, `sc_opt::buffering::BufferTrees`,
//! `sc_opt::RepairDesign`, the restructuring `sc_opt::restructure::RestructureTiming`, `sc_opt::buffering::Rebuffer`, the setup search `sc_opt::engine::RepairSetup`, the hold repair
//! `sc_opt::hold::RepairHold`, the buffer recovery `sc_opt::recover_buffers::RecoverBuffers` and the
//! area recovery `sc_opt::recover::RecoverArea` of the phase `recovery`); this file is the
//! order and the report.

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::Ctx;
use craft_pass::{NoCheck, run_pass};
use sc_opt::RepairDesign;
use sc_opt::buffering::rebuffer::RebufferOut;
use sc_opt::buffering::{
    BufferOut, BufferTrees, Rebuffer, RemovalOut, RemoveBuffers, ScopeParam, Select,
};
use sc_opt::codes::{PHASE_PARAM_UNUSED, PHASES_EMPTY, STAGE_CHOSEN};
use sc_opt::engine::drv::{Counts, DrvOutcome};
use sc_opt::hold::{HoldParams, RepairHold};
use sc_opt::hooks::{PhaseFault, armed};
use sc_opt::joint::{JointOut, SizeJoint};
use sc_opt::recover::{RecoverArea, RecoverOut};
use sc_opt::recover_buffers::{RecoverBuffers, RecoverBuffersOut};
use sc_opt::restructure::{RestructureOut, RestructureTiming};
use sc_opt::size::{SizeBand, SizeOut, SizeSetup};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::timing_repair::{RepairTimingOut, RepairTimingParams};
use sc_opt::buffering::undo_commits;

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(OptimizeCmd));
}

/// The point of the flow whose preset of phases runs when `phases` is not given. Without `stage`
/// the command reads the point from the design itself: a built clock tree is `post_cts`, a
/// legal placement is `legal`, any other placement is `placed`. `coarse` and `final` are never
/// chosen. The knobs `opt.restructure.enabled` and `opt.recovery.enabled` (both on by default)
/// add `restructure` to `placed` and `recovery` to every preset but `coarse`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    /// The coarse placement, before the I/O pins are placed by it and the cells placed again:
    /// the trees of synthesis come out and trees for the placement come in (`unbuffer` of every
    /// buffer, `trees` of the nets one buffer stage cannot carry), then the design rules and
    /// the timing trees (`design_rules`, `rebuffer`). It has the state of `placed`, so it is
    /// never chosen.
    Coarse,
    /// On the global placement, before legalisation: `design_rules`, `rebuffer`, `setup`, then
    /// `restructure` and `recovery`.
    Placed,
    /// On a legal placement, before the clock tree: `design_rules`, `setup`, then `recovery`.
    Legal,
    /// After the clock tree is built: `design_rules`, `setup`, `hold`, then `recovery`.
    PostCts,
    /// The last step before routing: the preset of `post_cts`.
    Final,
}

impl Stage {
    /// The stage names in the notes and the messages.
    fn name(self) -> &'static str {
        match self {
            Stage::Coarse => "coarse",
            Stage::Placed => "placed",
            Stage::Legal => "legal",
            Stage::PostCts => "post_cts",
            Stage::Final => "final",
        }
    }

    /// Whether the clock tree is not built yet: the stages where the setup sizing and the
    /// restructuring of the placed timer run.
    fn before_tree(self) -> bool {
        matches!(self, Stage::Coarse | Stage::Placed | Stage::Legal)
    }
}

/// One phase of the optimisation, in the order they run.
#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize, JsonSchema,
)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    /// Take inserted buffers out: the pass `remove_buffers`.
    Unbuffer,
    /// Build the buffer trees of the nets `trees_select` chooses, on the committed placement:
    /// the pass `buffer_trees`.
    Trees,
    /// Slew, capacitance, fanout and length violations: the pass `repair_design`.
    DesignRules,
    /// Take the buffers out of every net and rebuild timing-driven trees on the committed
    /// placement: the pass `rebuffer`.
    Rebuffer,
    /// Setup violations: the legacy setup search of the engine.
    Setup,
    /// Cover the logic within a band of the worst setup slack again for delay on the placed
    /// timer, repair its setup timing and keep it when the timer is better: the pass
    /// `restructure_timing`.
    Restructure,
    /// Hold violations: the pass `repair_hold`.
    Hold,
    /// Area recovery under the required times: the pass `recover_buffers` (with
    /// `opt.recovery.buffers`) and then the pass `recover_area`.
    Recovery,
}

/// The phases with the id of the pass each one runs: the one table of which pass a phase is
/// (`siliconcraft help pass` reads it). The phase `recovery` has a second row for the pass it
/// runs first.
#[must_use]
pub fn phase_passes() -> Vec<(&'static str, &'static str)> {
    let mut rows: Vec<(&'static str, &'static str)> = [
        Phase::Unbuffer,
        Phase::Trees,
        Phase::DesignRules,
        Phase::Rebuffer,
        Phase::Setup,
        Phase::Restructure,
        Phase::Hold,
        Phase::Recovery,
    ]
    .into_iter()
    .map(|p| (p.name(), p.pass()))
    .collect();
    rows.push((Phase::Recovery.name(), RecoverBuffers::META.name));
    rows
}

impl Phase {
    /// The id of the pass the phase runs. The match has no wildcard, so a new phase must say
    /// here what it runs.
    fn pass(self) -> &'static str {
        match self {
            Phase::Unbuffer => RemoveBuffers::META.name,
            Phase::Trees => BufferTrees::META.name,
            Phase::DesignRules => RepairDesign::META.name,
            Phase::Restructure => RestructureTiming::META.name,
            Phase::Rebuffer => Rebuffer::META.name,
            Phase::Setup => sc_opt::engine::RepairSetup::META.name,
            Phase::Hold => RepairHold::META.name,
            Phase::Recovery => RecoverArea::META.name,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Phase::Unbuffer => "unbuffer",
            Phase::Trees => "trees",
            Phase::DesignRules => "design_rules",
            Phase::Restructure => "restructure",
            Phase::Rebuffer => "rebuffer",
            Phase::Setup => "setup",
            Phase::Hold => "hold",
            Phase::Recovery => "recovery",
        }
    }
}

impl Stage {
    /// The phases of the preset. `restructure` is `opt.restructure.enabled`: on, the stage
    /// `placed` runs the phase `restructure` after its `setup`. `recovery` is
    /// `opt.recovery.enabled`: on, every stage but `coarse` runs the phase `recovery` last.
    fn preset(self, on: Preset) -> Vec<Phase> {
        let mut v = match self {
            Stage::Coarse => {
                return vec![
                    Phase::Unbuffer,
                    Phase::Trees,
                    Phase::DesignRules,
                    Phase::Rebuffer,
                ];
            }
            Stage::Placed => vec![Phase::DesignRules, Phase::Rebuffer, Phase::Setup],
            Stage::Legal => vec![Phase::DesignRules, Phase::Setup],
            Stage::PostCts | Stage::Final => vec![Phase::DesignRules, Phase::Setup, Phase::Hold],
        };
        if self == Stage::Placed && on.restructure {
            v.push(Phase::Restructure);
        }
        if on.recovery {
            v.push(Phase::Recovery);
        }
        v
    }
}

/// The knobs that add a phase to the presets: only a preset reads them, a phase named in
/// `phases` runs whatever they say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Preset {
    /// `opt.restructure.enabled`.
    restructure: bool,
    /// `opt.recovery.enabled`.
    recovery: bool,
}

/// The parameters of `optimize`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct OptimizeParams {
    /// The point of the flow: its preset names the phases that run when `phases` is not given.
    /// Not given, the command reads the point from the design (a built clock tree is
    /// `post_cts`, a legal placement is `legal`, any other placement is `placed`) and a note
    /// (`OPT0303`) says what it chose; a global route or a clock tree that is not live is
    /// `OPT0304` or `OPT0305`. The first, coarse placement of a flow has the state of `placed`:
    /// it is `coarse`, named. `placed` runs `design_rules`, `rebuffer`, `setup`, then
    /// `restructure` when `opt.restructure.enabled` is on (the default); `legal` runs
    /// `design_rules` and `setup`; `post_cts` and `final` run `design_rules`, `setup` and
    /// `hold`; `coarse` runs `unbuffer` of every buffer, `trees` of the nets a buffer stage
    /// cannot carry, `design_rules` and `rebuffer`. Every stage but `coarse` ends with
    /// `recovery` when `opt.recovery.enabled` is on (the default). Phases given with no
    /// `stage` take the sizing of the stage the clock tree says.
    #[serde(default)]
    pub stage: Option<Stage>,
    /// The phases to run, instead of the preset of `stage`. They always run in the order
    /// `unbuffer`, `trees`, `design_rules`, `rebuffer`, `setup`, `restructure`, `hold`, `recovery`, whatever the order given; a phase given
    /// twice runs once. An empty list is `OPT0132`.
    #[serde(default)]
    pub phases: Option<Vec<Phase>>,
    /// For the phase `unbuffer`: which buffers it takes out, `marked` (the default) or `all` (the
    /// default of the stage `coarse`).
    #[serde(default)]
    pub unbuffer_scope: Option<ScopeParam>,
    /// For the phase `trees`: which nets get a tree, `threshold` (the default) or `stage` (the
    /// default of the stage `coarse`).
    #[serde(default)]
    pub trees_select: Option<Select>,
    /// For the phase `hold`: the most rounds; not given: `opt.repair_timing.hold_rounds`. 0 is
    /// `OPT0067`.
    #[serde(default)]
    pub hold_max_rounds: Option<u32>,
    /// Place the cells each pass inserted or resized. In the phase `setup` the cells go to the nearest free sites
    /// with the window scope (the cells around them may move to make room, the repeaters and
    /// gates of a live clock tree are held; `OPT0119` once when the design is not legal at the
    /// start, and then no other cell moves), in a second commit of each pass, and the timer
    /// judges the pass on that placement, so a pass is kept or undone with its placement.
    /// After the last pass the whole placement is checked once (`OPT0117`). Not given: true when the
    /// placement is legal before the command, false when it is not. False: they stay where they
    /// are, for a later `place.legalize`. The phase `restructure` does
    /// not read it: the cells of its kept rounds, and the cells its kept repair rounds
    /// change, are off the sites, for a `place.legalize` with the scope `illegal` after the
    /// command.
    #[serde(default)]
    pub legalize_changed: Option<bool>,
}

/// What the command settled before its first phase: the stage, whether the cells the phases
/// change are placed on free sites, and the defaults the stage gives the phase parameters.
#[derive(Clone, Copy, Debug)]
struct Resolved {
    stage: Stage,
    legalize: bool,
}

/// The legality of the placement, asked once: it costs one model build.
fn legal_once(ctx: &Ctx, known: &mut Option<bool>) -> Result<bool, Diagnostic> {
    if let Some(l) = *known {
        return Ok(l);
    }
    let l = sc_opt::pass_placer::design_is_legal(&ctx.db, &ctx.env)?;
    *known = Some(l);
    Ok(l)
}

/// Settles the stage and `legalize_changed` of the command from the parameters and, for what
/// they leave out, the design; the note `OPT0303` when it chose the stage and the phases.
fn resolve(ctx: &mut Ctx, p: &OptimizeParams, on: Preset) -> Result<Resolved, Diagnostic> {
    let design_state = {
        let snap = ctx.db.snapshot();
        (
            crate::optimize_point::tree_state(&snap.design),
            crate::optimize_point::routed(&snap.design),
        )
    };
    let mut legal: Option<bool> = None;
    let mut why = None;
    let stage = match (p.stage, &p.phases) {
        (Some(s), _) => s,
        // Phases given: the stage only says whether the clock tree is built, for the sizing.
        (None, Some(_)) => {
            if design_state.0 == crate::optimize_point::TreeState::None {
                Stage::Placed
            } else {
                Stage::PostCts
            }
        }
        (None, None) => {
            let (s, reason) =
                crate::optimize_point::choose(design_state.0, design_state.1, || {
                    legal_once(ctx, &mut legal)
                })?;
            why = Some(reason);
            s
        }
    };
    let phases = plan(p, stage, on)?;
    let places = phases
        .iter()
        .any(|ph| matches!(ph, Phase::DesignRules | Phase::Setup | Phase::Hold));
    let legalize = match p.legalize_changed {
        Some(b) => b,
        None if places => legal_once(ctx, &mut legal)?,
        None => false,
    };
    if let Some(reason) = why {
        let names: Vec<&str> = phases.iter().map(|ph| ph.name()).collect();
        ctx.env.emit(Diagnostic::new(
            STAGE_CHOSEN,
            format!(
                "no `stage` given: chose `{}` ({reason}); phases {}; cells the phases change are {}",
                stage.name(),
                names.join(", "),
                if legalize {
                    "placed on free sites (the placement is legal)"
                } else {
                    "left where they are (the placement is not legal)"
                }
            ),
        ));
    }
    Ok(Resolved { stage, legalize })
}

/// The violations of the three classes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, JsonSchema)]
pub(crate) struct DrvCounts {
    /// Pins over their slew limit.
    pub slew: u64,
    /// Drivers over their capacitance limit.
    pub cap: u64,
    /// Drivers over their fanout limit.
    pub fanout: u64,
}

/// What the design-rule phase did.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub(crate) struct DesignRulesOut {
    /// The violations at the start.
    pub start: DrvCounts,
    /// The violations at the end.
    pub end: DrvCounts,
    /// The nets that got an edit.
    pub nets: u64,
    /// The buffers inserted.
    pub buffers: u64,
    /// The drivers resized.
    pub resizes: u64,
    /// The levels of the timing graph walked.
    pub levels: u64,
    /// The waves that made an edit (each one syncs the timer once).
    pub syncs: u64,
    /// The segments the walk gave up.
    pub stalls: u64,
    /// The limits below what the strongest buffer meets.
    pub below: u64,
    /// The nets left for a load in another module of the net.
    pub left_module: u64,
    /// The nets left for a marked object.
    pub left_guard: u64,
    /// What the placement of the changed cells did (`legalize_changed`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub legalized: Option<LegalizedOut>,
}

/// The placement of the cells the design-rule phase changed.
#[derive(Clone, Debug, PartialEq, Serialize, JsonSchema)]
pub(crate) struct LegalizedOut {
    /// The half-perimeter wirelength after it, in database units.
    pub hpwl_dbu: f64,
}

/// What one phase did.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct PhaseOut {
    /// The phase.
    pub phase: Phase,
    /// Whether a pass ran: always true, every phase has a pass.
    pub ran: bool,
    /// The phase `unbuffer`: what the removal took out and kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unbuffer: Option<RemovalOut>,
    /// The phase `trees`: what the tree step built.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trees: Option<BufferOut>,
    /// The design-rule phase.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub design_rules: Option<DesignRulesOut>,
    /// The phase `restructure`: the rounds with their figures after the covers and after the
    /// repair, the regions and cells of the kept rounds and the figures of the placed timer
    /// and the area before and after.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restructure: Option<RestructureOut>,
    /// The phase `rebuffer`: the roots rebuffered, kept and skipped, and the levels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rebuffer: Option<RebufferOut>,
    /// The setup phase: the figures of the setup search, its rounds and the placement of the
    /// cells it changed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup: Option<RepairTimingOut>,
    /// The setup phase at the stage `placed` with `opt.sizing.enabled`: the passes of the
    /// setup sizing that ran after the search.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sizing: Option<SizeOut>,
    /// The setup phase when the setup sizing kept a resize: the search that ran before the
    /// sizing. `setup` is then the search that ran after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_before_sizing: Option<RepairTimingOut>,
    /// The setup phase at the stage `placed` with `opt.sizing.band`: the passes of the band
    /// sizing that ran before the search.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub band_sizing: Option<SizeOut>,
    /// At the stage `placed` with `opt.sizing.joint`, in the last of the phases `setup` and
    /// `restructure`: the iterations of the joint sizing that ran after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joint_sizing: Option<JointOut>,
    /// When the joint sizing changed a cell and its round was kept: the setup search that
    /// ran after it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub setup_after_joint: Option<RepairTimingOut>,
    /// When the joint sizing changed a cell, with `opt.sizing.band`: the passes of the band
    /// sizing that ran after it, before its search.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub band_after_joint: Option<SizeOut>,
    /// The hold phase: the figures, the rounds, the counts of the delay buffers and the buffers
    /// inserted.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hold: Option<RepairTimingOut>,
    /// The phase `recovery`: the figures and the cell area before and after, the passes, the
    /// cells taken down and the steps refused.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery: Option<RecoverOut>,
    /// The phase `recovery` with `opt.recovery.buffers`: the pass `recover_buffers` that ran
    /// before the area recovery, with the figures and the cell area before and after, the
    /// passes, the buffers taken out and those the guards held.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recovery_buffers: Option<RecoverBuffersOut>,
}

/// The output of `optimize`.
#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct OptimizeOut {
    /// The stage.
    pub stage: Stage,
    /// The phases in the order they ran.
    pub phases: Vec<PhaseOut>,
}

fn counts(c: Counts) -> DrvCounts {
    DrvCounts {
        slew: c.slew,
        cap: c.cap,
        fanout: c.fanout,
    }
}

fn design_rules_out(o: &DrvOutcome) -> DesignRulesOut {
    DesignRulesOut {
        start: counts(o.start),
        end: counts(o.end),
        nets: o.nets,
        buffers: o.buffers,
        resizes: o.resizes,
        levels: o.levels,
        syncs: o.syncs,
        stalls: o.stalls,
        below: o.below,
        left_module: o.left_module,
        left_guard: o.left_guard,
        legalized: o.hpwl_dbu.map(|hpwl_dbu| LegalizedOut { hpwl_dbu }),
    }
}

/// Whether `optimize` raises the note of the first scenario: when a phase needs the timer, so
/// always but for `unbuffer` alone. The passes of its phases are told that it did.
fn raises_scenario_note(phases: &[Phase]) -> bool {
    phases.iter().any(|ph| !matches!(ph, Phase::Unbuffer))
}

/// The phases to run, in order, once each. `on` are the knobs that only the preset reads: a
/// phase named in `phases` runs whatever they say.
fn plan(p: &OptimizeParams, stage: Stage, on: Preset) -> Result<Vec<Phase>, Diagnostic> {
    let mut v: Vec<Phase> = p.phases.clone().unwrap_or_else(|| stage.preset(on));
    if v.is_empty() {
        return Err(Diagnostic::new(
            PHASES_EMPTY,
            "`phases` is empty: name at least one of unbuffer, trees, design_rules, rebuffer, setup, restructure, hold and recovery, or leave it out for the preset of `stage`",
        ));
    }
    v.sort();
    v.dedup();
    for (given, phase, param) in [
        (
            p.unbuffer_scope.is_some(),
            Phase::Unbuffer,
            "unbuffer_scope",
        ),
        (p.trees_select.is_some(), Phase::Trees, "trees_select"),
        (p.hold_max_rounds.is_some(), Phase::Hold, "hold_max_rounds"),
    ] {
        if given && !v.contains(&phase) {
            return Err(Diagnostic::new(
                PHASE_PARAM_UNUSED,
                format!(
                    "`{param}` is given but the phase `{}` does not run; name it in `phases` or leave `{param}` out",
                    phase.name()
                ),
            ));
        }
    }
    if armed(PhaseFault::ReversePhases) {
        v.reverse();
    }
    Ok(v)
}

/// The examples of the help: all phases of the preset, and the phases `rebuffer` and `hold` alone.
const EXAMPLES: &[Example] = &[
    Example::script(
        "Repair the design rules and the setup slack of a small placed design",
        r"knob set timing.hfn.threshold 2
lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
io.read_sdc -files crates/sc-app/help/data/flat.sdc -label constraints
floorplan.init -utilisation 0.5 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
place.global -init center -label global
optimize -label optimize
",
    ),
    Example::script(
        "Rebuffer every net of a small placed design for timing",
        r"knob set timing.hfn.threshold 2
lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
io.read_sdc -files crates/sc-app/help/data/flat.sdc -label constraints
floorplan.init -utilisation 0.5 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
place.global -init center -label global
optimize -phases rebuffer -label rebuffer
",
    ),
    Example::script(
        "Repair the hold slack of a small placed design",
        r"knob set timing.hfn.threshold 2
lib.load -corner tt -sclib out/help/hd.sclib -label load
io.read_verilog -files crates/sc-io/testdata/verilog/sky130_flat.v -label netlist
io.read_sdc -files crates/sc-app/help/data/flat_hold.sdc -label constraints
floorplan.init -utilisation 0.5 \
    -aspect_ratio 1.0 \
    -core_margin_um 2.0 \
    -site unithd \
    -io_layers_horizontal met3 \
    -io_layers_vertical met2 \
    -label floorplan
place.global -init center -label global
optimize -phases hold -label optimize
",
    ),
];

/// The phases `optimize` opens only in some runs, for a command that runs it inside its own
/// (`route.repair_setup`).
pub const OPTIONAL_PHASES: &[&str] = &[
    "unbuffer",
    "trees",
    "restructure",
    "bounds",
    "grow",
    "import",
    "cover",
    "check",
    "splice",
    "rebuffer",
    "read",
    "plan",
    "strip",
    "remove",
    "verify",
    "commit",
    "classify",
    "design_rules",
    "setup",
    "hold",
    "repair",
    "build",
    "timing",
    "update",
    "paths",
    "stages",
    "rewrite",
    "resolve",
    "edit",
    "sync",
    "undo",
    "legalize",
    "rules",
    "clamp",
    "recovery",
    "recover",
    "recover_buffers",
    "size_setup",
    "size_band",
    "joint",
    "size_joint",
    "joint_zone",
    "joint_sweep",
    "size_read",
    "size_cones",
    "candidates",
    "judge",
    "order",
    "cone",
    "foresee",
    "suspects",
    "around",
    "place",
];

/// The setup repair of the last step: `optimize` at the stage `final` with the phase `setup`
/// and `legalize_changed`, the cells it changes placed on free sites. It runs on the committed
/// placement and the timer the knobs `timing.*` and `wire.*` give, and is undone as a whole on
/// an error.
///
/// # Errors
/// Those of `optimize`.
pub fn run_setup_final(ctx: &mut Ctx) -> Result<(), Diagnostic> {
    OptimizeCmd
        .run(
            ctx,
            OptimizeParams {
                stage: Some(Stage::Final),
                phases: Some(vec![Phase::Setup]),
                legalize_changed: Some(true),
                ..OptimizeParams::default()
            },
        )
        .map(|_| ())
}

struct OptimizeCmd;

impl Command<Ctx> for OptimizeCmd {
    type Params = OptimizeParams;
    type Output = OptimizeOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "optimize",
            "Optimise the design at its point of the flow, read from its state: design rules, buffer trees, setup, hold and area recovery, each its own pass",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "opt",
                "opt.buffer",
                "opt.rebuffer",
                "opt.repair_design",
                "opt.repair_timing",
                "opt.restructure",
                "opt.recovery",
                "opt.sizing",
                "check",
                "sat",
                "synth",
                "map",
                "run.self_check",
                "timing",
                "wire",
                "route.estimate",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "The one optimisation command of the placed flow. It picks the passes that run and their order for the point of the flow the design is at; each phase is its own pass and its own result. The phases run in a fixed order: `unbuffer`, `trees`, `design_rules`, `rebuffer`, `setup`, `restructure`, `hold`, `recovery`. Without `stage` and `phases` the command reads the point from the design and a note (`OPT0303`) says which stage and phases it chose: a built clock tree is `post_cts` (`design_rules`, `setup`, `hold`), a legal placement without one is `legal` (`design_rules`, `setup`), any other placement is `placed` (`design_rules`, `rebuffer`, `setup`, `restructure`), and `recovery` ends each of them when `opt.recovery.enabled` is on (the default); `opt.restructure.enabled` (on by default) gates `restructure`. A design with a global route (`OPT0304`) or a clock tree that is not live (`OPT0305`) has no stage to read. The coarse placement before the pins are placed by it, which has the state of `placed`, is the stage `coarse` and is never chosen: it runs `unbuffer` of every buffer, `trees` of the nets one stage of the largest buffer cannot carry, `design_rules` and `rebuffer`. `final` runs the phases of `post_cts`. `stage` gives its preset, and a phase named in `phases` runs whatever the knob says. `phases` names the phases instead; with no `stage` the clock tree decides whether the sizing of the placed stages runs; an empty list is `OPT0132`. `legalize_changed` not given is true when the placement is legal before the command and false when it is not.\n\n\
            `unbuffer` runs the pass `remove_buffers` (`unbuffer_scope`: `marked`, the buffers a design-rule step inserted, or `all`, every plain buffer the guard leaves to the removal; its own independent check runs in every run). `trees` runs the pass `buffer_trees` on the committed placement (`trees_select`: `threshold`, the nets at `timing.hfn.threshold` load terminals, or `stage`, the nets one stage of the largest allowed buffer cannot carry): the trees and nothing else, no repair round and no resize; it needs a place for every cell (`OPT0071`) and for every connected port (`OPT0073`). `design_rules` runs the pass `repair_design`: the slew, capacitance, fanout and (with `opt.repair_design.max_wire_length_um`) length violations are repaired from the outputs to the inputs by fanout repeaters, driver resizes and buffers on the Steiner tree of each net, as the published resizer does. `restructure` runs the pass `restructure_timing` on the committed placement, at most `opt.restructure.rounds` rounds. A round is a block: the gates whose slack on the placed timer is below zero and within `opt.restructure.band_pct` percent of the shortest clock period of the worst setup slack are the seeds, the regions grow from them by `map.scope_halo` levels of fan-in gates and are cut by `opt.restructure.region_cost`, and each region is covered again for delay and then for area under the required times, with the arrivals, required times and loads the placed timer has at its boundary, the wire of the placement included; the cover prices each cell at the gain `timing.gain_target` (the cover carries no slews, and a net inside a cover is its pins), an output of a region above the band is covered for area, and a region whose cover misses a required time is also covered with its AND trees built again by the arrivals of their inputs, the latest nearest the output, and (with `opt.restructure.sop`) with the nodes on its late paths built again as balanced sums of products of their cuts, which moves a late input up through a chain of selects; the cover with the highest worst output slack is taken. So a complex gate is split into simpler cells or made from them, an inverter or a buffer goes into the cell beside it and a cell with two outputs is made or split (`map.multi_output`). The new cells are placed in the commit of the covers, not on a site: the new driver of an output net of a region where the old one was, the others at the centroid of the cells they are connected to. Then the passes of `design_rules` and `setup` run on the result with their own knobs, since a new cell is the smallest of its function until the repair sizes it. When the timing after the setup repair of a round is better and it leaves more design-rule violations than there were before the round, the design-rule repair runs once more and the round is judged after it (`OPT0230`). The round is kept when the placed timer after that repair is better than before the round (the worst slack rises by more than `opt.repair_timing.wns_band_pct` percent of the shortest clock period, or the design meets its timing) and the nets the covers touched break no more design rules (`OPT0168`); otherwise the whole round, covers and repair, is taken back and the rounds end (`OPT0160`, `OPT0167` for the design rules), except that a round with a region in an arrival-driven form that is taken back is run once more with no such form before the rounds end (`OPT0234`). With `opt.restructure.region_judge` (the default) a round that is taken back and has regions that ended faster after its repair and regions that did not is run once more on the cells of the faster ones instead (`OPT0292`), and that second run is kept or ends the rounds. A round costs about one run of `setup`. After the rounds, at most `opt.restructure.repair_rounds` repair rounds run (6 by default; 0 runs none): the design-rule repair and the setup repair run again on the design as it is, with no cover before them, because a call of the setup repair ends on the state of its search and a new call can gain where the last one stopped. With `opt.restructure.repair_rebuffer` (the default) a repair round first builds the buffer trees of the roots below slack 0 again with no area bound, as the pass of `rebuffer` builds them (`OPT0262`). A repair round is judged like a round (the worst slack rises by more than `opt.repair_timing.wns_band_pct` percent of the shortest clock period, or the design meets its timing, and no design-rule violation is added) and is kept (`OPT0256`) or taken back, which ends the repair rounds (`OPT0257`, `OPT0258` for the design rules, after one more design-rule repair, `OPT0259`); `OPT0260` says the limit ended repair rounds that still gained, and a repair round that cannot be taken back fails the command (`OPT0261`). No repair round runs when the rounds ended on a design that meets its timing or has no worst slack. Marked cells and nets (`OPT0090`), constants, the clock network, cells the hold repair inserted, cells with a fixed place, sequential cells and cells the RTL instantiates are in no region; a gate is a combinational cell whose function is read, whatever the instance is called, and `OPT0250` counts the combinational cells that are in no region on purpose (marked keep, instantiated by the RTL, a function a region does not read, an input that is not connected); `OPT0161` says the design met its timing at the start, `OPT0164` that a round found nothing to change, `OPT0162` that the round limit ended rounds that still gained, `OPT0169` counts the regions that kept the form of the netlist because their arrival-driven form has no cover. The cells of a kept round, and those a kept repair round changes, stay off the sites whatever `legalize_changed` says, for a `place.legalize` with the scope `illegal` after the command. With `run.self_check` each region is compared with the one before it by simulation (`SYN0429`). The result is the same at any thread count. `rebuffer` runs the pass `rebuffer` on the committed placement, from the last level of the timing graph to the first: the buffers of each tree (the root net and the nets of the plain buffers that `remove_buffers` with scope `all` takes out below it) are taken out and the tree for the largest required time at the driver is built (the dynamic program of `opt.buffer.builder = vg` in mode `full`, over the Steiner tree of the driver and the leaves, with the delay-pruned buffer list), then a second tree that gives back part of that required time for less buffer width; the old, the best and the recovered tree are judged by the same model of a tree of stages and the one with the least width within the floor wins, so a tree that is already good stays as it is. The required time of a leaf is its late required time minus the late arrival at the root, per clock, edge and exception state. A tree with more than `opt.buffer.dp_sinks` leaves has its root planned with the sinks of least required time as terminals of their own and the other sinks in clusters (`opt.rebuffer.isolate`; off, the root keeps its tree). An output port of the top is a sink of the tree like a pin, at its placed I/O pin with the load of the constraints and the required time of the timer: a buffer may drive it, and the port keeps the net of its name (its name, direction and place stay). Clock nets, ideal nets, constant nets, nets with several drivers, a fixed or three-state driver and nets in a guarded module are left out and counted, and so are nets whose output port stays on them (a port of a module that is not the top, or a port of the top on a net that a constraint names (a `-through` list), `OPT0099`), and input ports with no driving cell (`OPT0098`), and a tree with a buffer or net that `set_dont_touch` marks is left as it is (`OPT0090`). Each level is one barrier: its trees are planned in parallel, the old buffers are taken out in one transaction and the new trees built in a second, each checked with `run.self_check` on (`OPT0094`, `OPT0004`); new buffers are marked as inserted by a repair step and placed where the program puts them, not on a site. The result is the same at any thread count. `setup` runs the legacy setup search of the engine on the committed placement: the endpoints below the margin (`opt.repair_timing.setup_margin`) worst first, one edit per pass from the sequence unbuffer, Vt swap, size up, pin swap, buffer, clone and split, each pass kept when the worst slack, then the endpoint slack, rises, or when the total negative slack rises while the worst slack stays within `opt.repair_timing.wns_band_pct` percent of the period below the highest of the phase, and a last gasp at the end. An endpoint is left after `opt.repair_timing.stuck_passes` passes that are not better (`OPT0125`); when it is the one that follows the worst endpoint, the main phase ends, the pass `rebuffer` rebuilds the trees of the roots below slack 0 under the area bound per gain `opt.repair_timing.stall_area_bound` and the search starts again, at most `opt.repair_timing.stall_rounds` times (`OPT0147`; not with `legalize_changed`, `OPT0149`), and after that the search first starts again at the endpoint from its last checkpoint with the moves it took back left out, at most `opt.repair_timing.retries` times in a row (`OPT0231`), and the endpoint is then taken up again once its slack has moved by more than the band, at most `opt.repair_timing.revisits` times (`OPT0148`). While the worst slack is below the margin, an endpoint other than the one that follows the worst endpoint is repaired only up to `opt.repair_timing.crit_window_pct` percent of the shortest clock period above the worst slack, since the worst slack sets the achieved period (`OPT0153`). Each of the two phases stops when its best state (the worst slack in that band, then the total negative slack, then the total below the margin) has not risen for `opt.repair_timing.patience` passes (`OPT0144`) or after `opt.repair_timing.max_passes` passes (`OPT0142`). At the stage `placed` the pass `size_band` runs before the search (`opt.sizing.band`, on by default; at most `opt.sizing.band_passes` passes, which end when the last `opt.sizing.band_gain_passes` of them together raise the worst slack by less than `opt.sizing.band_min_gain_pct` percent of the shortest clock period), and before the search of each round of `restructure` too: it sizes the cells on the worst paths of the endpoints within `opt.sizing.band_pct` percent of the shortest clock period of the worst slack, many at a time, each cell with the best of up to `opt.sizing.band_rungs` steps up of its size family, with the slew at the pins of those paths held to the target slew of the buffers (`opt.sizing.band_slew`), and keeps a set when the slack of that band is higher and the worst slack no lower (`OPT0270`, `OPT0271`); `opt.sizing.band_joint` also offers a driver and its sink as one move and `opt.sizing.band_isolate` a split of a net whose sinks above the band go behind a buffer (not with `legalize_changed`, `OPT0273`). At the stage `placed`, when the search leaves endpoints below the margin, the pass `size_setup` can then resize many cells at once (`opt.sizing.enabled`, off by default; at most `opt.sizing.max_passes` passes): the cells on the worst paths of those endpoints offer the next larger and the next smaller cell of their size family and the loads of the nets of those paths the next smaller one, a local estimate ranks the offers, the timer checks each offer before it is picked, and each set is kept only when the total negative slack is better, the worst slack no lower, no design rule around the cells new and no hold endpoint harmed (`OPT0247`, `OPT0248`). With `legalize_changed` the pass places the cells it resized on free sites and keeps its result only when the placed design keeps the gain (`OPT0252`, `OPT0254`). When the pass kept a resize the search runs once more. At the stage `placed` the pass `size_joint` runs as one round after the last of the phases `setup` and `restructure` of the command (`opt.sizing.joint`, on by default; at most `opt.sizing.joint_passes` iterations): the cells on the paths to the endpoints within `opt.sizing.joint_zone_pct` percent of the shortest clock period of the worst slack are sized together by Lagrangian relaxation, many in an iteration, and the pass ends on the best state the placed timer saw (`OPT0293`, `OPT0294`); when it changed a cell the band sizing and the search run once more, and a round that then ends below its start is taken back (not with `legalize_changed`, `OPT0296`). Both need a placed, uniquified design and constraints; the timer reads the knobs `timing.*` and `wire.*` as they are set.\n\n\
            `hold` runs the pass `repair_hold`; the presets after the clock tree name it. Each round takes every endpoint with a hold slack below zero, worst first (target slack 0, no margin), walks its worst early path in parallel and gives it one move: a delay buffer in front of its sink pin, put at the midpoint of the driver and the sink, of the smallest delay that covers the deficit by the stage estimate (the buffer and delay cells of the library, `synth.dont_use` and the Liberty flag respected); when the pin is already driven by a buffer this phase inserted, that buffer is sized to a slower cell; when no buffer meets the slew and capacitance limits (the output of the buffer and its sink within `opt.buffer.limit_share` of them, and the driver above it) the launch register is sized down. New buffers carry the mark `Hold`, which the design-rule repair and the phase `unbuffer` leave alone. A round is kept only when the hold figures are strictly better, no hold endpoint is below zero and below its slack at the start of the phase, and no setup endpoint is below zero and below its slack at the start (`OPT0061`; otherwise the round is undone and the rounds end, `OPT0062` for no gain, `OPT0068` for hold endpoints); `legalize_changed` places the new buffers and the sized cells at the end of the rounds with the window scope, and when that harms a hold or setup endpoint takes back the moves on the harmed endpoints alone, from the latest round that they can keep on (`OPT0306`); when this does not end the harm it takes the newest half of the kept rounds back and places again, halving what is left, until the largest prefix of the kept rounds whose placement does no harm stays (`OPT0066`), or takes all back when none does (`OPT0065`). At the end the buffers marked `Hold` whose hold slack is above their delay are taken out in one transaction under the same rule. The report has the counts, the area added and the list of inserted buffers (name, cell, driver pin, sink pin), and the rows of the rounds carry the hold and setup endpoints that undid them. `hold_max_rounds` (default `opt.repair_timing.hold_rounds`) bounds the rounds (`OPT0064`, `OPT0067`).\n\n\
            `recovery` runs the pass `recover_buffers` (`opt.recovery.buffers`, on by default) and then the pass `recover_area` on the committed placement. The first takes plain buffers out: every buffer that is not on the clock network, not marked (`OPT0090`), not named by a constraint, not fixed, not inserted by the hold repair and whose net the removal may join (no port, routing, constant or other driver on it), and whose output pin has a setup slack at or above `opt.repair_timing.setup_margin` with loads that fit `opt.max_fanout` on the driver in front where that knob is set; a buffer whose input net a constraint names stays too. The buffers of a pass go in one commit and one timer update, and stay out when the keep rule of the area recovery below holds for the nets around them; a part that is worse is taken back and searched, by the cells next to what got worse or in halves, down to one buffer, which then stays (`OPT0309`). `OPT0308` gives the buffers taken out, the area before and after and the buffers that stay by reason (held by a guard, held back by the filter, worse alone), `OPT0312` says the pass limit `opt.recovery.max_passes` ended passes that still took buffers, a design with no timed endpoint is left as it is (`OPT0310`), and with `run.self_check` each removal is checked independently (`OPT0094`). The pass places no cell, and a removal keeps a legal placement legal. The second is area recovery under the required times. Each pass takes every library cell that is above the least area of its size family (in its own Vt class; a buffer or inverter within its Liberty `cell_footprint`) down in size (one size, and up to four in the pass after one that kept its step with room to spare), when the design rules of the nets around it hold with the smaller cell (the capacitance, transition and fanout limits of its output nets and the transition limit of its input pins) and the cone of the step keeps every setup endpoint it reaches at or above `opt.repair_timing.setup_margin`, or no worse when it is below, with the losses of the steps already accepted in the pass counted. Cells with a fixed place, cells the hold repair inserted, cells on the clock network (so every sequential cell) and cells `set_dont_touch` marks (`OPT0090`) stay as they are. The pass places no cell, a smaller cell stands where the cell it replaces stood: with `legalize_changed` a cell takes only a member that fits its footprint (the same site and height, no wider, the same supply on its lower and upper edge), so the placement stays legal, and `OPT0307` counts the cells whose nearest member of less area was passed over. The steps of a pass are one commit and one timer update; the pass is kept when the worst slack is at or above the smaller of its value before and the margin, the total slack below the margin and the endpoints below it are no worse, the nets around the cells break no design rule that held before and no hold endpoint below zero is below its slack at the start of the phase by more than `opt.repair_timing.ripple_ps`. A part that is worse is taken back and tried again as two halves, down to one cell, which is then left out (`OPT0176`). The passes end when one takes no cell or after `opt.recovery.max_passes` passes (`OPT0175`); `OPT0174` gives the counts, the area before and after and the steps refused by rule, and a design with no timed endpoint is left as it is (`OPT0178`). With `run.self_check` each commit is checked independently (`OPT0004`). The result is the same at any thread count. The output has one entry per phase, with the figures of the pass that ran. Each phase opens its own phase of the live view (`unbuffer`, `trees`, `design_rules`, `rebuffer`, `setup`, `restructure`, `hold`, `recovery`), with the `repair` phase of its pass inside the phases that have one. A failed or cancelled run takes back the commits of every phase, so the design is as it was before the command.",
        )
        .with_examples(EXAMPLES)
        .with_see_also(&["place.legalize", "timing.report"])
        .with_analyses(&["timing"])
        .with_diagnostics(&[
            "DB0225", "OPT0004", "OPT0025", "OPT0026", "OPT0027", "OPT0044", "OPT0090",
            "OPT0091", "APP1426", "OPT0117", "OPT0119", "OPT0123", "OPT0125", "OPT0126",
            "OPT0128", "OPT0129", "OPT0130", "OPT0132", "OPT0133", "OPT0135", "OPT0144",
            "OPT0142", "OPT0143", "OPT0145", "OPT0146", "OPT0147", "OPT0242", "OPT0243", "OPT0255", "OPT0148", "OPT0231", "OPT0149", "OPT0153",
            "KRN0002",
            "KRN0003",
            "OPT0039", "OPT0040", "OPT0041", "OPT0071", "OPT0072", "OPT0073", "OPT0088", "OPT0094",
            "OPT0095", "OPT0102", "OPT0103", "OPT0108", "OPT0109", "OPT0116", "OPT0001", "OPT0002",
            "OPT0010", "OPT0011", "OPT0012", "OPT0013", "OPT0021", "OPT0022", "OPT0023", "OPT0028",
            "OPT0029", "OPT0030", "OPT0096", "OPT0097", "OPT0098", "OPT0099", "OPT0100", "OPT0104", "OPT0140",
            "OPT0052", "OPT0061", "OPT0062", "OPT0063", "OPT0064", "OPT0065", "OPT0066", "OPT0306", "OPT0067", "OPT0068", "OPT0070", "PLC0601", "PLC0602", "PLC0603", "PLC0604", "PLC0610", "PLC0611",
            "OPT0105", "OPT0106", "OPT0107", "TIM0108", "TIM0401",
            "OPT0160", "OPT0161", "OPT0162", "OPT0163", "OPT0164", "OPT0165", "OPT0166", "OPT0167", "OPT0168", "OPT0169", "OPT0230", "OPT0234", "OPT0292", "SYN0416", "SYN0418", "SYN0436", "SYN0437",
            "SYN0429", "SYN0432", "SYN0433",
            "OPT0174", "OPT0175", "OPT0176", "OPT0177", "OPT0178", "OPT0307", "OPT0308", "OPT0309", "OPT0310", "OPT0311", "OPT0312", "OPT0247", "OPT0248", "OPT0249", "OPT0252", "OPT0253", "OPT0254",
            "OPT0303", "OPT0304", "OPT0305", "OPT0270", "OPT0271", "OPT0272", "OPT0273", "OPT0274", "OPT0275", "OPT0276", "OPT0277", "OPT0278", "OPT0279",
        ])
        .with_phases(&[])
        .with_optional_phases(OPTIONAL_PHASES)
        .with_progress(&[("repair", "rounds"), ("trees", "nets")])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: OptimizeParams) -> Result<OptimizeOut, Diagnostic> {
        use craft_api::knob::Knobs as _;
        // The note of the scenario comes before any other read of the command, once. Every
        // preset has a phase that needs the timer.
        if p.phases.as_deref().is_none_or(raises_scenario_note) {
            sc_timing::ctx::note_first_scenario(ctx, "optimize");
        }
        let mut on = Preset::default();
        if p.phases.is_none() {
            on = Preset {
                restructure: sc_opt::OptRestructureKnobs::from_values(&ctx.env.knobs)?.enabled,
                recovery: sc_opt::OptRecoveryKnobs::from_values(&ctx.env.knobs)?.enabled,
            };
        }
        let r = resolve(ctx, &p, on)?;
        let phases = plan(&p, r.stage, on)?;
        let start = ctx.db.history().len();
        match run_phases(ctx, &p, r, &phases) {
            Ok(o) => Ok(o),
            Err(e) => {
                // The phases that finished stay committed in the journal: take them all back.
                let n = ctx.db.history().len().saturating_sub(start);
                Err(undo_commits(
                    &mut ctx.cx(),
                    u32::try_from(n).unwrap_or(u32::MAX),
                    e,
                ))
            }
        }
    }
}

/// Whether the phase `setup` runs the setup sizing after its search: the stage `placed` with
/// `opt.sizing.enabled`.
fn sizes(ctx: &Ctx, stage: Stage) -> Result<bool, Diagnostic> {
    use craft_api::knob::Knobs as _;
    Ok(stage.before_tree() && sc_opt::OptSizingKnobs::from_values(&ctx.env.knobs)?.enabled)
}

/// Whether the band sizing runs before each setup search of the command: the stage `placed`
/// with `opt.sizing.band`.
fn sizes_band(ctx: &Ctx, stage: Stage) -> Result<bool, Diagnostic> {
    use craft_api::knob::Knobs as _;
    Ok(stage.before_tree() && sc_opt::OptSizingKnobs::from_values(&ctx.env.knobs)?.band)
}

/// Whether the command runs the joint sizing: the stage `placed` with `opt.sizing.joint`.
fn sizes_joint(ctx: &Ctx, stage: Stage) -> Result<bool, Diagnostic> {
    use craft_api::knob::Knobs as _;
    Ok(stage.before_tree() && sc_opt::OptSizingKnobs::from_values(&ctx.env.knobs)?.joint)
}

/// The phase `setup`: with [`sizes_band`] the band sizing first, then the search and, with
/// [`sizes`], the setup sizing. The pass `size_setup`
/// runs on what the search left and, when it kept a resize, the search runs once more, never on
/// a design the sizing left as it was. `o.setup` is then the second search. The first search
/// hands the second what it built and said ([`crate::timing_repair::SearchAgain`]): the second
/// builds no timer for its guard and raises no note of the first a second time.
fn search_and_size(
    ctx: &mut Ctx,
    stage: Stage,
    sp: &RepairTimingParams,
    o: &mut PhaseOut,
) -> Result<(), Diagnostic> {
    if sizes_band(ctx, stage)? {
        let mut pass = SizeBand::placing(sp.legalize_changed);
        let env = &mut ctx.env;
        sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
        o.band_sizing = Some(pass.out);
    }
    let mut again = crate::timing_repair::SearchAgain::default();
    o.setup = Some(crate::timing_repair::setup(
        ctx, sp, "optimize", &mut again,
    )?);
    if sizes(ctx, stage)? {
        let mut pass = SizeSetup::placing(sp.legalize_changed);
        let env = &mut ctx.env;
        sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
        if pass.out.kept > 0 {
            o.setup_before_sizing = o.setup.take();
            o.setup = Some(crate::timing_repair::setup(
                ctx, sp, "optimize", &mut again,
            )?);
        }
        o.sizing = Some(pass.out);
    }
    Ok(())
}

/// Whether the round of the joint sizing stays: the worst setup slack and the total negative
/// slack `after` its greedy steps against those `before` the pass, each as (worst, total) in
/// ps. A lower worst slack, or an equal one with a lower total, takes the round back; no
/// worst slack is a design with no endpoint below it. Both sides are compared in the fixed
/// point of the figures of the timer (`TNS_SCALE`): the search reports its figures rounded to
/// it and the pass reports the slack as the timer has it, so an unchanged worst slack is a
/// tie that the total decides.
fn joint_round_keeps(after: (Option<f64>, f64), before: (Option<f64>, f64)) -> bool {
    let scale = sc_timing::path::TNS_SCALE;
    let fixed = |(worst, total): (Option<f64>, f64)| {
        (
            worst.and_then(|w| scale.to_fixed(w)).unwrap_or(i64::MAX),
            scale.to_fixed(total).unwrap_or(0),
        )
    };
    fixed(after) >= fixed(before)
}

/// The joint sizing, as one round inside a mark of the journal, after the last of the phases
/// `setup` and `restructure` of the command: the pass `size_joint` and, when it changed a
/// cell, the greedy steps that recover what a joint state leaves (the band sizing with
/// [`sizes_band`], then the setup search). The round is judged after them against the state
/// before the pass: a worst slack that is lower, or an equal one with a lower total negative
/// slack, takes the whole round back (`JointOut::taken_back`). It runs after the rounds of
/// `restructure` and not before them: a round of covers is judged against the state before
/// it, and its own repair does not reach a jointly sized state again, so the rounds would
/// end at once.
fn joint_round(
    ctx: &mut Ctx,
    stage: Stage,
    sp: &RepairTimingParams,
    o: &mut PhaseOut,
) -> Result<(), Diagnostic> {
    let _p = ctx.env.live.phase("joint");
    let mut again = crate::timing_repair::SearchAgain::default();
    let mut an = craft_kernel::take(&mut ctx.env);
    let mark = an.mark(&mut ctx.db, &mut []);
    craft_kernel::put_back(&mut ctx.env, an, Ok(()))?;
    let mut pass = SizeJoint::placing(sp.legalize_changed);
    let env = &mut ctx.env;
    sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
    let mut keep = true;
    if pass.out.kept > 0 {
        if sizes_band(ctx, stage)? {
            let mut band = SizeBand::placing(sp.legalize_changed);
            let env = &mut ctx.env;
            sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut band, s, &NoCheck))?;
            o.band_after_joint = Some(band.out);
        }
        let after = crate::timing_repair::setup(ctx, sp, "optimize", &mut again)?;
        keep = joint_round_keeps(
            (after.end.setup_wns_ps, after.end.setup_tns_ps),
            (pass.out.wns_before_ps, pass.out.tns_before_ps),
        );
        if keep {
            o.setup_after_joint = Some(after);
        } else {
            o.band_after_joint = None;
        }
    }
    let mut an = craft_kernel::take(&mut ctx.env);
    let r = if keep {
        an.release(&mut ctx.db, mark, &mut [])
    } else {
        pass.out.taken_back = true;
        an.back_to(&mut ctx.db, mark, &mut []).map(|_| ())
    };
    craft_kernel::put_back(&mut ctx.env, an, r)?;
    o.joint_sizing = Some(pass.out);
    Ok(())
}

/// The phase `hold`: the pass `repair_hold` with the round limit and the placement of the step.
fn hold_phase(
    ctx: &mut Ctx,
    p: &OptimizeParams,
    legalize: bool,
) -> Result<RepairTimingOut, Diagnostic> {
    let mut pass = RepairHold {
        params: HoldParams {
            legalize,
            max_rounds: p.hold_max_rounds,
        },
        scenario_noted: true,
        out: RepairTimingOut::default(),
    };
    let env = &mut ctx.env;
    sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
    Ok(pass.out)
}

/// The phase that the round of the joint sizing follows: the last one of `phases` that repairs
/// the setup timing (`setup` or `restructure`), `None` when neither runs.
fn joint_follows(phases: &[Phase]) -> Option<Phase> {
    let repairs = |ph: &Phase| matches!(ph, Phase::Setup | Phase::Restructure);
    if armed(PhaseFault::JointAfterFirst) {
        phases.iter().copied().find(repairs)
    } else {
        phases.iter().rev().copied().find(repairs)
    }
}

impl PhaseOut {
    /// The output of the phase `phase` that ran, with nothing in it yet.
    fn ran(phase: Phase) -> PhaseOut {
        PhaseOut {
            phase,
            ran: true,
            unbuffer: None,
            trees: None,
            design_rules: None,
            restructure: None,
            rebuffer: None,
            setup: None,
            sizing: None,
            setup_before_sizing: None,
            band_sizing: None,
            joint_sizing: None,
            setup_after_joint: None,
            band_after_joint: None,
            hold: None,
            recovery: None,
            recovery_buffers: None,
        }
    }
}

/// The phase `recovery`: with `opt.recovery.buffers` the pass `recover_buffers`, then the pass
/// `recover_area`. The buffers go first: the area recovery then sizes the cells that drive
/// more.
fn recovery_phase(ctx: &mut Ctx, r: Resolved, o: &mut PhaseOut) -> Result<(), Diagnostic> {
    use craft_api::knob::Knobs as _;
    let _p = ctx.env.live.phase("recovery");
    if sc_opt::OptRecoveryKnobs::from_values(&ctx.env.knobs)?.buffers {
        let mut pass = RecoverBuffers::default();
        let env = &mut ctx.env;
        sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
        o.recovery_buffers = Some(pass.out);
    }
    let mut pass = RecoverArea::keeping(r.legalize);
    let env = &mut ctx.env;
    sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
    o.recovery = Some(pass.out);
    Ok(())
}

/// The phases in order. A phase that fails leaves its own edits undone (the pass restores the
/// netlist); the caller takes back the commits of the phases before it.
fn run_phases(
    ctx: &mut Ctx,
    p: &OptimizeParams,
    r: Resolved,
    phases: &[Phase],
) -> Result<OptimizeOut, Diagnostic> {
    let mut out = OptimizeOut {
        stage: r.stage,
        phases: Vec::new(),
    };
    let joint_after = joint_follows(phases);
    for &phase in phases {
        let mut o = PhaseOut::ran(phase);
        match phase {
            Phase::Unbuffer => {
                let _p = ctx.env.live.phase("unbuffer");
                let mut pass = RemoveBuffers {
                    scope: p.unbuffer_scope.unwrap_or(if r.stage == Stage::Coarse {
                        ScopeParam::All
                    } else {
                        ScopeParam::default()
                    }),
                    out: None,
                };
                let env = &mut ctx.env;
                sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
                o.unbuffer = pass.out;
            }
            Phase::Trees => {
                let _p = ctx.env.live.phase("trees");
                let mut pass = BufferTrees {
                    select: p.trees_select.unwrap_or(if r.stage == Stage::Coarse {
                        Select::Stage
                    } else {
                        Select::default()
                    }),
                    scenario_noted: true,
                    out: None,
                };
                let env = &mut ctx.env;
                sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
                o.trees = pass.out;
            }
            Phase::DesignRules => {
                let _p = ctx.env.live.phase("design_rules");
                let mut pass = RepairDesign::from_knobs(&ctx.db, &ctx.env.knobs, r.legalize)?;
                pass.label = "optimize";
                let env = &mut ctx.env;
                sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
                o.design_rules = Some(design_rules_out(&pass.out));
            }
            Phase::Restructure => {
                let _p = ctx.env.live.phase("restructure");
                let mut pass = RestructureTiming {
                    band: sizes_band(ctx, r.stage)?,
                    ..RestructureTiming::default()
                };
                let env = &mut ctx.env;
                sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
                o.restructure = pass.out;
            }
            Phase::Rebuffer => {
                let _p = ctx.env.live.phase("rebuffer");
                let mut pass = Rebuffer {
                    label: "optimize",
                    scenario_noted: true,
                    ..Rebuffer::default()
                };
                let env = &mut ctx.env;
                sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, &mut pass, s, &NoCheck))?;
                o.rebuffer = Some(pass.out.unwrap_or_default());
            }
            Phase::Setup => {
                let _p = ctx.env.live.phase("setup");
                let sp = RepairTimingParams {
                    legalize_changed: r.legalize,
                };
                search_and_size(ctx, r.stage, &sp, &mut o)?;
            }
            Phase::Hold => {
                let _p = ctx.env.live.phase("hold");
                o.hold = Some(hold_phase(ctx, p, r.legalize)?);
            }
            Phase::Recovery => recovery_phase(ctx, r, &mut o)?,
        }
        if joint_after == Some(phase) && sizes_joint(ctx, r.stage)? {
            let sp = RepairTimingParams {
                legalize_changed: r.legalize,
            };
            joint_round(ctx, r.stage, &sp, &mut o)?;
        }
        out.phases.push(o);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A phase the command does not list aborts a debug build when the pass opens it, which may
    /// be only on designs a small test does not have.
    #[test]
    fn the_command_lists_every_phase_its_passes_open() {
        let passes = [
            RemoveBuffers::META,
            BufferTrees::META,
            RepairDesign::META,
            Rebuffer::META,
            sc_opt::engine::RepairSetup::META,
            RestructureTiming::META,
            RepairHold::META,
            RecoverArea::META,
            RecoverBuffers::META,
            SizeSetup::META,
            SizeBand::META,
            SizeJoint::META,
        ];
        for (phase, pass) in phase_passes() {
            assert!(
                passes.iter().any(|m| m.name == pass),
                "the pass `{pass}` of the phase `{phase}` is not checked here"
            );
        }
        let missing: Vec<(&str, &str)> = passes
            .iter()
            .flat_map(|m| m.phases.iter().map(|p| (m.name, *p)))
            .filter(|(_, p)| !OPTIONAL_PHASES.contains(p))
            .collect();
        assert!(missing.is_empty(), "phases not listed: {missing:?}");
    }

    #[test]
    fn the_joint_round_follows_the_last_phase_that_repairs_the_setup_timing() {
        use Phase::{DesignRules, Recovery, Restructure, Setup};
        assert_eq!(
            joint_follows(&[DesignRules, Setup, Restructure, Recovery]),
            Some(Restructure)
        );
        assert_eq!(joint_follows(&[DesignRules, Setup, Recovery]), Some(Setup));
        assert_eq!(joint_follows(&[DesignRules, Recovery]), None);
    }

    #[test]
    fn a_joint_round_that_ends_below_its_start_is_taken_back() {
        let before = (Some(-100.0), -500.0);
        // A higher worst slack stays whatever the total; an equal one needs a total no lower.
        assert!(joint_round_keeps((Some(-90.0), -900.0), before));
        assert!(joint_round_keeps((Some(-100.0), -500.0), before));
        assert!(joint_round_keeps((Some(-100.0), -400.0), before));
        assert!(!joint_round_keeps((Some(-100.0), -500.1), before));
        assert!(!joint_round_keeps((Some(-100.1), -100.0), before));
        // The search gives its worst slack rounded to the fixed point of the figures and the
        // pass gives it as the timer has it: a worst slack that did not change is a tie,
        // whichever way it rounds, and the total decides.
        let scale = sc_timing::path::TNS_SCALE;
        for raw in [-100.000_000_1, -99.999_999_9] {
            let rounded = scale.to_f64(scale.to_fixed(raw).unwrap());
            assert_ne!(rounded.to_bits(), raw.to_bits());
            assert!(joint_round_keeps(
                (Some(rounded), -400.0),
                (Some(raw), -500.0)
            ));
            assert!(joint_round_keeps(
                (Some(rounded), -500.0),
                (Some(raw), -500.0)
            ));
            assert!(!joint_round_keeps(
                (Some(rounded), -500.5),
                (Some(raw), -500.0)
            ));
        }
        // A design with no worst slack at the end has no endpoint below it.
        assert!(joint_round_keeps((None, 0.0), before));
        assert!(!joint_round_keeps((Some(5.0), 0.0), (None, 0.0)));
    }

    fn names(p: &OptimizeParams) -> Vec<&'static str> {
        plan(p, p.stage.unwrap_or(Stage::Placed), Preset::default())
            .unwrap()
            .into_iter()
            .map(Phase::name)
            .collect()
    }

    fn preset_names(stage: Stage, restructure: bool, recovery: bool) -> Vec<&'static str> {
        Stage::preset(
            stage,
            Preset {
                restructure,
                recovery,
            },
        )
        .into_iter()
        .map(Phase::name)
        .collect()
    }

    #[test]
    fn each_point_of_the_flow_has_the_phases_it_needs() {
        let all = |s| preset_names(s, true, true);
        assert_eq!(
            all(Stage::Coarse),
            ["unbuffer", "trees", "design_rules", "rebuffer"]
        );
        assert_eq!(
            all(Stage::Placed),
            [
                "design_rules",
                "rebuffer",
                "setup",
                "restructure",
                "recovery"
            ]
        );
        assert_eq!(all(Stage::Legal), ["design_rules", "setup", "recovery"]);
        assert_eq!(
            all(Stage::PostCts),
            ["design_rules", "setup", "hold", "recovery"]
        );
        assert_eq!(all(Stage::Final), all(Stage::PostCts));
    }

    #[test]
    fn the_knobs_take_restructure_and_recovery_out_of_the_presets() {
        assert_eq!(
            preset_names(Stage::Placed, false, true),
            ["design_rules", "rebuffer", "setup", "recovery"]
        );
        assert_eq!(
            preset_names(Stage::Placed, true, false),
            ["design_rules", "rebuffer", "setup", "restructure"]
        );
        // The knob of the restructuring is read by the stage `placed` only.
        assert_eq!(
            preset_names(Stage::Legal, true, false),
            ["design_rules", "setup"]
        );
        assert_eq!(
            preset_names(Stage::PostCts, true, false),
            ["design_rules", "setup", "hold"]
        );
        // The coarse stage has neither phase.
        assert_eq!(
            preset_names(Stage::Coarse, true, true),
            preset_names(Stage::Coarse, false, false)
        );
        // A phase named in `phases` runs whatever the knob says, in the fixed order.
        let p = OptimizeParams {
            phases: Some(vec![Phase::Recovery, Phase::Setup, Phase::Restructure]),
            ..OptimizeParams::default()
        };
        assert_eq!(names(&p), ["setup", "restructure", "recovery"]);
        assert_eq!(Phase::Recovery.pass(), "recover_area");
    }

    #[test]
    fn hold_runs_after_setup_and_its_parameter_needs_its_phase() {
        let p = OptimizeParams {
            phases: Some(vec![Phase::Hold, Phase::Setup]),
            hold_max_rounds: Some(3),
            ..OptimizeParams::default()
        };
        assert_eq!(names(&p), ["setup", "hold"]);
        let p = OptimizeParams {
            phases: Some(vec![Phase::Setup]),
            hold_max_rounds: Some(3),
            ..OptimizeParams::default()
        };
        let e = plan(&p, Stage::Placed, Preset::default()).unwrap_err();
        assert_eq!(e.code().as_str(), "OPT0133");
        assert!(e.message.contains("`hold_max_rounds`"), "{}", e.message);
    }

    #[test]
    fn given_phases_run_once_in_the_fixed_order() {
        let p = OptimizeParams {
            phases: Some(vec![Phase::Setup, Phase::DesignRules, Phase::Setup]),
            ..OptimizeParams::default()
        };
        assert_eq!(names(&p), ["design_rules", "setup"]);
    }

    #[test]
    fn no_phase_is_refused() {
        let p = OptimizeParams {
            phases: Some(Vec::new()),
            ..OptimizeParams::default()
        };
        let e = plan(&p, Stage::Placed, Preset::default()).unwrap_err();
        assert_eq!(e.code().as_str(), "OPT0132");
        assert!(e.message.contains("`phases` is empty"), "{}", e.message);
    }

    #[test]
    fn the_scenario_note_comes_once() {
        use Phase::{DesignRules, Rebuffer, Setup, Trees, Unbuffer};
        for ph in [DesignRules, Rebuffer, Setup, Trees] {
            assert!(raises_scenario_note(&[ph]), "{ph:?}");
            assert!(raises_scenario_note(&[Unbuffer, ph]), "{ph:?}");
        }
        assert!(!raises_scenario_note(&[Unbuffer]));
    }

    #[test]
    fn the_parameter_of_a_phase_that_does_not_run_is_refused() {
        let p = OptimizeParams {
            phases: Some(vec![Phase::Setup]),
            trees_select: Some(Select::Stage),
            ..OptimizeParams::default()
        };
        let e = plan(&p, Stage::Placed, Preset::default()).unwrap_err();
        assert_eq!(e.code().as_str(), "OPT0133");
        assert!(e.message.contains("`trees_select`"), "{}", e.message);
        let p = OptimizeParams {
            phases: Some(vec![Phase::Unbuffer]),
            unbuffer_scope: Some(ScopeParam::All),
            ..OptimizeParams::default()
        };
        assert!(plan(&p, Stage::Placed, Preset::default()).is_ok());
    }

    #[test]
    fn unknown_phase_is_refused_with_the_allowed_values() {
        let e = serde_json::from_value::<OptimizeParams>(serde_json::json!({"phases": ["power"]}))
            .unwrap_err()
            .to_string();
        assert!(e.contains("unknown variant `power`"), "{e}");
        for v in ["design_rules", "restructure", "setup", "hold", "recovery"] {
            assert!(e.contains(&format!("`{v}`")), "{e}");
        }
    }
}
