//! The metadata of the stages `buffer` and `logical_trees` of `synthesize`. The body is
//! `sc_opt::buffering`: the passes `buffer_trial` (a trial placement, the repair of the design rules) and
//! `logical_trees` (no placement); the tree step of the committed placement alone is the pass
//! `buffer_trees`. The stage shells are not registered commands; `run_buffer_trial` and
//! `run_logical_trees` run their passes through the runner.

use craft_api::command::{Command, CommandKind, CommandMeta, Stability};
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_kernel::Ctx;
use craft_pass::{NoCheck, Pass, run_pass};
use sc_opt::buffering::{BufferOut, BufferTrial, LogicalTrees};
use sc_synth::NetlistSubject;
use schemars::JsonSchema;
use serde::Deserialize;

/// Runs `pass` on the netlist of `ctx` through the runner.
fn run_on<P: Pass<NetlistSubject, Evidence = ()>>(
    ctx: &mut Ctx,
    pass: &mut P,
) -> Result<(), Diagnostic> {
    let env = &mut ctx.env;
    sc_synth::with_subject(&mut ctx.db, |s| run_pass(env, pass, s, &NoCheck))?;
    Ok(())
}

/// Runs the pass `buffer_trial` on the netlist of `ctx` through the runner: the body of the
/// stage `buffer` of `synthesize`. `def_out` is the file for the trial placement.
///
/// # Errors
/// The errors of the pass; the design is as it was.
pub fn run_buffer_trial(ctx: &mut Ctx, def_out: Option<&str>) -> Result<BufferOut, Diagnostic> {
    let mut pass = BufferTrial {
        def_out: def_out.map(|f| {
            (
                f.to_owned(),
                &crate::write_trial_def as sc_opt::buffering::buffer::TrialDefWriter<'static>,
            )
        }),
        out: None,
    };
    run_on(ctx, &mut pass)?;
    pass.out.ok_or_else(|| {
        Diagnostic::new(
            craft_kernel::codes::SILENT_FAILURE,
            "the pass buffer_trial ended without a result",
        )
    })
}

/// Runs the pass `logical_trees` on the netlist of `ctx` through the runner: the body of the
/// stage `logical_trees` of `synthesize`.
///
/// # Errors
/// The errors of the pass; the design is as it was.
pub fn run_logical_trees(ctx: &mut Ctx) -> Result<BufferOut, Diagnostic> {
    let mut pass = LogicalTrees::default();
    run_on(ctx, &mut pass)?;
    pass.out.ok_or_else(|| {
        Diagnostic::new(
            craft_kernel::codes::SILENT_FAILURE,
            "the pass logical_trees ended without a result",
        )
    })
}

/// The parameters of the stage `buffer`. The knobs `opt`, `opt.buffer`, `synth.wire` and
/// `timing.hfn` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BufferParams {
    /// A DEF file to write the trial placement the stage ends on to: the flat design with
    /// the trial die, rows and I/O pins and every cell, the new buffers included, `PLACED` at
    /// its trial position. Not given: no file.
    #[serde(default)]
    pub def_out: Option<String>,
}

/// The stage `buffer` of `synthesize`: metadata only, not a registered command.
pub struct BufferCmd;

impl Command<Ctx> for BufferCmd {
    type Params = BufferParams;
    type Output = BufferOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "opt.buffer",
            "Buffer trees for high-fanout nets on a trial placement",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "opt",
                "opt.buffer",
                "synth",
                "run.self_check",
                "map",
                "timing",
                "wire",
                "route.estimate",
                "place.global",
                "place.mlg",
                "kernel.backend.place",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "The stage `buffer` of `synthesize`: the pass `buffer_trial`. The page `timing-driven/sizing-and-buffering` describes the trees and the repair. With `opt.buffer.setup` the stage ends with the setup repair of the phase `setup` of `optimize` on the trial placement, timed with its Steiner wires; the output `setup` has the worst and total setup slack before and after on that placement (the slack with wires that synthesis hands over), the resizes and the area. Without it the stage reports no slack with wires.",
        )
        .with_analyses(&["timing"])
        .with_diagnostics(&[
            "OPT0090", "OPT0091",
            "APP1426",
            "OPT0001", "OPT0002", "DB0225", "OPT0004", "OPT0005", "OPT0141", "OPT0150", "OPT0297", "OPT0010", "OPT0011",
            "OPT0012", "OPT0013", "OPT0014", "OPT0015", "OPT0016", "OPT0110", "OPT0017", "OPT0018", "OPT0300", "OPT0301", "OPT0302", "OPT0020",
            "OPT0021", "OPT0022", "OPT0023", "OPT0024", "OPT0028", "OPT0029", "OPT0030", "OPT0031", "OPT0032", "OPT0036", "OPT0037", "OPT0038", "OPT0039", "OPT0040", "OPT0045", "DEF0201", "DEF0202", "DEF0203", "DEF0205", "DEF0206", "DEF0207", "DEF0208", "DEF0210", "DEF0211", "DEF0212", "FLP0010", "FLP0040", "FLP0045", "FLP0173", "FLP0176", "FLP0178", "FLP0048", "IO0002", "TIM0419", "KRN0002",
            "KRN0003", "OPT0025", "OPT0026", "OPT0027", "OPT0044", "OPT0117", "OPT0119", "OPT0128", "OPT0129", "OPT0130", "OPT0134", "OPT0135",
            "OPT0123", "OPT0125", "OPT0126", "OPT0142", "OPT0143", "OPT0144", "OPT0148", "OPT0231", "OPT0152", "OPT0153", "OPT0094", "OPT0116", "OPT0151",
            "OPT0238", "OPT0239", "OPT0240", "DB0229", "DB0230", "DB0231", "DB0232",
        ])
        .with_outputs(&["def_out"])
        .with_phases(&["build", "verify", "commit", "repair"])
        .with_optional_phases(&[
            "trial", "density", "global", "mlg", "filler", "cgp", "timing", "classify", "trees",
            "rules", "propose", "resolve", "edit", "read", "sync", "update", "clamp", "paths", "undo",
            "unit_boundary", "unit_frames", "unit_top", "unit_rules", "unit_blocks",
            "unit_write_back", "unit_reread",
        ])
        .with_progress(&[
            ("trees", "nets"),
                        ("global", "iterations"),
            ("filler", "iterations"),
            ("cgp", "iterations"),
        ])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: BufferParams) -> Result<BufferOut, Diagnostic> {
        run_buffer_trial(ctx, p.def_out.as_deref())
    }
}

/// The parameters of the stage `logical_trees`: none. The knobs `opt`, `opt.buffer`, `timing`,
/// `timing.hfn`, `map` and `synth` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogicalTreesParams {}

/// The stage `logical_trees` of `synthesize`: metadata only, not a registered command.
pub struct LogicalTreesCmd;

impl Command<Ctx> for LogicalTreesCmd {
    type Params = LogicalTreesParams;
    type Output = BufferOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "opt.logical_trees",
            "Buffer trees for the nets one stage of the largest buffer cannot carry, before placement",
            CommandKind::Mutation,
            Stability::Experimental,
            &[
                "opt",
                "opt.buffer",
                "synth",
                "run.self_check",
                "map",
                "timing",
                "wire",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description("The stage `logical_trees` of `synthesize`: the pass `logical_trees`.")
        .with_analyses(&["timing"])
        .with_diagnostics(&[
            "OPT0090", "OPT0091",
            "APP1426",
            "OPT0001", "OPT0002", "DB0225", "OPT0004", "OPT0005", "OPT0141", "OPT0150", "OPT0297", "OPT0010", "OPT0011", "OPT0012",
            "OPT0013", "OPT0015", "OPT0016", "OPT0110", "OPT0017", "OPT0018", "OPT0300", "OPT0301", "OPT0302", "OPT0021", "OPT0022",
            "OPT0023", "OPT0024", "OPT0028", "OPT0031", "OPT0032", "OPT0039", "OPT0040",
            "OPT0088", "OPT0089",
            "KRN0002", "KRN0003",
        ])
        .with_phases(&["build", "verify", "commit"])
        .with_optional_phases(&["timing", "classify", "trees"])
        .with_progress(&[("trees", "nets")])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints],
            &[],
            &[Fact::Placed, Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, _: LogicalTreesParams) -> Result<BufferOut, Diagnostic> {
        run_logical_trees(ctx)
    }
}
