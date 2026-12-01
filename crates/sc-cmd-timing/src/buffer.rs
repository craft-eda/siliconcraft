//! `opt.buffer`: buffer trees for the high-fanout nets of a design, on a trial placement.
//!
//! The command runs the trial placement itself, times the design on it, reads the nets at
//! `timing.hfn.threshold` terminals, builds a tree for each in parallel (`sc_opt::build_net`)
//! and commits all trees in one transaction, in net ID order, after the independent
//! self-check. The design rules that are left are then repaired in rounds (`repair.rs`).
//! Nothing is committed on any error.
//!
//! Memory: the timer and the estimator of the command (`drc_view::Timers`, built once and synced
//! by the repair rounds), the hierarchy index of the command (built once, patched by each
//! commit), the trial placement, the segments of the selected nets, and per thread the arrays of the net it works on (see
//! `sc_opt::run`). The plans of all nets are held until the commit.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::command::{Command, CommandKind, CommandMeta, Example, Stability};
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs as _;
use sc_buffer::BuildKnobs;
use sc_core::geom::Orient;
use sc_core::id::{LibCellId, ModuleId};
use sc_db::{LibSet, Snapshot};
use sc_kernel::{Ctx, try_map, try_map_costed};
use sc_opt::codes::{
    BUFFERED, LOGICAL, MODE_DRC, SKIP_CLOCK, SKIP_CONSTANT, SKIP_FIXED, SKIP_GUARDED, SKIP_IDEAL,
    SKIP_MULTI, SKIP_SHAPE, SKIP_TRISTATE, TRIAL_DEF_LOGICAL,
};
use sc_opt::{Hier, HierDelta, Names, OptBufferKnobs, OptKnobs, build_net, usable_buffers};
use sc_synth::{DontUse, WireTrialKnobs};
use sc_timing::wire::steiner_knobs;
use sc_timing::{HfnKnobs, TimingKnobs, WireKnobs};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use super::drc_view::{DrcCounts, Ready, TimerCfg, knobs as timer_knobs};
use super::place_changed::{ChangedPlaced, place_changed};
use super::recover::{RecoverIn, RecoveryOut, recover};
use super::remove::{Commit, RemovalOut, inserted, remove_trees};
use super::repair::{Drv, RepairIn, RepairOut, RepairState, apply_placed, no_tree_why, repair};
use super::source::{NetJob, Skip, Source};
use super::trial_def;
use sc_kernel::fail;
use sc_opt::HierState;
use sc_opt::buffers::buffer_list;
use sc_opt::trial::trial_placement;
use sc_synth::stats::{NetlistStats, netlist_stats};
use sc_timing::StepTimers;
use sc_timing::stage::StageWire;

pub(super) fn add(reg: &mut dyn sc_api::command::Registry<sc_kernel::Ctx>) {
    reg.add(Box::new(BufferCmd));
    reg.add(Box::new(RepairDesignCmd));
    reg.add(Box::new(BufferTreesCmd));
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

/// The nets that were left out, by reason.
#[derive(Debug, Default, Serialize, JsonSchema)]
pub struct Skipped {
    /// Nets driven from the clock network (`OPT0010`).
    pub clock: u64,
    /// Nets of ideal networks (`OPT0011`).
    pub ideal: u64,
    /// Nets with a fixed driver (`OPT0012`).
    pub fixed: u64,
    /// Nets with several drivers (`OPT0013`).
    pub multi_driver: u64,
    /// Nets with a three-state driver (`OPT0021`).
    pub three_state: u64,
    /// Constant nets (`OPT0022`).
    pub constant: u64,
    /// Nets with a segment in a guarded module (`OPT0023`).
    pub guarded: u64,
    /// Nets with no driver, a bidirectional terminal or outside the hierarchy (`OPT0028`).
    pub shape: u64,
}

/// The output of `opt.buffer`.
#[derive(Debug, Serialize, JsonSchema)]
pub struct BufferOut {
    /// The nets at the threshold.
    pub nets_selected: u64,
    /// The nets that got a tree.
    pub nets_buffered: u64,
    /// The buffers inserted.
    pub buffers: u64,
    /// The buffers inserted, by library cell.
    pub by_cell: BTreeMap<String, u64>,
    /// The area of the buffers inserted, by library cell, in um^2.
    pub area_by_cell: BTreeMap<String, f64>,
    /// The area of the buffers in um^2.
    pub buffer_area_um2: f64,
    /// The most levels of any tree.
    pub max_levels: u32,
    /// The work units of the dynamic programs (`opt.buffer.builder = vg` and repeaters).
    pub vg_work: u64,
    /// The candidate positions of the dynamic programs.
    pub vg_candidates: u64,
    /// The largest load left on the root of a tree, in fF.
    pub max_root_load_ff: f64,
    /// The nets left out.
    pub skipped: Skipped,
    /// The violations on the trial placement before the trees, `null` if no wire model is used.
    pub drc_before: Option<DrcCounts>,
    /// The violations on the trial placement after the trees, before the repair.
    pub drc_trees: Option<DrcCounts>,
    /// The violations on the end placement: after the repair, and after the recovery and the
    /// legalisation when they changed the design.
    pub drc_after: Option<DrcCounts>,
    /// The repair of the violations.
    pub repair: Option<RepairOut>,
    /// The inserted buffer trees taken out first because a net of theirs violates a design
    /// rule, `null` when the design has no inserted buffer.
    pub removal: Option<RemovalOut>,
    /// The inserted buffers taken out after the repair (`opt.repair_design` only).
    pub recovery: Option<RecoveryOut>,
    /// The placement of the changed cells on free sites (`opt.repair_design` with
    /// `legalize_changed` only).
    pub legalized: Option<ChangedPlaced>,
    /// The statistics of the netlist after the command: `netlist.*` counts every module instance, a module instantiated `n` times counts `n` times; `netlist.ports` are the ports of the top module and `netlist.instance_pins` leave out power and ground pins. Absent for `opt.repair_design`. Absent when no library is loaded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub netlist: Option<NetlistStats>,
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
        .with_analyses(&["step_timers"])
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
        sc_timing::ctx::note_first_scenario(ctx, "opt.buffer");
        run(ctx, false, false, p.def_out.as_deref())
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
        .with_see_also(&["opt.buffer", "opt.remove_buffers", "place.legalize", "timing.drc"])
        .with_analyses(&["step_timers"])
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
        sc_timing::ctx::note_first_scenario(ctx, "opt.repair_design");
        run_inner(
            ctx,
            false,
            true,
            None,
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

/// The parameters of `opt.buffer_trees`. None: the knobs `opt`, `opt.buffer`, `timing` and
/// `timing.hfn` steer it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct BufferTreesParams {
    /// Which nets get a tree. `threshold` takes the nets with at least `timing.hfn.threshold`
    /// load terminals. `stage` takes the nets with at least two load terminals that one stage of
    /// the largest allowed buffer cannot carry (see the description). Not given: `threshold`.
    #[serde(default)]
    pub select: Select,
}

/// The rule that chooses the nets that get a tree.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Select {
    /// Nets with at least `timing.hfn.threshold` load terminals.
    #[default]
    Threshold,
    /// Nets with at least two load terminals that one stage of the largest allowed buffer
    /// cannot carry.
    Stage,
}

/// The parameters of `opt.logical_trees`. The knobs `opt`, `opt.buffer`, `timing`,
/// `timing.hfn`, `map` and `synth` steer it.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LogicalTreesParams {
    /// Which nets get a tree: `stage` (the default) or `threshold`, see `opt.buffer_trees`.
    #[serde(default = "stage_default")]
    pub select: Select,
}

fn stage_default() -> Select {
    Select::Stage
}

pub(crate) struct BufferTreesCmd;

impl Command<Ctx> for BufferTreesCmd {
    type Params = BufferTreesParams;
    type Output = BufferOut;

    fn meta(&self) -> CommandMeta {
        CommandMeta::new(
            "opt.buffer_trees",
            "Buffer trees for high-fanout nets on the committed placement, and nothing else",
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
            "The tree step of `opt.buffer` on the committed placement. It needs a placed, uniquified design and constraints: a cell with no place is `OPT0071`, a connected port of the top module with no placed I/O pin `OPT0073`. It runs no trial placement, no repair round, no recovery and resizes no cell: it builds a tree for each net at `timing.hfn.threshold` terminals, as `opt.buffer` does, from the positions of the committed placement, commits all trees in one transaction in net ID order after the independent check of the edit (`OPT0004`, with `run.self_check` on), and places the middle of each new buffer at the place its tree gave it, inside the box of the pins of its net. The new cells are not on sites; a later `place.legalize` makes them legal. The timer uses the Steiner wire model of `timing.wire = steiner` with the wire RC of the knobs, and reads the delays and slews from the Liberty tables, as `opt.buffer` does.\n\n\
            Trees of buffers that a design-rule step inserted before (marked `Repair` in the database) are taken out first where a net they drive violates a design rule and the net they restore, all their loads joined again, is at `timing.hfn.threshold` terminals (`OPT0039`, `OPT0040`): the net then gets a new tree. A tree on a net below the threshold stays, since no repair round follows to put it back. The output lists the nets selected, the nets that got a tree, the buffers by cell and their area, and the design-rule counts before the trees (`drc_before`); `repair`, `recovery`, `drc_trees` and `drc_after` are empty. `opt.buffer.topology` is not read (`OPT0042` when it is set). `opt.buffer.mode = drc` builds no tree, so the command refuses it (`OPT0072`).\n\n\
            The parameter `select` chooses the nets. `threshold` (the default) takes the nets at `timing.hfn.threshold` terminals. `stage` takes the nets with at least two load terminals that one stage of the largest allowed buffer cannot carry (`OPT0088`): the load is above `map.gain` (or `opt.fanout_gain` when set) times the input capacitance of that buffer, or the load, the worst slew or the fanout breaks its capacitance, transition or fanout limit at `opt.buffer.limit_share`. The test is the one that cuts the clusters of a tree; the root of a tree under `stage` has to meet the limits of its driver and be one stage of that buffer, so a selected net gets at least two buffers at the leaf level and its root net respects its driver. An output port of the top module counts with its `set_load`. The largest allowed buffer follows `opt.buffers`, `synth.dont_use` and the Liberty `dont_use` flag. The rule and its trees read no slack. Trees marked as inserted are taken out where they violate a rule and the rule selects their net joined again. The result is the same at any thread count. A failed run leaves the design as it was.",
        )
        .with_examples(const { &[Example::flow(
            "Build the buffer trees of a small placed design",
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
path = "trees"
command = "opt.buffer_trees"
params = {}
"#,
        )] })
        .with_see_also(&["opt.buffer", "opt.repair_design", "opt.remove_buffers", "place.legalize"])
        .with_analyses(&["step_timers"])
        .with_diagnostics(&[
            "OPT0090", "OPT0091",
            "APP1426",
            "OPT0001", "OPT0002", "OPT0003", "OPT0004", "OPT0005", "OPT0010", "OPT0011", "OPT0012",
            "OPT0013", "OPT0016", "OPT0017", "OPT0018", "OPT0021", "OPT0022", "OPT0023",
            "OPT0024", "OPT0028", "OPT0031", "OPT0032", "OPT0039", "OPT0040", "OPT0042", "OPT0071",
            "OPT0072", "OPT0073", "OPT0088",
            "TIM0419", "KRN0002", "KRN0003",
        ])
        .with_phases(&["build", "verify", "commit"])
        .with_optional_phases(&["timing", "classify", "trees"])
        .with_progress(&[("trees", "nets")])
        .with_cancellable(true)
        .with_undoable(true)
        .with_facts(
            &[Fact::Library, Fact::Netlist, Fact::Constraints, Fact::Placed],
            &[],
            &[Fact::Legal, Fact::Parasitics, Fact::GlobalRouted],
        )
    }

    fn run(&self, ctx: &mut Ctx, p: BufferTreesParams) -> Result<BufferOut, Diagnostic> {
        sc_timing::ctx::note_first_scenario(ctx, "opt.buffer_trees");
        require_committed(&ctx.db.snapshot(), ctx.db.id())?;
        run_inner(
            ctx,
            false,
            true,
            None,
            &mut Extra {
                repair: false,
                overlay_out: None,
                overlay_in: None,
                legalize_changed: false,
                trees_only: true,
                select: p.select,
                logical: false,
            },
        )
    }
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
            The trees are committed in one transaction in net ID order after the independent check of the edit (`OPT0004`, with `run.self_check` on). The new buffers are unplaced, named `g<k>` on nets `sc_hfn<k>`, and marked as inserted by a design-rule step, so `opt.remove_buffers` takes them out again; the command invalidates the placement facts, so no placed step runs on them before a placement. The result is the same at any thread count. A failed run leaves the design as it was.",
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
        .with_see_also(&["opt.buffer_trees", "opt.buffer", "opt.remove_buffers", "synthesize"])
        .with_analyses(&["step_timers"])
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
        sc_timing::ctx::note_first_scenario(ctx, "opt.logical_trees");
        run_inner(
            ctx,
            false,
            false,
            None,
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

/// `OPT0071` unless every cell of the design has a place: one pass over the instance table in
/// parallel blocks, the lowest row that has none. Then `OPT0073` for a connected port of the top
/// module with no placed I/O pin (one pass over the ports): the timer needs its place for the
/// net it drives or loads.
fn require_committed(snap: &Snapshot, db_id: u64) -> Result<(), Diagnostic> {
    use sc_core::names::NameLookup as _;
    use sc_db::PlacementView as _;
    let d = &snap.design;
    let block = sc_opt::remove::BLOCK;
    let blocks: Vec<u32> = (0..d.insts.len().div_ceil(block)).collect();
    let firsts = try_map(&blocks, |_, &b| {
        let end = ((b + 1) * block).min(d.insts.len());
        Ok((b * block..end).find(|&i| {
            *d.insts.alive.get(i)
                && matches!(d.insts.master.get(i), sc_db::MasterRef::LibCell(_))
                && *d.insts.status.get(i) == sc_db::PlaceStatus::Unplaced
        }))
    })?;
    let bad = firsts.into_iter().flatten().next();
    if let Some(i) = bad {
        return Err(Diagnostic::new(
            sc_opt::codes::NO_COMMITTED_PLACEMENT,
            format!(
                "`opt.buffer_trees` builds trees on the committed placement, but the cell `{}` has no place",
                d.name(*d.insts.name.get(i))
            ),
        ));
    }
    let at = sc_db::DesignPlacement::of(db_id, snap);
    let port = (0..d.ports.len()).find(|&p| {
        *d.ports.alive.get(p)
            && Some(*d.ports.module.get(p)) == d.top
            && d.ports.net_of(sc_core::id::PortId::new(p)).is_some()
            && at.io_pin(sc_core::id::PortId::new(p)).is_none()
    });
    match port {
        None => Ok(()),
        Some(p) => Err(Diagnostic::new(
            sc_opt::codes::NO_IO_PLACE,
            format!(
                "`opt.buffer_trees` builds trees on the committed placement, but the port `{}` has no placed I/O pin",
                d.name(*d.ports.name.get(p))
            ),
        )),
    }
}

/// The candidate step in database units, at least 1; 0 without a wire model.
pub(super) fn step_dbu(um: f64, dbu_per_um: Option<f64>) -> i64 {
    dbu_per_um.map_or(0, |d| {
        #[allow(clippy::cast_possible_truncation, reason = "a rounded step in dbu")]
        let v = (um * d).round() as i64;
        v.max(1)
    })
}

fn metric(ctx: &mut Ctx, name: &str, v: f64) {
    ctx.env.events.metric(None, name, v);
}

#[allow(clippy::cast_precision_loss, reason = "counts for metrics")]
fn count(ctx: &mut Ctx, name: &str, v: u64) {
    metric(ctx, name, v as f64);
}

/// The trial placement, when the topology asks for it.
fn overlay(
    ctx: &mut Ctx,
    snap: &Snapshot,
    placed: bool,
) -> Result<Option<sc_db::PlacementOverlay>, Diagnostic> {
    if !placed {
        return Ok(None);
    }
    let k = WireTrialKnobs::from_values(&ctx.env.knobs)?;
    let t = trial_placement(snap, &k, &mut ctx.env)?;
    #[allow(clippy::cast_precision_loss, reason = "a count for a metric")]
    metric(ctx, "opt.buffer.trial.iters", t.iters as f64);
    metric(ctx, "opt.buffer.trial.hpwl.dbu", t.hpwl_dbu);
    Ok(Some(t.overlay))
}

/// `opt.buffer` with a new estimator and a new timer for the trees and for every repair round
/// in place of the one synced timer of the command: the reference of the tests that the synced
/// timer gives the same result.
///
/// # Errors
/// As the command.
#[doc(hidden)]
pub fn run_timer_per_round(ctx: &mut Ctx) -> Result<BufferOut, Diagnostic> {
    run(ctx, true, false, None)
}

/// What the reference entry point (`reference.rs`) asks of the command besides its result.
#[allow(
    clippy::struct_excessive_bools,
    reason = "one flag for each entry point that shares the command body"
)]
pub struct Extra<'a> {
    /// Whether the repair rounds (and, on the committed placement, the recovery) run. Without
    /// them only the trees are built and committed.
    pub repair: bool,
    /// Where the placement the command ends on goes, with the new buffers placed on it: the
    /// trial overlay, `None` on the committed placement.
    pub overlay_out: Option<&'a mut Option<sc_db::PlacementOverlay>>,
    /// A trial placement made before, used instead of a new one (the command makes the same
    /// one: it is deterministic).
    pub overlay_in: Option<sc_db::PlacementOverlay>,
    /// `legalize_changed` of `opt.repair_design`: the changed cells go on free sites at the end.
    pub legalize_changed: bool,
    /// The entry is `opt.buffer_trees`: only the name in the notes of the command changes.
    pub trees_only: bool,
    /// How the nets that get a tree are chosen (`opt.buffer_trees`, `opt.logical_trees`).
    pub select: Select,
    /// The entry is `opt.logical_trees`: every sink at its driver, no placement, whatever
    /// `opt.buffer.topology` says. Only with `trees_only` and not `committed`.
    pub logical: bool,
}

/// The command with the options of [`Extra`].
///
/// # Errors
/// The errors of the command.
pub fn run_with(
    ctx: &mut Ctx,
    committed: bool,
    ex: &mut Extra<'_>,
) -> Result<BufferOut, Diagnostic> {
    run_inner(ctx, false, committed, None, ex)
}

/// Takes back the last `commits` commits of the command after `e` and returns `e`, with the
/// commits that could not be taken back named in its message.
pub fn undo_commits(ctx: &mut Ctx, commits: u32, mut e: Diagnostic) -> Diagnostic {
    for left in (1..=commits).rev() {
        if let Err(u) = ctx.db.undo() {
            e.message = format!(
                "{} (and {left} commits of the earlier rounds could not be taken back: {u})",
                e.message
            );
            break;
        }
    }
    ctx.db.discard_redo();
    e
}

/// `opt.repair_design` with a new estimator and timer for every round, as
/// [`run_timer_per_round`].
///
/// # Errors
/// As the command.
#[doc(hidden)]
pub fn repair_design_timer_per_round(ctx: &mut Ctx) -> Result<BufferOut, Diagnostic> {
    run(ctx, true, true, None)
}

/// The command; `per_round` is the reference path of [`run_timer_per_round`], `def_out` the
/// trial placement file. `committed` is `opt.repair_design`: the committed placement instead
/// of a trial, new cells placed where the trees put them, and the recovery after the repair.
fn run(
    ctx: &mut Ctx,
    per_round: bool,
    committed: bool,
    def_out: Option<&str>,
) -> Result<BufferOut, Diagnostic> {
    run_inner(
        ctx,
        per_round,
        committed,
        def_out,
        &mut Extra {
            repair: true,
            overlay_out: None,
            overlay_in: None,
            legalize_changed: false,
            trees_only: false,
            select: Select::Threshold,
            logical: false,
        },
    )
}

/// The command on the analyses of the session: the timer and the hierarchy index of the command
/// are leased from them, and what a failed command leaves out is dropped.
fn run_inner(
    ctx: &mut Ctx,
    per_round: bool,
    committed: bool,
    def_out: Option<&str>,
    ex: &mut Extra<'_>,
) -> Result<BufferOut, Diagnostic> {
    let mut an = sc_kernel::take(&mut ctx.env);
    let r = run_body(ctx, &mut an, per_round, committed, def_out, ex);
    sc_kernel::put_back(&mut ctx.env, an, r)
}

#[allow(clippy::too_many_lines, reason = "the steps of the command in order")]
fn run_body(
    ctx: &mut Ctx,
    an: &mut sc_kernel::Analyses,
    per_round: bool,
    committed: bool,
    def_out: Option<&str>,
    ex: &mut Extra<'_>,
) -> Result<BufferOut, Diagnostic> {
    let ok = OptKnobs::from_values(&ctx.env.knobs)?;
    let bk = OptBufferKnobs::from_values(&ctx.env.knobs)?;
    let tk = TimingKnobs::from_values(&ctx.env.knobs)?;
    let wk = WireKnobs::from_values(&ctx.env.knobs)?;
    let hk = HfnKnobs::from_values(&ctx.env.knobs)?;
    let map_gain = sc_synth::MapKnobs::from_values(&ctx.env.knobs)?.gain;
    let mut out = BufferOut {
        nets_selected: 0,
        nets_buffered: 0,
        buffers: 0,
        by_cell: BTreeMap::new(),
        area_by_cell: BTreeMap::new(),
        buffer_area_um2: 0.0,
        max_levels: 0,
        vg_work: 0,
        vg_candidates: 0,
        max_root_load_ff: 0.0,
        skipped: Skipped::default(),
        drc_before: None,
        drc_trees: None,
        drc_after: None,
        repair: None,
        removal: None,
        recovery: None,
        legalized: None,
        netlist: None,
    };
    // `opt.logical_trees` reads neither the mode nor the topology.
    let drc_mode = bk.mode == "drc" && !ex.logical;
    if drc_mode && ex.trees_only {
        return Err(Diagnostic::new(
            sc_opt::codes::TREES_MODE_DRC,
            "`opt.buffer_trees` builds trees only, and `opt.buffer.mode = drc` builds none",
        ));
    }
    if drc_mode {
        ctx.env.emit(Diagnostic::new(
            MODE_DRC,
            "`opt.buffer.mode = drc` builds no trees for the nets at the threshold; only the \
             violations are repaired",
        ));
    }
    if committed && bk.topology != "placed" {
        ctx.env.emit(Diagnostic::new(
            sc_opt::codes::TOPOLOGY_UNUSED,
            format!(
                "`{}` works on the committed placement and does not read \
                 `opt.buffer.topology = {}`",
                if ex.trees_only {
                    "opt.buffer_trees"
                } else {
                    "opt.repair_design"
                },
                bk.topology
            ),
        ));
    }
    let logical = !committed && (ex.logical || bk.topology == "logical");
    if ex.logical {
        let mut set: Vec<String> = Vec::new();
        if bk.topology != "placed" {
            set.push(format!("`opt.buffer.topology = {}`", bk.topology));
        }
        if bk.mode != "threshold" {
            set.push(format!("`opt.buffer.mode = {}`", bk.mode));
        }
        if !set.is_empty() {
            ctx.env.emit(Diagnostic::new(
                sc_opt::codes::LOGICAL_IGNORES,
                format!("`opt.logical_trees` does not read {}", set.join(" and ")),
            ));
        }
        ctx.env.emit(Diagnostic::new(
            LOGICAL,
            "`opt.logical_trees`: every sink is taken at its driver and loads are the sum of the \
             pin capacitances",
        ));
    } else if logical {
        ctx.env.emit(Diagnostic::new(
            LOGICAL,
            "`opt.buffer.topology = logical`: every sink is taken at its driver and loads are \
             the sum of the pin capacitances",
        ));
    }
    let snap = ctx.db.snapshot();
    let design = &snap.design;
    if def_out.is_some() {
        if logical {
            return Err(Diagnostic::new(
                TRIAL_DEF_LOGICAL,
                "`def_out` writes the trial placement, but `opt.buffer.topology = logical` runs \
                 none",
            ));
        }
        trial_def::check_unplaced(design)?;
    }
    let Some(libs) = design.libs.as_deref() else {
        return Err(Diagnostic::new(
            sc_timing::codes::NO_LIBRARY,
            "the design has no library set",
        ));
    };
    let dont_use = match DontUse::from_knobs(&ctx.env.knobs) {
        Ok(d) => d,
        Err(diags) => return Err(fail(ctx, diags, "reading synth.dont_use")),
    };
    let ids = match usable_buffers(libs, &ok.buffers, &dont_use) {
        Ok(ids) => ids,
        Err(diags) => return Err(fail(ctx, diags, "choosing the buffers")),
    };
    // The hierarchy index first: a shared module is `OPT0003` before any placement.
    let hier0 = Hier::new(design, libs)?;
    // The trial placement.
    let ov = match ex.overlay_in.take() {
        Some(o) => Some(o),
        None => overlay(ctx, &snap, !logical && !committed)?,
    };
    let tk2 = timer_knobs(&tk, !logical);
    let fallback = (ok.max_fanout > 0).then(|| {
        #[allow(clippy::cast_precision_loss, reason = "a limit")]
        let v = ok.max_fanout as f64;
        v
    });
    // The cell area before the first edit, for the rows.
    let rows = if ex.repair {
        let rounds = u32::try_from(bk.rounds).unwrap_or(u32::MAX);
        super::buffer_rows::Rows::new(rounds, super::timing_repair::design_area(&snap)?, !drc_mode)
    } else {
        super::buffer_rows::Rows::default()
    };
    let cfg = TimerCfg {
        tk: &tk2,
        wk: &wk,
        fanout_fallback: fallback,
        margin: sc_timing::drc::LimitMargin::of_percent(bk.slew_margin, bk.cap_margin),
    };
    let timers = an.lease::<StepTimers>(
        &ctx.db,
        &mut ctx.env,
        (),
        cfg.key(u32::try_from(hk.threshold).unwrap_or(u32::MAX), per_round),
    )?;
    let hier_state = an.lease::<HierState>(&ctx.db, &mut ctx.env, (), per_round)?;
    let mut st = RepairState {
        overlay: ov,
        timers,
        buffered: BTreeSet::new(),
        noted: BTreeSet::new(),
        tree_why: BTreeMap::new(),
        created: BTreeSet::new(),
        changed: BTreeSet::new(),
        port_buffered: BTreeSet::new(),
        commits: 0,
        place: committed,
        hier: hier_state,
        rows,
    };
    let tin = TreeIn {
        ok: &ok,
        bk: &bk,
        tk: &tk,
        tk2: &tk2,
        wk: &wk,
        hk: &hk,
        fallback,
        margin: cfg.margin,
        map_gain,
        logical,
        libs,
        ids: &ids,
        trees_only: ex.trees_only,
        select: ex.select,
        label: match (ex.trees_only, ex.logical) {
            (true, true) => "opt.logical_trees",
            (true, false) => "opt.buffer_trees",
            _ => "opt.buffer",
        },
    };
    // The inserted trees that violate a design rule go before any tree is built again.
    let mut commits = 0_u32;
    let marked = inserted(&snap)?;
    let mut violating = BTreeSet::new();
    if !marked.is_empty() {
        let (rm, did, viol, first) = stale(ctx, &snap, &hier0, &marked, &cfg, &tin, &mut st)?;
        commits += u32::from(did.is_some());
        st.rows
            .before(first.transition + first.capacitance + first.fanout);
        if st.rows.is_on() && did.is_some() {
            // The cells of the trees taken out change the area: one more sum.
            match super::timing_repair::design_area(&ctx.db.snapshot()) {
                Ok(a) => st.rows.removal(rm.trees, a),
                Err(e) => return Err(undo_commits(ctx, commits, e)),
            }
        }
        out.removal = Some(rm);
        violating = viol;
        st.hier.commit = did;
    }
    // The one index of the command from here on: patched by the commit of the removal, then by
    // each commit of the trees and the rounds.
    st.hier.keep(hier0, snap.epoch);
    let snap1 = ctx.db.snapshot();
    let hier = match st.hier.get(snap1.epoch, &snap1.design, libs) {
        Ok(h) => h,
        Err(e) => return Err(undo_commits(ctx, commits, e)),
    };
    // The buffers inserted before that stay are buffers of this stage for the repair, but for
    // those of a tree that could not be taken out and whose net violates: their net has no other
    // way to a tree.
    match inserted(&snap1) {
        Ok(m) => st.created.extend(m.into_iter().filter(|&b| {
            super::recover::nets_of(&snap1.design, libs, b)
                .is_none_or(|(_, z)| !violating.contains(&z))
        })),
        Err(e) => return Err(undo_commits(ctx, commits, e)),
    }
    if !drc_mode {
        match trees(ctx, &snap1, &hier, &tin, &mut st, &mut out) {
            Ok(did) => commits += u32::from(did),
            Err(e) => {
                st.rows.fail(&ctx.env.live);
                return Err(undo_commits(ctx, commits, e));
            }
        }
        st.rows.trees_done(out.buffers, out.buffer_area_um2);
    }
    st.hier.keep(hier, snap1.epoch);
    if !ex.repair {
        if let Some(o) = ex.overlay_out.take() {
            *o = st.overlay.take();
        }
        let end = ctx.db.snapshot();
        st.hier.emit_blocked(&mut ctx.env, tin.label, &end.design);
        record(ctx, &out);
        an.give_back(&ctx.db, st.timers);
        an.give_back(&ctx.db, st.hier);
        return Ok(out);
    }
    // The repair of the violations that are left.
    let rin = RepairIn {
        first_notes: drc_mode,
        rounds: u32::try_from(bk.rounds).unwrap_or(u32::MAX),
        tk: &tk2,
        wk: &wk,
        fanout_fallback: fallback,
        margin: cfg.margin,
        ids: &ids,
        dont_use: &dont_use,
        logical,
        bknobs: tin.knobs(None, false),
        dp_step_um: bk.dp_step_um,
    };
    // A failed run leaves the design as it was: the commits of this command are taken back.
    let rep = match repair(ctx, &rin, &mut st) {
        Ok(r) => r,
        Err(e) => {
            st.rows.fail(&ctx.env.live);
            return Err(undo_commits(ctx, commits + st.commits, e));
        }
    };
    let mut rows = std::mem::take(&mut st.rows);
    // The recovery or the placement changed the design after the last check of the rounds.
    let mut changed = false;
    if committed && bk.recover {
        let cin = RecoverIn {
            cfg: &cfg,
            fallback,
            share: bk.limit_share,
            gain: tin.knobs(None, false).gain,
        };
        match recover(ctx, &cin, &mut st) {
            Ok(r) => {
                changed |= r.removed > 0;
                out.recovery = Some(r);
                // The tries the recovery undid are no redo of this command.
                ctx.db.discard_redo();
            }
            Err(e) => {
                rows.fail(&ctx.env.live);
                return Err(undo_commits(ctx, commits + st.commits, e));
            }
        }
    }
    if committed && ex.legalize_changed {
        let _p = ctx.env.live.phase("legalize");
        match place_changed(ctx, &st.changed, "opt.repair_design legalize_changed") {
            Ok((placed, did)) => {
                st.commits += u32::from(did);
                changed |= did;
                out.legalized = Some(placed);
            }
            Err(e) => {
                rows.fail(&ctx.env.live);
                return Err(undo_commits(ctx, commits + st.commits, e));
            }
        }
    }
    let all_commits = commits + st.commits;
    // One check on the end placement when the design changed since the last one (once per
    // command): the output, the end row and the result line show its violations.
    let end_drc = if changed {
        match end_check(ctx, &cfg, &mut st) {
            Ok(c) => c,
            Err(e) => {
                rows.fail(&ctx.env.live);
                return Err(undo_commits(ctx, all_commits, e));
            }
        }
    } else {
        rep.left
    };
    let end = ctx.db.snapshot();
    st.hier.emit_blocked(&mut ctx.env, tin.label, &end.design);
    if def_out.is_none()
        && let Some(o) = ex.overlay_out.take()
    {
        *o = st.overlay.take();
    }
    // The command needs the timer and the index no more; they go before the flat copy of the
    // trial placement file is made, so they are not held at once.
    let st_commits = st.commits;
    let ov = st.overlay.take();
    an.give_back(&ctx.db, st.timers);
    an.give_back(&ctx.db, st.hier);
    if let Some(path) = def_out {
        let commits = commits + st_commits;
        if let Some(ov) = ov {
            match trial_def::write_trial_def(&ctx.db, &ov, path) {
                Ok(notes) => {
                    for n in notes {
                        ctx.env.emit(n);
                    }
                }
                Err(e) => {
                    rows.fail(&ctx.env.live);
                    return Err(undo_commits(ctx, commits, e));
                }
            }
        }
    }
    // The cells the recovery took out changed the area: one more sum of the design.
    let end_area = if out.recovery.as_ref().is_some_and(|r| r.removed > 0) {
        match super::timing_repair::design_area(&ctx.db.snapshot()) {
            Ok(a) => Some(a),
            Err(e) => {
                rows.fail(&ctx.env.live);
                return Err(undo_commits(ctx, all_commits, e));
            }
        }
    } else {
        None
    };
    rows.finish(
        &ctx.env.live,
        rep.stop,
        end_drc.transition + end_drc.capacitance + end_drc.fanout,
        end_area,
    );
    if drc_mode {
        out.drc_before = Some(rep.start);
    }
    out.drc_trees = Some(rep.start);
    out.drc_after = Some(end_drc);
    out.repair = Some(rep);
    if !committed {
        out.netlist = netlist_stats(&ctx.db);
    }
    record(ctx, &out);
    Ok(out)
}

/// The design-rule counts of the design on its end placement, by the timer of the command.
fn end_check(
    ctx: &mut Ctx,
    cfg: &TimerCfg<'_>,
    st: &mut RepairState,
) -> Result<DrcCounts, Diagnostic> {
    let snap = ctx.db.snapshot();
    let committed = sc_db::DesignPlacement::of(ctx.db.id(), &snap);
    let at: &dyn sc_db::PlacementView = match &st.overlay {
        Some(o) => o,
        None => &committed,
    };
    // The notes of the timer were given with the first check of the command.
    let (tm, _) = st.timers.get(&ctx.db, at, cfg, &ctx.env.job)?;
    let rep = tm
        .drc_ready(sc_timing::Scenario(0))?
        .ready()
        .design_rules(sc_timing::drc::DrcNets::All);
    Ok(DrcCounts::of(&rep))
}

/// Takes out the inserted trees (`marked`, of the latest snapshot `snap`) with a design-rule
/// violation on their root net or a net they drive, by the timer of the command on its
/// placement. Returns what it did and whether it committed.
#[allow(clippy::too_many_lines, reason = "the steps of the removal in order")]
fn stale(
    ctx: &mut Ctx,
    snap: &Snapshot,
    hier: &Hier<'_>,
    marked: &[sc_core::id::InstId],
    cfg: &TimerCfg<'_>,
    rule: &TreeIn<'_>,
    st: &mut RepairState,
) -> Result<
    (
        RemovalOut,
        Option<Commit>,
        BTreeSet<sc_core::id::NetId>,
        DrcCounts,
    ),
    Diagnostic,
> {
    let committed = sc_db::DesignPlacement::of(ctx.db.id(), snap);
    let at: &dyn sc_db::PlacementView = match &st.overlay {
        Some(o) => o,
        None => &committed,
    };
    let (tm, notes) = st.timers.get(&ctx.db, at, cfg, &ctx.env.job)?;
    for n in notes {
        ctx.env.emit(n);
    }
    let rep = tm
        .drc_ready(sc_timing::Scenario(0))?
        .ready()
        .design_rules(sc_timing::drc::DrcNets::All);
    let first = DrcCounts::of(&rep);
    // The margin steers the repair of a broken net; it never decides that a tree comes out. A
    // tree goes only where a net of it breaks a limit as it is.
    let exact = TimerCfg {
        tk: cfg.tk,
        wk: cfg.wk,
        fanout_fallback: cfg.fanout_fallback,
        margin: sc_timing::drc::LimitMargin::NONE,
    };
    let (tm, _) = st.timers.get(&ctx.db, at, &exact, &ctx.env.job)?;
    let rep = tm
        .drc_ready(sc_timing::Scenario(0))?
        .ready()
        .design_rules(sc_timing::drc::DrcNets::All);
    let viol: BTreeSet<sc_core::id::NetId> = rep
        .records
        .iter()
        .flat_map(|r| tm.design_nets(r.net))
        .collect();
    // `opt.buffer_trees` builds no tree for a net that its rule does not select, so it takes out
    // only the trees whose nets, joined again, the rule selects: the net they restore is rebuilt
    // by the tree step that follows. A tree on a net it does not select stays, as no repair
    // round follows to put it back. `threshold`: the net has at least `timing.hfn.threshold`
    // load terminals. `stage`: one stage of the largest allowed buffer cannot carry it, the rule
    // of the selection itself.
    let marks = st.hier.marks(|| tm.dont_touch());
    let flats_of = |tm: &sc_timing::Timer, t: &sc_opt::remove::Tree| -> Vec<u32> {
        let mut flats: Vec<u32> = std::iter::once(t.root)
            .chain(t.nets.iter().copied())
            .filter_map(|n| tm.flat_net(n))
            .collect();
        flats.sort_unstable();
        flats.dedup();
        flats
    };
    let tin = rule;
    let (out, did) = match () {
        () if tin.trees_only && tin.select == Select::Threshold => {
            let th = usize::try_from(tin.hk.threshold).unwrap_or(usize::MAX);
            let restored = |t: &sc_opt::remove::Tree| {
                let sinks: usize = flats_of(tm, t).iter().map(|&f| tm.net_sinks(f)).sum();
                // Each buffer input is a load of the net above it, and goes with the tree.
                sinks.saturating_sub(t.insts.len()) >= th
            };
            remove_trees(
                ctx,
                snap,
                hier,
                marked,
                Some(&viol),
                &restored,
                &marks,
                &mut st.hier.blocked,
            )?
        }
        () if !tin.trees_only => remove_trees(
            ctx,
            snap,
            hier,
            marked,
            Some(&viol),
            &|_| true,
            &marks,
            &mut st.hier.blocked,
        )?,
        () => {
            let guard = Ready::guard(tm, &ctx.env.job)?;
            let rd = Ready::of(&guard);
            let design = &snap.design;
            let (bufs, _) = buffer_list(&rd, tin.libs, tin.ids);
            let source = Source {
                timer: rd,
                at,
                hier,
                design,
                libs: tin.libs,
                logical: tin.logical,
                slacks: &[],
                root_stage: true,
                dont_touch: &marks,
            };
            let inputs = rd.driver_inputs();
            let model = rd
                .timer()
                .stage_calc(
                    sc_timing::Scenario(0),
                    StageWire::of(tin.logical || !rd.has_wire_model()),
                )?
                .with_inputs(&inputs);
            let knobs = tin.knobs(rd.dbu_per_um(), false);
            let ix = rd.drc_index();
            let restored = |t: &sc_opt::remove::Tree| {
                let flats = flats_of(rd.timer(), t);
                // The pins of the buffers of the tree go with it.
                let own =
                    |p: u32| p < design.pins.len() && t.insts.contains(design.pins.inst.get(p));
                source
                    .stage_check_joined(&ix, &flats, &own, &bufs, &model, &knobs)
                    .unwrap_or(true)
            };
            remove_trees(
                ctx,
                snap,
                hier,
                marked,
                Some(&viol),
                &restored,
                &marks,
                &mut st.hier.blocked,
            )?
        }
    };
    Ok((out, did, viol, first))
}

/// The inputs of the trees that stay as they are over the command.
struct TreeIn<'a> {
    ok: &'a OptKnobs,
    bk: &'a OptBufferKnobs,
    tk: &'a TimingKnobs,
    tk2: &'a TimingKnobs,
    wk: &'a WireKnobs,
    hk: &'a HfnKnobs,
    fallback: Option<f64>,
    margin: sc_timing::drc::LimitMargin,
    map_gain: f64,
    logical: bool,
    libs: &'a LibSet,
    ids: &'a [LibCellId],
    /// The entry is `opt.buffer_trees` or `opt.logical_trees`.
    trees_only: bool,
    /// Which nets get a tree.
    select: Select,
    /// The label of the commit.
    label: &'static str,
}

impl TreeIn<'_> {
    /// The knobs of the builder. `full` is for the trees of the nets at the threshold; the
    /// repair does not use the required times.
    fn knobs(&self, dbu_per_um: Option<f64>, full: bool) -> BuildKnobs {
        BuildKnobs {
            share: self.bk.limit_share,
            gain: if self.ok.fanout_gain > 0.0 {
                self.ok.fanout_gain
            } else {
                self.map_gain
            },
            max_fanout: if self.ok.max_fanout > 0 {
                #[allow(clippy::cast_precision_loss, reason = "a limit")]
                let v = self.ok.max_fanout as f64;
                v
            } else {
                f64::INFINITY
            },
            logical: self.logical,
            steiner: steiner_knobs(self.tk),
            full: full && self.bk.mode == "full",
            critical_slack: self.ok.critical_slack,
            vg: self.bk.builder == "vg",
            dp_sinks: usize::try_from(self.bk.dp_sinks).unwrap_or(usize::MAX),
            punch: self.bk.punch,
            curve_terms: usize::try_from(self.bk.curve_terms).unwrap_or(usize::MAX),
            step_dbu: step_dbu(self.bk.dp_step_um, dbu_per_um),
            segments: self.bk.dp_segments,
        }
    }
}

/// The flat nets that get a tree, in net order: those with at least `timing.hfn.threshold` load
/// terminals. The one place that decides which nets are asked for a tree; the classification
/// that follows (`Source::classify`) only leaves out nets that cannot take one. Serial and linear
/// in the nets of the design, a scan of one count per net.
fn select_nets(tm: Ready<'_>, hk: &HfnKnobs) -> Vec<u32> {
    let threshold = usize::try_from(hk.threshold).unwrap_or(usize::MAX);
    (0..tm.net_count())
        .filter(|&n| tm.net_sinks(n) >= threshold)
        .collect()
}

/// A net that one stage of the largest allowed buffer cannot carry.
pub(super) struct StageHit {
    pub(super) net: u32,
    pub(super) sinks: usize,
    /// The pin load of the terminals in fF.
    pub(super) load_ff: f64,
    pub(super) over: sc_opt::Over,
    /// The largest allowed buffer under the limits of the net.
    pub(super) buffer: String,
}

/// The nets of `select = stage`, in net order: the nets with at least two load terminals that
/// one stage of the largest allowed buffer cannot carry (`sc_opt::stage_over`, the test of the
/// builder). Reads limits, pin places and capacitances, never a slack. One unit per candidate
/// net, costed by its load terminals (`try_map_costed`), so the many small nets fill the
/// threads behind the large ones; the results come back in net order, so the output is the same
/// at any thread count. Per thread the memory is the terminals of the largest net.
fn stage_nets(
    source: &Source<'_>,
    ix: &sc_timing::drc::DrcIndex<'_>,
    bufs: &[sc_opt::buffers::Buf],
    model: &dyn sc_buffer::StageModel,
    knobs: &BuildKnobs,
) -> Result<Vec<StageHit>, Diagnostic> {
    let tm = source.timer;
    let cands: Vec<u32> = (0..tm.net_count())
        .filter(|&n| tm.net_sinks(n) >= 2)
        .collect();
    let hits = try_map_costed(
        &cands,
        |&n| tm.net_sinks(n) as u64,
        |_, &n| source.stage_check(ix, n, bufs, model, knobs),
    )?;
    Ok(hits.into_iter().flatten().collect())
}

/// The note of `select = stage`: the count and the ten nets of the largest value.
fn stage_note(ctx: &mut Ctx, hits: &[StageHit], tm: Ready<'_>) {
    let Some(first) = hits.first() else { return };
    // Largest load first, ties in net order.
    let mut order: Vec<usize> = (0..hits.len()).collect();
    order.sort_by(|&a, &b| hits[b].load_ff.total_cmp(&hits[a].load_ff).then(a.cmp(&b)));
    let top: Vec<String> = order
        .iter()
        .take(10)
        .map(|&i| {
            let h = &hits[i];
            format!(
                "`{}`: {} sinks, {:.3} fF, {}",
                tm.net_name(h.net),
                h.sinks,
                h.load_ff,
                h.over
            )
        })
        .collect();
    ctx.env.emit(Diagnostic::new(
        sc_opt::codes::STAGE_NETS,
        format!(
            "{} nets need more than one stage of `{}`; the {} of the largest load: {}",
            hits.len(),
            first.buffer,
            top.len(),
            top.join("; ")
        ),
    ));
}

/// The trees of the nets chosen by `select`, committed in one transaction. Returns whether
/// anything was committed.
#[allow(clippy::too_many_lines, reason = "the steps of the command in order")]
fn trees(
    ctx: &mut Ctx,
    snap: &Snapshot,
    hier: &Hier<'_>,
    t: &TreeIn<'_>,
    st: &mut RepairState,
    out: &mut BufferOut,
) -> Result<bool, Diagnostic> {
    let design = &snap.design;
    let (libs, ids, logical, hk) = (t.libs, t.ids, t.logical, t.hk);
    let (tk2, wk) = (t.tk2, t.wk);
    let committed = sc_db::DesignPlacement::of(ctx.db.id(), snap);
    let at: &dyn sc_db::PlacementView = match &st.overlay {
        Some(o) => o,
        None => &committed,
    };
    // The timer, the selection and the trees.
    let build = ctx.env.live.phase("build");
    let timing = ctx.env.live.phase("timing");
    let cfg = TimerCfg {
        tk: tk2,
        wk,
        fanout_fallback: t.fallback,
        margin: t.margin,
    };
    let (tm, notes) = st.timers.get(&ctx.db, at, &cfg, &ctx.env.job)?;
    for n in notes {
        ctx.env.emit(n);
    }
    let marks = st.hier.marks(|| tm.dont_touch());
    let before = sc_timing::drc::DrcNets::All;
    let rep = tm
        .drc_ready(sc_timing::Scenario(0))?
        .ready()
        .design_rules(before);
    let first = DrcCounts::of(&rep);
    out.drc_before = Some(first);
    // The command's first figures, before the trees are built.
    st.rows.start(
        &ctx.env.live,
        first.transition + first.capacitance + first.fanout,
    );
    // The required times of the sinks, in mode `full`.
    // `select = stage` reads no slack and no required time: the trees are built for the limits.
    let by_slack = t.select == Select::Threshold;
    let slacks = if t.bk.mode == "full" && !logical && by_slack {
        tm.pin_slack_all(sc_timing::Scenario::WORST, sc_timing::El::Late)?
    } else {
        Vec::new()
    };
    drop(timing);
    let guard = Ready::guard(tm, &ctx.env.job)?;
    let tm = Ready::of(&guard);
    let (bufs, buf_notes) = buffer_list(&tm, libs, ids);
    for n in buf_notes {
        ctx.env.emit(n);
    }
    if bufs.is_empty() {
        return Err(Diagnostic::new(
            sc_opt::codes::NO_BUFFER,
            "no usable buffer has the pins and the timing arc of a buffer for the timer",
        ));
    }
    let source = Source {
        timer: tm,
        at,
        hier,
        design,
        libs,
        logical,
        slacks: &slacks,
        root_stage: t.select == Select::Stage,
        dont_touch: &marks,
    };
    let ix = tm.drc_index();
    let inputs = tm.driver_inputs();
    let model = tm
        .timer()
        .stage_calc(
            sc_timing::Scenario(0),
            StageWire::of(logical || !tm.has_wire_model()),
        )?
        .with_inputs(&inputs);
    let bknobs = t.knobs(tm.dbu_per_um(), by_slack);
    let classify = ctx.env.live.phase("classify");
    // The nets that get a tree, in net order.
    let chosen: Vec<u32> = match t.select {
        Select::Threshold => select_nets(tm, hk),
        Select::Stage => {
            let hits = stage_nets(&source, &ix, &bufs, &model, &bknobs)?;
            stage_note(ctx, &hits, tm);
            hits.into_iter().map(|h| h.net).collect()
        }
    };
    // The classification of the chosen nets runs in parallel, one unit per net costed by its
    // terminals, and the counts are made in net order from the results; nothing here grows
    // serially with the design but the sum of the counts.
    let classified = try_map_costed(
        &chosen,
        |&n| tm.net_sinks(n) as u64,
        |_, &n| Ok::<_, Diagnostic>(source.classify(&ix, n)),
    )?;
    let mut jobs: Vec<NetJob> = Vec::new();
    for (c, &chosen_net) in classified.into_iter().zip(&chosen) {
        out.nets_selected += 1;
        match c {
            Ok(j) => jobs.push(j),
            Err(Skip::DontTouch) => {
                for (o, f) in source.touched(chosen_net) {
                    st.hier.blocked.add(o, f);
                }
            }
            Err(s) => {
                let c = match s {
                    Skip::DontTouch => continue,
                    Skip::Clock => &mut out.skipped.clock,
                    Skip::Ideal => &mut out.skipped.ideal,
                    Skip::Fixed => &mut out.skipped.fixed,
                    Skip::Multi => &mut out.skipped.multi_driver,
                    Skip::TriState => &mut out.skipped.three_state,
                    Skip::Constant => &mut out.skipped.constant,
                    Skip::Guarded => &mut out.skipped.guarded,
                    Skip::Shape => &mut out.skipped.shape,
                };
                *c += 1;
            }
        }
    }
    drop(ix);
    jobs.sort_by_key(|j| j.root);
    drop(classify);
    let trees_phase = ctx.env.live.phase("trees");
    let ticks = Ticks::new(&ctx.env.live, jobs.len());
    // The cost of a net is its terminals, so the largest nets start first and the many small
    // ones fill the other threads behind them. One net is built by one thread: its levels cut the
    // terminal order in one serial scan, so the phase is as long as the largest net (0.37 s of
    // 0.7 s CPU for six nets of 381 to 2,592 buffers on ibex.full, 4 % of the step; the timer
    // is the rest). Peak memory is the timer and the hierarchy index plus, per thread, the
    // arrays of the net it builds (`sc_opt::run`).
    let builds = try_map_costed(&jobs, NetJob::terminals, |_, job| {
        let _tick = ticks.tick();
        let input = source.input(job, &bufs, &model, bknobs)?;
        build_net(&input)
    })?;
    drop(trees_phase);
    drop(build);
    // Plans in net order, and the notes.
    let mut plans = Vec::new();
    let mut buffered: Vec<Drv> = Vec::new();
    let mut with_notes: Vec<Drv> = Vec::new();
    let mut touched: Vec<ModuleId> = Vec::new();
    for (job, b) in jobs.iter().zip(builds) {
        let name = tm.net_name(job.flat);
        out.vg_work += b.vg_work;
        out.vg_candidates += b.vg_candidates;
        let had_notes = !b.notes.is_empty();
        for n in b.notes {
            ctx.env.emit(n);
        }
        // A driver that was tried is not asked for another tree by the repair.
        buffered.extend(Drv::of(job));
        // Notes of a tree that was built (a punch, a fallback of the builder) do not say why
        // the net is left; those of a net with no buffer do.
        if b.plan.buffers.is_empty() {
            if had_notes {
                with_notes.extend(Drv::of(job));
            } else if let Some(k) = Drv::of(job) {
                st.tree_why.insert(k, no_tree_why(b.root_load_ff));
            }
            continue;
        }
        let mut plan = b.plan;
        plan.net = Some(job.root);
        out.nets_buffered += 1;
        out.buffers += plan.buffers.len() as u64;
        out.max_levels = out.max_levels.max(b.levels);
        out.max_root_load_ff = out.max_root_load_ff.max(b.root_load_ff);
        for nb in &plan.buffers {
            // Every plan cell is one of `bufs`, which have a name and an area.
            if let Some(b) = bufs.iter().find(|b| b.cell == nb.cell) {
                *out.by_cell.entry(b.name.clone()).or_default() += 1;
                *out.area_by_cell.entry(b.name.clone()).or_default() += b.area;
                out.buffer_area_um2 += b.area;
            }
        }
        st.rows.tree_net(tm.timer().design_nets(job.flat));
        touched.extend(plan.nets.iter().copied());
        touched.extend(plan.buffers.iter().map(|x| x.module));
        ctx.env.emit(Diagnostic::new(
            BUFFERED,
            format!(
                "net `{name}`: {} buffers in {} levels, {} fF left on the driver",
                plan.buffers.len(),
                b.levels,
                b.root_load_ff
            ),
        ));
        plans.push(plan);
    }
    skip_notes(ctx, &out.skipped);
    // The edit, its check and the commit.
    let verify_phase = ctx.env.live.phase("verify");
    let mut names = Names::scan(design, &touched);
    let mut txn = ctx.db.begin();
    let applied = match apply_placed(
        &mut txn,
        libs,
        &mut names,
        &plans,
        &[],
        st.place,
        t.trees_only,
        &marks,
    ) {
        Ok(a) => a,
        Err(e) => {
            drop(txn);
            return Err(e);
        }
    };
    if let Err(e) = super::verify_edit(&ctx.env, hier, &txn) {
        drop(txn);
        return Err(e);
    }
    drop(verify_phase);
    let commit_phase = ctx.env.live.phase("commit");
    if !plans.is_empty() {
        let delta = HierDelta::of(design, txn.design(), txn.ops());
        let change = txn.commit(t.label);
        st.hier.commit = Some((snap.epoch, change.epoch, delta));
    }
    drop(commit_phase);
    drop(guard);
    // The new buffers are placed at their centroids; the buffered drivers are not asked again.
    if let Some(o) = st.overlay.as_mut() {
        for &(inst, at) in &applied.buffers {
            o.place(inst, at, Orient::N);
        }
    }
    // The repair rounds count the timer's work from here.
    st.timers.settle_seen();
    st.created.extend(applied.buffers.iter().map(|b| b.0));
    st.changed.extend(applied.buffers.iter().map(|b| b.0));
    st.buffered.extend(buffered);
    st.noted.extend(with_notes);
    Ok(!plans.is_empty())
}

fn skip_notes(ctx: &mut Ctx, s: &Skipped) {
    let rows = [
        (SKIP_CLOCK, s.clock, "driven from the clock network"),
        (SKIP_IDEAL, s.ideal, "in an ideal network"),
        (SKIP_FIXED, s.fixed, "with a fixed driver"),
        (SKIP_MULTI, s.multi_driver, "with more than one driver"),
        (SKIP_TRISTATE, s.three_state, "with a three-state driver"),
        (SKIP_CONSTANT, s.constant, "constant"),
        (
            SKIP_GUARDED,
            s.guarded,
            "with a segment in a guarded module",
        ),
        (
            SKIP_SHAPE,
            s.shape,
            "with no driver, a bidirectional terminal or outside the hierarchy",
        ),
    ];
    for (code, n, what) in rows {
        if n > 0 {
            ctx.env.emit(Diagnostic::new(
                code,
                format!("{n} nets {what} get no tree"),
            ));
        }
    }
}

fn record(ctx: &mut Ctx, o: &BufferOut) {
    count(ctx, "opt.buffer.nets_selected", o.nets_selected);
    count(ctx, "opt.buffer.nets_buffered", o.nets_buffered);
    count(ctx, "opt.buffer.buffers", o.buffers);
    metric(ctx, "opt.buffer.area_um2", o.buffer_area_um2);
    metric(ctx, "opt.buffer.levels", f64::from(o.max_levels));
    count(ctx, "opt.buffer.vg_work", o.vg_work);
    count(ctx, "opt.buffer.vg_candidates", o.vg_candidates);
    metric(ctx, "opt.buffer.root_load_ff", o.max_root_load_ff);
    if let Some(r) = &o.repair {
        count(ctx, "opt.buffer.repair.total.rounds", r.rounds.len() as u64);
        count(ctx, "opt.buffer.repair.total.upsized", r.upsized);
        count(
            ctx,
            "opt.buffer.repair.total.buffered_nets",
            r.buffered_nets,
        );
        count(ctx, "opt.buffer.repair.total.buffers", r.buffers);
        metric(ctx, "opt.buffer.repair.total.area_um2", r.buffer_area_um2);
        for (cell, n) in &r.by_cell {
            count(ctx, &format!("opt.buffer.repair.cell.{cell}"), *n);
        }
        count(
            ctx,
            "opt.buffer.repair.total.gain_overloads",
            r.gain_overloads,
        );
    }
    for (cell, n) in &o.by_cell {
        count(ctx, &format!("opt.buffer.cell.{cell}"), *n);
    }
    for (cell, a) in &o.area_by_cell {
        metric(ctx, &format!("opt.buffer.cell_area_um2.{cell}"), *a);
    }
    for (when, c) in [
        ("drc_before", o.drc_before),
        ("drc_trees", o.drc_trees),
        ("drc_after", o.drc_after),
    ] {
        if let Some(c) = c {
            count(ctx, &format!("opt.buffer.{when}.transition"), c.transition);
            count(
                ctx,
                &format!("opt.buffer.{when}.capacitance"),
                c.capacitance,
            );
            count(ctx, &format!("opt.buffer.{when}.fanout"), c.fanout);
        }
    }
}

/// Counts the nets whose tree is built, from any thread, and reports about every 1 % to the
/// live handle. Most ticks only add to an atomic: `Live::progress` (a lock) is called about
/// 100 times, and the count does not touch any result.
struct Ticks<'a> {
    live: &'a sc_api::live::Live,
    done: std::sync::atomic::AtomicU64,
    total: u64,
    step: u64,
}

impl<'a> Ticks<'a> {
    fn new(live: &'a sc_api::live::Live, total: usize) -> Self {
        let total = total as u64;
        Ticks {
            live,
            done: std::sync::atomic::AtomicU64::new(0),
            total,
            step: (total / 100).max(1),
        }
    }

    /// Counts the net when the guard drops.
    fn tick(&self) -> Tick<'_, 'a> {
        Tick(self)
    }
}

struct Tick<'t, 'a>(&'t Ticks<'a>);

impl Drop for Tick<'_, '_> {
    fn drop(&mut self) {
        let t = self.0;
        let n = t.done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if n.is_multiple_of(t.step) || n == t.total {
            t.live.progress(n, t.total);
        }
    }
}
