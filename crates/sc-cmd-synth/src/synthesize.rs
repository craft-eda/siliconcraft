//! `synthesize`: the Word IR to a mapped, tied and buffered netlist, one default pipeline.
//!
//! The command is a table of stages and nothing else. A stage is a step (a function that reads
//! the design and commits it) or a body that runs hosted
//! passes through `craft_pass`: `dce` (`legalize_dff`, `seq_constprop`, `scorr`, `dce`), `logic_opt`,
//! `clock_gating`, `datapath`, `uniquify`, `scan`, `remap`, `ties`, `logical_trees` and `buffer`
//! through `craft_pass::run_pass`, and
//! `lower` and `map` through `craft_pass::run_transition`, because they change the IR (Word to
//! Bit, Bit to netlist). The hosted passes are declared in `pipelines.rs`, and a `pipeline`
//! key of the step names them as one text with a segment for each IR:
//! `word(lower),bit(legalize_dff,seq_constprop,scorr,dce,logic_opt,clock_gating,tree_arrival,datapath,techmap),
//! netlist(uniquify,remap_timing,insert_ties,buffer_trial)` (the pass `scan` is in the text only
//! with `scan` on, `logical_trees` only with `buffering = logical` and `buffer_trial` only with
//! `buffering = full`). A
//! pass that the text leaves out does not run, except `lower` and `techmap`, which change the
//! IR and which the text must name. What a stage does besides its passes (the merge and the
//! copy of the instances after `lower`, the output counts) edits the design and is the body of
//! the stage. The command adds the order, the choice of the tail by `buffering`, the window
//! `from` and `to` that a flow with a step between two stages uses, and the stage `scan`
//! that `scan` adds. The knobs, diagnostics, phases and facts of the command are the union of
//! its stages, built once from their metas.

use std::sync::OnceLock;

use craft_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::clock_gate::{ClockGateCmd, ClockGateParams, ClockGateRun};
use super::datapath::{Datapath, DatapathCmd, DatapathParams};
use super::logic_opt::{LogicOptCmd, LogicOptParams, LogicOptimisation};
use super::lower::{LowerCmd, LowerParams, Lowering};
use super::map::{MapCmd, MapParams, Mapping};
use super::remove_unread::{RemoveUnreadCmd, RemoveUnreadParams, UnreadRemoval};
use super::tie::{InsertTiesCmd, InsertTiesParams, TiesInserted};
use crate::dft::insert::{Inserted, ScanCmd};
use crate::uniquify::{DesignUniquified, UniquifyCmd, UniquifyContext};
use sc_cmd_timing::{BufferCmd, BufferOut, LogicalTreesCmd, RemapTimingCmd};
use sc_opt::remap::RemapTimingOut;
use sc_synth::ScanPorts;

pub(super) fn add(reg: &mut dyn craft_api::command::Registry<craft_kernel::Ctx>) {
    reg.add(Box::new(SynthesizeCmd));
}

/// What `synthesize` does after the technology map.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Buffering {
    /// Tie cells only.
    Off,
    /// The timing remap, tie cells and the logical buffer trees, before any placement.
    Logical,
    /// The timing remap, tie cells and the stage `buffer` on a trial placement.
    #[default]
    Full,
}

/// The stages of `synthesize`, in the order they run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StageName {
    /// The Word IR lowered to the Bit IR.
    Lower,
    /// Constant registers, equal registers and unread registers removed (`seq_constprop`,
    /// `scorr`, `dce`).
    Dce,
    /// The logic optimisation of the Bit IR.
    LogicOpt,
    /// Clock gates in front of registers that share an enable (`clock_gating`).
    ClockGating,
    /// The architecture of every adder, chosen under the constraints.
    Datapath,
    /// The technology map.
    Map,
    /// Each use of a block given a copy of its own: every module reached from the top has one
    /// instance. A design where that is so is not touched.
    Uniquify,
    /// The scannable flops stitched into scan chains (`scan` on).
    Scan,
    /// The timing remap of the paths that limit the period.
    Remap,
    /// Tie cells for constant nets.
    Ties,
    /// The logical buffer trees (`buffering = logical`).
    LogicalTrees,
    /// Buffer trees on a trial placement and the repair of design rules (`buffering = full`).
    Buffer,
}

impl StageName {
    /// Every stage, in run order.
    const ALL: [StageName; 12] = [
        StageName::Lower,
        StageName::Dce,
        StageName::LogicOpt,
        StageName::ClockGating,
        StageName::Datapath,
        StageName::Map,
        StageName::Uniquify,
        StageName::Scan,
        StageName::Remap,
        StageName::Ties,
        StageName::LogicalTrees,
        StageName::Buffer,
    ];

    /// The name of the stage in the output and the metrics.
    fn name(self) -> &'static str {
        match self {
            StageName::Lower => "lower",
            StageName::Dce => "dce",
            StageName::LogicOpt => "logic_opt",
            StageName::ClockGating => "clock_gating",
            StageName::Datapath => "datapath",
            StageName::Map => "map",
            StageName::Uniquify => "uniquify",
            StageName::Scan => "scan",
            StageName::Remap => "remap",
            StageName::Ties => "ties",
            StageName::LogicalTrees => "logical_trees",
            StageName::Buffer => "buffer",
        }
    }

    /// The phase that the run opens around the stage: the stage record of the step. The phases
    /// of the body are inside it, so the time, the CPU time and the memory of a stage are those
    /// of its phase, whatever the window.
    fn phase(self) -> &'static str {
        match self {
            StageName::Lower => "stage_lower",
            StageName::Dce => "stage_dce",
            StageName::LogicOpt => "stage_logic_opt",
            StageName::ClockGating => "stage_clock_gating",
            StageName::Datapath => "stage_datapath",
            StageName::Map => "stage_map",
            StageName::Uniquify => "stage_uniquify",
            StageName::Scan => "stage_scan",
            StageName::Remap => "stage_remap",
            StageName::Ties => "stage_ties",
            StageName::LogicalTrees => "stage_logical_trees",
            StageName::Buffer => "stage_buffer",
        }
    }

    /// True when every run of a window with the stage opens its phase; the stages that
    /// `buffering` or `scan` can leave out have an optional phase.
    fn always_runs(self) -> bool {
        !matches!(
            self,
            StageName::Scan | StageName::Remap | StageName::LogicalTrees | StageName::Buffer
        )
    }

    /// True when the stage runs with `buffering`.
    fn runs_with(self, buffering: Buffering, scan: bool) -> bool {
        match self {
            StageName::Scan => scan,
            StageName::Remap => buffering != Buffering::Off,
            StageName::LogicalTrees => buffering == Buffering::Logical,
            StageName::Buffer => buffering == Buffering::Full,
            _ => true,
        }
    }

    /// The meta of the body that the stage runs.
    fn body_meta(self) -> CommandMeta {
        match self {
            StageName::Lower => LowerCmd.meta(),
            StageName::Dce => RemoveUnreadCmd.meta(),
            StageName::LogicOpt => LogicOptCmd.meta(),
            StageName::ClockGating => ClockGateCmd.meta(),
            StageName::Datapath => DatapathCmd.meta(),
            StageName::Map => MapCmd.meta(),
            StageName::Uniquify => UniquifyCmd.meta(),
            StageName::Scan => ScanCmd.meta(),
            StageName::Remap => RemapTimingCmd.meta(),
            StageName::Ties => InsertTiesCmd.meta(),
            StageName::LogicalTrees => LogicalTreesCmd.meta(),
            StageName::Buffer => BufferCmd.meta(),
        }
    }
}

/// The parameters of `synthesize`.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SynthesizeParams {
    /// What follows the technology map. Not given: `full`.
    #[serde(default)]
    pub buffering: Buffering,
    /// The first stage to run. Not given: the first stage of the pipeline. A flow that puts a
    /// step between two stages runs `synthesize` twice, `to` one stage and `from` the next.
    #[serde(default)]
    pub from: Option<StageName>,
    /// The last stage to run. Not given: the last stage of the pipeline.
    #[serde(default)]
    pub to: Option<StageName>,
    /// Make the netlist scan complete: the `map` stage maps the flops to scan cells (the
    /// test-ready mapping) and the stage `scan` stitches them into scan chains after the
    /// `uniquify` stage. Not given: off.
    #[serde(default)]
    pub scan: bool,
    /// The names of the test ports for the stage `scan`. Not given: the default names (a note
    /// for each port created). Given with `scan` off: `APP1463`.
    #[serde(default)]
    pub scan_ports: ScanPorts,
    /// A DEF file for the trial placement the stage `buffer` ends on, written as DEF 5.8: the flat
    /// design (every module instance expanded, cells named by the path of instance names joined
    /// with `/` and the local name) with the trial die, rows and I/O pins and every cell, the new
    /// buffers included, `PLACED` at its trial position. The positions are not legal and not on
    /// the rows or sites. The routing tracks are those of `floorplan.init` without track rules
    /// on the trial die (note `FLP0045`). It needs `opt.buffer.topology = placed` (`OPT0036`)
    /// and a design without a floorplan or placement (`OPT0037`); a cell without a trial place
    /// (`OPT0038`) or a design the DEF writer refuses takes the changes of the stage back. The
    /// file changes nothing else: the design, the result and the metrics are those of the run
    /// without it. Not given: no file. Given with a window that runs no `buffer` stage:
    /// `APP1464`.
    #[serde(default)]
    pub def_out: Option<String>,
    /// Make the stage `uniquify` copy each block that several instances share, as it does for
    /// the choices that need a module for each instance. For a flow that runs the stage
    /// `buffer` in another `synthesize` call than `uniquify` and writes the trial placement
    /// there. Not given: the stage keeps the blocks shared when it can.
    #[serde(default)]
    pub copy_blocks: bool,
}

/// The output of `synthesize`: the output of each stage that ran.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub(crate) struct Synthesis {
    /// The stages that ran, in order.
    pub stages: Vec<String>,
    /// `lower`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lower: Option<Lowering>,
    /// `dce`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dce: Option<UnreadRemoval>,
    /// `logic_opt`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logic_opt: Option<LogicOptimisation>,
    /// `clock_gating`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clock_gating: Option<ClockGateRun>,
    /// `datapath`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub datapath: Option<Datapath>,
    /// `map`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub map: Option<Mapping>,
    /// `uniquify`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uniquify: Option<DesignUniquified>,
    /// `scan`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub scan: Option<Inserted>,
    /// `remap`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remap: Option<RemapTimingOut>,
    /// `ties`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ties: Option<TiesInserted>,
    /// `logical_trees`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logical_trees: Option<BufferOut>,
    /// `buffer`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub buffer: Option<BufferOut>,
}

/// Runs `f` with the knob values of the pass `pass` in `plan` (its options win over the knobs of
/// the step for this pass only); the knobs of the step are put back when `f` ends.
fn with_pass_knobs<T>(
    ctx: &mut Ctx,
    plan: &craft_api::pipeline::PipelinePlan,
    pass: &str,
    f: impl FnOnce(&mut Ctx) -> Result<T, Diagnostic>,
) -> Result<T, Diagnostic> {
    let values = ctx.env.pass_knobs_of(plan, pass);
    let saved = std::mem::replace(&mut ctx.env.knobs, values);
    let r = f(ctx);
    ctx.env.knobs = saved;
    r
}

/// Runs one stage and stores its output.
fn run_stage(
    stage: StageName,
    ctx: &mut Ctx,
    cx: UniquifyContext,
    ports: &ScanPorts,
    def_out: Option<&str>,
    out: &mut Synthesis,
) -> Result<(), Diagnostic> {
    let scan = cx.scan;
    match stage {
        StageName::Lower => out.lower = Some(LowerCmd.run(ctx, LowerParams::default())?),
        StageName::Dce => out.dce = Some(RemoveUnreadCmd.run(ctx, RemoveUnreadParams::default())?),
        StageName::LogicOpt => {
            out.logic_opt = Some(LogicOptCmd.run(ctx, LogicOptParams::default())?);
        }
        StageName::ClockGating => {
            out.clock_gating = Some(ClockGateCmd.run(ctx, ClockGateParams::default())?);
        }
        StageName::Datapath => {
            out.datapath = Some(DatapathCmd.run(ctx, DatapathParams::default())?);
        }
        StageName::Map => out.map = Some(MapCmd.run(ctx, MapParams { scan })?),
        StageName::Uniquify => {
            out.uniquify = Some(crate::uniquify::run_with(ctx, cx)?);
        }
        StageName::Scan => {
            // The pipeline of the step may leave the pass out; the stage did not run then.
            if !ctx
                .env
                .pipeline_plan(&[sc_synth::Scan::META.name])
                .has(sc_synth::Scan::META.name)
            {
                return Ok(());
            }
            out.scan = Some(ScanCmd.run(ctx, ports.clone())?);
        }
        StageName::Remap => {
            // The pipeline of the step may leave the pass out; the stage did not run then.
            if !ctx
                .env
                .pipeline_plan_or(crate::pipelines::REMAP.default_plan())
                .has(sc_opt::remap::RemapTiming::META.name)
            {
                ctx.env.emit(Diagnostic::new(
                    crate::codes::SYNTHESIZE_REMAP_LEFT_OUT,
                    "the pipeline of the step leaves out the pass `remap_timing`: the stage `remap` did not run",
                ));
                return Ok(());
            }
            out.remap = Some(sc_cmd_timing::run_remap_timing(ctx)?);
        }
        StageName::Ties => {
            out.ties = Some(InsertTiesCmd.run(ctx, InsertTiesParams::default())?);
        }
        StageName::LogicalTrees => {
            // The pipeline of the step may leave the pass out; the stage did not run then.
            let plan = ctx
                .env
                .pipeline_plan_or(crate::pipelines::LOGICAL_TREES.default_plan());
            if !plan.has(sc_opt::buffering::LogicalTrees::META.name) {
                ctx.env.emit(Diagnostic::new(
                    crate::codes::SYNTHESIZE_LOGICAL_TREES_LEFT_OUT,
                    "the pipeline of the step leaves out the pass `logical_trees`: the stage `logical_trees` did not run",
                ));
                return Ok(());
            }
            out.logical_trees = Some(with_pass_knobs(
                ctx,
                &plan,
                sc_opt::buffering::LogicalTrees::META.name,
                sc_cmd_timing::run_logical_trees,
            )?);
        }
        StageName::Buffer => {
            // The pipeline of the step may leave the pass out; the stage did not run then.
            let plan = ctx
                .env
                .pipeline_plan_or(crate::pipelines::BUFFER.default_plan());
            if !plan.has(sc_opt::buffering::BufferTrial::META.name) {
                ctx.env.emit(Diagnostic::new(
                    crate::codes::SYNTHESIZE_BUFFER_LEFT_OUT,
                    "the pipeline of the step leaves out the pass `buffer_trial`: the stage `buffer` did not run",
                ));
                return Ok(());
            }
            out.buffer = Some(with_pass_knobs(
                ctx,
                &plan,
                sc_opt::buffering::BufferTrial::META.name,
                |c| sc_cmd_timing::run_buffer_trial(c, def_out),
            )?);
        }
    }
    out.stages.push(stage.name().to_owned());
    Ok(())
}

/// The stages that run for `params`, in order.
fn plan(params: &SynthesizeParams) -> Result<Vec<StageName>, Diagnostic> {
    let from = params.from.unwrap_or(StageName::Lower);
    let to = params.to.unwrap_or(StageName::Buffer);
    if from > to {
        return Err(Diagnostic::new(
            crate::codes::SYNTHESIZE_RANGE,
            format!("`from` ({from:?}) comes after `to` ({to:?}) in the pipeline"),
        ));
    }
    let stages: Vec<StageName> = StageName::ALL
        .into_iter()
        .filter(|s| *s >= from && *s <= to && s.runs_with(params.buffering, params.scan))
        .collect();
    if stages.is_empty() {
        return Err(Diagnostic::new(
            crate::codes::SYNTHESIZE_EMPTY,
            format!(
                "the window from {from:?} to {to:?} holds no stage with `buffering` {:?}",
                params.buffering
            ),
        ));
    }
    Ok(stages)
}

/// The string parameters of `scan_ports`: names of ports, no files.
const SCAN_PORT_STRINGS: &[&str] = &[
    "scan_ports.scan_enable",
    "scan_ports.test_mode",
    "scan_ports.scan_in",
    "scan_ports.scan_out",
    "scan_ports.shared_scan_in",
    "scan_ports.shared_scan_out",
    "scan_ports.shared_scan_enable",
];

/// The meta of `synthesize` for the window that `params` name: the union of the metas of the
/// stages the window runs, so its facts, knobs and power intent are those of the stages. The
/// contract check of a flow and the guard of the runner read it. `None` when the params do not
/// parse or name no stage; the caller then takes the meta of the whole command.
#[must_use]
pub fn window_meta(params: &serde_json::Value) -> Option<CommandMeta> {
    static CACHE: std::sync::Mutex<Vec<(Vec<StageName>, CommandMeta)>> =
        std::sync::Mutex::new(Vec::new());
    let p: SynthesizeParams = serde_json::from_value(params.clone()).ok()?;
    let stages = plan(&p).ok()?;
    let mut cache = CACHE.lock().ok()?;
    if let Some((_, m)) = cache.iter().find(|(s, _)| *s == stages) {
        return Some(*m);
    }
    let meta = meta_of(&stages);
    cache.push((stages, meta));
    Some(meta)
}

struct SynthesizeCmd;

/// Leaks a list that lives as long as the process: the meta of a command is `'static`.
fn leak<T: 'static>(v: Vec<T>) -> &'static [T] {
    Box::leak(v.into_boxed_slice())
}

/// Adds `x` to `v` unless it is there.
fn push_new<T: PartialEq>(v: &mut Vec<T>, x: T) {
    if !v.contains(&x) {
        v.push(x);
    }
}

/// The union of the metas of the stages.
fn union_meta() -> CommandMeta {
    meta_of(&StageName::ALL)
}

/// The facts of a run of stages: a stage needs what no earlier stage made, and what a later
/// stage breaks or makes again replaces what an earlier one did.
fn fold_facts(metas: &[CommandMeta]) -> (Vec<Fact>, Vec<Fact>, Vec<Fact>) {
    // makes again replaces what an earlier one did.
    let (mut requires, mut provides, mut invalidates): (Vec<Fact>, Vec<Fact>, Vec<Fact>) =
        (Vec::new(), Vec::new(), Vec::new());
    for m in metas {
        for f in m.requires {
            if !provides.contains(f) {
                push_new(&mut requires, *f);
            }
        }
        for f in m.invalidates {
            provides.retain(|p| p != f);
            push_new(&mut invalidates, *f);
        }
        for f in m.provides {
            invalidates.retain(|p| p != f);
            push_new(&mut provides, *f);
        }
    }
    (requires, provides, invalidates)
}

/// The meta of `synthesize` for `stages`: the union of their metas.
fn meta_of(stages: &[StageName]) -> CommandMeta {
    let metas: Vec<CommandMeta> = stages.iter().map(|s| s.body_meta()).collect();
    let (mut knobs, mut diagnostics, mut phases, mut optional) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut analyses, mut progress): (Vec<&str>, Vec<(&str, &str)>) = (Vec::new(), Vec::new());
    // The summary line of the step shows the metrics of the stages that ran: a window of one
    // stage shows that stage's summary.
    let mut summary: Vec<&str> = Vec::new();
    for (stage, m) in stages.iter().zip(&metas) {
        if stage.always_runs() {
            push_new(&mut phases, stage.phase());
        }
        for name in m.summary_metrics {
            push_new(&mut summary, *name);
        }
        for k in m.knobs {
            push_new(&mut knobs, *k);
        }
        for d in m.diagnostics {
            push_new(&mut diagnostics, *d);
        }
        for p in m.phases {
            push_new(&mut phases, *p);
        }
        for a in m.analyses {
            push_new(&mut analyses, *a);
        }
    }
    for (stage, m) in stages.iter().zip(&metas) {
        if !stage.always_runs() {
            push_new(&mut optional, stage.phase());
        }
        for p in m.optional_phases {
            if !phases.contains(p) {
                push_new(&mut optional, *p);
            }
        }
        for (p, u) in m.progress {
            if !progress.iter().any(|(q, _)| q == p) {
                progress.push((*p, *u));
            }
        }
    }
    let (requires, provides, invalidates) = fold_facts(&metas);
    let mut meta = CommandMeta::new(
        "synthesize",
        "Synthesize the elaborated design to a mapped, tied and buffered netlist",
        CommandKind::Mutation,
        Stability::Experimental,
        leak(knobs),
        &[],
    )
    .with_description(
        "Runs the default synthesis pipeline on the design: the Word IR is lowered to the Bit IR, the registers that hold a constant, are equal to another register or are not read are removed, the logic is optimized, clock gates are inserted, the architecture of every adder is chosen under the constraints, the logic is mapped to library cells, the timing remap runs on the paths that limit the period, tie cells replace the constant nets and, before any placement, buffer trees are built on a trial placement and the design rules are repaired.\n\n\
        `buffering` chooses the end of the pipeline: `off` stops after the tie cells, `logical` builds the logical buffer trees and `full` (the default) runs the stage `buffer`, the buffering on a trial placement; `def_out` writes that placement to a DEF file; `copy_blocks` makes the stage `uniquify` copy the blocks that several instances share, for a flow that writes that file in a later call. `from` and `to` run a part of the pipeline, for a flow that puts a step between two stages. With `scan` on the netlist is made scan complete: the map is test-ready (the flops map to scan cells) and the stage `scan` stitches the chains after `uniquify`; `scan_ports` names the test ports. The constraints (`io.read_sdc`) come before the command: the choice of the adders reads them.\n\n\
        Every stage is a pass or a pipeline of passes of the registered kinds; the knobs, the codes and the metrics are those of the stages. A stage that fails ends the command, and the design is as it was before the command.",
    )
    .with_examples(const { &[
        Example::script(
            "Synthesize a register behind a select",
            r"lib.load -corner tt -sclib out/help/hd.sclib -label load
read -sources crates/sc-app/help/data/sel_reg.sv -compilation_unit single -label rtl
elaborate -top sel_reg -label elaborate
io.read_sdc -files crates/sc-app/help/data/sel_reg.sdc -label constraints
synthesize -buffering off -label synthesize
",
        ).with_worker(),
    ]})
    .with_see_also(&["elaborate", "io.read_sdc", "synth.check", "place.global"])
    .with_outputs(&["def_out"])
    .with_plain_strings(SCAN_PORT_STRINGS)
    .with_diagnostics(leak(diagnostics))
    .with_cancellable(true)
    .with_phases(leak(phases))
    .with_optional_phases(leak(optional))
    .with_progress(leak(progress))
    .with_analyses(leak(analyses))
    .with_summary(leak(summary))
    .with_facts(leak(requires), leak(provides), leak(invalidates));
    meta.keeps_power_intent = metas.iter().all(|m| m.keeps_power_intent);
    meta
}

impl Command<Ctx> for SynthesizeCmd {
    type Params = SynthesizeParams;
    type Output = Synthesis;

    fn meta(&self) -> CommandMeta {
        static META: OnceLock<CommandMeta> = OnceLock::new();
        *META.get_or_init(union_meta)
    }

    fn run(&self, ctx: &mut Ctx, params: SynthesizeParams) -> Result<Synthesis, Diagnostic> {
        let stages = plan(&params)?;
        if params.def_out.is_some() && !stages.contains(&StageName::Buffer) {
            return Err(Diagnostic::new(
                crate::codes::SYNTHESIZE_DEF_WITHOUT_BUFFER,
                "`def_out` is given and the window runs no `buffer` stage",
            ));
        }
        if !params.scan {
            if !params.scan_ports.is_default() {
                return Err(Diagnostic::new(
                    crate::codes::SYNTHESIZE_PORTS_WITHOUT_SCAN,
                    "`scan_ports` is given and `scan` is off",
                ));
            }
            if ctx.env.pipeline_plan(&[]).has(sc_synth::Scan::META.name) {
                return Err(Diagnostic::new(
                    crate::codes::SYNTHESIZE_SCAN_OFF,
                    "the pipeline names the pass `scan` and `scan` is off",
                ));
            }
        }
        let SynthesizeParams {
            scan,
            buffering,
            scan_ports,
            def_out,
            copy_blocks,
            ..
        } = params;
        // The commits of the stages, to take back when a later stage fails.
        let start = ctx.env.analyses.mark(&mut ctx.db, &mut []);
        let mut out = Synthesis::default();
        let r = stages.into_iter().try_for_each(|stage| {
            ctx.env.job.check()?;
            let _stage = ctx.env.live.phase(stage.phase());
            run_stage(
                stage,
                ctx,
                UniquifyContext {
                    scan,
                    logical: buffering == Buffering::Logical,
                    def_out: def_out.is_some(),
                    copy_blocks,
                },
                &scan_ports,
                def_out.as_deref(),
                &mut out,
            )
        });
        match r {
            Ok(()) => ctx
                .env
                .analyses
                .release(&mut ctx.db, start, &mut [])
                .map(|()| out),
            Err(mut e) => {
                if let Err(u) = ctx.env.analyses.back_to(&mut ctx.db, start, &mut []) {
                    e.message = format!(
                        "{} (and the commits of the earlier stages could not be taken back: {})",
                        e.message, u.message
                    );
                }
                ctx.env.analyses.fail();
                Err(e)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(p: &SynthesizeParams) -> Vec<StageName> {
        plan(p).unwrap()
    }

    #[test]
    fn the_default_pipeline_is_the_whole_flow_in_order() {
        use StageName::*;
        assert_eq!(
            names(&SynthesizeParams::default()),
            [
                Lower,
                Dce,
                LogicOpt,
                ClockGating,
                Datapath,
                Map,
                Uniquify,
                Remap,
                Ties,
                Buffer
            ]
        );
    }

    /// Every stage of a run has a phase of its own around its body, the record of the stage that
    /// a flow with one `synthesize` step reads (its time, CPU time and memory). The stages a mode
    /// can leave out have an optional phase, so the view lists only those that open.
    #[test]
    fn each_stage_has_its_phase_in_the_meta() {
        for stage in StageName::ALL {
            let meta = meta_of(&[stage]);
            let listed = if stage.always_runs() {
                meta.phases
            } else {
                meta.optional_phases
            };
            assert!(listed.contains(&stage.phase()), "{stage:?}");
            assert!(stage.phase().starts_with("stage_"), "{stage:?}");
            assert!(stage.phase().ends_with(stage.name()), "{stage:?}");
        }
        let all = union_meta();
        let names: Vec<&str> = StageName::ALL.iter().map(|s| s.phase()).collect();
        let mut seen = names.clone();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), names.len(), "a phase name is used twice");
        for p in &names {
            assert!(
                all.phases.contains(p) || all.optional_phases.contains(p),
                "{p}"
            );
        }
    }

    #[test]
    fn buffering_chooses_the_tail() {
        use StageName::*;
        let off = SynthesizeParams {
            buffering: Buffering::Off,
            ..SynthesizeParams::default()
        };
        assert_eq!(
            names(&off),
            [
                Lower,
                Dce,
                LogicOpt,
                ClockGating,
                Datapath,
                Map,
                Uniquify,
                Ties
            ]
        );
        let logical = SynthesizeParams {
            buffering: Buffering::Logical,
            ..SynthesizeParams::default()
        };
        assert_eq!(
            names(&logical),
            [
                Lower,
                Dce,
                LogicOpt,
                ClockGating,
                Datapath,
                Map,
                Uniquify,
                Remap,
                Ties,
                LogicalTrees
            ]
        );
    }

    #[test]
    fn scan_adds_its_stage_after_uniquify_with_buffering_off() {
        use StageName::*;
        let off = SynthesizeParams {
            buffering: Buffering::Off,
            scan: true,
            ..SynthesizeParams::default()
        };
        assert_eq!(
            names(&off),
            [
                Lower,
                Dce,
                LogicOpt,
                ClockGating,
                Datapath,
                Map,
                Uniquify,
                Scan,
                Ties
            ]
        );
    }

    /// `uniquify` is in every default list, right after `map`, whatever `buffering` and `scan`
    /// say; a window can run it alone.
    #[test]
    fn uniquify_is_in_every_default_list_after_map() {
        use StageName::*;
        for buffering in [Buffering::Off, Buffering::Logical, Buffering::Full] {
            for scan in [false, true] {
                let p = SynthesizeParams {
                    buffering,
                    scan,
                    ..SynthesizeParams::default()
                };
                let stages = names(&p);
                let map = stages.iter().position(|s| *s == Map).unwrap();
                assert_eq!(stages[map + 1], Uniquify, "{buffering:?} scan {scan}");
                assert_eq!(stages.iter().filter(|s| **s == Uniquify).count(), 1);
            }
        }
        let explicit = SynthesizeParams {
            from: Some(Uniquify),
            to: Some(Uniquify),
            ..SynthesizeParams::default()
        };
        assert_eq!(names(&explicit), [Uniquify]);
        let named = SynthesizeParams {
            from: Some(Map),
            to: Some(Uniquify),
            ..SynthesizeParams::default()
        };
        assert_eq!(names(&named), [Map, Uniquify]);
    }

    #[test]
    fn a_window_runs_a_part_and_a_reversed_one_is_refused() {
        use StageName::*;
        let part = SynthesizeParams {
            from: Some(Map),
            to: Some(Ties),
            ..SynthesizeParams::default()
        };
        assert_eq!(names(&part), [Map, Uniquify, Remap, Ties]);
        let bad = SynthesizeParams {
            from: Some(Ties),
            to: Some(Map),
            ..SynthesizeParams::default()
        };
        assert_eq!(plan(&bad).unwrap_err().code().as_str(), "APP1460");
    }

    #[test]
    fn the_meta_is_the_union_of_the_stages() {
        let m = SynthesizeCmd.meta();
        assert_eq!(m.id, "synthesize");
        assert!(m.knobs.contains(&"synth") && m.knobs.contains(&"map"));
        assert!(m.requires.contains(&Fact::Constraints));
        assert!(m.provides.contains(&Fact::Netlist));
        let mut sorted = m.phases.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), m.phases.len(), "no phase twice");
        assert!(m.optional_phases.iter().all(|p| !m.phases.contains(p)));
    }
}
