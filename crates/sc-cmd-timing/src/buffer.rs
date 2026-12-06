//! The buffering commands: `opt.repair_design` (parameters, metadata and the call of the body) and
//! the metadata of the stages `buffer` and `logical_trees` of `synthesize`. The body is
//! `sc_opt::buffering`: the passes `buffer_trial` (a trial placement, the repair rounds) and
//! `logical_trees` (no placement) for the stages, the committed placement for `opt.repair_design`;
//! the tree step of the committed placement alone is the pass `buffer_trees`. The stage shells
//! are not registered commands; `run_buffer_trial` and `run_logical_trees` run their passes
//! through the runner.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_opt::buffering::{BufferOut, BufferTrial, Extra, LogicalTrees, Select, run_with};
use sc_pass::{NoCheck, Pass, run_pass};
use sc_synth::NetlistSubject;
use schemars::JsonSchema;
use serde::Deserialize;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(RepairDesignCmd));
}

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
            sc_kernel::codes::SILENT_FAILURE,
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
            sc_kernel::codes::SILENT_FAILURE,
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
                "place.global",
                "place.mlg",
                "kernel.backend.place",
                "kernel.backend.sta",
            ],
            &[],
        )
        .with_description(
            "The stage `buffer` of `synthesize`: the pass `buffer_trial`. The page `timing-driven/sizing-and-buffering` describes the trees and the repair rounds.",
        )
        .with_analyses(&["timing"])
        .with_diagnostics(&[
            "OPT0090", "OPT0091",
            "APP1426",
            "OPT0001", "OPT0002", "OPT0003", "OPT0004", "OPT0005", "OPT0006", "OPT0007", "OPT0008",
            "OPT0009", "OPT0019", "OPT0010", "OPT0011",
            "OPT0012", "OPT0013", "OPT0014", "OPT0015", "OPT0016", "OPT0017", "OPT0018", "OPT0020",
            "OPT0021", "OPT0022", "OPT0023", "OPT0024", "OPT0028", "OPT0029", "OPT0030", "OPT0031", "OPT0032", "OPT0033", "OPT0034", "OPT0035", "OPT0036", "OPT0037", "OPT0038", "OPT0039", "OPT0040", "OPT0045", "DEF0201", "DEF0202", "DEF0203", "DEF0205", "DEF0206", "DEF0207", "DEF0208", "DEF0210", "DEF0211", "DEF0212", "FLP0010", "FLP0040", "FLP0045", "FLP0047", "FLP0048", "IO0002", "TIM0419", "FLP0044", "KRN0002",
            "KRN0003",
        ])
        .with_outputs(&["def_out"])
        .with_phases(&["build", "verify", "commit", "repair"])
        .with_optional_phases(&[
            "trial", "density", "global", "mlg", "filler", "cgp", "timing", "classify", "trees",
            "rules", "propose", "resolve", "edit",
        ])
        .with_progress(&[
            ("trees", "nets"),
            ("repair", "rounds"),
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

/// The parameters of `opt.repair_design`. The knobs `opt`, `opt.buffer` and `timing` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct RepairDesignParams {
    /// Put the buffers the command inserted and the cells it resized on the nearest free sites
    /// at the end, and move no other cell (for a legal placement; note `OPT0044`). Not given or
    /// false: new buffers stay where the trees put them, for a later `place.legalize`.
    #[serde(default)]
    pub legalize_changed: bool,
}

pub(crate) struct RepairDesignCmd;

impl Command<Ctx> for RepairDesignCmd {
    type Params = RepairDesignParams;
    type Output = BufferOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "opt.repair_design",
            "Repair the design rules on the placement and take out buffers not needed",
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
        .with_description(
            "The design-rule repair of the stage `buffer` of `synthesize` on the committed placement, as a flow runs it after global placement (remove buffers, place, repair, legalise). It needs a placed, uniquified design and constraints; the timer uses the Steiner wire model of `timing.wire = steiner` with the delay mode and wire RC of the knobs.\n\n\
            First the trees of buffers that an earlier design-rule step inserted (marked `Repair` in the database) are taken out where a net the tree drives violates a design rule as it is (the limits without `opt.buffer.slew_margin` and `opt.buffer.cap_margin`; `OPT0039` for a tree that cannot be taken out, `OPT0040` for the independent check of the edit); a tree whose nets meet the limits stays and a net of it above the margin is repaired where it is, so a second run on its own output finds nothing to take out when the first left no violation on such a net. A net of a kept tree that is above the margin and not above the limit may be left (`OPT0006`, `OPT0034`). Then the nets at `timing.hfn.threshold` terminals get trees and the violations left are repaired in rounds, as in the stage `buffer` of `synthesize`: each new buffer is committed `Placed` at the place the tree gave it, which the legaliser makes legal afterwards.\n\n\
            Then the inserted buffers that are no longer needed are taken out again (recovery). A buffer is a candidate when the driver above it, given the buffer's loads, still meets its capacitance, transition and fanout limits by the stage estimate. Candidates are taken in passes: each pass takes, in instance order, those whose input net no other candidate of the pass drives, takes them out in one transaction and keeps the edit when for each of them no class of the net of the driver above, or of a net that a cell of the loads of that net or of the buffer drives, is above its limit by more than before (the late slews, the load and the fanout load by the timer), and the worst late slack at that driver is not below the lesser of its value before and zero; otherwise the edit is undone and tried again without the buffers that got worse, until an edit is kept or none is left. The candidates a wave leaves out (a buffer behind another candidate) are the next wave when it takes nothing out. The passes stop when one takes nothing out, so a second run takes nothing out either (`OPT0043` if an undo fails). A candidate whose driver is a port is not tried.\n\n\
            With `legalize_changed` the buffers the command inserted and the cells it resized then go to the nearest free sites by Abacus in the scope of named cells, in one transaction: the placement uses the window scope: the cells around a changed cell may move to make room (the output `neighbours_moved` counts them) and the repeaters and gates of a live clock tree are held. When the design is not legal apart from the changed cells, the window result is not legal or the scope fails, the note `OPT0056` says so and the changed cells go to free sites with no other cell moving (they must then not overlap the other cells; the cells it places are checked, `PLC0604`). The note `OPT0044` gives the moves; the output `legalized` the count, the moves and the wirelength after it. The design rules in the output are those after it (one more check when the recovery or the placement changed the design).\n\n\
            `opt.buffer.topology` is not read (`OPT0042` when it is set). A failed run leaves the design as it was.",
        )
        .with_examples(const { &[Example::flow(
            "Repair a small placed design",
            r#"[knobs]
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
command = "opt.repair_design"
params = {}
"#,
        )] })
        .with_see_also(&["synthesize", "place.legalize", "timing.drc"])
        .with_analyses(&["timing"])
        .with_diagnostics(&[
            "OPT0090", "OPT0091",
            "APP1426",
            "OPT0001", "OPT0002", "OPT0003", "OPT0004", "OPT0005", "OPT0006", "OPT0007", "OPT0008",
            "OPT0009", "OPT0019", "OPT0010", "OPT0011", "OPT0012", "OPT0013", "OPT0014", "OPT0016", "OPT0045",
            "OPT0017", "OPT0018", "OPT0020", "OPT0021", "OPT0022", "OPT0023", "OPT0024", "OPT0028",
            "OPT0029", "OPT0030", "OPT0031", "OPT0032", "OPT0033", "OPT0034", "OPT0039", "OPT0040",
            "OPT0042", "OPT0043", "OPT0044", "PLC0601", "PLC0602", "PLC0603", "PLC0604", "TIM0419",
            "KRN0002", "KRN0003",
        ])
        .with_phases(&["build", "verify", "commit", "repair", "recover"])
        .with_optional_phases(&[
            "timing", "classify", "trees", "rules", "propose", "resolve", "edit", "candidates", "tries",
            "sync", "watch", "slack", "undo", "legalize",
        ])
        .with_progress(&[("trees", "nets"), ("repair", "rounds"), ("recover", "passes")])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: RepairDesignParams) -> Result<BufferOut, Diagnostic> {
        sc_timing::ctx::note_first_scenario_in(&mut ctx.cx(), "opt.repair_design");
        run_with(
            &mut ctx.cx(),
            true,
            &mut Extra {
                repair: true,
                overlay_out: None,
                overlay_in: None,
                legalize_changed: p.legalize_changed,
                trees_only: false,
                select: Select::Threshold,
                logical: false,
            },
        )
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
            "OPT0001", "OPT0002", "OPT0003", "OPT0004", "OPT0005", "OPT0010", "OPT0011", "OPT0012",
            "OPT0013", "OPT0015", "OPT0016", "OPT0017", "OPT0018", "OPT0021", "OPT0022",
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
