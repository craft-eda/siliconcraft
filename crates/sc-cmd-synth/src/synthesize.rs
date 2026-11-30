//! `synthesize`: the Word IR to a mapped, tied and buffered netlist, one default pipeline.
//!
//! The command is a table of stages and nothing else. A stage is a step (a function that reads
//! the design and commits it: `remap`, `logical_trees`, `buffer`) or a body that runs hosted passes through `sc_pass`: `dce` (`seq_constprop`,
//! `scorr`, `dce`), `logic_opt`, `clock_gating`, `datapath`, `uniquify` and `ties` through
//! `sc_pass::run_pass`, and `lower` and `map` through `sc_pass::run_transition`, because they
//! change the IR (Word to Bit, Bit to netlist). The hosted passes are declared in
//! `pipelines.rs`, and a `pipeline` key of the step names them as one text with a segment for
//! each IR: `word(lower),bit(seq_constprop,scorr,dce,logic_opt,clock_gating,datapath,techmap),
//! netlist(uniquify,insert_ties)`. What a stage does besides its passes (the merge
//! and the copy of the instances after `lower`, the output counts) edits the design and is the
//! body of the stage. The command adds the order, the choice of the tail by `buffering` and
//! the window `from` and `to` that a flow with a step between two stages (scan insertion) uses.
//! The knobs, diagnostics, phases and facts of the command are the union of its stages, built
//! once from their metas.

use std::sync::OnceLock;

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::clock_gate::{ClockGateCmd, ClockGateParams, ClockGateRun};
use super::datapath::{Datapath, DatapathCmd, DatapathParams};
use super::logic_opt::{LogicOptCmd, LogicOptParams, LogicOptimisation};
use super::lower::{LowerCmd, LowerParams, Lowering};
use super::map::{MapCmd, MapParams, Mapping};
use super::remove_unread::{RemoveUnreadCmd, RemoveUnreadParams, UnreadRemoval};
use super::tie::{InsertTiesCmd, InsertTiesParams, TiesInserted};
use crate::uniquify::{DesignUniquified, DesignUniquifyParams, UniquifyCmd};
use sc_cmd_timing::{
    BufferCmd, BufferOut, BufferParams, LogicalTreesCmd, LogicalTreesParams, RemapTimingCmd,
    RemapTimingOut, RemapTimingParams,
};

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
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
    /// The timing remap, tie cells and `opt.buffer` on a trial placement.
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
    /// One copy of every module that is instantiated more than once.
    Uniquify,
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
    const ALL: [StageName; 11] = [
        StageName::Lower,
        StageName::Dce,
        StageName::LogicOpt,
        StageName::ClockGating,
        StageName::Datapath,
        StageName::Map,
        StageName::Uniquify,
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
            StageName::Remap => "remap",
            StageName::Ties => "ties",
            StageName::LogicalTrees => "logical_trees",
            StageName::Buffer => "buffer",
        }
    }

    /// True when the stage runs with `buffering`.
    fn runs_with(self, buffering: Buffering) -> bool {
        match self {
            StageName::Uniquify | StageName::Remap => buffering != Buffering::Off,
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

/// Runs one stage and stores its output.
fn run_stage(stage: StageName, ctx: &mut Ctx, out: &mut Synthesis) -> Result<(), Diagnostic> {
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
        StageName::Map => out.map = Some(MapCmd.run(ctx, MapParams::default())?),
        StageName::Uniquify => {
            out.uniquify = Some(UniquifyCmd.run(ctx, DesignUniquifyParams {})?);
        }
        StageName::Remap => {
            out.remap = Some(RemapTimingCmd.run(ctx, RemapTimingParams::default())?);
        }
        StageName::Ties => {
            out.ties = Some(InsertTiesCmd.run(ctx, InsertTiesParams::default())?);
        }
        StageName::LogicalTrees => {
            out.logical_trees = Some(LogicalTreesCmd.run(ctx, LogicalTreesParams::default())?);
        }
        StageName::Buffer => out.buffer = Some(BufferCmd.run(ctx, BufferParams::default())?),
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
        .filter(|s| *s >= from && *s <= to && s.runs_with(params.buffering))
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

/// The meta of `synthesize` for `stages`: the union of their metas.
fn meta_of(stages: &[StageName]) -> CommandMeta {
    let metas: Vec<CommandMeta> = stages.iter().map(|s| s.body_meta()).collect();
    let (mut knobs, mut diagnostics, mut phases, mut optional) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let (mut analyses, mut progress): (Vec<&str>, Vec<(&str, &str)>) = (Vec::new(), Vec::new());
    for m in &metas {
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
    for m in &metas {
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
    // The facts: a stage needs what no earlier stage made, and what a later stage breaks or
    // makes again replaces what an earlier one did.
    let (mut requires, mut provides, mut invalidates): (Vec<Fact>, Vec<Fact>, Vec<Fact>) =
        (Vec::new(), Vec::new(), Vec::new());
    for m in &metas {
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
        `buffering` chooses the end of the pipeline: `off` stops after the tie cells, `logical` builds the logical buffer trees and `full` (the default) runs `opt.buffer`. `from` and `to` run a part of the pipeline, for a flow that puts a step (scan insertion, for example) between two stages. The constraints (`io.read_sdc`) come before the command: the choice of the adders reads them.\n\n\
        Every stage is a pass or a pipeline of passes of the registered kinds; the knobs, the codes and the metrics are those of the stages. A stage that fails ends the command, and the design is as it was before the command.",
    )
    .with_examples(const { &[
        Example::flow(
            "Synthesize a register behind a select",
            r#"[[step]]
path = "load"
command = "lib.load"
params = { corner = "tt", sclib = ["out/help/hd.sclib"] }

[[step]]
path = "rtl"
command = "read"
params = { sources = ["crates/sc-app/help/data/sel_reg.sv"], compilation_unit = "single" }

[[step]]
path = "elaborate"
command = "elaborate"
params = { top = ["sel_reg"] }

[[step]]
path = "constraints"
command = "io.read_sdc"
params = { files = ["crates/sc-app/help/data/sel_reg.sdc"] }

[[step]]
path = "synthesize"
command = "synthesize"
params = { buffering = "off" }
"#,
        ).with_worker(),
    ]})
    .with_see_also(&["elaborate", "io.read_sdc", "synth.check", "place.global"])
    .with_diagnostics(leak(diagnostics))
    .with_cancellable(true)
    .with_phases(leak(phases))
    .with_optional_phases(leak(optional))
    .with_progress(leak(progress))
    .with_analyses(leak(analyses))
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
        // The commits of the stages, to take back when a later stage fails.
        let start = ctx.env.analyses.mark(&mut ctx.db, &mut []);
        let mut out = Synthesis::default();
        let r = stages.into_iter().try_for_each(|stage| {
            ctx.env.job.check()?;
            run_stage(stage, ctx, &mut out)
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

    #[test]
    fn buffering_chooses_the_tail() {
        use StageName::*;
        let off = SynthesizeParams {
            buffering: Buffering::Off,
            ..SynthesizeParams::default()
        };
        assert_eq!(
            names(&off),
            [Lower, Dce, LogicOpt, ClockGating, Datapath, Map, Ties]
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
