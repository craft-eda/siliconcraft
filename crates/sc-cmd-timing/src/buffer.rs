//! The buffering commands `opt.buffer`, `opt.repair_design` and `opt.logical_trees`: parameters
//! and metadata. The body is `sc_opt::buffering` (one function for the trial placement of
//! `opt.buffer`, the committed placement of `opt.repair_design` and no placement of
//! `opt.logical_trees`); the tree step of the committed placement alone is the pass
//! `buffer_trees` there.

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_kernel::Ctx;
use sc_opt::buffering::{BufferOut, Extra, Select, run_with};
use schemars::JsonSchema;
use serde::Deserialize;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(BufferCmd));
    reg.add(Box::new(RepairDesignCmd));
    reg.add(Box::new(LogicalTreesCmd));
}

/// The parameters of `opt.buffer`. The knobs `opt`, `opt.buffer`, `synth.wire` and
/// `timing.hfn` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BufferParams {
    /// A DEF file to write the trial placement the command ends on to: the flat design with
    /// the trial die, rows and I/O pins and every cell, the new buffers included, `PLACED` at
    /// its trial position. Not given: no file.
    #[serde(default)]
    pub def_out: Option<String>,
}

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
            "Builds a buffer tree for each net with at least `timing.hfn.threshold` load terminals, so that the stage of every driver meets the capacitance, transition and fanout limits of the library and the constraints. It needs a uniquified design (the `uniquify` stage of `synthesize`, `OPT0003`).\n\n\
            With `opt.buffer.topology = placed` the command runs the trial placement of `place.trial` itself (the knobs `synth.wire`, `place.global` and `place.mlg`; nothing is committed for it) and times the design on it. With `logical` every sink is taken at its driver and loads are the sum of the pin capacitances (`OPT0015`). With `opt.buffer.mode = drc` no tree is built for the nets at the threshold (`OPT0014`) and only the violations are repaired.\n\n\
            A net is read per module segment: the part of the net inside one module. Trees are built per segment; a port is never rebound, so a module keeps its ports. In each segment the sinks are cut into clusters along the depth-first order of their Steiner tree; a cluster ends where one more sink would break a limit, taken at `opt.buffer.limit_share` of the limit, for the load, the worst slew and the fanout of one stage of the largest allowed buffer. A cluster is also cut where its load would pass `opt.fanout_gain` times the input capacitance of the largest buffer (0 takes `map.gain`). Each cluster gets the smallest buffer whose stage meets the limits (`opt.buffer.limit_share` times the capacitance, transition and fanout limits); the gain target does not enter this choice. The output lists the buffers and their area by library cell (`by_cell`, `area_by_cell`, and for the repair `repair.by_cell`). Levels repeat on the buffer inputs until they fit the driver, and each level must reduce their number; when terminals are too far apart for one stage, buffers are put along the Steiner edges between them (repeaters, by dynamic programming), and what still cannot be met is `OPT0018` with the reason. When the driver is in a child module and most sinks are outside it, the sinks of the outer module are clustered first, and a buffer between the driver and the net bound to the port of the child carries their load. If the output ports of a module on one net put more load on it than one stage drives, the module gets one new output port (`opt.buffer.punch`, `OPT0032`): the loads behind the ports that lead to nets of the parent module that can move and have a load are joined on one new net there, which has its own tree, and a buffer drives the new port from the net. The former ports keep their pins on nets left without a load. Fixed loads that fit one stage but lie too far from the driver get a buffer at their centroid that drives the port net, and the driver reaches its input through the usual levels and repeaters. Where none of this is possible (the top module, fewer than two such ports, the rest still above one stage), the fixed loads stay on the net over their limit and the rest of the net gets its tree (`OPT0024`, naming the limit that fails with its value). A sink that no buffer can drive goes alone behind the largest buffer (`OPT0016`).\n\n\
            With `opt.buffer.builder = vg`, a net that is one plain segment with at most `opt.buffer.dp_sinks` sinks is solved by dynamic programming over its Steiner tree with candidate buffer positions along its edges, a fraction of the critical length of the buffers apart (`opt.buffer.dp_segments`, never closer than `opt.buffer.dp_step_um`): the least buffer area that meets the limits, or with `opt.buffer.mode = full` the largest required time at the driver. Larger nets are `OPT0017` and go to the clustering; a net with no solution within the limits is `OPT0031`. In mode `full` the clustering keeps the sinks with a slack below `opt.critical_slack` out of the clusters.\n\n\
            Nets of the clock network, ideal nets, constant nets, nets with several drivers, a fixed driver or a three-state driver, and nets with a segment in a module of a multiply instantiated block are left out and counted (`OPT0010` to `OPT0013`, `OPT0021` to `OPT0023`, `OPT0028`). The buffers are the cells of `opt.buffers`, or every buffer of the library set that `synth.dont_use` and the Liberty `dont_use` flag do not exclude. New cells are named `g<k>` and new nets `sc_hfn<k>`; both are unplaced.\n\n\
            Trees of buffers that a design-rule step inserted before (marked `Repair` in the database) are taken out first where a net they drive violates a design rule as it is (without the margins) on the trial placement (`OPT0039` for a tree that stays, `OPT0040` for the check of that edit), so a second run builds instead of stacking. With `run.self_check` on, all trees are checked by an independent check of the edit (`OPT0004`) before they are committed in one transaction in net ID order. The result is the same at any thread count. Then the design rules are repaired in rounds, at most `opt.buffer.rounds`. One timer serves the command: each round brings it up to date with the moves of the round before (it is built again only for an edit it cannot patch, such as a new port), checks the design on the trial placement and handles the nets that violate, per net in the order capacitance, transition, fanout: the driver goes to the first strictly larger cell of its family that meets the limits, else the net gets a tree once, else the driver goes to the first larger cell that fixes the first violating class. Moves that touch the same driver, net or input net are decided by the lowest class and net (`sc_kernel::commit_round`); the rest of the moves of a round are, with `run.self_check` on, checked by the independent check of the edit and committed in one transaction. The loop stops when nothing violates, when a round changes nothing (`OPT0019`: every move is strictly monotone, so they run out) or at the round limit (`OPT0009`). Each violation that is left is reported (`OPT0006` transition, `OPT0007` capacitance, `OPT0008` fanout), a violating net with no move left and no note of its tree gets the reason (`OPT0034`), and the drivers of data nets whose load is left above the gain range of the delay fit of one of their arcs, where estimate mode clamps the delay and slew, are counted (`opt.buffer.repair.total.gain_overloads`, `repair.gain_overloads`) and reported in one warning with the ten worst (`OPT0033`). The timer of the command reads the delays and slews from the Liberty tables whatever `timing.delay_calc` says: estimate mode caps the slew of a driver above the gain range of its fit, so a check in that mode cannot see its transition. The stage estimates of the trees and of the repair read the same tables, the estimate of a driver with the slew the timer has at each of its input pins, else the transition limit the check applies there. The wire RC is that of the knobs `wire.*`. The timer builds no wire for a constant net, and gives a net with at least `timing.hfn.threshold` load terminals the strip bound of its wire instead of a Steiner tree (`TIM0419`): a length and load at or above those of the minimum tree, at a cost linear in the pins. The fanout limit is `set_max_fanout`, else the Liberty limit, else `opt.max_fanout`. The result lists the counts per class before the trees, after them and after the repair, and the moves of each round. A failed run leaves the design as it was.\n\n\
            With `def_out` the command writes the trial placement it ends on, the one of the last count, as DEF 5.8: the flat design (every module instance expanded, cells named by the path of instance names joined with `/` and the local name) with the trial die, rows and I/O pins and every cell, the new buffers included, `PLACED` at its trial position. The positions are not legal and not on the rows or sites. The routing tracks are those of `floorplan.init` without track rules on the trial die (note `FLP0045`). The notes of the track rules and of the DEF writer are reported. It needs `opt.buffer.topology = placed` (`OPT0036`) and a design without a floorplan or placement (`OPT0037`); a cell without a trial place (`OPT0038`) or a design the DEF writer refuses takes the changes of the command back. The file changes nothing else: the design, the result and the metrics are those of the run without it. The statistics in the output count every module instance, and `logic_depth` is the largest depth of one module: paths that cross a module boundary are not followed.",
        )
        .with_examples(const { &[Example::flow(
            "Buffer the nets of two or more sinks of a small netlist",
            r#"[knobs]
"synth.wire.site" = ["unithd"]
"synth.wire.io_layers_horizontal" = ["met3"]
"synth.wire.io_layers_vertical" = ["met2"]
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
path = "uniquify"
command = "synthesize"
params = { from = "uniquify", to = "uniquify" }

[[step]]
path = "buffer"
command = "opt.buffer"
params = {}
"#,
        )] })
        .with_see_also(&["place.trial", "timing.drc", "synthesize"])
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
        sc_timing::ctx::note_first_scenario_in(&mut ctx.cx(), "opt.buffer");
        sc_opt::buffering::buffer::run(
            &mut ctx.cx(),
            false,
            false,
            p.def_out.as_deref().map(|f| {
                (
                    f,
                    &crate::write_trial_def as sc_opt::buffering::buffer::TrialDefWriter<'_>,
                )
            }),
        )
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
            "The design-rule repair of `opt.buffer` on the committed placement, as a flow runs it after global placement (remove buffers, place, repair, legalise). It needs a placed, uniquified design and constraints; the timer uses the Steiner wire model of `timing.wire = steiner` with the delay mode and wire RC of the knobs.\n\n\
            First the trees of buffers that an earlier design-rule step inserted (marked `Repair` in the database) are taken out where a net the tree drives violates a design rule as it is (the limits without `opt.buffer.slew_margin` and `opt.buffer.cap_margin`; `OPT0039` for a tree that cannot be taken out, `OPT0040` for the independent check of the edit); a tree whose nets meet the limits stays and a net of it above the margin is repaired where it is, so a second run on its own output finds nothing to take out when the first left no violation on such a net. A net of a kept tree that is above the margin and not above the limit may be left (`OPT0006`, `OPT0034`). Then the nets at `timing.hfn.threshold` terminals get trees and the violations left are repaired in rounds, as in `opt.buffer`: each new buffer is committed `Placed` at the place the tree gave it, which the legaliser makes legal afterwards.\n\n\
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
        .with_see_also(&["opt.buffer", "place.legalize", "timing.drc"])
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

/// The parameters of `opt.logical_trees`. The knobs `opt`, `opt.buffer`, `timing`,
/// `timing.hfn`, `map` and `synth` steer it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogicalTreesParams {
    /// Which nets get a tree: `stage` (the default) or `threshold`, see `buffer_trees`.
    #[serde(default = "stage_default")]
    pub select: Select,
}

fn stage_default() -> Select {
    Select::Stage
}

impl Default for LogicalTreesParams {
    fn default() -> Self {
        LogicalTreesParams {
            select: Select::Stage,
        }
    }
}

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
        .with_description(
            "The tree step of `opt.buffer` before any placement, and nothing else. Every sink is taken at its driver and loads are the sum of the pin capacitances (`OPT0015`), whatever `opt.buffer.topology` says; the timer uses no wire model. It needs a uniquified design (`OPT0003`) and constraints, and no placement. The nets that get a tree come from `select`: `stage` (the default) takes the nets with at least two load terminals that one stage of the largest allowed buffer cannot carry (`OPT0088`), `threshold` the nets at `timing.hfn.threshold` terminals. The rule reads no slack and no required time. The root of a tree of that rule has to meet the limits of its driver and be one stage of the largest buffer, so a net that one stage cannot carry gets at least two buffers at the leaf level. The command reads neither `opt.buffer.mode` nor `opt.buffer.topology`; a value of either other than its default is ignored with the note `OPT0089`. The largest allowed buffer follows `opt.buffers`, `synth.dont_use` and the Liberty `dont_use` flag.\n\n\
            The trees are committed in one transaction in net ID order after the independent check of the edit (`OPT0004`, with `run.self_check` on). The new buffers are unplaced, named `g<k>` on nets `sc_hfn<k>`, and marked as inserted by a design-rule step, so `remove_buffers` takes them out again; the command invalidates the placement facts, so no placed step runs on them before a placement. The result is the same at any thread count. A failed run leaves the design as it was.",
        )
        .with_examples(const { &[Example::flow(
            "Build the logical buffer trees of a small netlist",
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
path = "uniquify"
command = "synthesize"
params = { from = "uniquify", to = "uniquify" }

[[step]]
path = "trees"
command = "opt.logical_trees"
params = {}
"#,
        )] })
        .with_see_also(&["opt.buffer", "synthesize"])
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

    fn run(&self, ctx: &mut Ctx, p: LogicalTreesParams) -> Result<BufferOut, Diagnostic> {
        sc_timing::ctx::note_first_scenario_in(&mut ctx.cx(), "opt.logical_trees");
        run_with(
            &mut ctx.cx(),
            false,
            &mut Extra {
                repair: false,
                overlay_out: None,
                overlay_in: None,
                legalize_changed: false,
                trees_only: true,
                select: p.select,
                logical: true,
            },
        )
    }
}
