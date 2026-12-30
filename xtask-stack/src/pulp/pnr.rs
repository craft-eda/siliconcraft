//! `bench corpus pnr`: floorplan and placement of the corpus variants, after synthesis.
//!
//! Only the variants whose row in `bench/corpus/rtl-bench-periods.toml` says `pnr` run (an SDC,
//! and no memory macro or views for the memory macros). A variant with memory macros gets the
//! views of `bench/corpus/macros.toml` (`macros::MacroData::views`): one library per view
//! is loaded with the kit library, `elaborate` takes the entries as `black_boxes`, so
//! each black box is an instance of its view, `floorplan.init` takes the macros as movable
//! blocks, and `floorplan.place_macros` with the placer of the macro data places and fixes them
//! right after it (`--macro-placer mixed`: the mixed-size global placement does). Each variant runs the synthesis steps of `synth.rs` (full
//! buffering, one `siliconcraft run --from S --to S` per step, resuming from the run of the step before),
//! then `design.flatten` (`floorplan.init` refuses a design with a module instance),
//! `floorplan.init` (`pins = "none"`), `floorplan.tapcells` (the tap cell, distance and end cap of
//! the kit, as the reference platform sets them), the power grid steps of the kit
//! ([`PDN_STEPS`]), `place.global` (stopped at an overflow of 0.5,
//! [`FIRST_PLACEMENT_KNOBS`]), `floorplan.place_pins` (the pins by the cells of that first
//! placement), `place.global` again from those cells ([`SECOND_PLACEMENT_INIT`]),
//! `floorplan.place_pins` again (by the cells of the second placement), the placement steps of
//! [`PLACE_STEPS`] up to `legalize_new` (then the clock tree steps on a kit with clock tree data,
//! with the last repair of [`LAST_REPAIR_STEPS`] before `cts.report`)
//! and `place.check` (`require = "legal"`), each the same way. The flow runs once per variant, at
//! `--threads N`; the row holds cells, HPWL, overflow, wall time, CPU time and peak resident set.
//!
//! `bench corpus pnr-determinism` (`Options::compare`) is the thread-count check. It runs the
//! same flow at 1 thread and at `--threads N`, each in its own run directory, and compares:
//! every step that both runs finished by the SHA-256 of its checkpoint file, the netlist bytes,
//! the netlist cell count, the final HPWL and the failed step. A difference fails the variant
//! with a `determinism` step. It writes no result file and is meant for small variants.
//!
//! `bench/results/corpus/<target>/` keeps tracking-only JSON like `synth` and `elaborate`.
//! Unlike `synth`, which deletes every checkpoint of a variant because they are large, `pnr`
//! keeps one: the run directory of the last step that finished (`place_check`, or an earlier
//! step if the flow failed sooner), from the last run, and the run directory of a step that a
//! limit stopped after it stored its checkpoint (the detailed route keeps its best state on the
//! SIGTERM of `measure`). Each step of this harness runs as its
//! own `siliconcraft run` process with its own
//! `--run-dir`, so even a query step (`synth.check`, `place.check`) writes a full, self-
//! contained checkpoint rather than the small alias it would write as part of one multi-step
//! `siliconcraft run` (`StepStore::alias` needs the input "held by this run"); keeping the last step's
//! run directory alone is therefore enough to open it later, at the cost of one placed
//! design's full checkpoint per variant (the size of its database, the same order as its
//! netlist). The written netlist (`out/netlist.v`) is deleted from every run after the
//! kept run's copy is made: `<variant folder>/netlist.v` (`KEPT_NETLIST`, the Verilog the
//! placement steps read) beside
//! `<variant folder>/flow.sdc` (`KEPT_SDC`, the SDC the flow read), where the variant folder
//! is `out/corpus/<sweep>/<variant>/`. `bench corpus pnr --flow orfs --from placement --from-dir <that folder>` reads both.
//!
//! `xtask-stack/src/pulp/synth.rs` runs the same synthesis steps and owns the shared
//! `knob_sets` conversion; the synthesis step list, the knob derivation (`set_args_with`),
//! the per-step process measurement (`measure`) and the small helpers around them live here in
//! reduced form because `synth.rs` keeps its own step plumbing private. The step list itself
//! (paths and commands) is the one piece that must read the
//! same as `synth.rs`'s `BACK_STEPS` in full buffering mode, since the whole point is to continue
//! the same synthesis flow into placement; the stage `lower` inlines in both, and `synth.check` reads a flat golden of a
//! flat netlist.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

mod chip;
mod front_run;
pub(crate) mod orfs;
mod rows;
mod schedule;
mod snapshot;
pub(crate) use orfs::{rtl_files, synth_job};

use front_run::FrontCtx;

use super::budget::{self, Plan, StageRow};

use super::host::{git, load_average, machine, read, sha256_hex};
use super::kit::{BufferingKit, CtsKit, Kit, PdnKit, TapKit};
use super::phases;
use super::proctree::{Killed, Measured};
use super::results::{DIRTY_ARGS, Machine, Skipped, Status, utc_stamp, write_new};
use super::rtl_bench;
use super::rtl_bench::Variant;
use super::select::select_in;

use super::step_output::{OPTIMIZE, checkpoint_bytes, step_output_of, stopped_route};
use super::summary;
use super::synth::{
    EQUIV_TABLE, EquivEntry, InputEnv, SdcPolicy, StepRow, WALL_FACTOR, equiv_sets, equiv_table,
    first_error_of, variant_inputs, with_period,
};
use super::timing;
use crate::pulp::kit_wire::RouteGrid;
use crate::synth_area::{LibCells, design_totals, flow_text_with, liberty_files_cells};

/// The version of the row layout of a pnr sweep.
pub(crate) const SCHEMA_VERSION: u32 = 1;

/// The flow a run of `bench corpus pnr` measures: ours, or ORFS from the RTL (`orfs.rs`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Flow {
    /// Our flow, from the RTL through the steps below.
    Ours,
    /// ORFS from the RTL, through its CTS stage `4_1_cts`.
    Orfs,
}

/// Where the buffer trees of the high-fanout nets are built (`--buffer-order`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub(crate) enum BufferOrder {
    /// In synthesis: the stage `buffer` on its trial placement (the full buffering mode), then the
    /// placement steps.
    #[default]
    Synthesis,
    /// After the first global placement: synthesis ends with the logical trees (the logical
    /// buffering mode); after the pins the flow takes those trees out (`unbuffer`), builds the
    /// trees of the nets that one stage of the largest buffer cannot carry on the coarse
    /// placement (`trees`), repairs the design rules once (`drc_coarse`), writes the netlist
    /// (`trees_verilog`) and places again (`global`).
    Placed,
}

impl BufferOrder {
    /// The buffering mode of the synthesis steps of this order.
    pub(crate) fn buffering(self) -> super::synth::Buffering {
        match self {
            BufferOrder::Synthesis => super::synth::Buffering::Full,
            BufferOrder::Placed => super::synth::Buffering::Logical,
        }
    }

    /// Whether the default order: the field of the floorplan record is then left out.
    #[allow(
        clippy::trivially_copy_pass_by_ref,
        reason = "the signature serde skip_serializing_if calls"
    )]
    fn is_default(&self) -> bool {
        *self == BufferOrder::Synthesis
    }
}

/// A set of target periods of the judged runs of `--front-at`, one period per variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum TargetSet {
    /// The sky130 `period_ps` of the variant.
    Period,
    /// 0.9 times the sky130 `period_ps`, rounded up to whole ps.
    Tight,
}

impl TargetSet {
    /// The target of `period_ps` (the sky130 `period_ps` of a variant) in this set, in ps.
    pub(crate) fn target_ps(self, period_ps: u64) -> u64 {
        match self {
            TargetSet::Period => period_ps,
            TargetSet::Tight => (period_ps * 9).div_ceil(10),
        }
    }
}

/// The options of an arm of the search measurement (`--freeze-search`, `--search-from`) and the
/// binary and the target sets of the runs.
#[derive(Debug, Clone, Default)]
pub(crate) struct Arm {
    /// The `sc` binary of the run, instead of the one the workspace builds.
    pub sc: Option<PathBuf>,
    /// Write the checkpoint at the input of the first setup repair step of each run into this
    /// folder and stop there (`--freeze-search`).
    pub freeze: Option<PathBuf>,
    /// Start each run from the checkpoint of this folder at the input of the first setup repair
    /// step (`--search-from`).
    pub from: Option<PathBuf>,
    /// The target sets of `--front-at` besides its list of periods (`--target-set`).
    pub targets: Vec<TargetSet>,
}

/// How a run takes its periods.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrontMode {
    /// The period of the manifest, the whole flow.
    Off,
    /// One run per front target of the variant, each to the measuring point (`--front`).
    Front,
    /// The search of the minimum period (`--min-search`), each run to the measuring point.
    MinSearch,
    /// One run per chosen target period, each to the measuring point (`--front-at`).
    FrontAt,
}

impl FrontMode {
    /// A run that stops at the measuring point of the front.
    pub(crate) fn measures(self) -> bool {
        self != FrontMode::Off
    }
}

/// The step that writes the DEF of the measuring point: after the last setup repair before the
/// clock tree.
const FRONT_DEF: (&str, &str) = ("front_def", "io.write_def");
/// The step that writes the placed design before the clock tree steps of a whole flow, for the
/// stage `cts` of the ORFS flow ([`KEPT_PRE_CTS_DEF`]).
const PRE_CTS_DEF: (&str, &str) = ("pre_cts_def", "io.write_def");
/// The step that routes that DEF globally, for the overflow guard.
const FRONT_GRT: (&str, &str) = ("front_grt", "route.global");
/// The last step of the placement part of a front run before the DEF: the legalisation that
/// follows the last timing repair before the clock tree.
const FRONT_AFTER: &str = "legalize_new";
/// The DEF the measuring point writes, kept beside the placed DEF.
pub(crate) const KEPT_FRONT_DEF: &str = "front.def";

/// The synthesis steps, as `synth::run` runs them in the buffering mode of `order`
/// (full for `synthesis`, logical for `placed`): taken from `synth.rs` (`back_steps_of`), so the
/// two flows cannot differ.
fn synth_steps(order: BufferOrder, scan: bool) -> Vec<(&'static str, &'static str)> {
    super::synth::back_steps_scan(order.buffering(), scan)
}

/// `back` (the `[[step]]` texts of the flow after the front) with the knob `synth.dont_use` on
/// every step that can read it: `synth` on the synthesis steps (`synth_paths`), `base` on the
/// others; `skip` names the steps that cannot ([`unreadable_dont_use`]). A knob of the step, not a
/// `--set`: a `--set` would reach every step, and a step that gets another value than the step
/// before it fails the check of its input checkpoint (`APP0602`).
fn step_dont_use_knobs(
    back: &str,
    synth_paths: &[&str],
    synth: &[String],
    base: &[String],
    skip: &std::collections::BTreeSet<String>,
) -> Result<String> {
    let mut table: toml::Table = toml::from_str(back).context("the steps of the flow")?;
    let steps = table
        .get_mut("step")
        .and_then(toml::Value::as_array_mut)
        .context("the flow has no steps")?;
    for step in steps {
        let step = step.as_table_mut().context("a step is not a table")?;
        let path = step.get("path").and_then(toml::Value::as_str).unwrap_or("");
        if skip.contains(path) {
            continue;
        }
        let list = if synth_paths.contains(&path) {
            synth
        } else {
            base
        };
        let list = toml::Value::try_from(list)?;
        let knobs = step
            .entry("knobs")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .context("`knobs` of a step is not a table")?;
        knobs.insert("synth.dont_use".to_owned(), list);
    }
    toml::to_string(&table).context("the steps of the flow")
}

/// The first step of the flow `text` whose knobs name `synth.dont_use` although the step cannot
/// read it (`APP0206`), asked of the registry that runs the flow; none when the knobs resolve.
fn unreadable_dont_use(text: &str) -> Result<Option<String>> {
    let reg = sc_app::Registry::standard(&sc_cmd_base::BuildId::from_parts("0.0.0", None, false))
        .map_err(|d| anyhow::anyhow!("registry: {}", d.message))?;
    let flow = sc_app::flow::Flow::parse(text, "flow.toml", &reg)
        .map_err(|d| anyhow::anyhow!("flow: {}", d.message))?;
    match sc_app::resolve::resolve(&reg, &flow, &[]) {
        Ok(_) => Ok(None),
        Err(d) if d.code().as_str() == "APP0206" && d.step.is_some() => Ok(d.step),
        Err(d) => bail!("flow: {}", d.message),
    }
}

/// `back` with `synth.dont_use` as a knob of the steps that read it ([`step_dont_use_knobs`]).
fn with_step_dont_use(
    job: &crate::corpus::Job,
    sclibs: &[PathBuf],
    back: &str,
    black_boxes: Option<&serde_json::Value>,
    lists: (&[&str], &[String], &[String]),
) -> Result<String> {
    let mut skip = std::collections::BTreeSet::new();
    loop {
        let out = step_dont_use_knobs(back, lists.0, lists.1, lists.2, &skip)?;
        let text = flow_text_with(job, sclibs, &out, black_boxes)?;
        match unreadable_dont_use(&text)? {
            None => return Ok(out),
            Some(step) if skip.insert(step.clone()) => {}
            Some(step) => bail!("step `{step}` cannot read `synth.dont_use`, and is not skipped"),
        }
    }
}

/// `sets` without the `--set synth.dont_use=...` pair.
fn without_dont_use(sets: Vec<String>) -> Vec<String> {
    let mut out = Vec::with_capacity(sets.len());
    let mut it = sets.into_iter().peekable();
    while let Some(a) = it.next() {
        if a == "--set" && it.peek().is_some_and(|n| n.starts_with("synth.dont_use=")) {
            it.next();
        } else {
            out.push(a);
        }
    }
    out
}

/// The paths of the synthesis steps ([`synth_steps`]): the steps that take the `dont_use` list of
/// synthesis.
fn synth_step_paths(order: BufferOrder, scan: bool) -> Vec<&'static str> {
    synth_steps(order, scan)
        .into_iter()
        .map(|(p, _)| p)
        .collect()
}

/// The steps between the pins and the second global placement of the order `placed`: the
/// logical trees of synthesis come out, the trees of the nets that one stage of the largest
/// buffer cannot carry are built on the coarse placement (`select = "stage"`), the design rules
/// are repaired once (the phase `design_rules`, no legalisation: judged by its rule counts), and
/// the netlist is written (kept as `trees.v`). `trees` and `drc_coarse` read the timer
/// ([`TIMED_STEPS`]); the marked buffers of `trees_logical` survive the steps before them (the
/// flatten keeps the mark, and every checkpoint holds it).
const PLACED_TREE_STEPS: [(&str, &str); 4] = [
    ("unbuffer", OPTIMIZE),
    ("trees", OPTIMIZE),
    ("drc_coarse", OPTIMIZE),
    ("trees_verilog", "io.write_verilog"),
];

/// The steps the order `placed` has for the timing rebuffer (the phase `rebuffer` of `optimize`): the first after
/// `trees_verilog` (the coarse placement, before the second global placement), the second after
/// `repair` and before `timing_gp`. Both read the timer ([`TIMED_STEPS`]).
const REBUFFER_STEPS: [(&str, &str); 2] = [
    ("rebuffer_coarse", "optimize"),
    ("rebuffer_final", "optimize"),
];

/// The step knobs of `drc_before` and `drc_after`: the Liberty tables and no wires, the view of
/// the `no_wire` columns.
const DRC_NO_WIRE_KNOBS: &str =
    "knobs = { \"timing.delay_calc\" = \"correlate\", \"timing.wire\" = \"none\" }\n";

/// The flatten, floorplan and placement steps, after the netlist is written. `floorplan.init`
/// refuses a design with a module instance (`FLP0006`); the synthesis steps keep the
/// hierarchy (`io.write_verilog`, `hierarchy = "stored"`), so the flow flattens first, as
/// `bench/flows/synth-area.toml` does. The last step is named `place_check`, not `check`,
/// because the synthesis steps already use `check` for `synth.check` and a run directory name
/// must be unique within a variant. The I/O pins are placed by the cells of a first global
/// placement without pins, stopped early ([`FIRST_PLACEMENT_KNOBS`]), then the cells are placed
/// again with them from where the first placement left them ([`SECOND_PLACEMENT_INIT`];
/// `place_pins` between the two `place.global` steps, the order of the reference flow), and the
/// pins once more by the cells of the second placement (`pins_again`, measured on the pin
/// assignment design page).
/// `split_ties` runs before the first global placement: each load of a shared tie cell gets a tie
/// cell of its own, and the placer puts each next to its load.
/// The buffers of the stage `buffer` stay through global placement: without them the placer pulls the sinks
/// of the large nets together and the repair then adds them all back (measured on the sizing and
/// buffering design page). The design rules are repaired on the second placement
/// (the phase `design_rules` of `optimize`), legalisation places the
/// new buffers, detailed placement shortens the wires, and the rules are repaired again on that
/// placement (`repair_legal`: the moves of legalisation and of detailed placement break some
/// stages again, and detailed placement does not see the rules), which puts the cells it inserted
/// or resized on free sites and moves no other cell (`legalize_changed`; measured on the sizing
/// and buffering design page). `legalize_new` (`scope = illegal`) gives the fact `legal` that
/// `cts.build` requires: the contract of `optimize` is static and invalidates it, and
/// on the placement `repair_legal` leaves it places nothing. The clock tree adds buffers, so the
/// last repair comes after it ([`LAST_REPAIR_STEPS`]).
const PLACE_STEPS: [(&str, &str); 13] = [
    ("flatten", "design.flatten"),
    ("floorplan", "floorplan.init"),
    ("taps", "floorplan.tapcells"),
    ("split_ties", "place.split_ties"),
    ("global_first", "place.global"),
    ("pins", "floorplan.place_pins"),
    ("global", "place.global"),
    ("pins_again", "floorplan.place_pins"),
    ("repair", OPTIMIZE),
    ("legalize", "place.legalize"),
    ("detailed", "place.detailed"),
    ("repair_legal", OPTIMIZE),
    ("legalize_new", "place.legalize"),
];

/// The last design-rule repair: after every step that moves cells (detailed placement and the
/// clock tree), and before the timing repair of the clock tree, so that the timing repair is the
/// last change of the netlist. The phase `design_rules` does not touch the nets of the clock
/// network, and with `legalize_changed` only the cells it inserted or resized move, onto free sites; the
/// clock tree and every other cell stay. One repair is enough: a second finds nothing to do
/// (measured on the sizing and buffering design page).
const LAST_REPAIR_STEPS: [(&str, &str); 1] = [("repair_last", OPTIMIZE)];

/// The timing repair steps: the setup repair (`optimize` with the phase `setup`, resize rounds)
/// after the repair of the first placement (`timing_gp`, ideal clocks), after the repair of the
/// legal placement (`timing_legal`, ideal clocks) and after the clock tree (`timing_cts`,
/// propagated clocks, a kit with clock tree data only), and the hold repair
/// (`optimize` with the phase `hold`, `timing_hold`, clock tree data only; it follows
/// `timing_cts`). Each moves the cells it resizes onto free sites
/// (`legalize_changed`), so the clock tree record that `cts.report` needs stays. A run takes
/// any subset (`--timing-steps`).
pub(crate) const TIMING_STEPS: [&str; 4] =
    ["timing_gp", "timing_legal", "timing_cts", "timing_hold"];

/// The step that stores the clock arrival at the clock gates from a trial tree (`cts.annotate`),
/// once, right before `timing_gp`: the setup repair of the placement, which has ideal clocks,
/// then sees that the clock reaches a gate before the registers. It takes the knobs of the clock
/// tree steps and the timer knobs of the timed steps ([`gate_arrivals_knobs`]); the trial tree
/// has the settings of the build. After `cts` the propagated clocks win over the table.
const GATE_ARRIVALS: (&str, &str) = ("gate_arrivals", "cts.annotate");

/// The step that sets the latency of the ports after the clock tree.
const IO_LATENCY: (&str, &str) = ("io_latency", "timing.set_io_latency");

/// The command a timing step of the flow runs, `""` for any other step: what the printed output
/// of the step is read by (`step_output_of`).
fn command_of_step(step: &str) -> &'static str {
    if SETUP_STEPS.contains(&step) || OPTIMIZE_PHASE_STEPS.contains(&step) {
        OPTIMIZE
    } else {
        ""
    }
}

/// The steps that run the phase `trees`, `unbuffer`, `rebuffer`, `hold` or `design_rules` of `optimize`.
const OPTIMIZE_PHASE_STEPS: [&str; 9] = [
    "unbuffer",
    "trees",
    "rebuffer_coarse",
    "rebuffer_final",
    "timing_hold",
    "drc_coarse",
    "repair",
    "repair_legal",
    "repair_last",
];

/// The steps that run the phase `design_rules` of `optimize`.
const DESIGN_RULE_STEPS: [&str; 4] = ["drc_coarse", "repair", "repair_legal", "repair_last"];

/// The steps that run the phase `setup` of `optimize`.
const SETUP_STEPS: [&str; 3] = ["timing_gp", "timing_legal", "timing_cts"];

/// The knob of the preset of the stage `placed` of `optimize`: whether it has the phase
/// `restructure`.
const RESTRUCTURE_KNOB: &str = "opt.restructure.enabled";

/// The knob of the presets of `optimize`: whether they end with the phase `recovery`.
const RECOVERY_KNOB: &str = "opt.recovery.enabled";

/// The value of the knob `name` in `sets` (`NAME=VALUE`, the last one wins), `None` when no
/// set names it.
fn set_of<'a>(sets: &'a [String], name: &str) -> Option<&'a str> {
    sets.iter().rev().find_map(|s| {
        s.split_once('=')
            .filter(|(n, _)| n.trim() == name)
            .map(|(_, v)| v.trim())
    })
}

/// The phases of the setup repair step `step`: `setup`, for `timing_gp` the phase `restructure`
/// after it, and the phase `recovery` last. The steps name their phases, because the design
/// rules have their own steps, so the knobs of the preset are read here: `sets` with
/// `opt.restructure.enabled=false` leave `restructure` out and `sets` with
/// `opt.recovery.enabled=false` leave `recovery` out (the default of both knobs is on).
/// `restructure` is measured on the first placement only (design page of the placed
/// restructuring), so `timing_legal` does not run it, and the preset of the stage of
/// `timing_cts` does not have it.
fn setup_phases(step: &str, sets: &[String]) -> Vec<&'static str> {
    let mut phases = vec!["setup"];
    if step == "timing_gp" && set_of(sets, RESTRUCTURE_KNOB) != Some("false") {
        phases.push("restructure");
    }
    if set_of(sets, RECOVERY_KNOB) != Some("false") {
        phases.push("recovery");
    }
    phases
}

/// The steps that take the timing knobs of `bench place-eval` as step knobs: the repairs and the
/// check of their result see the same wires, and so do the timing weights of legalisation and
/// detailed placement (`place.lg.timing`, `place.dp.timing`).
const TIMED_STEPS: [&str; 20] = [
    "legalize",
    "detailed",
    "timing_gp",
    "timing_legal",
    "timing_cts",
    "timing_hold",
    "io_latency",
    "timing_pre_antenna",
    "setup_repair",
    "timing_route",
    "timing_shift",
    "power",
    "repair",
    "repair_legal",
    "repair_last",
    "drc",
    "trees",
    "drc_coarse",
    "rebuffer_coarse",
    "rebuffer_final",
];

/// The step knobs of the first global placement (`global_first`). It only gives the pin
/// assignment rough places of the nets, so it stops at a density overflow of 0.5 instead of the
/// knob default 0.1: half the iterations, the same final HPWL within the spread of global
/// placement (measured on the pin assignment design page).
const FIRST_PLACEMENT_KNOBS: [(&str, f64); 1] = [("place.global.overflow_stop", 0.5)];

/// The further step knob of the first global placement of a variant with memory macros. A
/// mixed-size `place.global` runs a second phase after the macro legalisation, with its own stop.
/// Left at its default, that phase takes away the saving and leaves the second placement nothing
/// to do before its macro legalisation, so the macros stay where the coarse first placement put
/// them, without the pins. With it, the first placement ends after its macro legalisation and
/// the second placement moves the macros again with the pins (measured on the pin assignment
/// design page).
/// The step knob of the second global placement (`global`) that turns on cell inflation by the
/// congestion of the routing grid of the kit, for a kit with routing data and a variant without
/// movable memory macros ([`routability`]). With it ibex.full sky130 has 94 % less global routing
/// overflow and 35 % fewer first-pass detailed violations for 6 % more HPWL; a design whose RUDY
/// congestion is below the target (ibex.minimal on both kits) places as before, bit for bit
/// (measured on the global placement design page).
const ROUTABILITY_KNOB: &str = "place.routability.enabled";

/// Whether the second global placement of the variant gets the routing grid of the kit for
/// `place.routability` (params `tile_um`, `min_layer`, `max_layer` of `route.global`). Every
/// variant gets it, with memory macros too: the macros are fixed in the second placement (placed
/// before it by the macro placer or a DEF), so the rounds inflate standard cells only, and the
/// capacity map has the obstructions of the macros. Not the mixed-size flow
/// (`--macro-placer mixed`), whose macros are movable there (`PLC0410`).
fn routability(fp: &FloorplanRecord) -> bool {
    fp.macro_flow() != MacroFlow::Mixed
}

const FIRST_PLACEMENT_MACRO_KNOBS: [(&str, f64); 1] = [("place.global.cgp_overflow_stop", 0.5)];

/// The start of the second global placement (`global`): the cells as the first one left them,
/// so it goes on from overflow 0.5 instead of from the centre (about 40 % fewer iterations,
/// measured on the pin assignment design page).
const SECOND_PLACEMENT_INIT: &str = "current";

/// The clock tree steps, between detailed placement and the final check, for a kit with clock
/// tree data (`CtsKit`). `cts.build` places its own buffers and legalises the illegal cells, which
/// moves the cells the buffers land on (797 of 21,832 on ibex.minimal sky130, up to 101 um), so
/// the design is legal after it and there is no legalisation or detailed placement after it: any
/// of those drops the clock tree
/// record (`CTR0102`), and `cts.report` needs it. `cts.refine` follows `cts.build` (it lowers
/// the latency and the skew on propagated clocks with the timer, legalising only the cells it
/// moves), before the timing and design-rule repairs, which then see the final tree.
/// `timing.set_io_latency` (`io_latency`, [`IO_LATENCY`], a timing step with the knobs of
/// `timing_cts`) follows it: the ports then take the median latency of the register
/// pins of the real clock, so the setup and hold repairs and the checks see the paths of the
/// ports with the latency the tree gave.
const CTS_STEPS: [(&str, &str); 4] = [
    ("cts_check", "cts.check"),
    ("cts", "cts.build"),
    ("cts_refine", "cts.refine"),
    ("cts_report", "cts.report"),
];

/// The last steps of the placement: the legality check (`require = "legal"`), the design-rule
/// check and the DEF.
const FINAL_STEPS: [(&str, &str); 3] = [
    ("place_check", "place.check"),
    ("drc", "timing.drc"),
    ("def", "io.write_def"),
];

/// The filler steps, for a kit with filler cells (`TapKit::fill_masters`): `finish.fillers`
/// and the check that every row site is covered once (`require_filled`). The reference flow
/// fills after the detailed routing, so a kit with routing data has `fill` right after `droute`,
/// so that the routed DEF carries the fillers, and `fill_check` last, so that a failing check
/// loses neither the DEF nor the timing report ([`ROUTE_STEPS`]); a kit without routing data has
/// both after [`FINAL_STEPS`].
const FILL_STEPS: [(&str, &str); 2] = [("fill", "finish.fillers"), ("fill_check", "place.check")];

/// The stream step, after the last check of a routed design for a kit with stream data
/// (`TapKit::gds`): `io.write_gds` of the filled and routed design. A kit without the data, or a
/// host without `SC_ORFS`, has no step and a note.
const GDS_STEP: (&str, &str) = ("gds", "io.write_gds");

/// The routing steps, after the final steps (so the placed DEF is written whether or not a
/// router finishes), for a kit with routing data (`RouteGrid`): `route.global`, the route guides
/// it stored, `route.detailed` on that route, the routed DEF and the timing report of the routed
/// design (the DEF first, so a failing report keeps it) and `route.antenna_check` of the routed
/// DEF (`require = "report"`, between the DEF and the timing report). `route.detailed` takes its layers
/// and grid from the stored route, and its knobs keep their registered defaults, the repair
/// iterations included; rule violations and open nets are results, not
/// failures. `timing_route` (`timing.report`, with the step knobs of the timing repairs and
/// propagated clocks on a kit with a clock tree) times the routed design after `routed_def`.
/// The timer has no wires extracted from the routed shapes, so it estimates the wires of the
/// design as every timing step does; its setup and hold figures are the timing of the stage.
const ROUTE_STEPS: [(&str, &str); 7] = [
    ("groute", "route.global"),
    ("guides", "io.write_guides"),
    ("droute", "route.detailed"),
    ("routed_def", "io.write_def"),
    ("antenna", "route.antenna_check"),
    ("extract", "route.extract"),
    ("timing_route", "timing.report"),
];

/// The antenna repair, for a kit with routing data, between `droute` and the fillers (so no
/// filler has to be removed): `extract_pre_antenna` and `timing_pre_antenna` (the extraction and
/// the timing report of the routed design as `route.detailed` left it, the figures to set against
/// `extract` and `timing_route` after the repair, which read the repaired wires the same way) and
/// `antenna_repair` (`route.repair_antennas`: rounds of jumpers, diodes and ECO routing until no
/// violation is left, at most [`ANTENNA_ROUNDS`] rounds, a round that is no better taken back).
/// The antenna check after the routed DEF then reports the repaired layout.
///
/// `setup_repair` (`route.repair_setup`) comes between the two: rounds of setup repair, ECO routing
/// and extraction on the routed design, at most [`SETUP_ROUNDS`], a round that is no better taken
/// back. It reads the extraction of `extract_pre_antenna`, and the antenna repair that follows
/// keeps its gain (the report `timing_route` after it reads the repaired wires).
const ANTENNA_REPAIR_STEPS: [(&str, &str); 4] = [
    ("extract_pre_antenna", "route.extract"),
    ("timing_pre_antenna", "timing.report"),
    ("setup_repair", "route.repair_setup"),
    ("antenna_repair", "route.repair_antennas"),
];

/// The most rounds of `setup_repair`. A choice of the corpus harness: the measured rounds of
/// sky130 designs gain in the first two and the third is kept in about half of them.
const SETUP_ROUNDS: u32 = 3;

/// The most rounds of `antenna_repair`. A choice of the corpus harness, not a published value:
/// a layout of the corpus is clean after two rounds, the rest is a margin.
const ANTENNA_ROUNDS: u32 = 5;

/// How far from its gate an antenna diode may sit on a free site before the cells around it move,
/// in microns (the value of the measurements of the design page of the antenna repair).
const ANTENNA_REACH_UM: f64 = 10.0;

/// The power step, the last step of every flow, after the timing report of the last stage the
/// flow reaches (the routed design for a kit with routing data, else the placed one):
/// `power.report` with the default activity, the vectorless estimate from the input defaults. It
/// takes the step knobs of `timing_route` (wire model and propagated clocks), so it sees the
/// wires and clocks of that report. It comes last so that a failing power step loses neither the
/// DEF, the timing report, the fillers nor the stream, and it does not fail the variant: its row
/// says it failed and the other results of the variant stay.
const POWER_STEP: (&str, &str) = ("power", "power.report");

/// The steps of `--rtl-trace`, at the end of the flow: `power.replay` and `power.report` of each
/// program (the order of `timing::RTL_PROGRAMS`), first on the routed design (after the `power`
/// step), then on the design after the clock tree (`after = "timing_cts"`, see [`rtl_after`]).
/// `power.replay` stores an annotation that a later `power.report` applies, so the vectorless
/// `power` step comes before every replay and sees none.
const RTL_STEPS: [(&str, &str); 8] = [
    ("replay_route_loop_mem", "power.replay"),
    ("power_route_loop_mem", "power.report"),
    ("replay_route_muldiv", "power.replay"),
    ("power_route_muldiv", "power.report"),
    ("replay_cts_loop_mem", "power.replay"),
    ("power_cts_loop_mem", "power.report"),
    ("replay_cts_muldiv", "power.replay"),
    ("power_cts_muldiv", "power.report"),
];

/// The earlier step whose checkpoint a step reads instead of the one of the step before it: the
/// replay after the clock tree branches off `timing_cts`.
fn rtl_after(path: &str) -> Option<&'static str> {
    path.starts_with("replay_cts_").then_some("timing_cts")
}

/// Whether `path` is a replay step of `--rtl-trace`.
fn is_rtl_replay(path: &str) -> bool {
    path.starts_with("replay_route_") || path.starts_with("replay_cts_")
}

/// Whether `path` is a power report of `--rtl-trace`.
fn is_rtl_power(path: &str) -> bool {
    path.starts_with("power_route_") || path.starts_with("power_cts_")
}

/// Whether `path` is a measurement of the finished design (the vectorless power report or a step
/// of `--rtl-trace`): a failure of one keeps the results of the flow before it.
fn is_measure_step(path: &str) -> bool {
    path == POWER_STEP.0 || is_rtl_replay(path) || is_rtl_power(path)
}

/// The program of a replay or report step of `--rtl-trace`.
fn rtl_program(path: &str) -> Option<&str> {
    ["replay_route_", "replay_cts_", "power_route_", "power_cts_"]
        .iter()
        .find_map(|p| path.strip_prefix(p))
}

/// The traces of `--rtl-trace`, read before any work.
///
/// # Errors
/// A missing trace (the message names the command that builds it).
pub(crate) fn load_rtl_traces(o: &mut Options, root: &Path) -> Result<()> {
    if let Some(t) = &mut o.rtl_trace {
        *t = crate::timing::rtl_traces(root)?;
    }
    Ok(())
}

/// Refuses `--rtl-trace` where it has no meaning: the testbench and the programs are those of
/// `ibex.minimal`, the replay is a measurement of our flow, and power is measured on sky130 only.
pub(crate) fn check_rtl_trace(o: &Options) -> Result<()> {
    if o.rtl_trace.is_none() {
        return Ok(());
    }
    // Stays code: the testbench, the programs and the power measurement exist for sky130 only.
    if o.kit != Kit::SKY130 {
        bail!("--rtl-trace runs on sky130 only: power is measured on sky130, drop --kit");
    }
    if o.flow != Flow::Ours || o.front != FrontMode::Off {
        bail!(
            "--rtl-trace is for the whole flow of ours: drop --flow, --front, --front-at and --min-search"
        );
    }
    if o.variants != ["ibex.minimal"] {
        bail!(
            "--rtl-trace is for the variant `ibex.minimal` only: use --variant ibex.minimal alone"
        );
    }
    if o.record {
        bail!("--rtl-trace is a measurement: --record is refused");
    }
    if !o.timing().contains(&"timing_cts") {
        bail!("--rtl-trace replays after `timing_cts`: add it to --timing-steps");
    }
    Ok(())
}

/// The check of a `power.replay` step of `--rtl-trace` (`output` is its printed output): every
/// flop of our netlist is paired with a bit of the trace, so the gated and ungated netlists are
/// replayed on the same registers. Returns the line of the pairing for the summary.
///
/// # Errors
/// The message of the step: the count of unpaired flops and the first names.
fn check_replay_pairing(step: &str, output: &serde_json::Value) -> Result<String, String> {
    let n = |k: &str| output["flops"][k]["count"].as_u64().unwrap_or(0);
    let total = output["flops"]["total"].as_u64().unwrap_or(0);
    let matched = output["flops"]["matched"].as_u64().unwrap_or(0);
    let share = output["nets"]["simulated_share"].as_f64().unwrap_or(0.0);
    let classes = [
        "ambiguous",
        "bit_absent",
        "array_unfit",
        "register_absent",
        "unreadable",
    ];
    let unpaired: u64 = classes.iter().map(|k| n(k)).sum();
    if unpaired > 0 {
        let first: Vec<&str> = classes
            .iter()
            .flat_map(|k| {
                output["flops"][k]["first"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
            })
            .take(5)
            .collect();
        return Err(format!(
            "{step}: {unpaired} of {total} flops of the netlist are not paired with the RTL trace, first: {}",
            first.join(", ")
        ));
    }
    Ok(format!(
        "flops {matched}/{total} paired, simulated share {share:.3}"
    ))
}

/// The lines of the summary of `--rtl-trace`, from the outputs of the steps of a run: per stage
/// and program the pairing of the replay and the power per group and part.
fn rtl_summary_lines(outputs: &BTreeMap<String, serde_json::Value>) -> Vec<String> {
    let mut lines = Vec::new();
    for (step, _) in RTL_STEPS {
        let (Some(o), Some(program)) = (outputs.get(step), rtl_program(step)) else {
            continue;
        };
        let stage = if step.contains("_route_") {
            "route"
        } else {
            "cts"
        };
        if is_rtl_replay(step) {
            if let Ok(l) = check_replay_pairing(step, o) {
                lines.push(format!("rtl_trace {stage} {program}: {l}"));
            }
            continue;
        }
        let Some(sc) = o["scenarios"].as_array().and_then(|a| a.first()) else {
            continue;
        };
        let part = |p: &serde_json::Value| {
            format!(
                "internal {:.1} switching {:.1} leakage {:.1} total {:.1} nW",
                p["internal_nw"].as_f64().unwrap_or(0.0),
                p["switching_nw"].as_f64().unwrap_or(0.0),
                p["leakage_nw"].as_f64().unwrap_or(0.0),
                p["total_nw"].as_f64().unwrap_or(0.0)
            )
        };
        for g in sc["groups"].as_array().into_iter().flatten() {
            lines.push(format!(
                "rtl_trace {stage} {program} {}: {}",
                g["group"].as_str().unwrap_or("?"),
                part(g)
            ));
        }
        lines.push(format!(
            "rtl_trace {stage} {program} total: {}",
            part(&sc["total"])
        ));
    }
    lines
}

/// The macro halo steps, after the legalisation, for a variant with memory macros:
/// `floorplan.macro_halos` fixes the placed macros and blocks the halo of the kit around each,
/// the tap cells go in after it (they are fixed, so before the global placement they would cut
/// every row and leave no room for a macro; after it they skip the fixed macros and their halos,
/// and with `cover = "fixed"` they land on movable cells), and a second legalisation of every
/// cell (`scope = "all"`, from where the first left them) moves the cells out of the halos and
/// off the taps. Legalising only the illegal cells keeps the others as obstacles: on
/// cva6.default sky130 it moved cells up to 0.75 mm and left 52.95e9 DBU of wire (44.42e9 after
/// detailed placement), against 43.90e9 (38.70e9) for every cell.
const HALO_STEPS: [(&str, &str); 3] = [
    ("halos", "floorplan.macro_halos"),
    ("taps", "floorplan.tapcells"),
    ("legalize_halo", "place.legalize"),
];

/// The macro steps of a run with macro positions from a placed DEF (`Options::macro_def`):
/// `floorplan.place_macro` fixes the macros where the file has them, right after the
/// floorplan, and `floorplan.macro_halos` blocks the halo of the kit around each, so the tap
/// cells, the power grid and every placement step see the macros fixed, as in the reference
/// flow. The mixed-size placement and the halo steps after the legalisation are left out.
const MANUAL_MACRO_STEPS: [(&str, &str); 2] = [
    ("place_macros", "floorplan.place_macro"),
    ("halos", "floorplan.macro_halos"),
];

/// The macro steps of a run with a hand floorplan of the corpus data (`HandFloorplan`): the
/// steps of [`MANUAL_MACRO_STEPS`], `floorplan.blockage` (the hard placement blockages of the
/// data) and `floorplan.pin_rules` (the pin rule file of the data).
const HAND_MACRO_STEPS: [(&str, &str); 4] = [
    ("place_macros", "floorplan.place_macro"),
    ("halos", "floorplan.macro_halos"),
    ("corner_gaps", "floorplan.blockage"),
    ("pin_rules", "floorplan.pin_rules"),
];

/// The macro steps of a run with an automatic macro placer (`Options::macro_placer`):
/// `floorplan.place_macros` places and fixes the macros right after the floorplan with the
/// halo and channel of the kit, and `floorplan.macro_halos` blocks the halo around each; the
/// rest is the flow of [`MANUAL_MACRO_STEPS`].
const AUTO_MACRO_STEPS: [(&str, &str); 2] = [
    ("place_macros", "floorplan.place_macros"),
    ("halos", "floorplan.macro_halos"),
];

/// The automatic macro placer of a run: none with a placed DEF (`--macro-def`) or with
/// `--macro-placer mixed` (the mixed-size global placement), the name of `--macro-placer`, else
/// the placer of the corpus macro data (`bench/corpus/macros.toml`).
fn macro_placer(o: &Options, data: &str) -> Option<String> {
    if o.macro_def.is_some() {
        return None;
    }
    match o.macro_placer.as_deref() {
        Some(MIXED) => None,
        Some(name) => Some(name.to_owned()),
        None => Some(data.to_owned()),
    }
}

/// The `--macro-placer` value that selects the mixed-size global placement.
pub(crate) const MIXED: &str = "mixed";

/// How the flow places the memory macros of a variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MacroFlow {
    /// The variant has none.
    None,
    /// The mixed-size global placement places them; the halo steps follow the legalisation.
    Mixed,
    /// A placed DEF gives their positions ([`MANUAL_MACRO_STEPS`]).
    Manual,
    /// The hand floorplan of the corpus data gives the die, the positions and the blockages
    /// ([`HAND_MACRO_STEPS`]).
    Hand,
    /// An automatic macro placer places them ([`AUTO_MACRO_STEPS`]).
    Auto,
}

/// The power grid steps, right after the tap cells as in the reference flow, for a kit with grid
/// data (`PdnKit`). A variant with memory macros has its tap cells after the macro halos, so its
/// grid is cut by the fixed macros there.
const PDN_STEPS: [(&str, &str); 4] = [
    ("supply", "floorplan.supply_nets"),
    ("pdn_plan", "floorplan.pdn_plan"),
    ("pdn", "floorplan.pdn"),
    ("pdn_check", "floorplan.pdn_check"),
];

/// Puts [`GATE_ARRIVALS`] right before `timing_gp` in `v`, when the flow has that step.
fn insert_gate_arrivals(v: &mut Vec<(&'static str, &'static str)>) {
    if let Some(at) = v.iter().position(|(p, _)| *p == "timing_gp") {
        v.insert(at, GATE_ARRIVALS);
    }
}

/// The floorplan, placement, clock tree, final and routing steps in order; the clock tree steps
/// only when `cts` (the kit has clock tree data), the routing steps only when `route` (the kit
/// has routing data), the macro steps of `macros` (the variant has memory macros), the grid
/// steps only when `grid` (the kit has grid data).
#[allow(
    clippy::fn_params_excessive_bools,
    reason = "one flag per optional group of steps"
)]
fn place_steps(
    cts: bool,
    route: bool,
    macros: MacroFlow,
    grid: bool,
    timing: &[&str],
    order: BufferOrder,
    scan: bool,
) -> Vec<(&'static str, &'static str)> {
    let mut v = PLACE_STEPS.to_vec();
    if order == BufferOrder::Placed
        && let Some(at) = v.iter().position(|(p, _)| *p == "pins")
    {
        v.splice(at + 1..=at, PLACED_TREE_STEPS);
    }
    for (after, step) in [("repair", "timing_gp"), ("repair_legal", "timing_legal")] {
        if timing.contains(&step)
            && let Some(at) = v.iter().position(|(p, _)| *p == after)
        {
            v.insert(at + 1, (step, OPTIMIZE));
        }
    }
    // After the timing steps are in, so that `rebuffer_final` comes before `timing_gp`.
    if order == BufferOrder::Placed {
        for (after, step) in [
            ("trees_verilog", REBUFFER_STEPS[0]),
            ("repair", REBUFFER_STEPS[1]),
        ] {
            if let Some(at) = v.iter().position(|(p, _)| *p == after) {
                v.insert(at + 1, step);
            }
        }
    }
    // Right before the repair of the first placement, after `rebuffer_final` where the flow has
    // it: a kit with clock tree data only, since the trial tree is the one `cts.build` makes.
    if cts {
        insert_gate_arrivals(&mut v);
    }
    if matches!(
        macros,
        MacroFlow::Manual | MacroFlow::Auto | MacroFlow::Hand
    ) {
        let at = v
            .iter()
            .position(|(p, _)| *p == "floorplan")
            .map_or(v.len(), |k| k + 1);
        let macro_steps: &[(&str, &str)] = match macros {
            MacroFlow::Manual => &MANUAL_MACRO_STEPS,
            MacroFlow::Hand => &HAND_MACRO_STEPS,
            _ => &AUTO_MACRO_STEPS,
        };
        v.splice(at..at, macro_steps.iter().copied());
    }
    if macros == MacroFlow::Mixed {
        v.retain(|(p, _)| *p != "taps");
        let at = v
            .iter()
            .position(|(p, _)| *p == "legalize")
            .map_or(v.len(), |k| k + 1);
        v.splice(at..at, HALO_STEPS);
    }
    if grid {
        let at = v
            .iter()
            .position(|(p, _)| *p == "taps")
            .map_or(v.len(), |k| k + 1);
        v.splice(at..at, PDN_STEPS);
    }
    if cts {
        let (build, report) = CTS_STEPS.split_at(CTS_STEPS.len() - 1);
        v.push(PRE_CTS_DEF);
        v.extend(build);
        v.push(IO_LATENCY);
        v.extend(LAST_REPAIR_STEPS);
        if timing.contains(&"timing_cts") {
            v.push(("timing_cts", OPTIMIZE));
        }
        if timing.contains(&"timing_hold") {
            v.push(("timing_hold", OPTIMIZE));
        }
        v.extend(report);
    } else {
        v.extend(LAST_REPAIR_STEPS);
    }
    v.extend(FINAL_STEPS);
    if route {
        let (before, after) = ROUTE_STEPS.split_at(3);
        v.extend(before);
        v.extend(ANTENNA_REPAIR_STEPS);
        v.push(FILL_STEPS[0]);
        v.extend(after);
        v.push(FILL_STEPS[1]);
        v.push(GDS_STEP);
    } else {
        v.extend(FILL_STEPS);
    }
    if scan {
        v.extend(super::scan::handoff());
    }
    v.push(POWER_STEP);
    if scan {
        super::scan::in_place(&mut v);
        v.extend(super::scan::SHIFT);
    }
    v
}

/// The front steps that `synth_area::flow_text` writes from the frontend job (`lib.load`,
/// `read`, `elaborate`).
const FRONT_STEPS: [&str; 3] = ["load", "read", "elaborate"];

/// The steps of the stage `elaborate`: the front steps and `constraints`, which reads the
/// constraint file. They read the library, the sources and the constraints and do no synthesis.
/// This is the one place that draws the border to the stage `synth`: it has every other step of
/// the flow up to the last one before `floorplan` (`flatten`).
fn is_elaboration(step: &str) -> bool {
    FRONT_STEPS.contains(&step)
        || step == "constraints"
        // The step of the files from before the flow steps had their own names; a run that
        // fails there has run nothing.
        || step == "setup"
}

/// The stage of the benchmark pages a step of the flow belongs to (`elaborate`, `synth`,
/// `placement`, `cts` or `routing`; `bench/metrics.toml`), or `None` for a step the flow does
/// not have.
pub(crate) fn stage_of(step: &str) -> Option<&'static str> {
    // The stages of the flow of ORFS (`orfs.rs`) are named by their number: `1_synth`,
    // `3_3_place_gp`, `4_1_cts`.
    match step.get(..2) {
        Some("1_") => return Some("synth"),
        Some("2_" | "3_") => return Some("placement"),
        Some("4_") => return Some("cts"),
        Some("5_" | "6_") => return Some("routing"),
        _ => {}
    }
    let named = |l: &[(&str, &str)]| l.iter().any(|(p, _)| *p == step);
    if is_rtl_replay(step) || is_rtl_power(step) {
        return Some(if step.contains("_route_") {
            "routing"
        } else {
            "cts"
        });
    }
    if named(&ROUTE_STEPS)
        || named(&ANTENNA_REPAIR_STEPS)
        || named(&FILL_STEPS)
        || step == GDS_STEP.0
        || step == POWER_STEP.0
    {
        Some("routing")
    } else if is_elaboration(step) {
        Some("elaborate")
    } else if named(&synth_steps(BufferOrder::Synthesis, false))
        || step == super::synth::TREES_LOGICAL
        || step == "flatten"
        || step == super::synth::EQUIV_RECORD_STEP
        || step == super::synth::EQUIV_STEP
        || timing::SYNTH_TIMING_STEPS.contains(&step)
        // The delay map of the files recorded before the flows left it out.
        || step == "map_delay"
        // The steps of the files recorded before the stage `lower` did the inlining.
        || step == "inline"
        || step == "sweep_flat"
    {
        Some("synth")
    } else if named(&CTS_STEPS)
        || named(&LAST_REPAIR_STEPS)
        || named(&FINAL_STEPS)
        || step == IO_LATENCY.0
        || step == "timing_cts"
        || step == front_run::CLOCK_OUTPUT
        || step == "timing_hold"
        // The repairs of the files recorded before the last repair ran once.
        || matches!(step, "repair_again" | "repair_third" | "repair_fourth")
    {
        Some("cts")
    } else if named(&PLACE_STEPS)
        || named(&PLACED_TREE_STEPS)
        || named(&REBUFFER_STEPS)
        || named(&PDN_STEPS)
        || named(&HALO_STEPS)
        || named(&MANUAL_MACRO_STEPS)
        || named(&HAND_MACRO_STEPS)
        || named(&AUTO_MACRO_STEPS)
        || chip::is_step(step)
        || step == FRONT_DEF.0
        || step == PRE_CTS_DEF.0
        || step == FRONT_GRT.0
        || step == "timing_gp"
        || step == "timing_legal"
        || step == GATE_ARRIVALS.0
    {
        Some("placement")
    } else {
        super::scan::stage_of(step)
    }
}

/// The steps of the flow in order without macro halos; `cts`: with the clock tree steps,
/// `route`: with the routing steps.
#[cfg(test)]
pub(crate) fn steps(cts: bool, route: bool) -> Vec<&'static str> {
    steps_with(cts, route, MacroFlow::None, false)
}

/// The steps of the flow in order, with the clock tree steps when `cts`, the routing steps when
/// `route`, the macro steps of `macros` and the grid steps when `grid`; every timing step.
#[cfg(test)]
#[allow(
    clippy::fn_params_excessive_bools,
    reason = "one flag per optional group of steps"
)]
pub(crate) fn steps_with(
    cts: bool,
    route: bool,
    macros: MacroFlow,
    grid: bool,
) -> Vec<&'static str> {
    steps_timed(
        cts,
        route,
        macros,
        grid,
        &TIMING_STEPS,
        BufferOrder::Synthesis,
        false,
    )
}

/// The steps of the flow with the timing repair steps of `timing` (a subset of [`TIMING_STEPS`]).
#[allow(
    clippy::fn_params_excessive_bools,
    reason = "one flag per optional group of steps"
)]
pub(crate) fn steps_timed(
    cts: bool,
    route: bool,
    macros: MacroFlow,
    grid: bool,
    timing: &[&str],
    order: BufferOrder,
    scan: bool,
) -> Vec<&'static str> {
    FRONT_STEPS
        .iter()
        .copied()
        .chain(synth_steps(order, scan).into_iter().map(|(p, _)| p))
        .chain(
            place_steps(cts, route, macros, grid, timing, order, scan)
                .into_iter()
                .map(|(p, _)| p),
        )
        .collect()
}

/// The placement steps of a front run: those of the flow up to [`FRONT_AFTER`] (no clock tree
/// step, but `gate_arrivals` when the kit has clock tree data, `cts`), then the DEF of the
/// measuring point and its global route.
fn front_place_steps(
    cts: bool,
    macros: MacroFlow,
    grid: bool,
    timing: &[&str],
    order: BufferOrder,
    scan: bool,
) -> Vec<(&'static str, &'static str)> {
    let mut v = place_steps(false, false, macros, grid, timing, order, scan);
    if cts {
        insert_gate_arrivals(&mut v);
    }
    let end = v
        .iter()
        .position(|(p, _)| *p == FRONT_AFTER)
        .map_or(v.len(), |k| k + 1);
    v.truncate(end);
    v.push(FRONT_DEF);
    v.push(FRONT_GRT);
    v
}

/// The steps of a front run: the synthesis steps and [`front_place_steps`].
pub(crate) fn front_steps(
    cts: bool,
    macros: MacroFlow,
    grid: bool,
    timing: &[&str],
    order: BufferOrder,
    scan: bool,
) -> Vec<&'static str> {
    FRONT_STEPS
        .iter()
        .copied()
        .chain(synth_steps(order, scan).into_iter().map(|(p, _)| p))
        .chain(
            front_place_steps(cts, macros, grid, timing, order, scan)
                .into_iter()
                .map(|(p, _)| p),
        )
        .collect()
}

/// The steps of the flow of a run: the synthesis steps and the floorplan steps of a chip (the
/// rtl-bench corpus), or the steps of [`steps_timed`].
fn flow_steps(env: &Env, macros: MacroFlow, chip: bool) -> Vec<&'static str> {
    if chip {
        return FRONT_STEPS
            .iter()
            .copied()
            .chain(
                synth_steps(BufferOrder::Synthesis, false)
                    .into_iter()
                    .map(|(p, _)| p),
            )
            .chain(
                chip::steps(macros != MacroFlow::None)
                    .into_iter()
                    .map(|(p, _)| p),
            )
            .collect();
    }
    let scan = super::scan::on(&env.o.extra_sets);
    if env.o.front.measures() {
        return front_steps(
            env.cts.is_some(),
            macros,
            env.pdn.is_some(),
            &env.o.timing(),
            env.o.buffer_order,
            scan,
        );
    }
    let mut all = steps_timed(
        env.cts.is_some(),
        env.route.is_some(),
        macros,
        env.pdn.is_some(),
        &env.o.timing(),
        env.o.buffer_order,
        scan,
    );
    if env.o.equiv.is_some()
        && let Some(k) = all.iter().position(|s| *s == EQUIV_AFTER)
    {
        let at = k + 1;
        all.splice(
            at..at,
            [super::synth::EQUIV_RECORD_STEP, super::synth::EQUIV_STEP],
        );
    }
    if env.o.rtl_trace.is_some() {
        all.extend(RTL_STEPS.iter().map(|s| s.0));
    }
    all
}

/// Whether the run of `v` ends before the placement: it has no floorplan then, so no chip flow
/// and no macro die.
fn ends_before_placement(env: &Env, v: &Variant) -> Result<bool> {
    match env.o.stage_of(&v.id) {
        Some(stage) => env.budgets.before(stage, budget::PLACEMENT),
        None => Ok(false),
    }
}

/// The steps of the flow of `v`: those of [`flow_steps`] up to the last step of the stage it runs
/// to (`--to`, `bench/corpus/nightly.toml`), and the whole flow without one.
///
/// # Errors
/// The stage is none of the stages of the budget file, or the flow has no step of it.
fn flow_steps_of(
    env: &Env,
    v: &Variant,
    macros: MacroFlow,
    chip: bool,
) -> Result<Vec<&'static str>> {
    let mut all = flow_steps(env, macros, chip);
    if let Some(stage) = env.o.stage_of(&v.id) {
        let last = env.budgets.last_step(stage, &all)?;
        if let Some(k) = all.iter().position(|s| *s == last) {
            all.truncate(k + 1);
        }
    }
    Ok(all)
}

/// Refuses `--equiv` where the flow has no post-synthesis netlist to check: the front runs, the
/// chip floorplan of the rtl-bench corpus and the flow of the reference.
///
/// # Errors
/// The combination that has no netlist check.
pub(crate) fn check_equiv(o: &Options) -> Result<()> {
    if o.equiv.is_none() {
        return Ok(());
    }
    if o.flow != Flow::Ours {
        bail!("--equiv needs the flow of our tool (the clock and resets of {EQUIV_TABLE})");
    }
    if o.front != FrontMode::Off {
        bail!("--equiv does not apply to the front runs (--front, --front-at, --min-search)");
    }
    Ok(())
}

/// Every step of the flow with its command, over all kit and macro variants (the steps of the
/// synthesis flow included). For the check that every output array of a step has a registry
/// entry.
#[cfg(test)]
pub(crate) fn all_step_commands() -> Vec<(&'static str, &'static str)> {
    let mut v: Vec<(&'static str, &'static str)> = vec![
        ("load", "lib.load"),
        ("read", "read"),
        ("elaborate", "elaborate"),
        // The step that times an rtl-bench variant with constraints (`synth.rs`).
        (super::synth::TIMING_STEP, "timing.summary"),
    ];
    v.extend(synth_steps(BufferOrder::Synthesis, false));
    v.extend(synth_steps(BufferOrder::Placed, false));
    // The steps of the scan variant, and the scan flow's own list.
    v.extend(super::scan::all_steps());
    for macros in [
        MacroFlow::None,
        MacroFlow::Mixed,
        MacroFlow::Manual,
        MacroFlow::Hand,
        MacroFlow::Auto,
    ] {
        for (cts, route, grid) in [(true, true, true), (false, false, false)] {
            for order in [BufferOrder::Synthesis, BufferOrder::Placed] {
                v.extend(place_steps(
                    cts,
                    route,
                    macros,
                    grid,
                    &TIMING_STEPS,
                    order,
                    false,
                ));
            }
        }
    }
    v.extend([FRONT_DEF, PRE_CTS_DEF, FRONT_GRT]);
    v.extend(chip::all_steps());
    v.sort_unstable();
    v.dedup();
    v
}

/// The file of the post-synthesis Verilog in the variant's run folder, kept from the kept run
/// for other commands (`--flow orfs --from placement --from-dir`): the netlist the placement steps read.
pub(crate) const KEPT_NETLIST: &str = "netlist.v";
/// The netlist `trees_verilog` wrote after the trees and the coarse design-rule pass (the
/// order `placed` only), kept beside the netlist of synthesis.
pub(crate) const KEPT_TREES_NETLIST: &str = "trees.v";
/// The file of the SDC in the variant's run folder: the constraint file the flow's
/// `io.read_sdc` step read (the corpus SDC; with the `set_driving_cell` commands dropped on a
/// kit that lacks their cell).
pub(crate) const KEPT_SDC: &str = "flow.sdc";
/// The placed design the flow wrote (`io.write_def` after `place.check`), kept beside the netlist:
/// the placement that the ORFS flow is compared with.
pub(crate) const KEPT_DEF: &str = "placed.def";
/// The placed design before the clock tree (`io.write_def` before `cts.check`), kept beside the
/// netlist: the input of the stage `cts` of the ORFS flow (`--flow orfs --from cts`).
pub(crate) const KEPT_PRE_CTS_DEF: &str = "pre-cts.def";
/// The route guides the flow wrote (`io.write_guides`), kept beside the netlist.
pub(crate) const KEPT_GUIDES: &str = "design.guide";
/// The map of `route.global` (`map_out`): demand and free track length per `GCell` and layer.
pub(crate) const KEPT_ROUTE_MAP: &str = "groute-map.tsv";
/// The routed design the flow wrote (`io.write_def` after `route.detailed`), kept beside the
/// netlist.
pub(crate) const KEPT_ROUTED_DEF: &str = "routed.def";
/// The floorplan settings the run used ([`FloorplanRecord`] as JSON), kept beside the netlist.
pub(crate) const KEPT_FLOORPLAN: &str = "floorplan.json";
/// The stream the flow wrote (`io.write_gds`, the last step of a routed flow), kept beside the
/// routed DEF so that `bench upload` carries it.
pub(crate) const KEPT_GDS: &str = "design.gds.gz";
/// The test protocol of the netlist hand-off of the scan variant (`dft_stil`), kept beside the
/// netlist.
pub(crate) const KEPT_NETLIST_STIL: &str = "netlist.stil";
/// The test protocol at the end of the scan variant (`scan_stil`).
pub(crate) const KEPT_SCAN_STIL: &str = "scan.stil";
/// The DEF with its scan chains at the end of the scan variant (`scan_def`).
pub(crate) const KEPT_SCAN_DEF: &str = "scan.def";
/// The files of `<kept run>/out/` copied to the variant folder before `clean_kept` deletes `out/`.
pub(crate) const KEPT_OUTPUTS: [&str; 12] = [
    KEPT_NETLIST,
    KEPT_NETLIST_STIL,
    KEPT_SCAN_STIL,
    KEPT_SCAN_DEF,
    KEPT_TREES_NETLIST,
    KEPT_DEF,
    KEPT_PRE_CTS_DEF,
    KEPT_FRONT_DEF,
    KEPT_GUIDES,
    KEPT_ROUTE_MAP,
    KEPT_ROUTED_DEF,
    KEPT_GDS,
];

/// The utilisation of `floorplan.init`. There is no published default for utilisation, aspect
/// ratio or core margin (`crates/sc-app/src/floorplan.rs`); this is the value already used for
/// a full placement leg of the corpus (`bench/flows/synth-area.toml`,
/// `bench/flows/timing-correlate.toml`).
pub(crate) const FLOORPLAN_UTILISATION: f64 = 0.5;
/// See [`FLOORPLAN_UTILISATION`].
pub(crate) const FLOORPLAN_ASPECT_RATIO: f64 = 1.0;
/// See [`FLOORPLAN_UTILISATION`].
pub(crate) const FLOORPLAN_CORE_MARGIN_UM: f64 = 5.0;

/// The target of a pnr sweep.
pub(crate) fn target(kit: Kit) -> &'static str {
    kit.target_of("sc-pnr")
}

pub(crate) use front_run::{GradeArgs, summary as front_summary};

/// Runs the sweep of the flow of `o`: ours through [`run`].
pub(crate) fn run_flow(root: &Path, o: &Options) -> Result<PathBuf> {
    check_buffer_order(o, false)?;
    check_arm(o)?;
    if o.flow == Flow::Orfs {
        o.kit.require_orfs_flow()?;
    } else {
        o.kit.require_flow_to(&o.to, o.front != FrontMode::Off)?;
    }
    match o.flow {
        Flow::Ours => run(root, o),
        Flow::Orfs => orfs::run(root, o),
    }
}

/// The order of a run: the one given, else `placed` for our flow on sky130
/// (the three-design front measurement of the change that made it the default), else
/// `synthesis`.
pub(crate) fn resolve_order(
    given: Option<BufferOrder>,
    flow: Flow,
    kit: Kit,
    front_summary: bool,
) -> BufferOrder {
    // Stays code: the order was chosen by a three-design front measurement on sky130.
    given.unwrap_or(
        if flow == Flow::Ours && kit == Kit::SKY130 && !front_summary {
            BufferOrder::Placed
        } else {
            BufferOrder::Synthesis
        },
    )
}

/// Refuses `--buffer-order placed` where it has no meaning: with the
/// flow of ORFS and with `--front-summary` (which runs no flow).
pub(crate) fn check_buffer_order(o: &Options, front_summary: bool) -> Result<()> {
    if o.buffer_order != BufferOrder::Placed {
        return Ok(());
    }
    if o.flow != Flow::Ours {
        bail!("--buffer-order placed is an option of our flow: the flow of ORFS has no such order");
    }
    if front_summary {
        bail!("--front-summary runs no flow: --buffer-order placed has no meaning with it");
    }
    Ok(())
}

/// The target of a sweep of `flow` on `kit`: `sc-pnr-<kit>` for ours, `orfs-pnr-<kit>` for ORFS.
/// The runs of `--front` and `--min-search` go to `sc-front-<kit>` and `orfs-front-<kit>`: their
/// rows stop before the clock tree and several rows of one design share a period table, so they
/// never mix with the whole-flow rows of the pages.
pub(crate) fn target_for(flow: Flow, kit: Kit, front: FrontMode) -> &'static str {
    // The runs of `--front-at` have a target of their own: `--front-summary` reads the newest
    // sweep of the target of `--front`, and a sweep of chosen periods is no front.
    let at = front == FrontMode::FrontAt;
    // A kit without a flow of ORFS (`run_flow` refuses it) has its whole-flow name for ORFS,
    // whatever the mode: the names keep its rows apart from those of the other kits.
    let prefix = match (flow, front.measures(), at) {
        (Flow::Orfs, _, _) if kit.facts().no_orfs_flow.is_some() => "orfs-pnr",
        (Flow::Ours, false, _) => "sc-pnr",
        (Flow::Orfs, false, _) => "orfs-pnr",
        (Flow::Ours, true, true) => "sc-frontat",
        (Flow::Ours, true, false) => "sc-front",
        (Flow::Orfs, true, true) => "orfs-frontat",
        (Flow::Orfs, true, false) => "orfs-front",
    };
    kit.target_of(prefix)
}

/// The target of a sweep of ORFS that starts at `cts` or `routing` from the files of our flow
/// (`--flow orfs --from cts|routing` over a folder of our flow): `orfs-from-sc-<kit>`. Its rows
/// continue our placement, so they never mix with the rows of ORFS from the RTL.
pub(crate) fn target_from_ours(kit: Kit) -> &'static str {
    kit.target_of("orfs-from-sc")
}

/// The target of the all-out points (`--front-at` with `--all-out`, our flow, sky130): their rows
/// have a margin in the repair and never mix with the points of `--front-at` or of a front.
pub(crate) const ALL_OUT_TARGET: &str = "sc-allout-sky130";

/// The knob of the setup margin of the timing repair, which `--all-out` sets on every step.
pub(crate) const SETUP_MARGIN_KNOB: &str = "opt.repair_timing.setup_margin";

/// The setup margin of an all-out point in parts per thousand of the period: 4.5 percent. A
/// fraction acts on every design, where a margin below the slack the flow already has changes
/// nothing (`cvfpu.fp32_fma` at 22300 ps has +650 ps: a margin of 200 ps gave the same result as
/// none). Measured on sky130 at the reference period, all-out gain over the meet-the-target
/// point: ibex.minimal 400 ps (4.4 percent) -250 ps for +0.65 % area, 200 ps (2.2 percent) -185
/// ps for +0.26 % area; `cvfpu.fp32_fma` 1000 ps (4.5 percent) -470 ps for +0.05 % area;
/// `serial_link.default` 200 ps (5.1 percent) -193 ps for +0.05 % area. The value is the one
/// all three designs measured within 0.7 percent of: it sits where the ibex gain per area
/// flattens, and it is the same for every design, not tuned for one.
pub(crate) const ALL_OUT_PERMILLE: u64 = 45;

/// The setup margin in ps of an all-out run at `period_ps`: [`ALL_OUT_PERMILLE`] of it, rounded.
pub(crate) fn all_out_margin_ps(period_ps: u64) -> u64 {
    (period_ps * ALL_OUT_PERMILLE + 500) / 1000
}

/// The setup margin the timing repair steps repair to (`--all-out`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Margin {
    /// The repair stops at a slack of 0 (the default).
    Meet,
    /// A margin of [`ALL_OUT_PERMILLE`] of the period.
    AllOut,
}

/// The netlist check of a sweep (`--equiv`): the steps `equiv_record` and `equiv` after the step
/// [`EQUIV_AFTER`]. The clock and resets of a variant come from [`EQUIV_TABLE`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Equiv {
    /// `equiv.time_s` of each check, in seconds: the guard against hangs. None: the default of
    /// the knob.
    pub time_s: Option<u64>,
}

/// The step whose netlist (`out/netlist.v`, after synthesis and before any placement) the check
/// reads; the check steps follow it.
pub(crate) const EQUIV_AFTER: &str = "verilog";

/// The hook of `--snapshots`.
pub(crate) fn snapshot_hook(command: &str, every_s: Option<f64>) -> snapshot::Hook {
    snapshot::Hook::new(command, every_s)
}

/// The options of a sweep.
#[derive(Clone)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "one switch per option of the command line"
)]
pub(crate) struct Options {
    /// The corpus of the variants.
    pub variants: Vec<String>,
    pub max_cells: u64,
    pub max_size: String,
    /// One CPU time limit for a whole run of the flow (the sum over its steps), instead of the
    /// stage budgets of `bench/corpus/pnr-budgets.toml` (`super::budget`). None: the stage
    /// budgets.
    pub cpu_limit_s: Option<u64>,
    pub mem_cap_mib: Option<u64>,
    pub jobs: usize,
    pub dry: bool,
    pub record: bool,
    pub kit: Kit,
    /// `run.threads` of the run of every variant.
    pub threads: u32,
    /// Also run at 1 thread and compare the two runs (`bench corpus pnr-determinism`); the
    /// benchmark itself runs once, at `threads`.
    pub compare: bool,
    pub extra_sets: Vec<String>,
    /// Stop after this step (`bench buffered-model` takes its checkpoints this way); the row
    /// then describes a partial flow. None: the whole flow.
    pub stop_after: Option<String>,
    /// The last stage of a variant (a stage of `bench/corpus/pnr-budgets.toml`), by variant id:
    /// the run ends with the last step of the stage and the row says so. A variant without an
    /// entry runs the whole flow.
    pub to: BTreeMap<String, String>,
    /// The first of our stages of a run of ORFS (`--from`): `synth` (the default), `placement`
    /// (our netlist and constraint file of the run folder `--from-dir`), `cts` or `routing` (the
    /// databases of that folder).
    pub from: Option<String>,
    /// The run folder of an earlier run to start from (`--from-dir`, read only): `--from` reads
    /// the files of `<dir>/<variant>/` there and writes its own to `--run-dir`.
    pub from_dir: Option<PathBuf>,
    /// The ORFS flow also leaves the detailed placement without repair (`--no-repair`).
    pub orfs_no_repair: bool,
    /// A shell command that runs after each row is written to `rows.jsonl` of the run folder
    /// (`--after-row`): it takes the rows out of the machine. Its failure is a note.
    pub after_row: Option<String>,
    /// The command of the snapshots of a design that is running (`--snapshots`, see
    /// [`snapshot`]): it is called with `put`, `get` or `drop`, the design and a folder.
    pub snapshots: Option<snapshot::Hook>,
    /// Take the rows of `rows.jsonl` of the run folder that an earlier run of the same commit
    /// wrote and run only the variants without a row (`--resume`).
    pub resume: bool,
    /// Whether the runs stop at the measuring point of the front (`--front`, `--min-search`).
    pub front: FrontMode,
    /// The target periods in ps of `--front-at` (the mode `FrontAt`); empty otherwise.
    pub front_at: Vec<u64>,
    /// The binary, the frozen checkpoints and the target sets of the runs.
    pub arm: Arm,
    /// The all-out point of `--front-at` (`--all-out`): the timing repair steps repair to a setup
    /// margin of [`ALL_OUT_PERMILLE`] of the period, `opt.repair_timing.setup_margin`, while the
    /// target period and the constraint text stay the listed period. `Meet`: the repair stops at
    /// a slack of 0.
    pub margin: Margin,
    /// The flow measured.
    pub flow: Flow,
    /// Steps whose run folder, with its checkpoint, is kept besides the last one that finished.
    pub keep_steps: Vec<String>,
    /// The check of the post-synthesis netlist against its RTL after the step `verilog`
    /// (`--equiv`). None: no check.
    pub equiv: Option<Equiv>,
    /// The folder of the logs and run folders of the sweep, an absolute path. None: a folder
    /// named by the start time of the sweep under `out/corpus/`. The identity check gives one
    /// of its own: the result file of the sweep goes into it (not into the shared scratch
    /// folder), so runs at the same time never meet.
    pub logs: Option<PathBuf>,
    /// The clock period in ps of every variant (`--period-ps`), instead of the one of the
    /// manifest: a measurement, refused with `--record`.
    pub period_ps: Option<u64>,
    /// A placed DEF whose block components give the positions of the memory macros
    /// (`floorplan.place_macro`, fixed, right after the floorplan) instead of the mixed-size
    /// placement. None: the mixed-size placement places them.
    pub macro_def: Option<PathBuf>,
    /// The automatic macro placer (`floorplan.place_macros` with this `placer`, fixed, right
    /// after the floorplan) instead of the one of the macro data; [`MIXED`] selects the
    /// mixed-size placement. None: the placer of the macro data, or `macro_def`.
    pub macro_placer: Option<String>,
    /// The timing repair steps of the run, a subset of [`TIMING_STEPS`] (`--timing-steps`).
    pub timing_steps: Vec<String>,
    /// Where the buffer trees are built (`--buffer-order`).
    pub buffer_order: BufferOrder,
    /// `--buffer-order` was given (else `buffer_order` is the default of the run).
    pub buffer_order_given: bool,
    /// The replay of the RTL trace on our netlist (`--rtl-trace`): the point of the flow where it
    /// runs. None: no replay.
    pub rtl_trace: Option<Vec<crate::timing::RtlTrace>>,
    /// Write a Markdown summary against the previous run to this file.
    pub summary: Option<PathBuf>,
}

impl Options {
    /// The stage a variant runs to; none: the whole flow.
    pub(crate) fn stage_of(&self, id: &str) -> Option<&str> {
        self.to.get(id).map(String::as_str)
    }
}

/// The steps of [`TIMING_STEPS`] named in `chosen`, in flow order.
fn selected_timing(chosen: &[String]) -> Vec<&'static str> {
    TIMING_STEPS
        .into_iter()
        .filter(|s| chosen.iter().any(|t| t == s))
        .collect()
}

impl Options {
    /// The timing repair steps of the run as step names, in flow order.
    pub(crate) fn timing(&self) -> Vec<&'static str> {
        selected_timing(&self.timing_steps)
    }
}

/// One step of one run of one variant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ThreadRun {
    pub threads: u32,
    pub steps: Vec<StepRow>,
    pub wall_s: f64,
    pub cpu_s: f64,
    pub max_rss_mib: u64,
    pub sampled_peak_mib: u64,
}

/// The clock tree of a variant, from the output of `cts.report` on propagated clocks.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CtsRow {
    /// Clock trees (the clock source's, and one below each clock gate).
    pub trees: u64,
    /// Sinks of all trees.
    pub sinks: u64,
    /// The most repeaters and gates from a root to a leaf, of any tree.
    pub levels: u32,
    /// The smallest latency over every register sink of every tree and both edges, in ps;
    /// `None` for a design with no clock tree (`trees` is 0).
    pub latency_min_ps: Option<f64>,
    /// The largest latency, in ps; `None` as above.
    pub latency_max_ps: Option<f64>,
    /// The larger, over the two edges, of the largest minus the smallest latency over all
    /// trees, in ps; `None` as above.
    pub skew_ps: Option<f64>,
    /// Clock buffers and inverters.
    pub buffers: u64,
    /// The library area of the clock buffers and inverters in um^2.
    pub buffer_area_um2: f64,
    /// The Steiner wire of the clock nets of all trees, in database units.
    pub wire_dbu: i64,
}

/// The knobs of the step `gate_arrivals`: those of `cts` (the clock cells, the limits, the delay
/// calculation and the wire estimate of the kit, [`cts_knobs`]) and the timer knobs of the timed
/// steps (`timer_line`, a `knobs = ...` line: the Steiner wire model, the detour factor), the
/// values of the clock tree steps winning where both set one. The command sets its own wire and
/// delay mode for the trial tree, as `cts.build` does, so the timer knobs only match the repairs
/// that read its table.
///
/// # Errors
/// `timer_line` is not a `knobs` table.
fn gate_arrivals_knobs(k: &CtsKit, timer_line: &str) -> Result<serde_json::Value> {
    let mut v = serde_json::Map::new();
    if !timer_line.trim().is_empty() {
        let t: toml::Table = toml::from_str(timer_line).context("timer knobs")?;
        if let Some(toml::Value::Table(t)) = t.get("knobs") {
            for (a, b) in t {
                v.insert(a.clone(), serde_json::to_value(b)?);
            }
        }
    }
    if let serde_json::Value::Object(c) = cts_knobs(k, GATE_ARRIVALS.0) {
        v.extend(c);
    }
    Ok(serde_json::Value::Object(v))
}

/// The knobs of one clock tree step of the kit (`cts_refine` too: `cts.refine` forces propagated
/// clocks and the Steiner wires itself): `cts.cells`, `cts.max_slew_ps` (not on `cts_report`: `cts.report` reads no `cts.*` knob), the delay
/// calculation and the wire estimate of the kit on all of them; the timer of `cts.report` also
/// gets propagated clocks and the Steiner wire model, set here and on no other step, so no
/// earlier checkpoint depends on them.
fn cts_knobs(k: &CtsKit, step: &str) -> serde_json::Value {
    let mut v = k.knobs();
    if step == "cts_report" {
        // `cts.report` reads no `cts.*` knob, and a step cannot set a knob outside its
        // namespaces (`APP0206`).
        if let Some(m) = v.as_object_mut() {
            m.retain(|k, _| !k.starts_with("cts."));
        }
        v["timing.clocks"] = serde_json::json!("propagated");
        v["timing.wire"] = serde_json::json!("steiner");
    }
    v
}

/// The error of a clock tree row that cannot be read, with the note of `cts.report` that says why
/// there is no latency (`CTR0303`: no constraints, `CTR0305`: no timer), if `log` has one.
fn cts_error(error: &str, log: &str) -> String {
    let note = log
        .lines()
        .find(|l| l.contains("CTR0303") || l.contains("CTR0305"));
    match note {
        Some(n) => format!("{error}: {}", super::synth::short(n.trim())),
        None => error.to_owned(),
    }
}

/// The clock tree figures of the JSON output of `cts.report`. An empty list of trees is a design
/// with no clock tree to build, and its row says none. A tree list without a latency, or a clock
/// that is not propagated at the sinks it has, is an error: the figures would not be the
/// timer's. A latency entry with no sink (a tree of gates only) has nothing to read.
fn cts_row(json: &str) -> Result<CtsRow> {
    let v: serde_json::Value = serde_json::from_str(json).context("cts.report output")?;
    let trees = v["trees"].as_array().context("cts.report has no trees")?;
    if trees.is_empty() {
        return Ok(CtsRow {
            trees: 0,
            sinks: 0,
            levels: 0,
            latency_min_ps: None,
            latency_max_ps: None,
            skew_ps: None,
            buffers: 0,
            buffer_area_um2: 0.0,
            wire_dbu: 0,
        });
    }
    let (mut sinks, mut levels, mut buffers, mut wire) = (0_u64, 0_u64, 0_u64, 0_i64);
    let mut area = 0.0_f64;
    // The smallest and the largest latency of each edge, over all trees.
    let mut edges: [(f64, f64); 2] = [(f64::INFINITY, f64::NEG_INFINITY); 2];
    for t in trees {
        sinks += t["sinks"].as_u64().unwrap_or(0);
        levels = levels.max(t["levels"].as_u64().unwrap_or(0));
        buffers += t["buffers"].as_u64().unwrap_or(0) + t["inverters"].as_u64().unwrap_or(0);
        area += t["repeater_area_um2"].as_f64().unwrap_or(0.0);
        wire += t["steiner_wire_dbu"].as_i64().unwrap_or(0);
        for l in t["latency"].as_array().map_or(&[][..], Vec::as_slice) {
            // A tree of gates only has no register sink, so no latency to read.
            if l["sinks"].as_u64() == Some(0) {
                continue;
            }
            if l["propagated"].as_bool() != Some(true) {
                bail!(
                    "clock {} is not propagated in cts.report",
                    l["clock"].as_str().unwrap_or("?")
                );
            }
            for (i, edge) in ["rise", "fall"].into_iter().enumerate() {
                let g = &l[edge];
                if let (Some(lo), Some(hi)) = (g["min_latency"].as_f64(), g["max_latency"].as_f64())
                {
                    edges[i].0 = edges[i].0.min(lo);
                    edges[i].1 = edges[i].1.max(hi);
                }
            }
        }
    }
    if edges.iter().all(|e| !e.0.is_finite()) {
        bail!("cts.report has no latency");
    }
    let lo = edges.iter().map(|e| e.0).fold(f64::INFINITY, f64::min);
    let hi = edges.iter().map(|e| e.1).fold(f64::NEG_INFINITY, f64::max);
    let skew = edges
        .iter()
        .filter(|e| e.0.is_finite())
        .map(|e| e.1 - e.0)
        .fold(0.0, f64::max);
    Ok(CtsRow {
        trees: trees.len() as u64,
        sinks,
        levels: u32::try_from(levels).unwrap_or(u32::MAX),
        latency_min_ps: Some(lo),
        latency_max_ps: Some(hi),
        skew_ps: Some(skew),
        buffers,
        buffer_area_um2: area,
        wire_dbu: wire,
    })
}

/// The global route of a variant, from the output of `route.global` and the measurement of its
/// step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RouteRow {
    /// The demand above the free track length per `GCell` and layer, summed, in um.
    pub overflow_um: f64,
    /// The `GCell` and layer pairs whose demand is above their free track length.
    pub overflow_gcell_layers: u64,
    /// The largest demand over free track length of a `GCell` (above 1: overflow).
    pub peak_utilisation: f64,
    /// The wirelength between `GCell` centres, in um.
    pub grid_wirelength_um: f64,
    /// The wirelength in the reported form (one `GCell` side added per straight run), in um.
    pub run_wirelength_um: f64,
    /// The via levels.
    pub vias: u64,
    /// The negotiation iterations run (the estimate they start from is not counted).
    pub iterations: u64,
    /// The iteration whose state is kept (0: the estimate).
    pub kept_iteration: u64,
    /// Why the iterations stopped: `clean`, `bound` or `no_net`.
    pub stop: String,
    /// Wall time of the `groute` step, in s.
    pub wall_s: f64,
    /// CPU time of the `groute` step, in s.
    pub cpu_s: f64,
    /// Peak resident set of the `groute` step, in MiB.
    pub max_rss_mib: u64,
}

impl RouteRow {
    /// The figures of the route without the cost of the step: what two thread counts must
    /// agree on.
    fn figures(&self) -> Self {
        Self {
            wall_s: 0.0,
            cpu_s: 0.0,
            max_rss_mib: 0,
            ..self.clone()
        }
    }
}

/// The route figures of the JSON output of `route.global` and the step's measurement. A report
/// with a missing field is an error: the row would not be the router's.
fn route_row(json: &str, wall_s: f64, cpu_s: f64, max_rss_mib: u64) -> Result<RouteRow> {
    let v: serde_json::Value = serde_json::from_str(json).context("route.global output")?;
    let f = |k: &str| {
        v[k].as_f64()
            .with_context(|| format!("route.global has no `{k}`"))
    };
    let n = |k: &str| {
        v[k].as_u64()
            .with_context(|| format!("route.global has no `{k}`"))
    };
    let its = v["iterations"]
        .as_array()
        .context("route.global has no `iterations`")?;
    Ok(RouteRow {
        overflow_um: f("overflow_um")?,
        overflow_gcell_layers: n("overflow_gcell_layers")?,
        peak_utilisation: f("peak_utilisation")?,
        grid_wirelength_um: f("grid_wirelength_um")?,
        run_wirelength_um: f("run_wirelength_um")?,
        vias: n("vias")?,
        iterations: (its.len() as u64).saturating_sub(1),
        kept_iteration: n("kept_iteration")?,
        stop: v["stop"]
            .as_str()
            .context("route.global has no `stop`")?
            .to_owned(),
        wall_s,
        cpu_s,
        max_rss_mib,
    })
}

impl Row {
    /// The wire ratio of `place_check`: the half-perimeter wirelength over the usable routing
    /// capacity. Absent when the step did not finish or the kit has no routing data.
    pub(crate) fn wire_ratio(&self) -> Option<f64> {
        self.outputs
            .get("place_check")?
            .get("wire")?
            .get("wire_ratio")?
            .as_f64()
    }

    /// The demand ratio of `groute`: the demand of the global route over the usable routing
    /// capacity. Absent when the flow does not route or the step did not finish.
    pub(crate) fn demand_ratio(&self) -> Option<f64> {
        self.outputs.get("groute")?.get("demand_ratio")?.as_f64()
    }

    /// A row of a run that has measured nothing yet: status `ok`, no step run.
    pub(crate) fn blank(design_id: &str, cells_estimate: u64) -> Row {
        Row {
            design_id: design_id.to_owned(),
            cells_estimate,
            status: Status::Ok,
            until: None,
            failed_step: None,
            first_error: None,
            error_code: None,
            cells: None,
            hpwl_dbu: None,
            hpwl_after_repair_dbu: None,
            overflow: None,
            hpwl_after_cts_dbu: None,
            cts: None,
            route: None,
            detailed: None,
            antenna: None,
            outputs: BTreeMap::new(),
            runs: Vec::new(),
            stages: Vec::new(),
            kept_step: None,
            loadavg_start: String::new(),
            loadavg_end: String::new(),
            log_dir: String::new(),
            clock_period_ps: None,
            period_source: None,
            front_index: None,
            setup_margin_ps: None,
            beside: 0,
            resumed: None,
            equiv: None,
        }
    }
}

/// The first routing pass of a variant, from the output of `route.detailed` and the measurement
/// of its step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DetailedRow {
    /// The violations left over regular wiring, by the check of `route.check` (`scope = routed`).
    pub violations: u64,
    /// Those violations per rule kind.
    pub violations_by_rule: BTreeMap<String, u64>,
    /// The wire length in database units, centre lines.
    pub wire_dbu: u64,
    /// The vias stored.
    pub vias: u64,
    /// The nets left not connected.
    pub opens: u64,
    /// The pins with a net and no access.
    pub pins_without_access: u64,
    /// Wall time of the `droute` step, in s.
    pub wall_s: f64,
    /// CPU time of the `droute` step, in s.
    pub cpu_s: f64,
    /// Peak resident set of the `droute` step, in MiB.
    pub max_rss_mib: u64,
}

/// The figures of the JSON output of `route.detailed` and the step's measurement. A report with a
/// missing field is an error: the row would not be the router's.
fn detailed_row(json: &str, wall_s: f64, cpu_s: f64, max_rss_mib: u64) -> Result<DetailedRow> {
    let v: serde_json::Value = serde_json::from_str(json).context("route.detailed output")?;
    let n = |k: &str| {
        v[k].as_u64()
            .with_context(|| format!("route.detailed has no `{k}`"))
    };
    let rules = v["rules"]
        .as_array()
        .context("route.detailed has no `rules`")?;
    let mut violations_by_rule = BTreeMap::new();
    for r in rules {
        let rule = r["rule"].as_str().context("a rule without a name")?;
        let count = r["count"].as_u64().context("a rule without a count")?;
        violations_by_rule.insert(rule.to_owned(), count);
    }
    Ok(DetailedRow {
        violations: n("violations")?,
        violations_by_rule,
        wire_dbu: n("wire_dbu")?,
        vias: n("vias")?,
        opens: n("opens")?,
        pins_without_access: n("pins_without_access")?,
        wall_s,
        cpu_s,
        max_rss_mib,
    })
}

/// The antenna check of a routed design, from the output of `route.antenna_check` and the
/// measurement of its step.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AntennaRow {
    /// The nets with regular wiring that were checked.
    pub nets_checked: u64,
    /// Of them, the nets with no gate on any layer.
    pub nets_without_gates: u64,
    /// The violations, over every kind.
    pub violations: u64,
    /// The violations per kind (`partial_area`, ...), by the kind name of the step.
    pub violations_by_kind: BTreeMap<String, u64>,
    /// Wall time of the `antenna` step, in s.
    pub wall_s: f64,
    /// CPU time of the `antenna` step, in s.
    pub cpu_s: f64,
    /// Peak resident set of the `antenna` step, in MiB.
    pub max_rss_mib: u64,
}

/// The figures of the JSON output of `route.antenna_check` and the step's measurement. A report
/// with a missing field is an error: the row would not be the check's.
fn antenna_row(json: &str, wall_s: f64, cpu_s: f64, max_rss_mib: u64) -> Result<AntennaRow> {
    let v: serde_json::Value = serde_json::from_str(json).context("route.antenna_check output")?;
    let n = |k: &str| {
        v[k].as_u64()
            .with_context(|| format!("route.antenna_check has no `{k}`"))
    };
    let kinds = v["kinds"]
        .as_array()
        .context("route.antenna_check has no `kinds`")?;
    let mut violations_by_kind = BTreeMap::new();
    for k in kinds {
        let kind = k["kind"].as_str().context("a kind without a name")?;
        let count = k["count"].as_u64().context("a kind without a count")?;
        violations_by_kind.insert(kind.to_owned(), count);
    }
    Ok(AntennaRow {
        nets_checked: n("nets_checked")?,
        nets_without_gates: n("nets_without_gates")?,
        violations: n("violations")?,
        violations_by_kind,
        wall_s,
        cpu_s,
        max_rss_mib,
    })
}

/// One variant through the flow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Row {
    /// `<design.variant>`.
    pub design_id: String,
    pub cells_estimate: u64,
    /// `ok`, or the status of the first step of the kept run that did not end well, or
    /// `error` at the step `determinism` when the two runs disagree.
    pub status: Status,
    /// The last stage the run was asked to reach (a stage of `bench/corpus/pnr-budgets.toml`, the
    /// stages of the benchmark pages), so that `ok` is read as ok up to there: a row that is `ok`
    /// with `synth` ran no placement. Absent in files from before the field: the whole flow.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
    pub failed_step: Option<String>,
    pub first_error: Option<String>,
    pub error_code: Option<String>,
    /// Cells of the written netlist, with every module instance counted. Only when the
    /// netlist was written.
    pub cells: Option<u64>,
    /// The half-perimeter wirelength of `place.detailed`, in database units: before the second
    /// repair, over every net with the clock nets still untreed.
    pub hpwl_dbu: Option<f64>,
    /// The half-perimeter wirelength after `repair_legal` placed its cells, in database units:
    /// after the second repair, before the clock tree. Only when that step finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hpwl_after_repair_dbu: Option<f64>,
    /// The density overflow of `place.global`.
    pub overflow: Option<f64>,
    /// The half-perimeter wirelength of `place.check` after the clock tree, in database units:
    /// every net, so also the nets of the tree and the signal nets of the cells the tree moved.
    /// Only when the flow has clock tree steps and they finished.
    #[serde(default)]
    pub hpwl_after_cts_dbu: Option<f64>,
    /// The clock tree of `cts_report`. Only when the flow has clock tree steps and they finished.
    #[serde(default)]
    pub cts: Option<CtsRow>,
    /// The global route of `groute`. Only when the flow routes and the step finished.
    #[serde(default)]
    pub route: Option<RouteRow>,
    /// The first routing pass of `droute`. Only when the flow routes and the step finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detailed: Option<DetailedRow>,
    /// The antenna check of `antenna` on the routed design. Only when the flow routes and the
    /// step finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub antenna: Option<AntennaRow>,
    /// The `--print-output` JSON of every step that finished and printed one, by step (arrays
    /// above 64 entries become their length; `step_output`). A `droute` that did not finish has
    /// only its `violations_per_pass`, for the passes that ended.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, serde_json::Value>,
    /// One entry per run: 1 thread, and `--threads N` when `N` is more than 1.
    pub runs: Vec<ThreadRun>,
    /// The CPU and wall time of each stage of the kept run against its CPU budget.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stages: Vec<StageRow>,
    /// The step of the kept checkpoint (see the module doc), when one was kept.
    pub kept_step: Option<String>,
    pub loadavg_start: String,
    pub loadavg_end: String,
    /// The folder of the logs, relative to the workspace root (under the ignored `out/`).
    pub log_dir: String,
    /// The clock period in ps the run used (the constraint file of the flow) and where it comes
    /// from. Absent: the variant has no period, or the file is from before the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_period_ps: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_source: Option<String>,
    /// The index of the front target of the run (`--front`; the folder `front<index>`). Absent:
    /// not a front run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub front_index: Option<u8>,
    /// The setup margin in ps the timing repair steps of the run repaired to (`--all-out`).
    /// Absent: the run is not an all-out point, the margin was 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub setup_margin_ps: Option<u64>,
    /// The verdict of the check of the post-synthesis netlist (`--equiv`); absent: no check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equiv: Option<super::synth::EquivRow>,
    /// The most designs that ran at the same time as this one (`--jobs`, `schedule`). 0: it ran
    /// alone, as every design of a sweep with one job. The CPU and wall times of a row with
    /// designs beside it are not those of a lone run: sharing cores and memory bandwidth raises
    /// both.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub beside: u32,
    /// The design was resumed from a snapshot after a machine was lost. Its steps, times and
    /// CPU time are the sums of both parts and count against the budgets, but they are not
    /// those of one run, so no reader compares them with other runs. The time between the
    /// snapshot and the loss is in no row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resumed: Option<ResumedRow>,
}

/// What a resumed row says about the part that ran before the machine was lost.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResumedRow {
    /// The last step of the snapshot: the machine that went on ran the steps after it.
    pub after_step: String,
    /// Wall time of the steps of the first part, in s.
    pub earlier_wall_s: f64,
    /// CPU time of the steps of the first part, in s.
    pub earlier_cpu_s: f64,
}

/// Whether `n` is 0 (the field `beside` is left out then).
#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the signature serde needs"
)]
fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// One sweep of the pnr flow over the corpus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sweep {
    pub schema_version: u32,
    #[serde(rename = "sweep_id")]
    pub id: String,
    pub target_id: String,
    pub corpus_version: String,
    pub corpus_commit: String,
    pub corpus_path: String,
    pub siliconcraft_commit: String,
    pub siliconcraft_dirty: bool,
    pub flake_lock_sha256: String,
    pub tool_version: String,
    pub library: String,
    pub dont_use: Vec<String>,
    /// The CPU time limit of one run of the flow when the run had one (`--cpu-limit`), and the
    /// wall time limit, [`WALL_FACTOR`] times it. Absent: each stage had its own budget, given
    /// in the row (`stages`), and a wall limit of [`WALL_FACTOR`] times it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_limit_s: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wall_limit_s: Option<u64>,
    pub mem_cap_mib: u64,
    /// `run.threads` of the run of every variant.
    pub threads: u32,
    pub machine: Machine,
    pub rows: Vec<Row>,
    pub skipped: Vec<Skipped>,
    /// The designs the sweep was asked to run and that have no row because it was stopped (the
    /// machine was lost, the emergency stop). Empty when the sweep ended.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// The issue of each failure class (`failure_classes`). The harness fills it from the newest
    /// earlier file of the target for the classes that file names (`carry_issues`); a new class
    /// is written by hand after the sweep.
    #[serde(default)]
    pub issues: BTreeMap<String, u64>,
}

impl Sweep {
    /// The JSON text, with a final newline.
    pub(crate) fn text(&self) -> Result<String> {
        if self.schema_version != SCHEMA_VERSION {
            bail!(
                "pnr sweep schema version {} is not {SCHEMA_VERSION}",
                self.schema_version
            );
        }
        let mut s = serde_json::to_string_pretty(self).context("writing the sweep")?;
        s.push('\n');
        Ok(s)
    }

    /// Parses a result file.
    pub(crate) fn parse(text: &str) -> Result<Sweep> {
        let s: Sweep = serde_json::from_str(text).context("parsing a sweep")?;
        if s.schema_version != SCHEMA_VERSION {
            bail!(
                "pnr sweep schema version {} is not {SCHEMA_VERSION}",
                s.schema_version
            );
        }
        Ok(s)
    }

    /// Writes `<dir>/<target>/<sweep id>.json`; an existing file is an error.
    pub(crate) fn write(&self, dir: &Path) -> Result<PathBuf> {
        write_new(dir, &self.target_id, &self.id, &self.text()?)
    }

    /// The failure classes of the rows: `<step>/<code or status>` of the failed step.
    pub(crate) fn failure_classes(&self) -> BTreeSet<String> {
        self.rows
            .iter()
            .filter_map(|r| {
                let step = r.failed_step.as_ref()?;
                let code = r.error_code.as_deref().unwrap_or(r.status.as_str());
                Some(format!("{step}/{code}"))
            })
            .collect()
    }

    /// Sets `issues` from the newest earlier file in `dir` (see `results::carried_issues`) and
    /// prints what was carried and what is open.
    pub(crate) fn carry_issues(&mut self, dir: &Path) {
        let classes = self.failure_classes();
        self.issues = super::results::carried_issues(
            dir,
            &self.target_id,
            &format!("{}.json", self.id),
            &classes,
            |t| Ok(Sweep::parse(t)?.issues),
        );
        super::results::print_issues(&classes, &self.issues);
    }

    /// The lines the summary of the pull request adds: how many designs were asked to run up to
    /// each stage and how many of them are `ok`, and the designs that were not run because the
    /// sweep was stopped.
    pub(crate) fn notes(&self) -> Vec<String> {
        let mut by_stage: BTreeMap<&str, (u64, u64)> = BTreeMap::new();
        for r in &self.rows {
            if let Some(to) = &r.until {
                let e = by_stage.entry(to).or_default();
                e.1 += 1;
                e.0 += u64::from(r.status == Status::Ok);
            }
        }
        let mut out = Vec::new();
        if !by_stage.is_empty() {
            let parts: Vec<String> = by_stage
                .iter()
                .map(|(s, (ok, all))| format!("{s} {ok} of {all}"))
                .collect();
            out.push(format!("Ok up to the stage asked: {}", parts.join(", ")));
        }
        // A failure with no issue yet is no error of the repository: the pull request names it.
        let new: Vec<String> = self
            .rows
            .iter()
            .filter_map(|r| {
                let step = r.failed_step.as_ref()?;
                let class = format!(
                    "{step}/{}",
                    r.error_code.as_deref().unwrap_or(r.status.as_str())
                );
                (!self.issues.contains_key(&class)).then(|| format!("{} {class}", r.design_id))
            })
            .collect();
        if !new.is_empty() {
            out.push(format!(
                "New failures, no issue yet: {} ({})",
                new.len(),
                new.join(", ")
            ));
        }
        let resumed: Vec<&str> = self
            .rows
            .iter()
            .filter(|r| r.resumed.is_some())
            .map(|r| r.design_id.as_str())
            .collect();
        if !resumed.is_empty() {
            out.push(format!(
                "Resumed from a snapshot after a lost machine: {} ({}); their times are the sums of both parts, the time lost between the snapshot and the loss is in no row, and no reader compares them with other runs",
                resumed.len(),
                resumed.join(", ")
            ));
        }
        if !self.missing.is_empty() {
            out.push(format!(
                "Not run, the job was stopped: {} designs ({})",
                self.missing.len(),
                self.missing.join(", ")
            ));
        }
        out
    }

    /// One line per stage of each row with stages: its steps, CPU time, budget, share of the
    /// budget and wall time. Empty when no row has stages.
    pub(crate) fn stage_table(&self) -> String {
        let mut s = String::new();
        if self.rows.iter().all(|r| r.stages.is_empty()) {
            return s;
        }
        let _ = writeln!(
            s,
            "variant\tstage\tfirst_step\tsteps\tcpu_s\tbudget_cpu_s\tshare\twall_s"
        );
        for r in &self.rows {
            for g in &r.stages {
                #[allow(clippy::cast_precision_loss, reason = "a budget in whole seconds")]
                let share = g.cpu_s / g.budget_cpu_s.max(1) as f64;
                let _ = writeln!(
                    s,
                    "{}\t{}\t{}\t{}\t{:.1}\t{}\t{:.2}\t{:.1}",
                    r.design_id,
                    g.stage,
                    g.first_step,
                    g.steps,
                    g.cpu_s,
                    g.budget_cpu_s,
                    share,
                    g.wall_s
                );
            }
        }
        s
    }

    /// One line per variant, then the count per status and per failed step and code.
    pub(crate) fn summary(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "variant\tstatus\tfailed_step\tcells\thpwl_dbu\thpwl_after_repair_dbu\toverflow\thpwl_after_cts_dbu\tcts_skew_ps\tcts_buffers\twall_s\tcpu_s\tmax_rss_mib\tstages_cpu_s/budget\twire_ratio\tdemand_ratio\tfirst_error"
        );
        let num = |v: Option<u64>| v.map_or("-".to_owned(), |v| v.to_string());
        let flt = |v: Option<f64>| v.map_or("-".to_owned(), |v| format!("{v:.0}"));
        let ratio = |v: Option<f64>| v.map_or("-".to_owned(), |v| format!("{v:.3}"));
        for r in &self.rows {
            let last = r.runs.last();
            let _ = writeln!(
                s,
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:.1}\t{:.1}\t{}\t{}\t{}\t{}\t{}",
                r.design_id,
                r.status.as_str(),
                r.failed_step.as_deref().unwrap_or("-"),
                num(r.cells),
                flt(r.hpwl_dbu),
                flt(r.hpwl_after_repair_dbu),
                r.overflow.map_or("-".to_owned(), |v| format!("{v:.3}")),
                flt(r.hpwl_after_cts_dbu),
                r.cts
                    .as_ref()
                    .and_then(|c| c.skew_ps)
                    .map_or("-".to_owned(), |v| format!("{v:.1}")),
                num(r.cts.as_ref().map(|c| c.buffers)),
                last.map_or(0.0, |x| x.wall_s),
                last.map_or(0.0, |x| x.cpu_s),
                last.map_or(0, |x| x.max_rss_mib),
                budget::cell(&r.stages),
                ratio(r.wire_ratio()),
                ratio(r.demand_ratio()),
                r.first_error.as_deref().unwrap_or("-")
            );
        }
        for k in &self.skipped {
            let _ = writeln!(s, "{}\tskipped\t{}", k.design_id, k.reason);
        }
        let _ = write!(s, "{}", self.stage_table());
        let mut status: BTreeMap<&str, u64> = BTreeMap::new();
        let mut failed: BTreeMap<String, u64> = BTreeMap::new();
        for r in &self.rows {
            *status.entry(r.status.as_str()).or_default() += 1;
            if let Some(step) = &r.failed_step {
                let code = r.error_code.as_deref().unwrap_or(r.status.as_str());
                *failed.entry(format!("{step}/{code}")).or_default() += 1;
            }
        }
        let list = |items: Vec<String>| {
            if items.is_empty() {
                "-".to_owned()
            } else {
                items.join(", ")
            }
        };
        let _ = writeln!(
            s,
            "status: {}",
            list(status.iter().map(|(k, v)| format!("{k} {v}")).collect())
        );
        let _ = writeln!(
            s,
            "failed step/code (variants): {}",
            list(failed.iter().map(|(k, v)| format!("{k} {v}")).collect())
        );
        s
    }
}

/// The floorplan settings of a run, written as `floorplan.json` in the variant folder. The flow of ORFS takes the same utilisation (the table of the corpus), aspect ratio and core margin (`FLOORPLAN_*`); a run of it from this folder (`--from-dir`) checks them against this record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FloorplanRecord {
    pub utilisation: f64,
    pub aspect_ratio: f64,
    pub core_margin_um: f64,
    pub site: String,
    /// The target density of both global placements (`place.global.target_density`), from the
    /// kit (`place_density` in `bench/reference/synth.toml`).
    pub place_density: f64,
    pub io_layers_horizontal: Vec<String>,
    pub io_layers_vertical: Vec<String>,
    /// The `--set` arguments of the run (`NAME=VALUE`), all knobs of the flow steps.
    pub extra_sets: Vec<String>,
    /// The track rules of `floorplan.init` (`tracks`); none: the LEF pitch and offset.
    #[serde(default)]
    pub tracks: Vec<crate::pulp::kit::TrackRow>,
    /// The hand floorplan of the corpus data: the fixed die and core, replacing the utilisation,
    /// and the blockages after the macro halos; the DEF is `macros.placement`. None: the
    /// utilisation die.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand: Option<HandRecord>,
    /// The memory macros: the generated views and the halo of the kit; none for a variant
    /// without macros.
    #[serde(default)]
    pub macros: Option<MacroRecord>,
    /// The power grid of the kit; none: the flow builds no grid.
    #[serde(default)]
    pub pdn: Option<PdnKit>,
    /// The chip floorplan of a variant of the rtl-bench corpus; none for the PULP corpus.
    #[serde(default)]
    pub chip: Option<chip::ChipRecord>,
    /// The run stops at the measuring point of the front: no clock tree, then the DEF and its
    /// global route.
    #[serde(default)]
    pub front: bool,
    /// Where the buffer trees are built; the default order is left out of the file.
    #[serde(default, skip_serializing_if = "BufferOrder::is_default")]
    pub buffer_order: BufferOrder,
    /// The traces the replay steps of `--rtl-trace` read, in the order of the programs; none: no
    /// replay steps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rtl_trace: Vec<crate::timing::RtlTrace>,
    /// The scan variant (`--set corpus.scan=true`): its steps are in the flow; false is left out of
    /// the file.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scan: bool,
    /// The ports that the table of the variant names (`bench/corpus/scan.toml`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_ports: Option<super::scan::ScanPorts>,
    /// The extraction rules of the kit for `route.extract`; none: the routed design is timed on
    /// the estimate of its wires.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rcx_rules: Option<PathBuf>,
}

/// The die, core and blockages of a hand floorplan, kept in the floorplan record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HandRecord {
    /// The die width and height in microns.
    pub die_um: [f64; 2],
    /// The core `[xlo, ylo, xhi, yhi]` in microns.
    pub core_um: [f64; 4],
    /// The hard placement blockages `[xlo, ylo, xhi, yhi]` in microns; none: no `corner_gaps`
    /// step.
    pub blockages: Vec<[f64; 4]>,
    /// The pin rule file of `floorplan.pin_rules`.
    pub pin_rules: PathBuf,
    /// The method of `floorplan.place_pins`; none: the harness method.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pin_method: Option<String>,
    /// The step knobs of the global placement steps, by step path.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub step_knobs: BTreeMap<String, BTreeMap<String, toml::Value>>,
}

/// The memory macros of a run, kept in the floorplan record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MacroRecord {
    /// The halo of the kit around each macro, in microns (`bench/corpus/macros.toml`).
    pub halo_um: f64,
    /// The generated LEF files.
    pub lefs: Vec<PathBuf>,
    /// The generated Liberty files.
    pub libertys: Vec<PathBuf>,
    /// The placed DEF whose block components give the macro positions (`--macro-def`); none:
    /// the mixed-size placement places them.
    #[serde(default)]
    pub placement: Option<PathBuf>,
    /// The automatic macro placer (`--macro-placer`); none: the mixed-size placement or the
    /// placed DEF.
    #[serde(default)]
    pub placer: Option<String>,
    /// The channel of the kit between macros, in microns, along x and y.
    #[serde(default)]
    pub channel_um: Option<[f64; 2]>,
}

impl FloorplanRecord {
    /// How the flow places the macros of this record.
    fn macro_flow(&self) -> MacroFlow {
        match &self.macros {
            None => MacroFlow::None,
            Some(m) if m.placement.is_some() && self.hand.is_some() => MacroFlow::Hand,
            Some(m) if m.placement.is_some() => MacroFlow::Manual,
            Some(m) if m.placer.is_some() => MacroFlow::Auto,
            Some(_) => MacroFlow::Mixed,
        }
    }
}

impl FloorplanRecord {
    fn new(
        site: &str,
        place_density: f64,
        io_layers: &crate::pulp::kit::IoLayers,
        extra_sets: &[String],
        tracks: &[crate::pulp::kit::TrackRow],
    ) -> Self {
        FloorplanRecord {
            utilisation: FLOORPLAN_UTILISATION,
            aspect_ratio: FLOORPLAN_ASPECT_RATIO,
            core_margin_um: FLOORPLAN_CORE_MARGIN_UM,
            site: site.to_owned(),
            place_density,
            io_layers_horizontal: io_layers.horizontal.clone(),
            io_layers_vertical: io_layers.vertical.clone(),
            extra_sets: extra_sets.to_vec(),
            tracks: tracks.to_vec(),
            hand: None,
            macros: None,
            pdn: None,
            chip: None,
            front: false,
            buffer_order: BufferOrder::Synthesis,
            rtl_trace: Vec::new(),
            scan: super::scan::on(extra_sets),
            scan_ports: None,
            rcx_rules: None,
        }
    }
}

/// The `[[step]]` texts of the synthesis steps and the floorplan and placement steps after
/// them; `sdc` is the constraint file of the variant, `fp` the floorplan settings.
#[cfg(test)]
fn back_steps(
    sdc: &Path,
    fp: &FloorplanRecord,
    tap: &TapKit,
    cts: Option<&CtsKit>,
    route: Option<&RouteGrid>,
) -> Result<String> {
    back_steps_timed(sdc, fp, tap, cts, route, "", &TIMING_STEPS)
}

/// [`back_steps_with`] for one constraint file.
#[cfg(test)]
fn back_steps_timed(
    sdc: &Path,
    fp: &FloorplanRecord,
    tap: &TapKit,
    cts: Option<&CtsKit>,
    route: Option<&RouteGrid>,
    knobs: &str,
    timing: &[&str],
) -> Result<String> {
    back_steps_with(
        &super::synth::Constraints::one(sdc),
        fp,
        tap,
        cts,
        route,
        TimerSteps { knobs, timing },
        None,
    )
}

/// The timer knobs of the timed steps (a `knobs = ...` line, or empty) and the steps they
/// belong to.
#[derive(Clone, Copy)]
pub(super) struct TimerSteps<'a> {
    knobs: &'a str,
    timing: &'a [&'a str],
}

impl<'a> TimerSteps<'a> {
    pub(super) fn new(knobs: &'a str, timing: &'a [&'a str]) -> Self {
        Self { knobs, timing }
    }
}

/// The `[[step]]` texts of `back_steps` with `knobs` (a `knobs = ...` line, or empty) on
/// the steps of [`TIMED_STEPS`]. `cons` are the constraint files the step `constraints` reads,
/// as in `synth.rs`: the Tcl scripts first, then the SDC files, with the variables.
#[allow(clippy::too_many_lines, reason = "one arm per step")]
fn back_steps_with(
    cons: &super::synth::Constraints,
    fp: &FloorplanRecord,
    tap: &TapKit,
    cts: Option<&CtsKit>,
    route: Option<&RouteGrid>,
    timer: TimerSteps<'_>,
    equiv: Option<&super::synth::EquivStep<'_>>,
) -> Result<String> {
    let TimerSteps { knobs, timing } = timer;
    let mut text = String::new();
    let shift_file = cons
        .files
        .first()
        .map(|f| f.with_file_name(super::scan::SHIFT_SDC_FILE))
        .unwrap_or_default();
    for (path, command) in synth_steps(fp.buffer_order, fp.scan) {
        let params = if let Some(p) = super::scan::params(path, &shift_file, fp.scan_ports.as_ref())
        {
            p
        } else if let Some(p) = fp
            .scan
            .then(|| super::scan::stage_params(command))
            .flatten()
        {
            p
        } else if command == "io.write_verilog" {
            serde_json::json!({"out": "out/netlist.v", "hierarchy": "stored"})
        } else if command == "io.read_sdc" {
            cons.params()
        } else if command == "synthesize:logical_trees" {
            // The stage runs in the logical buffering mode only.
            serde_json::json!({"buffering": "logical"})
        } else {
            serde_json::json!({})
        };
        text += &crate::corpus::step_text(path, command, &params)?;
        if command == "timing.drc" || command == "synthesize:logical_trees" {
            text += DRC_NO_WIRE_KNOBS;
        }
        text.push('\n');
        // The netlist check reads `out/netlist.v` of the step `verilog`, before any placement.
        if path == EQUIV_AFTER
            && let Some(e) = equiv
        {
            text += &super::synth::equiv_steps_text(e)?;
        }
    }
    let steps_of_flow = if fp.chip.is_some() {
        chip::steps(fp.macros.is_some())
    } else if fp.front {
        front_place_steps(
            cts.is_some(),
            fp.macro_flow(),
            fp.pdn.is_some(),
            timing,
            fp.buffer_order,
            fp.scan,
        )
    } else {
        place_steps(
            cts.is_some(),
            route.is_some(),
            fp.macro_flow(),
            fp.pdn.is_some(),
            timing,
            fp.buffer_order,
            fp.scan,
        )
    };
    let mut steps_of_flow = steps_of_flow;
    if !fp.rtl_trace.is_empty() {
        steps_of_flow.extend(RTL_STEPS);
    }
    for (path, command) in steps_of_flow {
        if FILL_STEPS.iter().any(|(p, _)| *p == path) && tap.fill_masters.is_empty() {
            continue;
        }
        if matches!(command, "route.extract" | "route.repair_setup") && fp.rcx_rules.is_none() {
            continue;
        }
        if command == "io.write_gds" && tap.gds_params().is_err() {
            let why = tap.gds_params().err().unwrap_or_default();
            eprintln!("note: no `gds` step: {why}");
            continue;
        }
        let chip_params = chip::params(fp, tap, path, command)?;
        let scan_params = super::scan::params(path, &shift_file, fp.scan_ports.as_ref());
        let params = match command {
            _ if scan_params.is_some() => scan_params.unwrap_or_default(),
            _ if chip_params.is_some() => chip_params.unwrap_or_default(),
            "io.write_gds" => tap.gds_params().unwrap_or_default(),
            "finish.fillers" => tap.fill_params(),
            "floorplan.init" => {
                let mut p = serde_json::json!({
                    "utilisation": fp.utilisation,
                    "aspect_ratio": fp.aspect_ratio,
                    "core_margin_um": fp.core_margin_um,
                    "site": fp.site,
                    "io_layers_horizontal": fp.io_layers_horizontal,
                    "io_layers_vertical": fp.io_layers_vertical,
                    "pins": "none",
                });
                if !fp.tracks.is_empty() {
                    p["tracks"] = serde_json::to_value(&fp.tracks)?;
                }
                if fp.macros.is_some() {
                    p["macros"] = serde_json::json!("movable");
                }
                if let Some(h) = &fp.hand {
                    // The die is given, so the sizing parameters are not.
                    for k in ["utilisation", "aspect_ratio", "core_margin_um"] {
                        p.as_object_mut().map(|o| o.remove(k));
                    }
                    p["die_um"] = serde_json::json!(h.die_um);
                    p["core_um"] = serde_json::json!(h.core_um);
                }
                p
            }
            "floorplan.tapcells" if fp.macros.is_some() => {
                // After the macros: the placed cells do not cover a tap, the legalisation
                // after it moves them.
                let mut p = tap.params();
                p["cover"] = serde_json::json!("fixed");
                p
            }
            "floorplan.tapcells" => tap.params(),
            "floorplan.supply_nets" => serde_json::json!({
                "nets": fp.pdn.as_ref().map(|k| k.supply_nets.clone())
            }),
            "floorplan.pdn_plan" => fp
                .pdn
                .as_ref()
                .map_or_else(|| serde_json::json!({}), |k| k.plan.clone()),
            // The plan of a kit that gives its own patterns (ASAP7) follows its published
            // reference, which leaves the supply pins of the macros without vias: the check
            // counts them and does not stop the flow. The default plan connects them.
            "floorplan.pdn_check" => {
                let own = fp
                    .pdn
                    .as_ref()
                    .is_some_and(|k| k.plan.get("patterns").is_some());
                serde_json::json!({
                    "require": if fp.macros.is_some() && own { "report" } else { "clean" }
                })
            }
            "place.global" => {
                let init = if path == "global" {
                    SECOND_PLACEMENT_INIT
                } else {
                    "center"
                };
                let mut p = serde_json::json!({ "init": init });
                if let Some(g) = route.filter(|_| routability(fp)) {
                    p["tile_um"] = serde_json::json!(g.tile_um);
                    p["min_layer"] = serde_json::json!(g.min_layer);
                    p["max_layer"] = serde_json::json!(g.max_layer);
                }
                p
            }
            "floorplan.place_pins" => {
                let method = fp
                    .hand
                    .as_ref()
                    .and_then(|h| h.pin_method.as_deref())
                    .unwrap_or("assign");
                serde_json::json!({"method": method, "anchor": "net", "section_slots": 200})
            }
            "floorplan.pin_rules" => serde_json::json!({
                "file": fp.hand.as_ref().map(|h| h.pin_rules.to_string_lossy().into_owned()),
            }),
            // The legalisation of the flow follows the repair of the first placement right after.
            OPTIMIZE if path == "timing_hold" => {
                serde_json::json!({"stage": "post_cts", "phases": ["hold"], "legalize_changed": true})
            }
            // The passes `buffer_trees` and `remove_buffers`, each as the one phase of `optimize`.
            OPTIMIZE if path == "trees" => {
                serde_json::json!({"phases": ["trees"], "trees_select": "stage"})
            }
            OPTIMIZE if path == "unbuffer" => {
                serde_json::json!({"phases": ["unbuffer"], "unbuffer_scope": "all"})
            }
            "optimize" if path == "rebuffer_coarse" || path == "rebuffer_final" => {
                serde_json::json!({"phases": ["rebuffer"]})
            }
            // The design-rule repair: the phase `design_rules`, the pass `repair_design`. The
            // repairs on a legal placement put only the cells they changed on free sites.
            OPTIMIZE if DESIGN_RULE_STEPS.contains(&path) => serde_json::json!({
                "stage": if path == "repair_last" { "post_cts" } else { "placed" },
                "phases": ["design_rules"],
                "legalize_changed": matches!(path, "repair_legal" | "repair_last"),
            }),
            // The setup repair of a flow stage: the phase `setup`, the design rules have their
            // own steps. The repair of the first placement runs the phase `restructure` after
            // it, as the preset of the stage `placed` does by default, and every one of them
            // the phase `recovery` last, as every preset does by default.
            OPTIMIZE => serde_json::json!({
                "stage": if path == "timing_cts" { "post_cts" } else { "placed" },
                "phases": setup_phases(path, &fp.extra_sets),
                "legalize_changed": path != "timing_gp",
            }),
            "io.write_verilog" if path == "trees_verilog" => {
                serde_json::json!({"out": "out/trees.v", "hierarchy": "stored"})
            }
            "place.legalize" if path == "legalize_new" => serde_json::json!({"scope": "illegal"}),
            "place.legalize" => serde_json::json!({"scope": "all"}),
            "timing.drc" => serde_json::json!({"nets": "all"}),
            // The figures are in the printed output: no path is walked, no file but the
            // summary is written.
            "timing.report" => serde_json::json!({
                "out_dir": "out/timing_route", "summary": true, "paths_txt": false,
                "paths_json": false, "paths": 0, "paths_per_endpoint": 1,
                "points": false, "digits": 4, "fanout": false, "cap": false,
                "nets": false, "endpoint_slacks": "none", "slack_bins": []
            }),
            "floorplan.place_macro" => serde_json::json!({
                "def": fp.macros.as_ref().and_then(|m| m.placement.as_ref())
                    .map(|p| p.to_string_lossy().into_owned()),
                "status": "fixed",
            }),
            "floorplan.place_macros" => serde_json::json!({
                "placer": fp.macros.as_ref().and_then(|m| m.placer.clone()),
                "halo_um": fp.macros.as_ref().map(|m| m.halo_um),
                "channel_um": fp.macros.as_ref().and_then(|m| m.channel_um),
            }),
            "floorplan.blockage" => serde_json::json!({
                "rects_um": fp.hand.as_ref().map(|h| h.blockages.clone()),
            }),
            "floorplan.macro_halos" => serde_json::json!({
                "halo_um": fp.macros.as_ref().map(|m| m.halo_um)
            }),
            // The wire ratio of the check divides by the capacity of the routing layers of the kit.
            "place.check" => {
                let mut p = serde_json::json!({"require": "legal"});
                if path == "fill_check" {
                    p["require_filled"] = serde_json::json!(true);
                }
                if let Some(g) = route {
                    p["tile_um"] = serde_json::json!(g.tile_um);
                    p["min_layer"] = serde_json::json!(g.min_layer);
                    p["max_layer"] = serde_json::json!(g.max_layer);
                }
                p
            }
            "io.write_def" => {
                let out = if path == "routed_def" {
                    "out/routed.def"
                } else if path == PRE_CTS_DEF.0 {
                    "out/pre-cts.def"
                } else if path == FRONT_DEF.0 {
                    "out/front.def"
                } else {
                    "out/placed.def"
                };
                serde_json::json!({"out": out, "def_version": "5.8", "special_via_form": "path"})
            }
            "route.global" => route.map_or_else(
                || serde_json::json!({}),
                |g| {
                    serde_json::json!({"tile_um": g.tile_um, "min_layer": g.min_layer,
                        "max_layer": g.max_layer, "map_out": "out/groute-map.tsv"})
                },
            ),
            "io.write_guides" => serde_json::json!({"out": "out/design.guide"}),
            "route.extract" => serde_json::json!({"rules": fp.rcx_rules}),
            "power.replay" => {
                let trace = rtl_program(path)
                    .and_then(|p| fp.rtl_trace.iter().find(|t| t.program == p))
                    .with_context(|| format!("no RTL trace for the step `{path}`"))?;
                serde_json::json!({
                    "waveform": trace.fst.display().to_string(),
                    "scope": crate::timing::REPLAY_SCOPE,
                    "clock": crate::timing::REPLAY_CLOCK,
                    "begin": trace.begin,
                })
            }
            "power.report" if is_rtl_power(path) => serde_json::json!({"per_instance": false}),
            "route.repair_setup" => serde_json::json!({
                "rules": fp.rcx_rules, "max_rounds": SETUP_ROUNDS
            }),
            "route.repair_antennas" => serde_json::json!({
                "require": "report", "max_rounds": ANTENNA_ROUNDS,
                "reach_um": ANTENNA_REACH_UM, "fillers": "refuse"
            }),
            // Violations are results, as for `route.detailed`; the list is kept for the run.
            "route.antenna_check" => serde_json::json!({
                "require": "report", "violations_out": "out/antenna-violations.tsv"
            }),
            _ => serde_json::json!({}),
        };
        let mut one = crate::corpus::step_text(path, command, &params)?;
        if let Some(after) = rtl_after(path) {
            let _ = writeln!(one, "after = \"{after}\"");
        }
        if path == "timing_flat" {
            one += DRC_NO_WIRE_KNOBS;
        }
        if TIMED_STEPS.contains(&path) || is_rtl_power(path) {
            let extra = match path {
                "timing_cts" | "timing_hold" | "io_latency" => {
                    "\"timing.clocks\" = \"propagated\", ".to_owned()
                }
                // With a clock tree only: without one the clocks are ideal.
                "timing_pre_antenna" | "setup_repair" | "timing_route" | "power"
                | "timing_shift"
                    if cts.is_some() =>
                {
                    "\"timing.clocks\" = \"propagated\", ".to_owned()
                }
                p if is_rtl_power(p) && cts.is_some() => {
                    "\"timing.clocks\" = \"propagated\", ".to_owned()
                }
                _ => String::new(),
            };
            if knobs.is_empty() {
                if !extra.is_empty() {
                    let _ = writeln!(
                        one,
                        "knobs = {{ {} }}",
                        extra.trim_end().trim_end_matches(',')
                    );
                }
            } else {
                one += &knobs.replacen("knobs = { ", &format!("knobs = {{ {extra}"), 1);
            }
        }
        if path == "global_first" || path == "global" {
            let first: &[(&str, f64)] = if path == "global_first" {
                &FIRST_PLACEMENT_KNOBS
            } else {
                &[]
            };
            let macro_knobs: &[(&str, f64)] =
                if path == "global_first" && fp.macro_flow() == MacroFlow::Mixed {
                    &FIRST_PLACEMENT_MACRO_KNOBS
                } else {
                    &[]
                };
            let timer_line = knobs;
            let density = [("place.global.target_density", fp.place_density)];
            let knobs: serde_json::Map<String, serde_json::Value> = density
                .iter()
                .chain(first)
                .chain(macro_knobs)
                .map(|(k, v)| ((*k).to_owned(), serde_json::json!(v)))
                .collect();
            let mut knobs = toml::Value::try_from(knobs)?;
            // The knobs of a hand floorplan replace the ones of the harness.
            if let (Some(t), Some(h)) = (knobs.as_table_mut(), &fp.hand)
                && let Some(extra) = h.step_knobs.get(path)
            {
                for (k, v) in extra {
                    t.insert(k.clone(), v.clone());
                }
            }
            if path == "global"
                && route.is_some()
                && routability(fp)
                && let Some(t) = knobs.as_table_mut()
            {
                t.insert(ROUTABILITY_KNOB.to_owned(), toml::Value::Boolean(true));
                // The wire ratio of the passes divides by the capacity of the global router.
                if let Some(r) = route.and_then(|g| g.reserve.as_ref())
                    && let toml::Value::Table(k) = toml::Value::try_from(r.knobs())?
                {
                    for (a, b) in k {
                        t.insert(a, b);
                    }
                }
            }
            // The timer of `place.timing` reads the wire model and the delay mode of the step:
            // the same knobs as the steps that judge the placement, so its slacks are theirs.
            // Timing belongs to the second placement: the first stops at the overflow where the
            // weights would start, and runs before the pins exist.
            if path == "global"
                && let Some(t) = knobs.as_table_mut()
            {
                let v: toml::Table = toml::from_str(timer_line).context("timer knobs")?;
                if let Some(toml::Value::Table(k)) = v.get("knobs") {
                    for (a, b) in k {
                        t.insert(a.clone(), b.clone());
                    }
                }
                for x in fp.extra_sets.iter().filter(|x| is_timing_set(x)) {
                    let (name, value) = x
                        .split_once('=')
                        .with_context(|| format!("`--set {x}` has no value"))?;
                    let v: toml::Table = toml::from_str(&format!("v = {value}"))
                        .with_context(|| format!("`--set {x}`: the value is not TOML"))?;
                    t.insert(name.to_owned(), v["v"].clone());
                }
            }
            let _ = writeln!(one, "knobs = {knobs}");
        }
        // The checks count the wire ratio against the capacity that `groute` works on, so they
        // take the same reserve.
        if (path == "groute"
            || path == FRONT_GRT.0
            || path == "place_check"
            || path == "fill_check")
            && let Some(r) = route.and_then(|g| g.reserve.as_ref())
        {
            let knobs = toml::Value::try_from(r.knobs())?;
            let _ = writeln!(one, "knobs = {knobs}");
        }
        if let Some(k) = cts.filter(|_| CTS_STEPS.iter().any(|(p, _)| *p == path)) {
            let knobs = toml::Value::try_from(cts_knobs(k, path))?;
            let _ = writeln!(one, "knobs = {knobs}");
        }
        if path == GATE_ARRIVALS.0
            && let Some(k) = cts
        {
            let knobs = toml::Value::try_from(gate_arrivals_knobs(k, knobs)?)?;
            let _ = writeln!(one, "knobs = {knobs}");
        }
        text += &one;
        text.push('\n');
    }
    Ok(text)
}

/// The `--set` arguments of a variant, without the thread count: its frontend knobs,
/// the `dont_use` list, the buffering knobs of the kit (always full buffering) and the clock and
/// resets of the variant from the table (`synth::run` passes the same, so
/// `synth.seq_constprop` finds the reset). A variant without an entry gets none.
pub(super) fn set_args_with(
    id: &str,
    frontend_knobs: &[(String, sc_api::knob::KnobValue)],
    dont_use: &[String],
    buffering: &BufferingKit,
    table: &BTreeMap<String, EquivEntry>,
) -> Result<Vec<String>> {
    let mut out = super::synth::knob_sets(frontend_knobs)?;
    out.push("--set".to_owned());
    out.push(format!(
        "synth.dont_use={}",
        serde_json::to_string(dont_use)?
    ));
    // The benchmarks run the self-checks of our own work (`run.self_check`, off in production).
    out.push("--set".to_owned());
    out.push("run.self_check=true".to_owned());
    out.extend(buffering.sets()?);
    if let Some(entry) = table.get(id) {
        for set in equiv_sets(entry)? {
            out.push("--set".to_owned());
            out.push(set);
        }
    }
    // No `timing.wire` here: a `--set` overrides the step knobs of `cts_report`. The design-rule
    // counts set `timing.wire = none` as step knobs ([`DRC_NO_WIRE_KNOBS`]).
    Ok(out)
}

#[cfg(test)]
fn set_args(
    v: &Variant,
    dont_use: &[String],
    buffering: &BufferingKit,
    table: &BTreeMap<String, EquivEntry>,
) -> Result<Vec<String>> {
    let knobs = rtl_bench::knobs(&v.slang_flags, &v.frontend_flags)?;
    set_args_with(&v.id, &knobs, dont_use, buffering, table)
}

/// The command of one step: `siliconcraft run <flow> --from S --to S`, resuming from the run of the step
/// before. `flow` is an absolute path, so the run directory (the current directory of the
/// process) can be the thread-specific subfolder while one `flow.toml` is shared by both runs.
fn step_argv(sc: &Path, flow: &Path, steps: &[&str], i: usize, sets: &[String]) -> Vec<String> {
    let mut a = vec![
        sc.to_string_lossy().into_owned(),
        "run".into(),
        flow.to_string_lossy().into_owned(),
        "--color".into(),
        "never".into(),
        "--run-dir".into(),
        format!("run-{}", steps[i]),
        "--from".into(),
        steps[i].into(),
        "--to".into(),
        steps[i].into(),
    ];
    // A step with `after` reads the run of that step, the others the run of the step before.
    let input = rtl_after(steps[i]).or_else(|| i.checked_sub(1).map(|k| steps[k]));
    if let Some(input) = input {
        a.push("--input-run".into());
        a.push(format!("run-{input}"));
    }
    a.extend(sets.iter().cloned());
    a
}

/// Refuses a `--run-dir` that holds the rows of another sweep and, with `--freeze-search`, a
/// freeze folder of a run that exists.
fn check_arm_folders(o: &Options, variants: &[Variant]) -> Result<()> {
    if let Some(l) = &o.logs
        && l.join("rows.jsonl").exists()
        && !o.resume
    {
        bail!(
            "{} already holds rows.jsonl: give an empty --run-dir, rows of two sweeps never mix",
            l.display()
        );
    }
    if let Some(freeze) = &o.arm.freeze {
        for r in front_run::front_runs(variants, o.kit, o)? {
            let d = freeze.join(&r.dir);
            if clear_unfinished_freeze(&d)? {
                println!(
                    "{}: removed the folder of a freeze that did not finish",
                    d.display()
                );
            }
            if d.exists() {
                bail!(
                    "{} exists: a freeze folder is never overwritten",
                    d.display()
                );
            }
        }
    }
    Ok(())
}

/// Removes the folder `dir` of a freeze that did not finish: a folder that exists and has no
/// stamp (`freeze-stamp.json` is written last, so a folder with one is complete). The folder
/// stays at its final path from the start because the flow file of the steps names the
/// constraint file inside it and the hash of a step holds that path. True when it removed one.
///
/// # Errors
/// The folder cannot be removed.
fn clear_unfinished_freeze(dir: &Path) -> Result<bool> {
    if !dir.is_dir() || dir.join(FREEZE_STAMP).exists() {
        return Ok(false);
    }
    std::fs::remove_dir_all(dir).with_context(|| format!("cannot remove {}", dir.display()))?;
    Ok(true)
}

/// Takes the lock of the compiled library of the checkout for the run.
///
/// # Errors
/// Another arm of this checkout holds it.
fn lock_library(root: &Path) -> Result<std::fs::File> {
    let dir = root.join("out/designs");
    std::fs::create_dir_all(&dir)?;
    let f = std::fs::File::create(dir.join("arm-run.lock"))?;
    if f.try_lock().is_err() {
        bail!(
            "another arm holds the compiled library of this checkout (out/designs): wait for it, or run from another checkout"
        );
    }
    Ok(f)
}

/// The folder of the frozen checkpoints of a variant (below it the folder of the run's tag): where
/// the constraint file of the flow of an arm sits. None outside an arm.
fn arm_files_dir(env: &Env, id: &str) -> Option<PathBuf> {
    let root = env.o.arm.freeze.as_ref().or(env.o.arm.from.as_ref())?;
    let mut d = root.join(id);
    if let Some(t) = env.tag {
        d.push(t);
    }
    Some(d)
}

/// Refuses the combinations of the arm options that have no meaning.
///
/// # Errors
/// `--freeze-search` with `--search-from`, either without `--front-at`, with `--record`, with the
/// flow of ORFS or with `--stop-after`; `--from`, `--from-dir` and `--no-repair` with our flow;
/// `--from` past `synth` without `--from-dir`, `--from-dir` without it; `--record` with `--from`
/// or `--no-repair`.
pub(crate) fn check_arm(o: &Options) -> Result<()> {
    let a = &o.arm;
    if (a.freeze.is_some() || a.from.is_some()) && o.front != FrontMode::FrontAt {
        bail!("--freeze-search and --search-from are for the runs of --front-at or --target-set");
    }
    if a.freeze.is_some() && a.from.is_some() {
        bail!("--freeze-search writes the checkpoints and --search-from reads them: give one");
    }
    if (a.freeze.is_some() || a.from.is_some() || a.sc.is_some()) && o.record {
        bail!("--freeze-search, --search-from and --sc are measurements: --record is refused");
    }
    if (a.freeze.is_some() || a.from.is_some()) && o.stop_after.is_some() {
        bail!("--freeze-search and --search-from fix where the run stops: drop --stop-after");
    }
    if (a.freeze.is_some() || a.from.is_some() || !a.targets.is_empty()) && o.flow != Flow::Ours {
        bail!("--freeze-search, --search-from and --target-set are options of our flow");
    }
    if (a.sc.is_some() || o.logs.is_some()) && o.flow != Flow::Ours {
        bail!("--sc and --run-dir are options of our flow: the flow of ORFS has no such option");
    }
    if (o.from.is_some() || o.from_dir.is_some() || o.orfs_no_repair) && o.flow != Flow::Orfs {
        bail!("--from, --from-dir and --no-repair are options of the flow of ORFS (--flow orfs)");
    }
    let continued = o.from.as_deref().is_some_and(|f| f != "synth");
    if continued && o.from_dir.is_none() {
        bail!("--from continues the files of an earlier run: it needs --from-dir");
    }
    if o.from_dir.is_some() && !continued {
        bail!("--from-dir needs --from placement, cts or routing");
    }
    if (o.from.is_some() || o.orfs_no_repair) && o.record {
        bail!(
            "--from and --no-repair are measurements of one part of the flow: --record is refused"
        );
    }
    Ok(())
}

/// Whether `step` runs a timing optimisation or feeds one: the trial tree of the clock gates
/// ([`GATE_ARRIVALS`], which the setup repairs read), a setup repair step ([`SETUP_STEPS`]), a timing
/// rebuffer of the placed order ([`REBUFFER_STEPS`]) or, with `opt.remap_timing.enabled`, the
/// stage `remap`.
fn is_search_step(step: &str, remap_timing: bool) -> bool {
    SETUP_STEPS.contains(&step)
        || step == GATE_ARRIVALS.0
        || REBUFFER_STEPS.iter().any(|(name, _)| *name == step)
        || (remap_timing && step == "remap")
}

/// The index of the first step of `all` that runs a timing optimisation ([`is_search_step`]): the
/// step an arm starts from and a freeze stops before. 0 when the run is no arm.
///
/// # Errors
/// An arm and a flow with no such step, or one that has it first (nothing to freeze).
fn arm_start(arm: bool, all: &[&str], remap_timing: bool) -> Result<usize> {
    if !arm {
        return Ok(0);
    }
    match all.iter().position(|s| is_search_step(s, remap_timing)) {
        Some(i) if i > 0 => Ok(i),
        _ => bail!(
            "--freeze-search and --search-from need a step that runs a timing optimisation ({} or {}) in the flow",
            SETUP_STEPS.join(", "),
            REBUFFER_STEPS.map(|(n, _)| n).join(", ")
        ),
    }
}

/// The steps of a flow of `len` steps an arm runs: those from `start` for `--search-from`, those
/// before it for `--freeze-search`, all otherwise.
fn arm_range(len: usize, start: usize, from: bool, freeze: bool) -> std::ops::Range<usize> {
    let start = start.min(len);
    if from {
        start..len
    } else if freeze {
        0..start
    } else {
        0..len
    }
}

/// Points the `--input-run` of the first search step at the frozen checkpoint of the step before
/// it, `<files>/run-<before>`, an absolute path.
///
/// # Errors
/// The folder has no checkpoint of that step (the flow of this run starts its search elsewhere
/// than the frozen one, or the folder is not a freeze folder); the message names the steps it has.
fn frozen_input(argv: &mut [String], files: &Path, before: &str) -> Result<()> {
    let dir = files.join(format!("run-{before}"));
    if !dir.join("checkpoints").is_dir() {
        let have: Vec<String> = std::fs::read_dir(files)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                e.file_name()
                    .to_string_lossy()
                    .strip_prefix("run-")
                    .map(str::to_owned)
            })
            .collect();
        bail!(
            "{} has no checkpoint of `{before}`, the step before the first timing optimisation of this run (it has: {})",
            files.display(),
            if have.is_empty() {
                "none".to_owned()
            } else {
                have.join(", ")
            }
        );
    }
    if let Some(at) = argv.iter().position(|a| a == "--input-run") {
        argv[at + 1] = dir.to_string_lossy().into_owned();
    }
    Ok(())
}

/// The name of the stamp that `--freeze-search` writes beside the checkpoint.
const FREEZE_STAMP: &str = "freeze-stamp.json";

/// The SHA-256 of the file of the binary `sc`, once per process; none when it cannot be read.
fn sc_sha(sc: &Path) -> Option<String> {
    static SHA: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    SHA.get_or_init(|| std::fs::read(sc).ok().map(|b| sha256_hex(&b)))
        .clone()
}

/// The stamp of a freeze folder and its parse.
///
/// # Errors
/// The folder has no stamp or it does not parse.
fn read_stamp(files: &Path) -> Result<(String, serde_json::Value)> {
    let path = files.join(FREEZE_STAMP);
    let text = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "cannot read {}: the folder is not a freeze folder",
            path.display()
        )
    })?;
    let v =
        serde_json::from_str(&text).with_context(|| format!("{} is no stamp", path.display()))?;
    Ok((text, v))
}

/// The SHA-256 of the checkpoint file of `step` below `files`.
fn frozen_sha(files: &Path, step: &str) -> Result<String> {
    let f = files
        .join(format!("run-{step}"))
        .join("checkpoints")
        .join(format!("{step}.sckpt"));
    Ok(sha256_hex(
        &std::fs::read(&f).with_context(|| format!("cannot read {}", f.display()))?,
    ))
}

/// Copies the run folder of `step` (the step before the first timing optimisation) of `run_dir`
/// to `<freeze>/<variant>/<tag>/run-<step>`, sharing the blocks of the file where the file
/// system can, and writes the stamp beside it.
///
/// # Errors
/// The folder exists already, or the copy or the stamp fails.
fn freeze_checkpoint(env: &Env, v: &Variant, run_dir: &Path, step: &str) -> Result<()> {
    let Some(files) = arm_files_dir(env, &v.id).filter(|_| env.o.arm.freeze.is_some()) else {
        return Ok(());
    };
    let to = files.join(format!("run-{step}"));
    if to.exists() {
        bail!(
            "{} exists: a freeze folder is never overwritten",
            to.display()
        );
    }
    let st = Command::new("cp")
        .arg("-r")
        .arg("--reflink=auto")
        .arg(run_dir.join(format!("run-{step}")))
        .arg(&to)
        .status()
        .context("cannot start `cp`")?;
    if !st.success() {
        bail!("cannot copy the checkpoint of `{step}` to {}", to.display());
    }
    let (commit, dirty) = source_state(|args| git(env.root, args));
    let stamp = serde_json::json!({
        "step": step,
        "checkpoint_sha256": frozen_sha(&files, step)?,
        "sc_sha256": sc_sha(env.sc).unwrap_or_else(|| "unreadable".to_owned()),
        "commit": commit,
        "dirty": dirty,
        "sets": env.o.extra_sets,
        "threads": env.o.threads,
        "buffer_order": format!("{:?}", env.o.buffer_order),
        "target_sets": env.o.arm.targets.iter().map(|t| format!("{t:?}")).collect::<Vec<_>>(),
        "front_at": env.o.front_at,
        "period_ps": v.period_of(Kit::SKY130),
    });
    std::fs::write(
        files.join(FREEZE_STAMP),
        serde_json::to_string_pretty(&stamp)? + "\n",
    )?;
    println!("{}: froze the input of the search at `{step}`", v.id);
    Ok(())
}

/// What the row of an arm carries to show which arms can be compared: the freeze folder, the
/// SHA of the frozen checkpoint, the SHA of the binary, the `--set` list, the thread count and the
/// stamp of the freeze. All values are strings. None outside an arm, or when the stamp is missing.
fn arm_record(env: &Env, v: &Variant) -> Option<serde_json::Value> {
    let mode = if env.o.arm.freeze.is_some() {
        "freeze"
    } else if env.o.arm.from.is_some() {
        "search-from"
    } else {
        return None;
    };
    let files = arm_files_dir(env, &v.id)?;
    let (text, stamp) = read_stamp(&files).ok()?;
    Some(serde_json::json!({
        "mode": mode,
        "freeze_dir": files.display().to_string(),
        "freeze_sha256": stamp.get("checkpoint_sha256")?.as_str()?,
        "sc_sha256": sc_sha(env.sc)?,
        "sets": env.o.extra_sets.join(" "),
        "threads": env.o.threads.to_string(),
        "stamp": text,
    }))
}

/// Writes `text` as the constraint file of the flow and gives its path. The flow file names the
/// constraint file by its path, and the hash of a step holds the parameters, so the file of an arm
/// of the search measurement sits where the frozen checkpoint was made (`files`), whatever the
/// folder of the run is. `--freeze-search` writes it there; `--search-from` reads it.
///
/// # Errors
/// `--search-from` and a folder without the file, or with a file that differs from `text`.
fn place_sdc(files: Option<&Path>, from: bool, text: &str, work: &Path) -> Result<PathBuf> {
    std::fs::write(work.join(KEPT_SDC), text)?;
    let Some(dir) = files else {
        return Ok(work.join(KEPT_SDC));
    };
    let sdc = dir.join(KEPT_SDC);
    if from {
        match std::fs::read_to_string(&sdc) {
            Ok(old) if old == text => {}
            Ok(_) => bail!(
                "{} differs from the constraint text of this run: the arms must read one constraint file",
                sdc.display()
            ),
            Err(_) => bail!(
                "{} is missing: the folder is not a freeze folder (run --freeze-search first)",
                sdc.display()
            ),
        }
    } else {
        std::fs::create_dir_all(dir)?;
        std::fs::write(&sdc, text)?;
    }
    Ok(sdc)
}

/// Runs `argv` in `work` under `bench corpus measure`.
fn measure(
    exe: &Path,
    work: &Path,
    limits: (u64, u64),
    cap_kib: u64,
    tag: &str,
    argv: &[String],
) -> Result<(Measured, String)> {
    let log = work.join(format!("{tag}.log"));
    let out = work.join(format!("{tag}.measure.json"));
    let st = Command::new(exe)
        .args(["bench", "corpus", "measure", "--timeout"])
        .arg(limits.0.to_string())
        .arg("--cpu-limit")
        .arg(limits.1.to_string())
        .arg("--cap-kib")
        .arg(cap_kib.to_string())
        .arg("--log")
        .arg(&log)
        .arg("--out")
        .arg(&out)
        .arg("--")
        .args(argv)
        .current_dir(work)
        .status()
        .context("cannot start `bench corpus measure`")?;
    let m: Measured = read(&out)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .ok_or_else(|| crate::pulp::proctree::no_measurement(&out, st))?;
    Ok((m, std::fs::read_to_string(&log).unwrap_or_default()))
}

/// The status of a measured step, as `synth.rs`'s `step_status`.
fn step_status(m: &Measured, log: &str) -> Status {
    match (m.killed, m.signal, m.exit_code) {
        (Some(Killed::Timeout | Killed::CpuLimit), _, _) => Status::Timeout,
        (Some(Killed::MemoryCap), _, _) => Status::MemoryCap,
        (None, Some(_), _) => Status::Crash,
        (None, None, Some(0)) => Status::Ok,
        _ if log
            .lines()
            .any(|l| l.contains("WRK") && l.contains("error")) =>
        {
            Status::WorkerError
        }
        _ => Status::Error,
    }
}

/// The seconds left of a limit, rounded up, at least 1; `None` when it is spent.
fn seconds_left(limit_s: u64, spent: f64) -> Option<u64> {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "a whole number of seconds of a positive budget"
    )]
    let left = (limit_s as f64 - spent).ceil() as i64;
    u64::try_from(left).ok().filter(|l| *l > 0)
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// What ended a run early: step, status, first error, code.
type Failure = (String, Status, Option<String>, Option<String>);

fn failed_step(step: &str, status: Status, why: String) -> (StepRow, Failure) {
    let row = StepRow {
        step: step.to_owned(),
        status,
        wall_s: 0.0,
        cpu_s: 0.0,
        max_rss_mib: 0,
        sampled_peak_mib: 0,
        exit_code: None,
        signal: None,
        first_error: Some(why.clone()),
        loadavg: None,
        phases: Vec::new(),
        output_bytes: None,
    };
    (row, (step.to_owned(), status, Some(why), None))
}

/// Everything a variant needs from the sweep.
#[derive(Clone, Copy)]
struct Env<'a> {
    /// The design runs in a sweep with `--jobs` above 1 and is not alone in its schedule: its
    /// stage budgets are scaled ([`budget::shared`]).
    shared: bool,
    /// What the judge of a front run needs; none: the run is not a front run.
    front: Option<&'a FrontCtx>,
    /// The judge of the clock tree of a whole run of our flow; none: the run has no judge.
    clock_judge: Option<&'a FrontCtx>,
    /// The rtl-bench package (`SC_RTL_BENCH`).
    pkg: &'a Path,
    /// A folder below the variant's folder for this run (`front<index>`); none: the variant's
    /// folder itself.
    tag: Option<&'a str>,
    root: &'a Path,
    exe: &'a Path,
    sc: &'a Path,
    sclibs: &'a [PathBuf],
    /// The Liberty files of the libraries, for the netlist check.
    libertys: &'a [PathBuf],
    logs: &'a Path,
    dont_use: &'a [String],
    /// The `dont_use` list of the synthesis steps: `dont_use` and the cells of the Vt classes that
    /// synthesis may not map to ([`super::kit::synth_dont_use`]); the steps after synthesis keep
    /// `dont_use`.
    synth_dont_use: &'a [String],
    buffering_kit: &'a BufferingKit,
    /// The target density of the global placements of the kit.
    place_density: f64,
    tracks: &'a [crate::pulp::kit::TrackRow],
    tap: &'a TapKit,
    /// The clock tree data of the kit; none: the flow stops after placement.
    cts: Option<&'a CtsKit>,
    /// The routing grid of the kit; none: the flow does not route.
    route: Option<&'a RouteGrid>,
    /// The power grid of the kit; none: the flow builds no grid.
    pdn: Option<&'a PdnKit>,
    areas: &'a LibCells,
    o: &'a Options,
    /// The stage budgets of `bench/corpus/pnr-budgets.toml`.
    budgets: &'a budget::Budgets,
    mem_cap_mib: u64,
    /// The `knobs = ...` line of the timed steps.
    timer_knobs: &'a str,
    /// The clock and resets per variant ([`EQUIV_TABLE`]).
    equiv: &'a BTreeMap<String, EquivEntry>,
    /// What the snapshots of a design are of; none: no snapshots.
    snap: Option<&'a snapshot::Session>,
}

impl Env<'_> {
    /// What [`variant_inputs`] needs of the sweep: the place and route flow takes the views of
    /// the sram generator of a variant that has them.
    fn input_env(&self) -> InputEnv<'_> {
        InputEnv {
            root: self.root,
            pkg: self.pkg,
            kit: self.o.kit,
            sc: self.sc,
            sclibs: self.sclibs,
            libertys: self.libertys,
            buffering_kit: self.buffering_kit,
            views: true,
        }
    }
}

/// The variant's folder, the shared flow file and the base `--set` arguments (without the
/// thread count).
struct Prepared {
    work: PathBuf,
    flow: PathBuf,
    sets: Vec<String>,
    /// How the flow places the memory macros of the variant.
    macros: MacroFlow,
    /// The macros of the variant, for the die of the `floorplan` step ([`super::die`]); none:
    /// the flow file is used as written.
    macro_record: Option<MacroRecord>,
    /// The utilisation of the variant ([`super::utilisation`]) for the die of its macros.
    utilisation: f64,
    /// The `--set` of a `--search-from` arm that are step knobs of the steps from the first
    /// search step on ([`super::arm_sets`]); empty outside such an arm.
    arm: super::arm_sets::ArmSets,
    /// The flow is the floorplan of a chip (the variant has a row in
    /// `bench/corpus/rtl-bench-floorplan.toml` for the kit).
    chip: bool,
}

/// The folder of a run of variant `id`: the variant's folder, with the tag of the run below it.
fn work_dir(env: &Env, id: &str) -> PathBuf {
    let d = env.logs.join(id);
    match env.tag {
        Some(t) => d.join(t),
        None => d,
    }
}

/// The floorplan record of a variant: the kit and run settings, and the utilisation of its row in
/// `bench/corpus/pnr-utilisation.toml` (else [`FLOORPLAN_UTILISATION`]).
fn variant_floorplan(env: &Env, v: &Variant) -> Result<FloorplanRecord> {
    let mut fp = FloorplanRecord::new(
        &env.buffering_kit.site,
        env.place_density,
        &env.buffering_kit.io_layers,
        &env.o.extra_sets,
        env.tracks,
    );
    fp.utilisation = super::utilisation::Utilisations::builtin()?.of(&v.id, FLOORPLAN_UTILISATION);
    fp.pdn = env.pdn.cloned();
    fp.rcx_rules = env
        .o
        .kit
        .facts()
        .rcx_rules
        .as_ref()
        .filter(|_| env.route.is_some())
        .map(|r| env.root.join(r));
    fp.front = env.o.front.measures();
    fp.buffer_order = env.o.buffer_order;
    if fp.scan {
        fp.scan_ports = super::scan::ports_of(env.root, &v.id)?;
    }
    fp.rtl_trace = env.o.rtl_trace.clone().unwrap_or_default();
    Ok(fp)
}

/// The `[[step]]` texts of the flow after the front, the `dont_use` list of the steps after
/// synthesis, and whether synthesis has its own list ([`step_dont_use_knobs`]): then the lists
/// are knobs of the steps and the base `--set` does not carry one.
fn flow_steps_text(
    env: &Env,
    fp: &FloorplanRecord,
    cons: &super::synth::Constraints,
    flow: (&crate::corpus::Job, &[PathBuf], Option<&serde_json::Value>),
    equiv_inputs: (&str, &[PathBuf]),
) -> Result<(String, Vec<String>, bool)> {
    let (top, libertys) = equiv_inputs;
    let equiv = env.o.equiv.as_ref().map(|_| super::synth::EquivStep {
        top,
        libertys: libertys.to_vec(),
        black_boxes: flow.2,
    });
    // The flow of a chip floorplan ends with the DEF of the floorplan.
    let chip = fp.chip.is_some();
    let back = back_steps_with(
        cons,
        fp,
        env.tap,
        env.cts.filter(|_| !chip),
        env.route.filter(|_| !chip),
        TimerSteps::new(env.timer_knobs, &env.o.timing()),
        equiv.as_ref(),
    )?;
    let (dont_use, lifted) = super::scan::dont_use(env.dont_use, fp.scan);
    let (synth_list, _) = super::scan::dont_use(env.synth_dont_use, fp.scan);
    let split = synth_list != dont_use;
    let back = if split {
        let paths = synth_step_paths(fp.buffer_order, fp.scan);
        let lists = (&paths[..], &synth_list[..], &dont_use[..]);
        with_step_dont_use(flow.0, flow.1, &back, flow.2, lists)?
    } else {
        back
    };
    Ok((super::scan::note(fp.scan, lifted) + &back, dont_use, split))
}

/// Prints the stamp of the freeze folder `dir` and checks that its checkpoint is the one the stamp
/// names.
///
/// # Errors
/// No stamp, or a checkpoint with another SHA-256.
fn check_freeze_stamp(dir: &Path, id: &str, sc: &Path) -> Result<()> {
    let (stamp, st) = read_stamp(dir)?;
    let step = st
        .get("step")
        .and_then(serde_json::Value::as_str)
        .context("the freeze stamp has no step")?;
    let sha = frozen_sha(dir, step)?;
    if st
        .get("checkpoint_sha256")
        .and_then(serde_json::Value::as_str)
        != Some(sha.as_str())
    {
        bail!(
            "the checkpoint of `{step}` in {} is not the one the stamp names",
            dir.display()
        );
    }
    println!("{id}: search from the checkpoint frozen as {stamp}");
    // The hash of a step holds what the step reads, not the binary, so another binary resumes
    // when the hashes of the frozen steps match; the resume refuses (`APP0602`) when they do not.
    let frozen = st.get("sc_sha256").and_then(serde_json::Value::as_str);
    if let (Some(frozen), Some(now)) = (frozen, sc_sha(sc))
        && frozen != now
    {
        println!(
            "{id}: the binary differs from the one that froze ({frozen} then, {now} now); the frozen step hashes decide whether the run resumes"
        );
    }
    Ok(())
}

/// Refuses a variant without a clock and resets in the table of the netlist check.
fn check_equiv_entry(env: &Env, v: &Variant) -> Result<()> {
    if env.o.equiv.is_some() && !env.equiv.contains_key(&v.id) {
        bail!("{EQUIV_TABLE} has no clock and resets for {}", v.id);
    }
    Ok(())
}

/// Builds the flow file and the knobs of a variant, shared by both thread runs.
///
/// The job, constraints and libraries come from [`variant_inputs`]. A variant with a row for the
/// kit in `bench/corpus/rtl-bench-floorplan.toml` gets the floorplan of a chip; any other variant
/// gets the floorplan of the corpus (utilisation and, with memory macros, their views and
/// placement).
///
/// `period` is the clock period of the run; the copy of a constraint file written for one kit
/// takes it when it differs from the one of the file (`Period::in_sdc`).
fn prepare(env: &Env, v: &Variant, period: Option<&super::rtl_bench::Period>) -> Result<Prepared> {
    check_equiv_entry(env, v)?;
    let before_place = ends_before_placement(env, v)?;
    let work = work_dir(env, &v.id);
    open_work_dir(&work, env.o.resume)?;
    let chip_data = chip::ChipData::builtin()?;
    let chip_row = chip_data.row(&v.id, env.o.kit).filter(|_| !before_place);
    if chip_row.is_some() && env.o.equiv.is_some() {
        bail!(
            "the chip floorplan of {} has no netlist check (--equiv)",
            v.id
        );
    }
    let files = arm_files_dir(env, &v.id);
    let from = env.o.arm.from.is_some();
    let views_dir = files
        .as_ref()
        .map_or_else(|| work.join("views"), |d| d.join("views"));
    // The design-rule steps build a timer, which refuses a driving cell the kit does not have
    // (`TIM0205`); the mapper ignores it. The flow reads the copy of the constraint file with the
    // reference driving cell and load and the units of the kit.
    //
    // The overlay of the corpus (`sdc.toml`) is read by the front runs only: with it the
    // clock tree step of the full flow fails on the design that has one (#1444), so the full
    // flow reads the package file as it is until that is fixed.
    let inputs = variant_inputs(
        &env.input_env(),
        v,
        period,
        &SdcPolicy {
            overlay: env.o.front.measures(),
            copy: true,
            noprobe: true,
        },
        &views_dir,
        from,
        &|text| place_sdc(files.as_deref(), from, text, &work),
    )?;
    if let (true, Some(dir)) = (from, &files) {
        check_freeze_stamp(dir, &v.id, env.sc)?;
    }
    let mut fp = variant_floorplan(env, v)?;
    let mut die_record = None;
    if let Some(row) = chip_row {
        fp.buffer_order = BufferOrder::Synthesis;
        fp.chip = Some(chip::chip_record(env.root, row)?);
        // The macros are the stub views of the variant; the pad cells of an adapter are black
        // boxes too, and are no macro.
        if let Some(m) = chip::macro_record(env.o.kit, row, v, &inputs.libs, env.sclibs.len())? {
            fp.macros = Some(m);
        }
    } else if let Some(views) = inputs.views.as_ref().filter(|_| !before_place) {
        let data = super::macros::MacroData::builtin()?;
        for s in &views.summaries {
            println!("{}: {s}", v.id);
        }
        let (hand, record) = macro_record(env, &data, &v.id, views)?;
        fp.pdn = env.pdn.map(PdnKit::for_macros);
        fp.hand = hand;
        die_record = Some(record.clone());
        fp.macros = Some(record);
    }
    std::fs::write(
        work.join(KEPT_FLOORPLAN),
        serde_json::to_string_pretty(&fp)? + "\n",
    )?;
    let chip = fp.chip.is_some();
    let (back, dont_use, split) = flow_steps_text(
        env,
        &fp,
        &inputs.cons,
        (
            &inputs.job,
            &inputs.libs.sclibs,
            inputs.libs.black_boxes.as_ref(),
        ),
        (&v.top, &inputs.libs.libertys),
    )?;
    let flow_text = flow_text_with(
        &inputs.job,
        &inputs.libs.sclibs,
        &back,
        inputs.libs.black_boxes.as_ref(),
    )?;
    let flow = work.join("flow.toml");
    let arm = match (from, &files) {
        (true, Some(dir)) => arm_sets_of(env, &flow_text, dir, fp.macro_flow())?,
        _ => super::arm_sets::ArmSets::default(),
    };
    std::fs::write(&flow, flow_text)?;
    let mut sets = set_args_with(
        &v.id,
        &inputs.job.knobs,
        &dont_use,
        env.buffering_kit,
        env.equiv,
    )?;
    sets.extend(super::scan::flow_sets(fp.scan_ports.as_ref()));
    let sets = if split { without_dont_use(sets) } else { sets };
    std::fs::write(work.join("sets.txt"), super::synth::sets_text(&sets))?;
    Ok(Prepared {
        work,
        flow,
        sets,
        macros: fp.macro_flow(),
        macro_record: die_record,
        utilisation: fp.utilisation,
        arm,
        chip,
    })
}

/// The `--set` list of a `--search-from` arm, sorted by [`super::arm_sets::classify`]: the
/// flow text of the run says which steps read each knob and where the search starts.
fn arm_sets_of(
    env: &Env,
    flow_text: &str,
    files: &Path,
    macros: MacroFlow,
) -> Result<super::arm_sets::ArmSets> {
    let reg = sc_app::Registry::standard(&sc_cmd_base::BuildId::from_parts("0.0.0", None, false))
        .map_err(|d| anyhow::anyhow!("registry: {}", d.message))?;
    let flow = sc_app::flow::Flow::parse(flow_text, "flow.toml", &reg)
        .map_err(|d| anyhow::anyhow!("flow: {}", d.message))?;
    let all = flow_steps(env, macros, false);
    let remap_timing = env
        .o
        .extra_sets
        .iter()
        .any(|x| x == "opt.remap_timing.enabled=true");
    let first = all[arm_start(true, &all, remap_timing)?];
    let start = flow
        .steps
        .iter()
        .position(|s| s.path.as_str() == first)
        .with_context(|| format!("the flow has no step `{first}`"))?;
    let (_, stamp) = read_stamp(files)?;
    let frozen: Vec<String> = stamp
        .get("sets")
        .and_then(serde_json::Value::as_array)
        .map(|l| {
            l.iter()
                .filter_map(|x| x.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    super::arm_sets::classify(
        &reg,
        &flow,
        start,
        &env.o.extra_sets,
        &frozen,
        is_timing_set,
    )
}

/// What one run of the flow (at a fixed thread count) found.
struct ThreadOutcome {
    steps: Vec<StepRow>,
    failure: Option<Failure>,
    cells: Option<u64>,
    hpwl_dbu: Option<f64>,
    /// The wirelength after `repair_legal`, after the second repair.
    hpwl_after_repair_dbu: Option<f64>,
    overflow: Option<f64>,
    /// The wirelength of `place_check`, after the clock tree.
    hpwl_after_cts_dbu: Option<f64>,
    /// The clock tree of `cts_report`.
    cts: Option<CtsRow>,
    /// The global route of `groute`.
    route: Option<RouteRow>,
    /// The first routing pass of `droute`.
    detailed: Option<DetailedRow>,
    /// The antenna check of `antenna`.
    antenna: Option<AntennaRow>,
    /// The output of every step that finished and printed one, by step.
    outputs: BTreeMap<String, serde_json::Value>,
    /// The step of the deepest checkpoint this run wrote, when one step finished.
    last_ok: Option<String>,
    /// The step that a limit of time stopped after it stored its checkpoint (`siliconcraft run` ends the
    /// step on the SIGTERM of `measure`, and a step that keeps what it reached, like the
    /// detailed route, stores it): its run folder is kept beside the one of `last_ok`.
    stopped: Option<String>,
}

/// Reads the `overflow` or `hpwl_dbu` field of a step's kept output, when the step has one of
/// those.
fn read_output(step: &str, output: Option<&serde_json::Value>) -> (Option<f64>, Option<f64>) {
    let Some(v) = output else {
        return (None, None);
    };
    match step {
        "global" => (v.get("overflow").and_then(serde_json::Value::as_f64), None),
        "detailed" => (None, v.get("hpwl_dbu").and_then(serde_json::Value::as_f64)),
        _ => (None, None),
    }
}

/// The wirelength after `repair_legal` placed the cells it changed, the last step before the
/// clock tree that moves cells, from its kept output (`legalized`). `None` for any other step
/// and when the step has no output.
fn read_after_repair(step: &str, output: Option<&serde_json::Value>) -> Option<f64> {
    if step != "repair_legal" {
        return None;
    }
    output?
        .get("legalized")?
        .get("hpwl_dbu")
        .and_then(serde_json::Value::as_f64)
}

/// The messages of each code that starts with `prefix` in the text of a step: one for each line
/// that starts a diagnostic (`note[CODE]`, `warning[CODE]`, `error[CODE]`) and `N` for each line
/// `note: N more CODE in the run record`. `TIM0505` is counted by its endpoints: its message
/// starts with their number.
fn code_counts(log: &str, prefix: &str) -> BTreeMap<String, u64> {
    let mut m: BTreeMap<String, u64> = BTreeMap::new();
    for line in log.lines() {
        if let Some(rest) = ["note[", "warning[", "error["]
            .iter()
            .find_map(|p| line.strip_prefix(p))
        {
            let Some((code, text)) = rest.split_once("]: ") else {
                continue;
            };
            if !code.starts_with(prefix) {
                continue;
            }
            let n = if code == "TIM0505" {
                text.split_whitespace()
                    .next()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(1)
            } else {
                1
            };
            *m.entry(code.to_owned()).or_default() += n;
        } else if let Some(rest) = line.strip_prefix("note: ") {
            let mut w = rest.split_whitespace();
            if let (Some(n), Some("more"), Some(code), Some("in")) = (
                w.next().and_then(|n| n.parse::<u64>().ok()),
                w.next(),
                w.next(),
                w.next(),
            ) && code.starts_with(prefix)
            {
                *m.entry(code.to_owned()).or_default() += n;
            }
        }
    }
    m
}

/// A `--set` of the `place.timing` namespace: it goes on the second global placement as a step
/// knob, not on every step.
pub(crate) fn is_timing_set(x: &str) -> bool {
    x.starts_with("place.timing.")
}

/// The `--set` arguments of the options that go on every step: the `--set` of the user except
/// the `place.timing` namespace, then the setup margin of an all-out point.
fn run_set_args(o: &Options, period_ps: Option<u64>, moved: &[String]) -> Vec<String> {
    let mut v = Vec::new();
    if let Some(t) = o.equiv.and_then(|e| e.time_s) {
        v.extend(["--set".to_owned(), format!("equiv.time_s={t}")]);
    }
    for x in o
        .extra_sets
        .iter()
        .filter(|x| !is_timing_set(x) && !super::scan::is_switch(x) && !moved.contains(x))
    {
        v.extend(["--set".to_owned(), x.clone()]);
    }
    if let (Margin::AllOut, Some(p)) = (o.margin, period_ps) {
        let m = all_out_margin_ps(p);
        v.extend(["--set".to_owned(), format!("{SETUP_MARGIN_KNOB}={m}")]);
    }
    v
}

/// Runs every step of the flow, in `run_dir`, at `threads` threads, with a fresh CPU and wall
/// budget per stage of `plan`: a step gets what its stage has left, and a stage that spends more
/// than its CPU budget (or [`WALL_FACTOR`] times it in wall time) fails the run at that step,
/// naming the stage and its budget.
#[allow(
    clippy::too_many_lines,
    reason = "one run of the whole flow in one place, as `synth.rs`'s `run_steps`"
)]
fn run_thread(
    env: &Env,
    v: &Variant,
    p: &Prepared,
    plan: &[Plan],
    threads: u32,
    run_dir: &Path,
    restored: Option<&snapshot::Meta>,
) -> ThreadOutcome {
    std::fs::create_dir_all(run_dir.join("out")).ok();
    let mut sets = p.sets.clone();
    sets.extend(["--set".to_owned(), format!("run.threads={threads}")]);
    sets.extend(run_set_args(env.o, v.period_of(Kit::SKY130), &p.arm.moved));
    let all = flow_steps_of(env, v, p.macros, p.chip)
        .unwrap_or_else(|_| flow_steps(env, p.macros, p.chip));
    let cap_kib = env.mem_cap_mib * 1024;
    let stage_of = budget::stage_of(plan, &all);
    // A design resumed from a snapshot takes what the steps before it carried: their rows, the
    // CPU and wall time spent in each stage (which count against the budgets) and their results.
    let carry = restored.map(|m| m.carry.clone()).unwrap_or_default();
    let resume_at = restored
        .and_then(|m| all.iter().position(|s| *s == m.step))
        .map_or(0, |k| k + 1);
    let mut rows: Vec<StepRow> = carry.steps.clone();
    let (mut cpu_spent, mut wall_spent) = carry.spent(plan.len());
    let mut overflow = carry.overflow;
    let mut hpwl_dbu = carry.hpwl_dbu;
    let mut hpwl_after_repair_dbu = carry.hpwl_after_repair_dbu;
    let mut hpwl_after_cts_dbu = carry.hpwl_after_cts_dbu;
    let mut cts = carry.cts;
    let mut outputs = carry.outputs;
    let mut route = carry.route;
    let mut detailed = carry.detailed;
    let mut antenna = carry.antenna;
    let mut last_ok = restored.map(|m| m.step.clone());
    let mut snap = snapshot_identity(env, v, p, &all)
        .map(|(s, id)| snapshot::Run::new(s, env.root, &p.work, run_dir, id));
    let mut stopped = None;
    let mut failure = None;
    let mut power_failed = false;
    let arm_on = env.o.arm.from.is_some() || env.o.arm.freeze.is_some();
    let remap_timing = env
        .o
        .extra_sets
        .iter()
        .any(|x| x == "opt.remap_timing.enabled=true");
    let start = match arm_start(arm_on, &all, remap_timing) {
        Ok(s) => s,
        Err(e) => {
            let (row, fail) = failed_step("setup", Status::Error, format!("{e:#}"));
            rows.push(row);
            failure = Some(fail);
            all.len()
        }
    };
    let range = arm_range(
        all.len(),
        start,
        env.o.arm.from.is_some(),
        env.o.arm.freeze.is_some(),
    );
    for (i, step) in all
        .iter()
        .enumerate()
        .take(range.end)
        .skip(range.start.max(resume_at))
    {
        if failure.is_some() {
            break;
        }
        let k = stage_of[i];
        let stage = &plan[k];
        let wall_limit = stage.cpu_s * WALL_FACTOR;
        let Some(cpu_left) = seconds_left(stage.cpu_s, cpu_spent[k]) else {
            let why = budget::over_message(stage, cpu_spent[k]);
            let (row, fail) = failed_step(step, Status::Timeout, why);
            rows.push(row);
            failure = Some(fail);
            break;
        };
        let Some(wall_left) = seconds_left(wall_limit, wall_spent[k]) else {
            let why = format!(
                "stage `{}` over its wall limit of {wall_limit} s spent before the step",
                stage.name
            );
            let (row, fail) = failed_step(step, Status::Timeout, why);
            rows.push(row);
            failure = Some(fail);
            break;
        };
        if *step == super::scan::SHIFT_SDC
            && let Err(e) = super::scan::write_shift_sdc(
                &p.work.join(super::scan::SHIFT_SDC_FILE),
                &outputs,
                &env.o.extra_sets,
            )
        {
            let (row, fail) = failed_step(step, Status::Error, format!("{e:#}"));
            rows.push(row);
            failure = Some(fail);
            break;
        }
        let load = load_average();
        let flow = match floorplan_flow(env, p, v, run_dir, step) {
            Ok(f) => f,
            Err(e) => {
                let (row, fail) = failed_step(step, Status::Error, format!("{e:#}"));
                rows.push(row);
                failure = Some(fail);
                break;
            }
        };
        let mut argv = step_argv(env.sc, &flow, &all, i, &sets);
        if env.o.arm.from.is_some()
            && i == start
            && let Some(files) = arm_files_dir(env, &v.id)
            && let Err(e) = frozen_input(&mut argv, &files, all[i - 1])
        {
            let (row, fail) = failed_step(step, Status::Error, format!("{e:#}"));
            rows.push(row);
            failure = Some(fail);
            break;
        }
        argv.push("--print-output".into());
        let measured = measure(
            env.exe,
            run_dir,
            (wall_left, cpu_left),
            cap_kib,
            step,
            &argv,
        );
        let (got, log) = match measured {
            Ok(r) => r,
            Err(e) => {
                let (row, fail) = failed_step(step, Status::Error, format!("{e:#}"));
                rows.push(row);
                failure = Some(fail);
                break;
            }
        };
        cpu_spent[k] += got.cpu_s;
        wall_spent[k] += got.wall_s;
        let mut status = step_status(&got, &log);
        // A step that ended just past the budget (the limit is read every 100 ms) fails too.
        let over = budget::over(stage, cpu_spent[k]);
        if status == Status::Ok && over.is_some() {
            status = Status::Timeout;
        }
        let mut output = step_output_of(status, &log, command_of_step(step));
        if output.is_none() && *step == "droute" {
            output = stopped_route(&run_dir.join(format!("run-{step}")));
        }
        // The constraints of an rtl-bench variant are read and resolved by the synthesis steps:
        // the diagnostics of the timer on them are a result of the variant.
        let mut flat_err = None;
        if status == Status::Ok
            && is_rtl_replay(step)
            && let Some(o) = &output
            && let Err(m) = check_replay_pairing(step, o)
        {
            status = Status::Error;
            flat_err = Some(m);
        }
        if p.chip && matches!(*step, "drc_after" | "timing_flat") && status == Status::Ok {
            let counts = code_counts(&log, "TIM");
            // The constraints are accepted on the flat design: no object of them is missing, so
            // `TIM0103` (a clock that no source reaches) does not occur.
            if *step == "timing_flat" && counts.get("TIM0103").is_some_and(|n| *n > 0) {
                status = Status::Error;
                flat_err = Some(format!(
                    "{} messages TIM0103 on the flat design",
                    counts["TIM0103"]
                ));
            }
            let key = if *step == "drc_after" {
                "constraint_codes"
            } else {
                "constraint_codes_flat"
            };
            outputs.insert(key.to_owned(), serde_json::json!(counts));
        }
        let (step_overflow, step_hpwl) = read_output(step, output.as_ref());
        overflow = overflow.or(step_overflow);
        hpwl_dbu = hpwl_dbu.or(step_hpwl);
        hpwl_after_repair_dbu = hpwl_after_repair_dbu.or(read_after_repair(step, output.as_ref()));
        if let Some(o) = output {
            outputs.insert((*step).to_owned(), o);
        }
        // The clock tree figures are part of the result: a report that cannot give them fails
        // the step.
        let mut read_err = flat_err;
        if status == Status::Ok && *step == "cts_report" {
            match timing::first_json(&log).and_then(cts_row) {
                Ok(r) => cts = Some(r),
                Err(e) => {
                    status = Status::Error;
                    read_err = Some(cts_error(&format!("{e:#}"), &log));
                }
            }
        }
        if status == Status::Ok && (*step == "groute" || *step == FRONT_GRT.0) {
            match timing::first_json(&log).and_then(|j| {
                route_row(
                    j,
                    round1(got.wall_s),
                    round1(got.cpu_s),
                    got.max_rss_kib / 1024,
                )
            }) {
                Ok(r) => route = Some(r),
                Err(e) => {
                    status = Status::Error;
                    read_err = Some(format!("{e:#}"));
                }
            }
        }
        if status == Status::Ok && *step == "droute" {
            match timing::first_json(&log).and_then(|j| {
                detailed_row(
                    j,
                    round1(got.wall_s),
                    round1(got.cpu_s),
                    got.max_rss_kib / 1024,
                )
            }) {
                Ok(r) => detailed = Some(r),
                Err(e) => {
                    status = Status::Error;
                    read_err = Some(format!("{e:#}"));
                }
            }
        }
        if status == Status::Ok && *step == "antenna" {
            match timing::first_json(&log).and_then(|j| {
                antenna_row(
                    j,
                    round1(got.wall_s),
                    round1(got.cpu_s),
                    got.max_rss_kib / 1024,
                )
            }) {
                Ok(r) => antenna = Some(r),
                Err(e) => {
                    status = Status::Error;
                    read_err = Some(format!("{e:#}"));
                }
            }
        }
        if status == Status::Ok && *step == "place_check" && env.cts.is_some() {
            hpwl_after_cts_dbu = timing::first_json(&log)
                .ok()
                .and_then(|j| serde_json::from_str::<serde_json::Value>(j).ok())
                .and_then(|v| v.get("hpwl_dbu").and_then(serde_json::Value::as_f64));
        }
        let (first_error, code) = if let Some(e) = read_err {
            (Some(e), None)
        } else if let (Status::Timeout, Some(o)) = (status, &over) {
            (Some(o.clone()), None)
        } else if status == Status::Ok {
            (None, None)
        } else {
            let (line, code) = first_error_of(&log);
            let limit = match (status, got.killed) {
                (Status::Timeout, Some(Killed::CpuLimit)) => {
                    Some(budget::over_message(stage, cpu_spent[k]))
                }
                (Status::Timeout, _) => Some(format!(
                    "stage `{}` over its wall limit of {wall_limit} s",
                    stage.name
                )),
                (Status::MemoryCap, _) => Some(format!("memory cap of {} MiB", env.mem_cap_mib)),
                _ => None,
            };
            (limit.or(line), code)
        };
        println!(
            "{}: {step} {} {:.1} s wall {:.1} s CPU {} MiB {}",
            v.id,
            status.as_str(),
            got.wall_s,
            got.cpu_s,
            got.max_rss_kib / 1024,
            first_error.as_deref().unwrap_or("")
        );
        rows.push(StepRow {
            step: (*step).to_owned(),
            status,
            wall_s: round1(got.wall_s),
            cpu_s: round1(got.cpu_s),
            max_rss_mib: got.max_rss_kib / 1024,
            sampled_peak_mib: got.sampled_peak_kib / 1024,
            exit_code: got.exit_code,
            signal: got.signal,
            first_error: first_error.clone(),
            loadavg: Some(load),
            phases: phases::read(&run_dir.join(format!("run-{step}"))),
            output_bytes: checkpoint_bytes(&run_dir.join(format!("run-{step}")), step),
        });
        if status == Status::Timeout
            && checkpoint_bytes(&run_dir.join(format!("run-{step}")), step).is_some()
        {
            stopped = Some((*step).to_owned());
        }
        if status != Status::Ok {
            if is_measure_step(step) {
                // A report of the finished design: its row says it failed, and the variant
                // keeps its other results.
                power_failed = true;
                println!(
                    "{}: the measurement step `{step}` failed ({}); the other results of the variant stay",
                    v.id,
                    first_error.as_deref().unwrap_or("no message")
                );
            } else {
                failure = Some(((*step).to_owned(), status, first_error, code));
            }
            break;
        }
        last_ok = Some((*step).to_owned());
        if env.o.stop_after.as_deref() == Some(*step) {
            break;
        }
        if let Some(sn) = snap.as_mut()
            && i + 1 < range.end
        {
            sn.after_step(step, got.wall_s, || snapshot::Carry {
                steps: rows.clone(),
                cpu_spent: cpu_spent.clone(),
                wall_spent: wall_spent.clone(),
                overflow,
                hpwl_dbu,
                hpwl_after_repair_dbu,
                hpwl_after_cts_dbu,
                cts: cts.clone(),
                route: route.clone(),
                detailed: detailed.clone(),
                antenna: antenna.clone(),
                outputs: outputs.clone(),
            });
        }
    }
    if let Some(sn) = snap.as_mut() {
        sn.finish();
    }
    if env.o.arm.freeze.is_some()
        && failure.is_none()
        && start > 0
        && last_ok.as_deref() == Some(all[start - 1])
        && let Err(e) = freeze_checkpoint(env, v, run_dir, all[start - 1])
    {
        let (_, fail) = failed_step("freeze", Status::Error, format!("{e:#}"));
        failure = Some(fail);
    }
    // A freeze that failed or timed out leaves no folder: it would block the next freeze and is
    // no freeze folder for `--search-from`.
    if env.o.arm.freeze.is_some()
        && failure.is_some()
        && let Some(files) = arm_files_dir(env, &v.id)
    {
        let _ = clear_unfinished_freeze(&files);
    }
    let lines = rtl_summary_lines(&outputs);
    if !lines.is_empty() {
        println!("{}: --rtl-trace summary\n{}", v.id, lines.join("\n"));
        let _ = std::fs::write(
            run_dir.join("rtl-trace-summary.txt"),
            lines.join("\n") + "\n",
        );
    }
    let cells = run_finished(&all, last_ok.as_deref(), power_failed)
        .then(|| netlist_cells(env, run_dir))
        .flatten();
    ThreadOutcome {
        steps: rows,
        failure,
        cells,
        hpwl_dbu,
        hpwl_after_repair_dbu,
        overflow,
        hpwl_after_cts_dbu,
        cts,
        route,
        detailed,
        antenna,
        outputs,
        last_ok,
        stopped,
    }
}

/// The snapshots of a variant: what they are of, when the sweep takes them. None for a run that
/// is no plain flow (an arm, a front, a comparison of thread counts, kept steps, a replay or a
/// netlist check read more than the run folder of the last step), and for a sweep without
/// `--snapshots`.
fn snapshot_identity<'a>(
    env: &Env<'a>,
    v: &Variant,
    p: &Prepared,
    all: &[&str],
) -> Option<(&'a snapshot::Session, snapshot::Identity)> {
    let o = env.o;
    let plain = env.tag.is_none()
        && !o.compare
        && o.front == FrontMode::Off
        && o.arm.from.is_none()
        && o.arm.freeze.is_none()
        && o.keep_steps.is_empty()
        && o.rtl_trace.is_none()
        && o.equiv.is_none();
    let session = env.snap.filter(|_| plain)?;
    let flow = std::fs::read_to_string(&p.flow).ok()?;
    let sets = std::fs::read_to_string(p.work.join("sets.txt")).ok()?;
    Some((
        session,
        snapshot::identity(session, &v.id, &[&flow, &sets], all),
    ))
}

/// Whether the flow ran to its end: the last step ran, or a measurement step (the power report or
/// a step of `--rtl-trace`) failed after the others (a report of the finished design, so the
/// netlist and the other results are complete).
fn run_finished(all: &[&str], last_ok: Option<&str>, power_failed: bool) -> bool {
    let next = last_ok
        .and_then(|l| all.iter().position(|s| *s == l))
        .and_then(|i| all.get(i + 1));
    last_ok == all.last().copied() || (power_failed && next.is_some_and(|s| is_measure_step(s)))
}

/// The cell count of the netlist a finished run wrote.
fn netlist_cells(env: &Env, run_dir: &Path) -> Option<u64> {
    let text = std::fs::read_to_string(run_dir.join("out/netlist.v")).ok()?;
    design_totals(&text, env.areas).ok().map(|t| t.cells)
}

/// The flow file for `step`. The `floorplan` step of a variant with macros gets the utilisation
/// that makes the core the macro footprint plus the cells at the kit utilisation
/// ([`super::die`]), from the netlist the synthesis wrote; every other step, and a variant with
/// no macro, reads the flow file as written.
fn floorplan_flow(
    env: &Env,
    p: &Prepared,
    v: &Variant,
    run_dir: &Path,
    step: &str,
) -> Result<PathBuf> {
    let flow = floorplan_flow_of(
        env.areas,
        p,
        run_dir,
        step,
        arm_files_dir(env, &v.id).as_deref(),
    )?;
    if p.arm.knobs.is_empty() {
        return Ok(flow);
    }
    // The knobs of an arm sit on the steps from the first search step on, so the steps before it
    // keep the hash of the freeze.
    let text = super::arm_sets::with_step_knobs(&read(&flow)?, &p.arm.knobs)?;
    let out = std::path::absolute(run_dir.join("flow-arm.toml"))?;
    std::fs::write(&out, text)?;
    Ok(out)
}

/// [`floorplan_flow`] on the kit cells.
fn floorplan_flow_of(
    areas: &LibCells,
    p: &Prepared,
    run_dir: &Path,
    step: &str,
    files: Option<&Path>,
) -> Result<PathBuf> {
    // In an arm the flow file of the steps after the floorplan sits beside the frozen checkpoint,
    // so `--search-from`, which skips the floorplan, runs the flow the freeze ran.
    let patched = files.unwrap_or(run_dir).join("flow-floorplan.toml");
    // A hand floorplan gives the die, so there is no utilisation to set.
    let (Some(m), "floorplan", false) = (&p.macro_record, step, p.macros == MacroFlow::Hand) else {
        // The steps after the floorplan read the flow file it ran with: the chain hash of a
        // step holds the parameters of every step before it.
        return Ok(if p.macro_record.is_some() && patched.is_file() {
            patched
        } else {
            p.flow.clone()
        });
    };
    // The channel is reserved by the macro placer only.
    let channel = match (&m.placer, m.placement.is_some(), m.channel_um) {
        (Some(_), false, Some(c)) => c,
        _ => [0.0, 0.0],
    };
    let text = std::fs::read_to_string(run_dir.join("out/netlist.v"))
        .context("cannot read the netlist for the die")?;
    let (cells, uses) = super::die::macro_uses(&text, areas, &m.lefs)?;
    let Some(u) =
        super::die::effective_utilisation(cells, &uses, m.halo_um, channel, p.utilisation)
    else {
        return Ok(p.flow.clone());
    };
    println!(
        "floorplan: {} macros, cells {cells:.0} um2, floorplan.init utilisation {u:.6}",
        uses.iter().map(|m| m.count).sum::<u64>()
    );
    let flow_text = std::fs::read_to_string(&p.flow)?;
    std::fs::write(&patched, super::die::with_utilisation(&flow_text, u)?)?;
    Ok(patched)
}

/// The macro record of a run and its hand floorplan. `--macro-def` and `--macro-placer` replace
/// the whole hand floorplan of the data, die included; with it the DEF of the data places the
/// macros and no placer runs.
fn macro_record(
    env: &Env,
    data: &super::macros::MacroData,
    id: &str,
    views: &super::macros::VariantViews,
) -> Result<(Option<HandRecord>, MacroRecord)> {
    let hand = if env.o.macro_def.is_none() && env.o.macro_placer.is_none() {
        data.hand_floorplan(id, env.o.kit, env.root)?
    } else {
        None
    };
    let placer = if hand.is_some() {
        None
    } else {
        macro_placer(env.o, &data.placer)
    };
    let placement = hand
        .as_ref()
        .map(|h| h.def.clone())
        .or_else(|| env.o.macro_def.clone());
    let record = MacroRecord {
        halo_um: views.halo_um,
        lefs: views.files.values().map(|f| f.0.clone()).collect(),
        libertys: views.files.values().map(|f| f.1.clone()).collect(),
        placement,
        placer,
        channel_um: Some(views.channel_um),
    };
    let hand = hand.map(|h| HandRecord {
        die_um: h.die_um,
        core_um: h.core_um,
        blockages: h.blockage_rects_um,
        pin_rules: h.pin_rules,
        pin_method: h.pin_method,
        step_knobs: h.step_knobs,
    });
    Ok((hand, record))
}

/// The first 32 hex digits of the SHA-256 of a step's checkpoint or alias file in `run_dir`,
/// `None` when the step wrote neither (it did not run, or the run failed before it).
fn checkpoint_hash(run_dir: &Path, step: &str) -> Option<String> {
    let dir = run_dir.join(format!("run-{step}")).join("checkpoints");
    for ext in ["sckpt", "alias"] {
        if let Ok(bytes) = std::fs::read(dir.join(format!("{step}.{ext}"))) {
            return Some(sha256_hex(&bytes)[..32].to_owned());
        }
    }
    None
}

/// The first step whose checkpoint hash differs between the two run directories, among the
/// steps both runs finished.
fn checkpoint_mismatch(all: &[&str], a: &Path, b: &Path) -> Option<String> {
    all.iter().find_map(
        |step| match (checkpoint_hash(a, step), checkpoint_hash(b, step)) {
            (Some(x), Some(y)) if x != y => Some((*step).to_owned()),
            _ => None,
        },
    )
}

/// True when two files differ in bytes, or one can be read and the other cannot. Two files that
/// neither run wrote are equal.
fn file_differs(a: &Path, b: &Path) -> bool {
    match (std::fs::read(a), std::fs::read(b)) {
        (Ok(x), Ok(y)) => x != y,
        (Err(_), Err(_)) => false,
        _ => true,
    }
}

/// The reason the two runs of the flow disagree, when they do: one run finished and the other
/// did not, both failed but at different steps, the cells or the HPWL differ, or a checkpoint
/// hash differs among the steps both runs finished. Two runs that failed at the same step are
/// not flagged here: their failure already carries the row's status.
fn compare_runs(
    all: &[&str],
    a: &ThreadOutcome,
    a_dir: &Path,
    b: &ThreadOutcome,
    b_dir: &Path,
) -> Option<String> {
    if a.failure.is_some() != b.failure.is_some() {
        return Some("the flow finished at one thread count and not the other".to_owned());
    }
    if let (Some(af), Some(bf)) = (&a.failure, &b.failure)
        && af.0 != bf.0
    {
        return Some(format!(
            "the flow failed at different steps at 1 and N threads: `{}` and `{}`",
            af.0, bf.0
        ));
    }
    if a.cells != b.cells {
        return Some(format!(
            "cells differ: {:?} at 1 thread, {:?} at N",
            a.cells, b.cells
        ));
    }
    if a.hpwl_after_repair_dbu != b.hpwl_after_repair_dbu {
        return Some(format!(
            "HPWL after the second repair differs: {:?} at 1 thread, {:?} at N",
            a.hpwl_after_repair_dbu, b.hpwl_after_repair_dbu
        ));
    }
    if a.cts != b.cts || a.hpwl_after_cts_dbu != b.hpwl_after_cts_dbu {
        return Some(format!(
            "clock tree differs: {:?} and {:?} dbu at 1 thread, {:?} and {:?} dbu at N",
            a.cts, a.hpwl_after_cts_dbu, b.cts, b.hpwl_after_cts_dbu
        ));
    }
    if a.route.as_ref().map(RouteRow::figures) != b.route.as_ref().map(RouteRow::figures) {
        return Some(format!(
            "global route differs: {:?} at 1 thread, {:?} at N",
            a.route.as_ref().map(RouteRow::figures),
            b.route.as_ref().map(RouteRow::figures)
        ));
    }
    if a.hpwl_dbu != b.hpwl_dbu {
        return Some(format!(
            "HPWL differs: {:?} dbu at 1 thread, {:?} dbu at N",
            a.hpwl_dbu, b.hpwl_dbu
        ));
    }
    for (name, what) in [
        (KEPT_NETLIST, "netlist"),
        (KEPT_DEF, "placed DEF"),
        (KEPT_GUIDES, "route guides"),
    ] {
        if file_differs(&a_dir.join("out").join(name), &b_dir.join("out").join(name)) {
            return Some(format!("the {what} differs at 1 and N threads"));
        }
    }
    checkpoint_mismatch(all, a_dir, b_dir)
        .map(|step| format!("checkpoint hash of `{step}` differs at 1 and N threads"))
}

/// Copies a file the kept run wrote (`<kept>/out/<name>`) to `work/<name>`, where `clean_kept` does
/// not delete it. `Ok(false)` when the run wrote none (it failed before that step).
fn keep_output(kept: &Path, work: &Path, name: &str) -> std::io::Result<bool> {
    let from = kept.join("out").join(name);
    if !from.is_file() {
        return Ok(false);
    }
    std::fs::copy(from, work.join(name))?;
    Ok(true)
}

/// Deletes every `run-<step>` directory of `dir` but `keep`'s, and `out/`. Each step of this
/// harness runs as its own `siliconcraft run` process with its own `--run-dir` (never several steps of
/// one `--run-dir`), so a step's checkpoint is never the small alias of a query step that
/// shares its database with the run before it (`StepStore::alias` needs the input "held by
/// this run"): every kept step's checkpoint is a full, self-contained copy of the database,
/// openable on its own, and keeping one is enough.
fn clean_kept(dir: &Path, keep: &[&str]) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(step) = name.strip_prefix("run-")
            && !keep.contains(&step)
        {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let _ = std::fs::remove_dir_all(dir.join("out"));
}

/// The runs of a variant: `(threads, folder)`; 1 thread, then `threads` when it is more than 1,
/// or only `threads` unless `compare`.
fn run_dirs(work: &Path, threads: u32, compare: bool) -> Vec<(u32, PathBuf)> {
    let n = (threads, work.join(format!("t{threads}")));
    if !compare {
        vec![n]
    } else if threads > 1 {
        vec![(1, work.join("t1")), n]
    } else {
        vec![(1, work.join("t1"))]
    }
}

/// Runs one variant through the flow at `env.o.threads` (and, with `env.o.compare`, at 1 thread
/// first, comparing the two runs); keeps the checkpoint and the written files of the last run
/// and deletes the rest.
#[allow(
    clippy::too_many_lines,
    reason = "the setup, the two runs, the determinism check and the row in one place"
)]
fn run_variant(env: &Env, v: &Variant) -> Row {
    println!("{}: run ({} cells)", v.id, v.cells);
    let load_start = load_average();
    let work = work_dir(env, &v.id);
    let period = v.period_ps(env.o.kit, env.o.period_ps);
    let prepared = match &period {
        Ok(p) => prepare(env, v, p.as_ref()),
        Err(e) => Err(anyhow::anyhow!("{e:#}")),
    };
    let period = period.ok().flatten();
    let prepared = prepared.and_then(|p| {
        let all = flow_steps_of(env, v, p.macros, p.chip)?;
        let plan = match env.o.cpu_limit_s {
            Some(c) => budget::whole(all[0], c),
            None => env.budgets.plan(env.o.kit.entry_name(), &v.id, &all)?,
        };
        let plan = if env.shared {
            budget::shared(plan)
        } else {
            plan
        };
        Ok((p, plan))
    });
    let prepared = match prepared {
        Err(e) => {
            let (row, fail) = failed_step("setup", Status::Error, format!("{e:#}"));
            let (step, status, first_error, error_code) = fail;
            return Row {
                design_id: v.id.clone(),
                cells_estimate: v.cells,
                status,
                until: env.o.stage_of(&v.id).map(str::to_owned),
                failed_step: Some(step),
                first_error,
                error_code,
                cells: None,
                hpwl_dbu: None,
                hpwl_after_repair_dbu: None,
                overflow: None,
                hpwl_after_cts_dbu: None,
                cts: None,
                route: None,
                detailed: None,
                antenna: None,
                outputs: BTreeMap::new(),
                stages: Vec::new(),
                runs: vec![ThreadRun {
                    threads: 1,
                    steps: vec![row],
                    wall_s: 0.0,
                    cpu_s: 0.0,
                    max_rss_mib: 0,
                    sampled_peak_mib: 0,
                }],
                kept_step: None,
                loadavg_start: load_start,
                loadavg_end: load_average(),
                log_dir: work
                    .strip_prefix(env.root)
                    .unwrap_or(&work)
                    .to_string_lossy()
                    .into_owned(),
                clock_period_ps: period.as_ref().map(|p| p.ps),
                period_source: period.map(|p| p.source),
                front_index: None,
                setup_margin_ps: None,
                beside: 0,
                resumed: None,
                equiv: None,
            };
        }
        Ok(p) => p,
    };
    let (prepared, plan) = prepared;
    let all = flow_steps_of(env, v, prepared.macros, prepared.chip)
        .unwrap_or_else(|_| flow_steps(env, prepared.macros, prepared.chip));
    let to = env
        .o
        .stage_of(&v.id)
        .or_else(|| env.budgets.last_stage(&all))
        .map(str::to_owned);
    let dirs = run_dirs(&prepared.work, env.o.threads, env.o.compare);
    let two_runs = dirs.len() > 1;
    // A snapshot of the design from an earlier attempt of this commit, only for the plain flow
    // with one run (`snapshot_identity`): the run goes on after its last step.
    let restored = snapshot_identity(env, v, &prepared, &all)
        .filter(|_| !two_runs)
        .and_then(|(s, id)| snapshot::restore(s, env.root, &prepared.work, &dirs[0].1, &id));
    let outcomes: Vec<ThreadOutcome> = dirs
        .iter()
        .map(|(threads, dir)| {
            run_thread(env, v, &prepared, &plan, *threads, dir, restored.as_ref())
        })
        .collect();
    let resumed = restored.as_ref().map(|m| ResumedRow {
        after_step: m.step.clone(),
        earlier_wall_s: round1(m.carry.steps.iter().map(|s| s.wall_s).sum()),
        earlier_cpu_s: round1(m.carry.steps.iter().map(|s| s.cpu_s).sum()),
    });
    let determinism_mismatch = two_runs
        .then(|| compare_runs(&all, &outcomes[0], &dirs[0].1, &outcomes[1], &dirs[1].1))
        .flatten();
    let kept = outcomes.len() - 1;
    let kept_step = outcomes[kept].last_ok.clone();
    for name in KEPT_OUTPUTS {
        if let Err(e) = keep_output(&dirs[kept].1, &work, name) {
            println!("{}: cannot keep {name}: {e}", v.id);
        }
    }
    // The verdict and the files of the netlist check stay with the logs, whatever the check ended
    // with; the cleanup below deletes `out/`.
    let equiv = env
        .o
        .equiv
        .and_then(|_| super::synth::kept_equiv(&dirs[kept].1, &work));
    // No step name is the empty string, so this clears every `run-*` folder (and `out/`) of
    // the kept run when none of its steps finished.
    let mut keep: Vec<&str> = vec![kept_step.as_deref().unwrap_or("")];
    keep.extend(env.o.keep_steps.iter().map(String::as_str));
    keep.extend(outcomes[kept].stopped.as_deref());
    // The kept checkpoint of the last step holds a replay annotation: keep the vectorless one.
    if env.o.rtl_trace.is_some() {
        keep.push(POWER_STEP.0);
    }
    // The identity check reads the run folders before they are deleted (a no-op otherwise).
    super::identity::capture(
        &work
            .strip_prefix(env.logs)
            .unwrap_or(&work)
            .to_string_lossy(),
        &dirs[kept].1,
        &all,
    );
    clean_kept(&dirs[kept].1, &keep);
    if !two_runs {
        // Nothing to compare against; the run folder cleaned above is the only one.
    } else if let Some(reason) = &determinism_mismatch {
        println!("{}: determinism: {reason}", v.id);
    }
    // The other run (not kept) is deleted whole: it served the comparison above only.
    for (i, (_, dir)) in dirs.iter().enumerate() {
        if i != kept {
            let _ = std::fs::remove_dir_all(dir);
        }
    }
    let runs: Vec<ThreadRun> = dirs
        .iter()
        .zip(&outcomes)
        .map(|((threads, _), o)| ThreadRun {
            threads: *threads,
            steps: o.steps.clone(),
            wall_s: round1(o.steps.iter().map(|s| s.wall_s).sum()),
            cpu_s: round1(o.steps.iter().map(|s| s.cpu_s).sum()),
            max_rss_mib: o.steps.iter().map(|s| s.max_rss_mib).max().unwrap_or(0),
            sampled_peak_mib: o
                .steps
                .iter()
                .map(|s| s.sampled_peak_mib)
                .max()
                .unwrap_or(0),
        })
        .collect();
    let (status, failed_step, first_error, error_code) =
        match (&determinism_mismatch, &outcomes[kept].failure) {
            (Some(reason), _) => (
                Status::Error,
                Some("determinism".to_owned()),
                Some(reason.clone()),
                None,
            ),
            (None, Some((step, status, error, code))) => {
                (*status, Some(step.clone()), error.clone(), code.clone())
            }
            (None, None) => (Status::Ok, None, None, None),
        };
    let mut row = Row {
        design_id: v.id.clone(),
        cells_estimate: v.cells,
        status,
        until: to,
        failed_step,
        first_error,
        error_code,
        cells: outcomes[kept].cells,
        hpwl_dbu: outcomes[kept].hpwl_dbu,
        hpwl_after_repair_dbu: outcomes[kept].hpwl_after_repair_dbu,
        overflow: outcomes[kept].overflow,
        hpwl_after_cts_dbu: outcomes[kept].hpwl_after_cts_dbu,
        cts: outcomes[kept].cts.clone(),
        route: outcomes[kept].route.clone(),
        detailed: outcomes[kept].detailed.clone(),
        antenna: outcomes[kept].antenna.clone(),
        outputs: outcomes[kept].outputs.clone(),
        stages: budget::stage_rows(
            &plan,
            &all,
            &outcomes[kept]
                .steps
                .iter()
                .map(|s| (s.step.as_str(), s.cpu_s, s.wall_s))
                .collect::<Vec<_>>(),
        ),
        runs,
        kept_step,
        loadavg_start: load_start,
        loadavg_end: load_average(),
        log_dir: work
            .strip_prefix(env.root)
            .unwrap_or(&work)
            .to_string_lossy()
            .into_owned(),
        clock_period_ps: period.as_ref().map(|p| p.ps),
        period_source: period.map(|p| p.source),
        front_index: None,
        setup_margin_ps: None,
        beside: 0,
        resumed,
        equiv,
    };
    front_run::judge_clock_row(env, v, &mut row);
    row
}

/// The commit and whether the tree has changes, from `git` run with the given arguments.
pub(crate) fn source_state(git: impl Fn(&[&str]) -> String) -> (String, bool) {
    let dirty = !git(&DIRTY_ARGS).is_empty();
    (git(&["rev-parse", "HEAD"]), dirty)
}

/// The memory the running designs may use together, in MiB: the explicit `--mem-cap` (at most
/// the memory of the host), else the memory of the host, less an eighth for the system when
/// `jobs` is more than 1. The per-step cap of a design comes from it (`schedule`).
fn resolve_total_cap(total_mib: u64, jobs: usize, explicit: Option<u64>) -> Result<u64> {
    match explicit {
        None if jobs <= 1 => Ok(total_mib),
        None => Ok(total_mib - total_mib / 8),
        Some(cap) if cap <= total_mib => Ok(cap),
        Some(cap) => bail!(
            "--mem-cap {} GiB is above the {} GiB of the host",
            cap / 1024,
            total_mib / 1024
        ),
    }
}

/// Runs `f(0)` to `f(count - 1)`, `jobs` at a time, and calls `done` with each result as it
/// finishes; the results are in index order. Duplicated from `synth.rs`'s `run_parallel`
/// (private there): see the module doc.
#[allow(
    clippy::disallowed_methods,
    reason = "the threads only wait for independent processes; the rows are put back in index order"
)]
fn run_parallel<T: Send>(
    count: usize,
    jobs: usize,
    f: impl Fn(usize) -> T + Sync,
    done: impl Fn(&T) + Sync,
) -> Vec<T> {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    let next = AtomicUsize::new(0);
    let slots: Mutex<Vec<Option<T>>> = Mutex::new((0..count).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..jobs.clamp(1, count.max(1)) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::SeqCst);
                    if i >= count {
                        break;
                    }
                    let r = f(i);
                    done(&r);
                    if let Ok(mut g) = slots.lock() {
                        g[i] = Some(r);
                    }
                }
            });
        }
    });
    slots
        .into_inner()
        .map(|v| v.into_iter().flatten().collect())
        .unwrap_or_default()
}

/// `(design id, status)` of the rows of a sweep, for `--summary`.
fn pairs(s: &Sweep) -> Vec<(String, String)> {
    s.rows
        .iter()
        .map(|r| (r.design_id.clone(), r.status.as_str().to_owned()))
        .collect()
}

/// The variant as the place and route flow runs it: with the top of its source copy when the copy
/// defines one (`pnr_top` of the `[[source]]` row). The memory-stub copy of cva6.default holds the
/// wrapper `cva6_noprobe`: `rvfi_probes_o` is verification-only (the RTL says it may be left open)
/// and the coprocessor interface is unused in the default configuration, so a chip has neither as
/// pins.
fn pnr_variant(v: &rtl_bench::Variant) -> rtl_bench::Variant {
    let mut v = v.clone();
    v.top = v.pnr_top().to_owned();
    v
}

/// Why variant `v` does not run place and route in this sweep, if it does not: `sram` is whether it
/// has views of the sram generator and `chip` whether it has a chip floorplan for the kit; `placed`
/// is whether it runs to the placement or further (a variant that stops before has no floorplan,
/// so its macros and its chip floorplan do not matter). A
/// variant that `--variant` names runs, whatever its row says (`pnr`), but not without a model for
/// its macros.
fn pnr_skip_reason(
    v: &rtl_bench::Variant,
    sram: bool,
    chip: bool,
    o: &Options,
    placed: bool,
) -> Option<String> {
    if !v.blocks.is_empty() {
        Some("blocks: synthesis only".to_owned())
    } else if !v.pnr && !o.variants.contains(&v.id) {
        Some("the pnr target does not apply".to_owned())
    } else if placed && !v.macros.is_empty() && !sram && !chip {
        Some(format!(
            "no row for {} in {} for its memory macros",
            o.kit.id(),
            chip::FLOORPLAN
        ))
    } else if placed && chip && (o.record || o.compare) {
        Some("the chip floorplan takes neither --record nor pnr-determinism".to_owned())
    } else {
        None
    }
}

/// The variants to run and the ones skipped with the reason: those of the manifest that run place
/// and route (`pnr` of their row in `bench/corpus/rtl-bench-periods.toml`) and have a clock
/// period for the kit. A variant with memory macros that has no views of the sram generator needs
/// the chip floorplan of its row in `bench/corpus/rtl-bench-floorplan.toml`; a chip floorplan
/// takes neither `--record` nor `pnr-determinism`.
///
/// A variant that `--variant` or the nightly list names and that cannot run is an error, not a
/// skip.
///
/// # Errors
/// The manifest differs from the package, or a named variant cannot run.
fn select_variants(root: &Path, pkg: &Path, o: &Options) -> Result<(Vec<Variant>, Vec<Skipped>)> {
    select_from(&rtl_bench::checked_manifest(root, pkg)?, pkg, o)
}

/// [`select_variants`] on a manifest that is already read and checked.
fn select_from(
    rtl: &rtl_bench::Manifest,
    pkg: &Path,
    o: &Options,
) -> Result<(Vec<Variant>, Vec<Skipped>)> {
    let (all, mut skipped) = select_in(&rtl.variant, &o.variants, o.max_cells, &o.max_size)?;
    let chips = chip::ChipData::builtin()?;
    let views = super::macros::MacroData::builtin()?;
    let budgets = budget::Budgets::load()?;
    let mut run = Vec::new();
    for v in all {
        let row = chips.row(&v.id, o.kit).is_some();
        let placed = match o.stage_of(&v.id) {
            Some(stage) => !budgets.before(stage, budget::PLACEMENT)?,
            None => true,
        };
        if let Some(reason) = pnr_skip_reason(v, views.has_views(&v.id), row, o, placed) {
            skipped.push(Skipped {
                design_id: v.id.clone(),
                reason,
            });
            continue;
        }
        run.push(pnr_variant(v));
    }
    let (run, more) = with_period(run, o.kit, o.period_ps);
    skipped.extend(more);
    let (mut run, more) = super::select::without_listed_files_options(
        run,
        pkg,
        &super::select::ListedFiles {
            period_ps: o.period_ps.is_some(),
            front: o.front.measures(),
            scan: super::scan::on(&o.extra_sets),
            placed_order: o.buffer_order_given && o.buffer_order == BufferOrder::Placed,
        },
    );
    skipped.extend(more);
    super::select::refuse_named(&o.variants, &skipped)?;
    // The small designs first, the ones of unknown size last: a stopped job has the most rows.
    run.sort_by_key(|v| (v.cells == 0, v.cells));
    Ok((run, skipped))
}

/// The clock tree data and the wire estimate of the flow on `kit`: the estimate of
/// [`crate::pulp::kit_wire::flow_wire`] for the clock tree steps and the timing steps, where the
/// clock tree data of [`super::kit::cts_kit`] carries the platform estimate.
fn flow_cts_and_wire(
    config: &str,
    kit: Kit,
) -> Result<(Option<CtsKit>, Option<crate::pulp::kit_wire::WireRc>)> {
    let wire = crate::pulp::kit_wire::flow_wire_or_layers(config, kit)?;
    // The clock tree steps need the rows; a kit with clock tree data and none is an error.
    let cts = match (super::kit::cts_kit(config, kit)?, wire) {
        (Some(mut c), Some(w)) => {
            c.wire = w;
            Some(c)
        }
        (Some(_), None) => bail!("kit {} has clock tree data but no wire rows", kit.id()),
        (None, _) => None,
    };
    Ok((cts, wire))
}

/// Creates the folder of a variant. A resumed sweep empties it first: it runs only variants without
/// a row, so what is there is of a run that was cut off, and a step refuses a run folder that is
/// not empty.
fn open_work_dir(work: &Path, resume: bool) -> Result<()> {
    if resume && work.exists() {
        std::fs::remove_dir_all(work).with_context(|| format!("clearing {}", work.display()))?;
    }
    std::fs::create_dir_all(work).with_context(|| format!("creating {}", work.display()))
}

/// The run folder of the sweep of a commit, relative to the workspace root: the folder name is
/// the commit time and the target, so every attempt of a nightly on that commit has the same one
/// (`--run-dir`, `--resume`, `bench rows`).
pub(crate) fn run_dir_of(commit_secs: u64, kit: Kit) -> PathBuf {
    PathBuf::from(super::set::LOGS_DIR).join(format!("{}-{}", utc_stamp(commit_secs), target(kit)))
}

/// Prints the run folder of the sweep on `sha` (`bench corpus pnr-dir`).
///
/// # Errors
/// The commit is unknown.
pub(crate) fn print_run_dir(root: &Path, sha: &str, kit: Kit) -> Result<()> {
    let secs = git(root, &["show", "-s", "--format=%ct", sha]);
    let secs: u64 = secs
        .parse()
        .with_context(|| format!("no commit time for `{sha}`"))?;
    println!("{}", run_dir_of(secs, kit).display());
    Ok(())
}

/// Writes the result file of a sweep that was stopped from the head and the rows of its run
/// folder (`bench corpus pnr-assemble`), and its summary. A sweep that has its result file does
/// nothing.
pub(crate) fn assemble(
    root: &Path,
    dir: &Path,
    record: bool,
    summary_out: Option<&Path>,
) -> Result<()> {
    let mut sweep = rows::assemble(dir)?;
    let Some(out_dir) = super::results::output_dir_of(root, false, record)? else {
        bail!("no folder for the result file");
    };
    let file = out_dir
        .join(&sweep.target_id)
        .join(format!("{}.json", sweep.id));
    if file.exists() {
        println!(
            "{} exists: the sweep ended, nothing to assemble",
            file.display()
        );
        return Ok(());
    }
    println!(
        "{}: {} rows, {} designs not run",
        sweep.id,
        sweep.rows.len(),
        sweep.missing.len()
    );
    sweep.carry_issues(&out_dir);
    let path = sweep.write(&out_dir)?;
    println!(
        "wrote {}",
        path.strip_prefix(root).unwrap_or(&path).display()
    );
    if let Some(out) = summary_out {
        summary::write(
            root,
            out,
            &sweep.target_id,
            &path,
            &pairs(&sweep),
            &sweep.notes(),
            |t| Ok(pairs(&Sweep::parse(t)?)),
        )?;
    }
    Ok(())
}

/// Runs the sweep and returns the folder of its logs.
#[allow(
    clippy::disallowed_methods,
    reason = "the sweep id is the UTC start time"
)]
#[allow(
    clippy::too_many_lines,
    reason = "the sweep set-up and the result file in one place, as `synth.rs`'s `run`"
)]
pub(crate) fn run(root: &Path, o: &Options) -> Result<PathBuf> {
    if o.extra_sets.iter().any(|x| x.starts_with("run.threads=")) {
        bail!("--set run.threads is refused: the thread count is the option --threads");
    }
    if o.compare && o.threads < 2 {
        bail!("pnr-determinism compares 1 thread with N threads: --threads must be 2 or more");
    }
    if o.record && !o.extra_sets.is_empty() {
        bail!("--record does not take --set: a recorded run uses the default knobs");
    }
    if o.record && o.period_ps.is_some() {
        bail!("--record does not take --period-ps: a recorded run uses the period of the manifest");
    }
    if o.record && o.cpu_limit_s.is_some() {
        bail!(
            "--record does not take --cpu-limit: a recorded run uses the stage budgets of {}",
            budget::BUDGETS
        );
    }
    check_buffer_order(o, false)?;
    front_run::check_options(o)?;
    check_arm(o)?;
    if o.flow != Flow::Ours {
        bail!("`run` is the flow of ours; `run_flow` dispatches the other flows");
    }
    if o.record && o.macro_def.is_some() {
        bail!("--record does not take --macro-def: a recorded run places its own macros");
    }
    if o.record && o.macro_placer.is_some() {
        bail!(
            "--record does not take --macro-placer: a recorded run uses the flow's own macro steps"
        );
    }
    if o.macro_def.is_some() && o.macro_placer.as_deref().is_some_and(|p| p != MIXED) {
        bail!("--macro-def and --macro-placer are two sources of macro positions; give one");
    }
    let budgets = budget::Budgets::load()?;
    let pkg = crate::pulp::set::package()?;
    let (variants, skipped) = select_variants(root, &pkg, o)?;
    check_arm_folders(o, &variants)?;
    // The compiled library of the kit is one file of the checkout, built again by every run with
    // the binary of the run, so two arms of one checkout, whose binaries may differ, must not run
    // at the same time (a run that is no arm does not take the lock). A full-flow run with `--sc`
    // builds the same file with its own binary, so it takes the lock too.
    let _library_lock = (o.arm.freeze.is_some() || o.arm.from.is_some() || o.arm.sc.is_some())
        .then(|| lock_library(root))
        .transpose()?;
    let out_dir = super::results::output_dir_of(root, o.dry, o.record)?;
    for s in &skipped {
        println!("skip {}: {}", s.design_id, s.reason);
    }
    let workers = std::env::var("SC_WORKERS")
        .context("SC_WORKERS is not set; run inside `nix develop .#synth`")?;
    let (commit, dirty) = source_state(|args| git(root, args));
    let plain_sc = match &o.arm.sc {
        Some(p) => std::fs::canonicalize(p).with_context(|| format!("--sc {}", p.display()))?,
        None => crate::ref_designs::sc_binary(root)?,
    };
    let kit = super::kit::prepare(root, o.kit, &plain_sc)?;
    let front_ctx = if o.front.measures() {
        let config = std::fs::read_to_string(root.join(crate::pulp::kit_table::CONFIG))
            .with_context(|| crate::pulp::kit_table::CONFIG.to_owned())?;
        if super::kit::route_kit(&config, o.kit)?.is_none() {
            bail!(
                "--front and --min-search route the measuring point: the kit has no routing data"
            );
        }
        Some(front_run::context(o.kit, &kit.libertys)?)
    } else {
        None
    };
    // A whole run of our flow gets the clock section of the judge when the judge is there; a
    // shell without it says so once and the rows have no `clock_tree` output.
    let clock_ctx = if o.flow == Flow::Ours && o.front == FrontMode::Off {
        match front_run::context(o.kit, &kit.libertys) {
            Ok(c) => Some(c),
            Err(e) => {
                println!(
                    "no clock-tree judge, rows get no `{}`: {e:#}",
                    front_run::CLOCK_OUTPUT
                );
                None
            }
        }
    } else {
        None
    };
    let tracks = super::kit::track_rules(root, o.kit)?;
    let sc = plain_sc;
    let tap = super::kit::tap_kit(
        &std::fs::read_to_string(root.join(crate::pulp::kit_table::CONFIG))
            .with_context(|| crate::pulp::kit_table::CONFIG.to_owned())?,
        o.kit,
    )?;
    let config = std::fs::read_to_string(root.join(crate::pulp::kit_table::CONFIG))
        .with_context(|| crate::pulp::kit_table::CONFIG.to_owned())?;
    let (cts, flow_wire) = flow_cts_and_wire(&config, o.kit)?;
    let timer_knobs = crate::pulp::kit_wire::step_knobs_of(flow_wire.as_ref())?;
    if cts.is_none() {
        println!("note: kit has no clock tree data (`cts_cells`): the flow stops after placement");
    }
    let place_density = super::kit::place_density(&config, o.kit)?;
    let route = super::kit::route_kit(&config, o.kit)?;
    if route.is_none() {
        println!("note: kit has no routing data (`route_tile_um`): the flow does not route");
    }
    let pdn = super::kit::pdn_kit(&config, o.kit)?;
    if pdn.is_none() {
        println!("note: kit has no power grid data (`pdn`): the flow builds no grid");
    }
    let areas = liberty_files_cells(&kit.libertys)?;
    let dont_use = kit.dont_use.clone();
    let synth_dont_use = kit.synth_dont_use.clone();
    let version = read(&pkg.join("VERSION"))?.trim().to_owned();
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let target_id = if o.margin == Margin::AllOut {
        ALL_OUT_TARGET
    } else {
        target_for(o.flow, o.kit, o.front)
    };
    let mut sweep_id = format!("{}-{target_id}", utc_stamp(secs));
    if o.resume && o.logs.is_none() {
        bail!("--resume needs --run-dir: the folder of the rows of the earlier run");
    }
    if o.resume && o.front != FrontMode::Off {
        bail!("--resume takes the plain flow only, not the front modes");
    }
    let logs = o
        .logs
        .clone()
        .unwrap_or_else(|| root.join(crate::pulp::set::LOGS_DIR).join(&sweep_id));
    std::fs::create_dir_all(&logs)?;
    // The rows of an earlier run of this commit in this folder: they stay, and only the designs
    // without a row run.
    let resumed_head = if o.resume {
        rows::read_head(&logs)?
    } else {
        None
    };
    if o.resume && resumed_head.is_none() && logs.join(rows::ROWS).exists() {
        bail!(
            "--resume: {} has {} but no {}",
            logs.display(),
            rows::ROWS,
            rows::HEAD
        );
    }
    let resumed = match &resumed_head {
        Some(h) => {
            rows::check_resume(h, &commit, dirty, target_id, o.threads)?;
            sweep_id.clone_from(&h.id);
            rows::read_rows(&logs)?
        }
        None => Vec::new(),
    };
    let exe = std::env::current_exe().context("the xtask binary")?;
    let machine = machine();
    let mem_cap_mib = resolve_total_cap(machine.mem_total_mib, o.jobs, o.mem_cap_mib)?;
    // A root without the table (a test folder) has no variant with a clock, as in `synth::run`.
    let equiv = match root.join(EQUIV_TABLE) {
        t if t.is_file() => equiv_table(&read(&t)?)?,
        _ => BTreeMap::new(),
    };
    if o.rtl_trace.is_some() && cts.is_none() {
        bail!("--rtl-trace replays after `timing_cts`: the kit has no clock tree data");
    }
    let session = o.snapshots.clone().map(|hook| snapshot::Session {
        hook,
        commit: commit.clone(),
        dirty,
        target: target_id.to_owned(),
        threads: o.threads,
        tool: format!(
            "workers {workers}, lock file {}",
            sha256_hex(&std::fs::read(root.join("flake.lock")).unwrap_or_default())
        ),
    });
    let env = Env {
        shared: false,
        tag: None,
        pkg: &pkg,
        front: front_ctx.as_ref(),
        clock_judge: clock_ctx.as_ref(),
        mem_cap_mib,
        equiv: &equiv,
        root,
        exe: &exe,
        sc: &sc,
        sclibs: &kit.sclibs,
        libertys: &kit.libertys,
        logs: &logs,
        dont_use: &dont_use,
        synth_dont_use: &synth_dont_use,
        timer_knobs: &timer_knobs,
        buffering_kit: &kit.buffering,
        place_density,
        tracks: &tracks,
        tap: &tap,
        cts: cts.as_ref(),
        route: route.as_ref(),
        pdn: pdn.as_ref(),
        areas: &areas,
        o,
        budgets: &budgets,
        snap: session.as_ref(),
    };
    let items = front_run::items(&variants, o)?;
    let planned: Vec<String> = items
        .iter()
        .filter_map(|i| match i {
            front_run::Item::Plain(v) => Some(v.id.clone()),
            _ => None,
        })
        .collect();
    let mut sweep = Sweep {
        schema_version: SCHEMA_VERSION,
        id: sweep_id,
        target_id: target_id.to_owned(),
        corpus_version: version,
        corpus_commit: read(&pkg.join("SOURCE_COMMIT"))?.trim().to_owned(),
        corpus_path: pkg.to_string_lossy().into_owned(),
        siliconcraft_commit: commit,
        siliconcraft_dirty: dirty,
        flake_lock_sha256: sha256_hex(&std::fs::read(root.join("flake.lock")).unwrap_or_default()),
        tool_version: format!("workers {workers}"),
        library: kit.library.clone(),
        dont_use: dont_use.clone(),
        cpu_limit_s: o.cpu_limit_s,
        wall_limit_s: o.cpu_limit_s.map(|c| c * WALL_FACTOR),
        mem_cap_mib,
        threads: o.threads,
        machine,
        rows: Vec::new(),
        skipped,
        missing: planned.clone(),
        issues: BTreeMap::new(),
    };
    if resumed_head.is_none() {
        rows::write_head(&logs, &sweep)?;
    }
    let unfinished = rows::unfinished(&planned, &resumed);
    let todo: Vec<usize> = (0..items.len())
        .filter(|&i| match &items[i] {
            front_run::Item::Plain(v) => unfinished.contains(&v.id),
            _ => true,
        })
        .collect();
    if !resumed.is_empty() {
        println!(
            "resume: {} rows of an earlier run are kept, {} designs run",
            resumed.len(),
            todo.len()
        );
    }
    // One row at a time goes to the file and to the hook, so two jobs never mix their lines.
    let sink = std::sync::Mutex::new(());
    let hooks = std::sync::atomic::AtomicUsize::new(0);
    let hooks_failed = std::sync::atomic::AtomicUsize::new(0);
    let on_done = |d: &front_run::Done| {
        let _g = sink.lock();
        for row in &d.rows {
            if let Err(e) = rows::append_row(&logs, row) {
                println!("note: the row of {} is not written: {e:#}", row.design_id);
            }
            let mut stored = true;
            if let Some(cmd) = &o.after_row {
                hooks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if !rows::after_row(cmd, root, &logs) {
                    hooks_failed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    stored = false;
                }
            }
            // The row is out of the machine: the snapshot of the design is of no use any more.
            // A row that did not get out keeps it, for the next attempt.
            if stored && let Some(h) = &o.snapshots {
                h.drop_design(root, &row.design_id);
            }
        }
    };
    let plain = todo
        .iter()
        .all(|&i| matches!(items[i], front_run::Item::Plain(_)));
    let done = if plain {
        // The plan order stays the order of the rows; the schedule only decides the starts.
        let expected = if o.jobs > 1 {
            schedule::newest_expectations(root, &sweep.target_id)
        } else {
            BTreeMap::new()
        };
        let jobs: Vec<schedule::Job> = todo
            .iter()
            .map(|&i| {
                let id = match &items[i] {
                    front_run::Item::Plain(v) => v.id.as_str(),
                    _ => "",
                };
                let stage = o.stage_of(id);
                let alone = match stage {
                    Some(st) => !budgets.before(st, budget::PLACEMENT).unwrap_or(false),
                    None => true,
                };
                schedule::Job {
                    alone,
                    expect: expected
                        .get(&(id.to_owned(), stage.map(str::to_owned)))
                        .copied(),
                }
            })
            .collect();
        let order = schedule::order(&jobs);
        schedule::run(
            &jobs,
            &order,
            mem_cap_mib,
            o.jobs,
            |k, g| {
                let e = Env {
                    mem_cap_mib: g.cap_mib,
                    shared: schedule::shares(o.jobs, &jobs[k]),
                    ..env
                };
                front_run::run_item(&e, &items[todo[k]])
            },
            |d, beside| {
                for r in &mut d.rows {
                    r.beside = beside;
                }
            },
            on_done,
        )
    } else {
        run_parallel(
            todo.len(),
            o.jobs,
            |k| front_run::run_item(&env, &items[todo[k]]),
            on_done,
        )
    };
    let hook_note = rows::hook_note(
        hooks_failed.load(std::sync::atomic::Ordering::SeqCst),
        hooks.load(std::sync::atomic::Ordering::SeqCst),
    );
    if let Some(n) = &hook_note {
        rows::show_hook_note(n);
    }
    let snapshot_note = o.snapshots.as_ref().and_then(snapshot::Hook::note);
    if let Some(n) = &snapshot_note {
        rows::show_hook_note(n);
    }
    let (new_rows, searches) = front_run::split(done);
    let rows = if resumed.is_empty() {
        new_rows
    } else {
        rows::in_plan_order(resumed.into_iter().chain(new_rows).collect(), &planned)
    };
    sweep.missing = rows::unfinished(&planned, &rows);
    sweep.rows = rows;
    let source_commit = sweep.siliconcraft_commit.clone();
    print!("\n{}", sweep.summary());
    // An explicit folder of logs belongs to one run (the identity check), so the result file goes
    // into it and runs at the same time never meet in the shared scratch folder.
    let out_dir = out_dir.map(|d| if o.logs.is_some() { logs.clone() } else { d });
    if let Some(dir) = out_dir {
        sweep.carry_issues(&dir);
        let path = sweep.write(&dir)?;
        println!(
            "wrote {}",
            path.strip_prefix(root).unwrap_or(&path).display()
        );
        if let Some(out) = &o.summary {
            summary::write(
                root,
                out,
                &sweep.target_id,
                &path,
                &pairs(&sweep),
                &[
                    sweep.notes(),
                    hook_note.into_iter().collect(),
                    snapshot_note.into_iter().collect(),
                ]
                .concat(),
                |t| Ok(pairs(&Sweep::parse(t)?)),
            )?;
        }
    }
    if o.front == FrontMode::FrontAt {
        print!(
            "{}",
            front_run::front_at_report(&sweep.rows, o.arm.freeze.is_some())
        );
    }
    front_run::finish_searches(root, o, &searches, &source_commit)?;
    if o.compare {
        if let Some(r) = sweep.rows.iter().find(|r| r.status.as_str() != "ok") {
            bail!(
                "{}: {} at step `{}`: {}",
                r.design_id,
                r.status.as_str(),
                r.failed_step.as_deref().unwrap_or("-"),
                r.first_error.as_deref().unwrap_or("-")
            );
        }
        println!(
            "determinism: equal cells, HPWL, checkpoint hashes and netlist at 1 and {} threads",
            o.threads
        );
    }
    Ok(logs)
}

#[cfg(test)]
mod tests {
    use super::super::step_output::step_output;
    use super::*;

    #[test]
    fn the_memory_cap_is_a_total_for_the_designs_that_run_together() {
        let gib = 1024;
        // One job: the memory of the host, as before.
        assert_eq!(resolve_total_cap(64 * gib, 1, None).unwrap(), 64 * gib);
        // Several jobs: an eighth stays with the system; an explicit total is taken as given.
        assert_eq!(resolve_total_cap(64 * gib, 3, None).unwrap(), 56 * gib);
        assert_eq!(
            resolve_total_cap(64 * gib, 3, Some(56 * gib)).unwrap(),
            56 * gib
        );
        let e = resolve_total_cap(64 * gib, 3, Some(70 * gib)).unwrap_err();
        assert!(
            format!("{e}").contains("--mem-cap 70 GiB is above the 64 GiB"),
            "{e}"
        );
    }

    #[test]
    fn a_row_says_how_many_designs_ran_beside_it_and_a_lone_row_has_no_field() {
        let mut r = Row::blank("a.b", 1);
        let lone = serde_json::to_string(&r).unwrap();
        assert!(!lone.contains("beside"), "{lone}");
        r.beside = 2;
        let text = serde_json::to_string(&r).unwrap();
        assert!(text.contains("\"beside\":2"), "{text}");
        let back: Row = serde_json::from_str(&text).unwrap();
        assert_eq!(back.beside, 2);
        let old: Row = serde_json::from_str(&lone).unwrap();
        assert_eq!(old.beside, 0);
    }

    #[test]
    fn a_resumed_row_says_so_and_the_sweep_notes_it() {
        let mut r = Row::blank("a.b", 1);
        let plain = serde_json::to_string(&r).unwrap();
        assert!(!plain.contains("resumed"), "{plain}");
        r.resumed = Some(ResumedRow {
            after_step: "map".into(),
            earlier_wall_s: 12.5,
            earlier_cpu_s: 30.0,
        });
        let text = serde_json::to_string(&r).unwrap();
        assert!(text.contains("\"after_step\":\"map\""), "{text}");
        let back: Row = serde_json::from_str(&text).unwrap();
        assert_eq!(back.resumed, r.resumed);
        let old: Row = serde_json::from_str(&plain).unwrap();
        assert_eq!(old.resumed, None);
    }

    #[test]
    fn the_setup_steps_take_the_phases_of_the_preset_knobs() {
        let sets = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        // Both knobs are on by default.
        assert_eq!(
            setup_phases("timing_gp", &[]),
            ["setup", "restructure", "recovery"]
        );
        assert_eq!(setup_phases("timing_legal", &[]), ["setup", "recovery"]);
        assert_eq!(setup_phases("timing_cts", &[]), ["setup", "recovery"]);
        let off = sets(&["opt.recovery.enabled=false"]);
        assert_eq!(setup_phases("timing_gp", &off), ["setup", "restructure"]);
        assert_eq!(setup_phases("timing_legal", &off), ["setup"]);
        assert_eq!(setup_phases("timing_cts", &off), ["setup"]);
        let plain = sets(&["opt.restructure.enabled=false"]);
        assert_eq!(setup_phases("timing_gp", &plain), ["setup", "recovery"]);
        // The last set of a knob wins.
        let last = sets(&[
            "opt.recovery.enabled=false",
            "opt.restructure.enabled=false",
            "opt.recovery.enabled=true",
        ]);
        assert_eq!(setup_phases("timing_gp", &last), ["setup", "recovery"]);
        let none = sets(&[
            "opt.recovery.enabled=true",
            "opt.restructure.enabled=false",
            "opt.recovery.enabled=false",
        ]);
        assert_eq!(setup_phases("timing_gp", &none), ["setup"]);
    }
    use sc_api::knob::KnobValue;

    #[test]
    fn the_tight_target_is_nine_tenths_rounded_up() {
        assert_eq!(TargetSet::Period.target_ps(8000), 8000);
        assert_eq!(TargetSet::Tight.target_ps(8000), 7200);
        assert_eq!(TargetSet::Tight.target_ps(3501), 3151);
        assert_eq!(TargetSet::Tight.target_ps(3500), 3150);
    }

    #[test]
    fn the_arm_options_refuse_what_has_no_meaning() {
        let mut o = options_for_arm();
        o.arm.freeze = Some("f".into());
        assert!(
            check_arm(&o)
                .unwrap_err()
                .to_string()
                .contains("--front-at")
        );
        o.front = FrontMode::FrontAt;
        o.front_at = vec![8000];
        assert!(check_arm(&o).is_ok());
        o.arm.from = Some("g".into());
        assert!(check_arm(&o).unwrap_err().to_string().contains("give one"));
        o.arm.freeze = None;
        o.record = true;
        assert!(check_arm(&o).unwrap_err().to_string().contains("--record"));
    }

    #[test]
    fn the_flow_of_orfs_takes_neither_a_binary_nor_a_run_folder() {
        let mut o = options_for_arm();
        o.flow = Flow::Orfs;
        o.arm.sc = Some("sc".into());
        assert!(check_arm(&o).unwrap_err().to_string().contains("--sc"));
        o.arm.sc = None;
        o.logs = Some("l".into());
        assert!(check_arm(&o).unwrap_err().to_string().contains("--run-dir"));
        o.logs = None;
        assert!(check_arm(&o).is_ok());
    }

    #[test]
    fn from_reads_a_folder_of_its_own_and_only_the_flow_of_orfs_takes_it() {
        let msg = |o: &Options| check_arm(o).unwrap_err().to_string();
        let mut o = options_for_arm();
        // Our flow takes none of the three.
        o.from = Some("placement".into());
        assert!(
            msg(&o).contains("options of the flow of ORFS"),
            "{}",
            msg(&o)
        );
        o.from = None;
        o.orfs_no_repair = true;
        assert!(msg(&o).contains("options of the flow of ORFS"));
        o.orfs_no_repair = false;
        o.from_dir = Some("d".into());
        assert!(msg(&o).contains("options of the flow of ORFS"));
        // ORFS: the run folder is its own, the input folder is `--from-dir`.
        o.flow = Flow::Orfs;
        o.from = Some("placement".into());
        check_arm(&o).unwrap();
        o.from_dir = None;
        assert!(msg(&o).contains("needs --from-dir"), "{}", msg(&o));
        o.from = Some("synth".into());
        check_arm(&o).unwrap();
        o.from = None;
        o.from_dir = Some("d".into());
        assert!(msg(&o).contains("--from-dir needs --from"), "{}", msg(&o));
        o.from = Some("cts".into());
        o.logs = Some("l".into());
        assert!(msg(&o).contains("--run-dir"));
        o.logs = None;
        // A recorded row would say what the whole flow ran.
        o.record = true;
        assert!(msg(&o).contains("--record is refused"));
        o.from = None;
        o.from_dir = None;
        o.orfs_no_repair = true;
        assert!(msg(&o).contains("--record is refused"));
    }

    #[test]
    fn a_freeze_folder_without_a_stamp_is_removed_and_one_with_a_stamp_stays() {
        let t = tempfile::tempdir().unwrap();
        let open = t.path().join("front-at-8000");
        std::fs::create_dir_all(open.join("run-trees_verilog")).unwrap();
        std::fs::write(open.join(KEPT_SDC), "x").unwrap();
        assert!(clear_unfinished_freeze(&open).unwrap());
        assert!(!open.exists());
        let done = t.path().join("front-at-9000");
        std::fs::create_dir_all(&done).unwrap();
        std::fs::write(done.join(FREEZE_STAMP), "{}").unwrap();
        assert!(!clear_unfinished_freeze(&done).unwrap());
        assert!(done.join(FREEZE_STAMP).exists());
        assert!(!clear_unfinished_freeze(&t.path().join("none")).unwrap());
    }

    #[test]
    fn a_run_folder_with_rows_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let mut o = options_for_arm();
        o.logs = Some(t.path().to_owned());
        assert!(check_arm_folders(&o, &[]).is_ok());
        std::fs::write(t.path().join("rows.jsonl"), "").unwrap();
        let e = check_arm_folders(&o, &[]).unwrap_err().to_string();
        assert!(e.contains("rows.jsonl"), "{e}");
    }

    /// The flow text with the netlist check of a variant: the sign-off record and the check
    /// follow the step `verilog` and nothing else changes.
    #[test]
    fn the_netlist_check_follows_the_step_verilog_and_is_absent_without_equiv() {
        let fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let cons = crate::pulp::synth::Constraints::one(Path::new("/x/s.sdc"));
        let boxes = serde_json::json!([{"module": "m", "cell": "c"}]);
        let step = crate::pulp::synth::EquivStep {
            top: "ibex_top",
            libertys: vec![PathBuf::from("/lib/a.lib")],
            black_boxes: Some(&boxes),
        };
        let text = |e: Option<&crate::pulp::synth::EquivStep<'_>>| {
            let text = back_steps_with(
                &cons,
                &fp,
                &tap(),
                None,
                None,
                TimerSteps {
                    knobs: "",
                    timing: &TIMING_STEPS,
                },
                e,
            )
            .unwrap();
            let t: toml::Value = toml::from_str(&text).unwrap();
            t["step"].as_array().unwrap().clone()
        };
        let plain = text(None);
        let names = |v: &[toml::Value]| -> Vec<String> {
            v.iter()
                .map(|s| s["path"].as_str().unwrap().to_owned())
                .collect()
        };
        assert!(!names(&plain).contains(&"equiv".to_owned()));
        assert!(!names(&plain).contains(&"equiv_record".to_owned()));
        let checked = text(Some(&step));
        let at = |v: &[toml::Value], n: &str| names(v).iter().position(|p| p == n).unwrap();
        let k = at(&checked, EQUIV_AFTER);
        assert_eq!(names(&checked)[k + 1], "equiv_record");
        assert_eq!(names(&checked)[k + 2], "equiv");
        // Without the two steps the lists are the same.
        let mut without = names(&checked);
        without.drain(k + 1..k + 3);
        assert_eq!(without, names(&plain));
        let e = &checked[k + 2];
        assert_eq!(e["command"].as_str(), Some("equiv.netlist"));
        let params = e["params"].as_table().unwrap();
        assert_eq!(params["top"].as_str(), Some("ibex_top"));
        assert_eq!(params["netlist"].as_str(), Some("out/netlist.v"));
        assert_eq!(params["record"].as_str(), Some("out/equiv-record"));
        assert_eq!(params["liberty"][0].as_str(), Some("/lib/a.lib"));
        assert!(params.contains_key("black_boxes"));
    }

    #[test]
    fn the_equiv_options_reach_the_steps() {
        let mut o = options_for_arm();
        o.equiv = Some(Equiv { time_s: Some(90) });
        o.extra_sets = vec!["equiv.bmc_depth=3".to_owned()];
        let sets = run_set_args(&o, None, &[]);
        let joined = sets.join(" ");
        assert!(joined.contains("--set equiv.time_s=90"), "{joined}");
        // A `--set equiv.*` of the user reaches every step, the check included, after the
        // option so that it wins.
        let (a, b) = (
            sets.iter().position(|s| s == "equiv.time_s=90").unwrap(),
            sets.iter().position(|s| s == "equiv.bmc_depth=3").unwrap(),
        );
        assert!(a < b, "{sets:?}");
        o.equiv = Some(Equiv { time_s: None });
        assert!(
            !run_set_args(&o, None, &[])
                .join(" ")
                .contains("equiv.time_s")
        );
        o.equiv = None;
        assert!(
            !run_set_args(&o, None, &[])
                .join(" ")
                .contains("equiv.time_s")
        );
    }

    #[test]
    fn the_netlist_check_needs_the_flow_of_ours_on_the_pulp_corpus_and_no_front() {
        let mut o = options_for_arm();
        assert!(check_equiv(&o).is_ok());
        o.equiv = Some(Equiv::default());
        assert!(check_equiv(&o).is_ok());
        o.front = FrontMode::Front;
        let e = check_equiv(&o).unwrap_err().to_string();
        assert!(e.contains("front"), "{e}");
        o.front = FrontMode::Off;
        o.flow = Flow::Orfs;
        let e = check_equiv(&o).unwrap_err().to_string();
        assert!(
            e.contains("flow of our tool") && e.contains("equiv.toml"),
            "{e}"
        );
    }

    fn options_for_arm() -> Options {
        Options {
            variants: Vec::new(),
            max_cells: u64::MAX,
            max_size: "x".into(),
            cpu_limit_s: None,
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            kit: Kit::SKY130,
            threads: 1,
            compare: false,
            extra_sets: Vec::new(),
            stop_after: None,
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            front: FrontMode::Off,
            front_at: Vec::new(),
            arm: Arm::default(),
            margin: Margin::Meet,
            flow: Flow::Ours,
            keep_steps: Vec::new(),
            equiv: None,
            logs: None,
            period_ps: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: Vec::new(),
            buffer_order: BufferOrder::Synthesis,
            buffer_order_given: false,
            rtl_trace: None,
            summary: None,
        }
    }

    #[test]
    fn the_frozen_input_replaces_the_input_run_of_the_first_search_step() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("run-rebuffer_final/checkpoints")).unwrap();
        let mut argv: Vec<String> = ["sc", "--input-run", "run-rebuffer_final", "--set", "a=1"]
            .map(str::to_owned)
            .to_vec();
        frozen_input(&mut argv, t.path(), "rebuffer_final").unwrap();
        assert_eq!(
            argv[2],
            t.path().join("run-rebuffer_final").to_string_lossy()
        );
        assert_eq!(argv[4], "a=1");
        // A flow whose search starts elsewhere finds no checkpoint and the message names what
        // the folder has.
        let e = frozen_input(&mut argv, t.path(), "trees_verilog").unwrap_err();
        let e = format!("{e:#}");
        assert!(
            e.contains("`trees_verilog`") && e.contains("rebuffer_final"),
            "{e}"
        );
    }

    #[test]
    fn a_freeze_folder_whose_checkpoint_is_not_the_stamped_one_is_refused() {
        let t = tempfile::tempdir().unwrap();
        let ck = t.path().join("run-trees_verilog/checkpoints");
        std::fs::create_dir_all(&ck).unwrap();
        std::fs::write(ck.join("trees_verilog.sckpt"), b"design").unwrap();
        let stamp = |sha: &str| {
            serde_json::json!({"step": "trees_verilog", "checkpoint_sha256": sha}).to_string()
        };
        // No stamp: not a freeze folder.
        assert!(check_freeze_stamp(t.path(), "v", Path::new("/none")).is_err());
        std::fs::write(t.path().join(FREEZE_STAMP), stamp(&sha256_hex(b"design"))).unwrap();
        assert!(check_freeze_stamp(t.path(), "v", Path::new("/none")).is_ok());
        std::fs::write(t.path().join(FREEZE_STAMP), stamp(&sha256_hex(b"other"))).unwrap();
        let e = check_freeze_stamp(t.path(), "v", Path::new("/none"))
            .unwrap_err()
            .to_string();
        assert!(e.contains("not the one the stamp names"), "{e}");
    }

    #[test]
    fn the_search_starts_at_the_first_timing_optimisation_of_either_order() {
        let placed = [
            "pins",
            "trees",
            "trees_verilog",
            "rebuffer_coarse",
            "global",
            "repair",
            "rebuffer_final",
            "timing_gp",
        ];
        assert_eq!(arm_start(true, &placed, false).unwrap(), 3);
        let plain = ["pins", "global", "repair", "timing_gp", "legalize"];
        assert_eq!(arm_start(true, &plain, false).unwrap(), 3);
        // The trial tree of the clock gates belongs to the search: it comes first.
        let gated = ["pins", "global", "repair", "gate_arrivals", "timing_gp"];
        assert_eq!(arm_start(true, &gated, false).unwrap(), 3);
        assert!(is_search_step("gate_arrivals", false));
        // The stage `remap` only with its knob.
        let synth = ["map", "remap", "ties", "timing_gp"];
        assert_eq!(arm_start(true, &synth, false).unwrap(), 3);
        assert_eq!(arm_start(true, &synth, true).unwrap(), 1);
        // No arm: from the first step. No timing step, or one first: an error naming them.
        assert_eq!(arm_start(false, &plain, false).unwrap(), 0);
        let e = arm_start(true, &["pins", "global"], false)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("timing_gp") && e.contains("rebuffer_coarse"),
            "{e}"
        );
        assert!(arm_start(true, &["timing_gp", "pins"], false).is_err());
    }

    #[test]
    fn an_arm_runs_the_steps_after_the_start_or_those_before_it() {
        // Eight steps, the search starts at 3.
        assert_eq!(arm_range(8, 3, true, false), 3..8);
        assert_eq!(arm_range(8, 3, false, true), 0..3);
        assert_eq!(arm_range(8, 3, false, false), 0..8);
        // A start past the end (the error path) runs nothing of the arm.
        assert_eq!(arm_range(8, 99, true, false), 8..8);
    }

    #[test]
    fn the_constraint_file_of_an_arm_is_written_by_the_freeze_and_matched_by_the_search() {
        let t = tempfile::tempdir().unwrap();
        let (work, files) = (t.path().join("work"), t.path().join("frozen"));
        std::fs::create_dir_all(&work).unwrap();
        // No arm: the file is the one of the run folder.
        let p = place_sdc(None, false, "a", &work).unwrap();
        assert_eq!(p, work.join(KEPT_SDC));
        // The freeze writes it beside the checkpoint.
        let p = place_sdc(Some(&files), false, "a", &work).unwrap();
        assert_eq!(p, files.join(KEPT_SDC));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "a");
        // The search takes it when the text is the same, and refuses another text.
        let other = t.path().join("work2");
        std::fs::create_dir_all(&other).unwrap();
        assert_eq!(place_sdc(Some(&files), true, "a", &other).unwrap(), p);
        let e = place_sdc(Some(&files), true, "b", &other)
            .unwrap_err()
            .to_string();
        assert!(e.contains("differs"), "{e}");
        assert_eq!(
            std::fs::read_to_string(&p).unwrap(),
            "a",
            "the search never writes it"
        );
        // A folder without the file is no freeze folder.
        let e = place_sdc(Some(&t.path().join("none")), true, "a", &other)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("missing") && e.contains("--freeze-search"),
            "{e}"
        );
    }

    fn tap() -> TapKit {
        TapKit {
            master: "t".into(),
            distance_um: 14.0,
            endcap_master: None,
            fill_masters: Vec::new(),
            decap_masters: Vec::new(),
            gds: None,
        }
    }

    /// The output of `cts.report` for a clock source tree and the tree below a clock gate.
    const REPORT: &str = r#"{"trees": [
      {"sinks": 4, "levels": 2, "buffers": 2, "inverters": 0, "repeater_area_um2": 30.0,
       "steiner_wire_dbu": 1000,
       "latency": [{"clock": "clk", "propagated": true, "sinks": 4,
         "rise": {"min_latency": 100.0, "min_pin": "a", "max_latency": 120.0, "max_pin": "b", "skew": 20.0},
         "fall": {"min_latency": 110.0, "min_pin": "a", "max_latency": 130.0, "max_pin": "b", "skew": 20.0}}]},
      {"sinks": 2000, "levels": 3, "buffers": 140, "inverters": 1, "repeater_area_um2": 4000.5,
       "steiner_wire_dbu": 90000,
       "latency": [{"clock": "clk", "propagated": true, "sinks": 2000,
         "rise": {"min_latency": 150.0, "min_pin": "c", "max_latency": 238.0, "max_pin": "d", "skew": 88.0},
         "fall": {"min_latency": 140.0, "min_pin": "c", "max_latency": 200.0, "max_pin": "d", "skew": 60.0}}]}
    ]}"#;

    fn config_text() -> String {
        std::fs::read_to_string(
            crate::xtask_dir()
                .join("..")
                .join("bench/reference/synth.toml"),
        )
        .unwrap()
    }

    #[test]
    fn the_flow_takes_the_calibrated_estimate_for_the_clock_tree_and_the_timers() {
        let (cts, wire) = flow_cts_and_wire(&config_text(), Kit::SKY130).unwrap();
        let wire = wire.unwrap();
        assert!(wire.signal_c_by_table);
        assert_eq!(cts.unwrap().wire, wire);
        assert_eq!(
            cts_data().wire.signal.capacitance_ff_per_um,
            0.172_375,
            "the clock tree data of the comparisons keeps the platform estimate"
        );
        let knobs = crate::pulp::kit_wire::step_knobs(&wire).unwrap();
        assert!(!knobs.contains("wire.signal_c_ff_per_um"), "{knobs}");
        assert!(
            knobs.contains("\"wire.signal_r_kohm_per_um\" = 0.00120565"),
            "{knobs}"
        );
    }

    fn cts_data() -> CtsKit {
        crate::pulp::kit::cts_kit(&config_text(), Kit::SKY130)
            .unwrap()
            .unwrap()
    }

    fn flow_steps(cts: Option<&CtsKit>, route: Option<&RouteGrid>) -> Vec<toml::Value> {
        let fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), cts, route).unwrap();
        let t: toml::Value = toml::from_str(&text).unwrap();
        t["step"].as_array().unwrap().clone()
    }

    /// The setup repair of the routed design is a step of the flow when the kit has extraction
    /// rules, with the rules file of the extraction, and it is left out without them.
    #[test]
    fn the_setup_repair_takes_the_extraction_rules_of_the_kit() {
        let mut fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let g = grid();
        let run = |fp: &FloorplanRecord| {
            let text = back_steps(
                Path::new("/x/s.sdc"),
                fp,
                &tap(),
                Some(&cts_data()),
                Some(&g),
            )
            .unwrap();
            let t: toml::Value = toml::from_str(&text).unwrap();
            t["step"].as_array().unwrap().clone()
        };
        assert!(
            run(&fp)
                .iter()
                .all(|s| s["path"].as_str() != Some("setup_repair"))
        );
        fp.rcx_rules = Some(PathBuf::from("/x/rules.rules"));
        let steps = run(&fp);
        let s = steps
            .iter()
            .find(|s| s["path"].as_str() == Some("setup_repair"))
            .unwrap();
        assert_eq!(s["command"].as_str(), Some("route.repair_setup"));
        assert_eq!(s["params"]["rules"].as_str(), Some("/x/rules.rules"));
        assert_eq!(s["params"]["max_rounds"].as_integer(), Some(3));
    }

    /// The checks of the flow carry the routing layers of the kit, so the wire ratio is counted
    /// against the capacity `route.global` works on; a kit without routing data has none.
    #[test]
    fn the_checks_of_the_flow_get_the_routing_layers_of_the_kit() {
        let grid = RouteGrid {
            tile_um: 6.9,
            min_layer: "met1".into(),
            max_layer: "met5".into(),
            reserve: None,
        };
        let steps = flow_steps(None, Some(&grid));
        let p = steps
            .iter()
            .find(|s| s["path"].as_str() == Some("place_check"))
            .expect("the flow has the step place_check")["params"]
            .clone();
        assert_eq!(p["tile_um"].as_float(), Some(6.9));
        assert_eq!(p["min_layer"].as_str(), Some("met1"));
        assert_eq!(p["max_layer"].as_str(), Some("met5"));
        let plain = flow_steps(None, None);
        let p = plain
            .iter()
            .find(|s| s["path"].as_str() == Some("place_check"))
            .unwrap()["params"]
            .clone();
        assert!(p.get("tile_um").is_none());
    }

    /// The step `constraints` reads the files in the order given, with the variables, like the
    /// step of `synth.rs`; one file is what the sweep writes.
    #[test]
    fn the_constraints_step_reads_the_list_of_files_with_the_variables() {
        let fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let cons = crate::pulp::synth::Constraints {
            files: vec![PathBuf::from("/x/setup.tcl"), PathBuf::from("/x/c.sdc")],
            variables: vec![("tool".to_owned(), "a".to_owned())],
            skips: vec![("c.sdc".to_owned(), 3, "why".to_owned())],
            unresolved: vec![("u/*".to_owned(), "inside".to_owned())],
            timed: false,
        };
        let text = back_steps_with(
            &cons,
            &fp,
            &tap(),
            None,
            None,
            TimerSteps {
                knobs: "",
                timing: &TIMING_STEPS,
            },
            None,
        )
        .unwrap();
        let t: toml::Value = toml::from_str(&text).unwrap();
        let step = t["step"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["path"].as_str() == Some("constraints"))
            .unwrap();
        let p = &step["params"];
        assert_eq!(
            p["files"].as_array().unwrap(),
            &[
                toml::Value::from("/x/setup.tcl"),
                toml::Value::from("/x/c.sdc")
            ]
        );
        assert_eq!(p["variables"][0]["name"].as_str(), Some("tool"));
        assert_eq!(p["skips"][0]["line"].as_integer(), Some(3));
        assert_eq!(p["unresolved"][0]["pattern"].as_str(), Some("u/*"));
        // One file and nothing else is the plain form.
        let plain = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        assert!(!plain.contains("variables") && !plain.contains("skips"));
    }

    /// The flow after the front steps holds the contracts of its commands: every fact a step
    /// requires is there when it runs (`APP0701` at the start of `siliconcraft run` otherwise), with and
    /// without the clock tree and routing steps.
    #[test]
    fn every_step_of_the_flow_has_the_facts_it_requires() {
        use sc_api::fact::{Fact, FactSet};
        let reg = sc_app::Registry::standard(&sc_cmd_base::BuildId::from_parts("0", None, false))
            .unwrap();
        let fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let cts = cts_data();
        let grid = RouteGrid {
            tile_um: 6.9,
            min_layer: "met1".into(),
            max_layer: "met5".into(),
            reserve: None,
        };
        for (c, r) in [(None, None), (Some(&cts), Some(&grid))] {
            let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), c, r).unwrap();
            let flow = sc_app::flow::Flow::parse(&text, "flow.toml", &reg).unwrap();
            // What `lib.load`, `read` and `elaborate` give.
            let mut facts = FactSet::new();
            for f in [Fact::Library, Fact::Rtl, Fact::Word] {
                facts.insert(f);
            }
            for step in &flow.steps {
                facts = sc_app::contract::apply(&reg, step, facts).unwrap_or_else(|d| {
                    panic!(
                        "{}: {}: {}",
                        step.path.as_str(),
                        d.code().as_str(),
                        d.message
                    )
                });
            }
        }
    }

    /// The second global placement of a variant with fixed memory macros runs the inflation
    /// rounds on the routing grid of the kit; the mixed-size flow, whose macros are movable
    /// there, does not (`PLC0410`).
    #[test]
    fn the_second_placement_inflates_cells_among_fixed_macros_only() {
        let grid = RouteGrid {
            tile_um: 6.9,
            min_layer: "met1".into(),
            max_layer: "met5".into(),
            reserve: None,
        };
        let io = crate::pulp::kit::IoLayers {
            horizontal: vec!["met3".into()],
            vertical: vec!["met2".into()],
        };
        let global = |placer: Option<&str>| {
            let mut fp = FloorplanRecord::new("unithd", 0.6, &io, &[], &[]);
            fp.macros = Some(MacroRecord {
                halo_um: 2.0,
                lefs: Vec::new(),
                libertys: Vec::new(),
                placement: None,
                placer: placer.map(str::to_owned),
                channel_um: Some([80.0, 80.0]),
            });
            let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, Some(&grid)).unwrap();
            let at = text.find("path = \"global\"").unwrap();
            let block = &text[at..];
            let block = &block[..block.find("[[step]]").unwrap_or(block.len())];
            block.to_owned()
        };
        let fixed = global(Some("hier"));
        assert!(fixed.contains("place.routability.enabled"), "{fixed}");
        assert!(fixed.contains("tile_um"), "{fixed}");
        let mixed = global(None);
        assert!(!mixed.contains("place.routability.enabled"), "{mixed}");
        assert!(!mixed.contains("tile_um"), "{mixed}");
    }

    #[test]
    fn the_detailed_routing_of_the_flow_runs_the_repair_at_its_defaults() {
        let grid = RouteGrid {
            tile_um: 6.9,
            min_layer: "met1".into(),
            max_layer: "met5".into(),
            reserve: None,
        };
        let text = back_steps(
            Path::new("/x/s.sdc"),
            &FloorplanRecord::new(
                "unithd",
                0.6,
                &crate::pulp::kit::IoLayers {
                    horizontal: vec!["met3".into()],
                    vertical: vec!["met2".into()],
                },
                &[],
                &[],
            ),
            &tap(),
            None,
            Some(&grid),
        )
        .unwrap();
        let reg = sc_app::Registry::standard(&sc_cmd_base::BuildId::from_parts("0", None, false))
            .unwrap();
        let flow = sc_app::flow::Flow::parse(&text, "flow.toml", &reg).unwrap();
        let res = sc_app::resolve::resolve(&reg, &flow, &[]).unwrap();
        let at = |p: &str| {
            flow.steps
                .iter()
                .position(|s| s.path.as_str() == p)
                .unwrap()
        };
        let knob = |name: &str| res.for_step(&reg, &flow, at("droute")).get(name).cloned();
        // The flow sets no knob of the step: the repair runs its registered iterations.
        let default = sc_route::knobs::RouteDetailedKnobs::default().iterations;
        assert_eq!(
            knob("route.detailed.iterations"),
            Some(KnobValue::Int(default))
        );
        assert!(default > 0);
        assert_eq!(
            knob("route.detailed.outside_guide"),
            Some(KnobValue::Int(1))
        );
    }

    #[test]
    fn the_first_placement_stops_early_and_the_second_goes_on_from_it() {
        let text = back_steps(
            Path::new("/x/s.sdc"),
            &FloorplanRecord::new(
                "unithd",
                0.6,
                &crate::pulp::kit::IoLayers {
                    horizontal: vec!["met3".into()],
                    vertical: vec!["met2".into()],
                },
                &[],
                &[],
            ),
            &tap(),
            None,
            None,
        )
        .unwrap();
        let reg = sc_app::Registry::standard(&sc_cmd_base::BuildId::from_parts("0", None, false))
            .unwrap();
        let flow = sc_app::flow::Flow::parse(&text, "flow.toml", &reg).unwrap();
        let res = sc_app::resolve::resolve(&reg, &flow, &[]).unwrap();
        let at = |p: &str| {
            flow.steps
                .iter()
                .position(|s| s.path.as_str() == p)
                .unwrap()
        };
        let stop = |p: &str| {
            res.for_step(&reg, &flow, at(p))
                .get("place.global.overflow_stop")
                .cloned()
        };
        // The step table reaches the first placement only; the second keeps the knob default.
        assert_eq!(stop("global_first"), Some(KnobValue::Float(0.5)));
        assert_eq!(stop("global"), Some(KnobValue::Float(0.1)));
        let density = |p: &str| {
            res.for_step(&reg, &flow, at(p))
                .get("place.global.target_density")
                .cloned()
        };
        assert_eq!(density("global_first"), Some(KnobValue::Float(0.6)));
        assert_eq!(density("global"), Some(KnobValue::Float(0.6)));
        let steps = flow_steps(None, None);
        let init = |p: &str| {
            steps
                .iter()
                .find(|s| s["path"].as_str() == Some(p))
                .unwrap()["params"]["init"]
                .as_str()
                .map(str::to_owned)
        };
        assert_eq!(init("global_first").as_deref(), Some("center"));
        assert_eq!(init("global").as_deref(), Some("current"));
    }

    #[test]
    fn the_clock_tree_steps_follow_detailed_placement_and_precede_the_final_check() {
        let with = steps(true, true);
        assert_eq!(with.len(), steps(true, false).len() + 12);
        let at = |n: &str| with.iter().position(|s| *s == n).unwrap();
        assert_eq!(at("pre_cts_def"), at("legalize_new") + 1);
        assert_eq!(at("cts_check"), at("pre_cts_def") + 1);
        assert_eq!(at("cts"), at("cts_check") + 1);
        assert_eq!(at("cts_refine"), at("cts") + 1);
        assert_eq!(at("io_latency"), at("cts_refine") + 1);
        // The design rules first, then setup, then hold: the repair of the timing is the last
        // change of the netlist, and the design-rule repair does not undo it.
        assert_eq!(at("repair_last"), at("io_latency") + 1);
        assert_eq!(at("timing_cts"), at("repair_last") + 1);
        assert_eq!(at("timing_hold"), at("timing_cts") + 1);
        assert_eq!(at("cts_report"), at("timing_hold") + 1);
        for gone in ["repair_again", "repair_third", "repair_fourth"] {
            assert!(!with.contains(&gone), "{gone}");
        }
        assert_eq!(at("place_check"), at("cts_report") + 1);
        assert_eq!(at("drc"), at("place_check") + 1);
        assert_eq!(at("def"), at("drc") + 1);
        // No placement step after the clock tree: it would drop the tree record.
        assert!(
            !with[at("cts")..]
                .iter()
                .any(|s| ["global", "legalize", "detailed"].contains(s))
        );
        let without = steps(false, false);
        assert!(!without.iter().any(|s| s.starts_with("cts")), "{without:?}");
        // The seven steps of the clock tree, the trial tree of the gates and the DEF before them.
        assert_eq!(without.len() + 9, steps(true, false).len());
    }

    #[test]
    fn the_grid_steps_follow_the_taps_with_the_kit_data() {
        let text = std::fs::read_to_string(
            PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
                .join("..")
                .join(crate::pulp::kit_table::CONFIG),
        )
        .unwrap();
        for kit in [Kit::SKY130, Kit::ASAP7] {
            assert!(crate::pulp::kit::pdn_kit(&text, kit).unwrap().is_some());
        }
        let k = crate::pulp::kit::pdn_kit(&text, Kit::ASAP7)
            .unwrap()
            .unwrap();
        let io = crate::pulp::kit::IoLayers {
            horizontal: vec!["M4".into()],
            vertical: vec!["M5".into()],
        };
        let mut fp = FloorplanRecord::new("s", 0.6, &io, &[], &[]);
        fp.pdn = Some(k);
        let t = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        let at = |c: &str| t.find(&format!("command = \"{c}\"")).unwrap();
        assert!(
            at("floorplan.tapcells") < at("floorplan.supply_nets"),
            "{t}"
        );
        assert!(
            at("floorplan.supply_nets") < at("floorplan.pdn_plan"),
            "{t}"
        );
        assert!(at("floorplan.pdn_plan") < at("floorplan.pdn"), "{t}");
        assert!(at("floorplan.pdn_check") < at("place.global"), "{t}");
        // With memory macros it follows the tap cells after the halos, before the second
        // legalisation and the repair on the legal placement.
        let all = steps_with(false, false, MacroFlow::Mixed, true);
        let pos = |s: &str| all.iter().position(|x| *x == s).unwrap();
        assert!(pos("halos") < pos("taps"));
        assert!(pos("taps") < pos("pdn"));
        assert!(pos("pdn_check") < pos("legalize_halo"));
        assert!(pos("legalize_halo") < pos("repair_legal"));
        // Without macros the order is the tap cells, the grid, `split_ties`, then the first
        // global placement.
        let all = steps_with(false, false, MacroFlow::None, true);
        let pos = |s: &str| all.iter().position(|x| *x == s).unwrap();
        assert!(pos("taps") < pos("pdn"));
        assert!(pos("pdn_check") < pos("split_ties"));
        assert_eq!(pos("global_first"), pos("split_ties") + 1);
        assert!(t.contains("VIA23_1_3_36_36"), "{t}");
        assert!(t.contains(r#"require = "clean""#), "{t}");
        // Without grid data no grid step runs.
        fp.pdn = None;
        let t = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        assert!(!t.contains("floorplan.pdn"), "{t}");
    }

    /// A kit that limits the Vt classes of synthesis gives the extra `dont_use` patterns to the
    /// synthesis steps (the clock gating among them) and to no later step, as step knobs.
    #[test]
    fn only_the_synthesis_steps_take_the_dont_use_of_the_vt_classes() {
        let text = std::fs::read_to_string(
            crate::xtask_dir()
                .join("..")
                .join(crate::pulp::kit_table::CONFIG),
        )
        .unwrap();
        let e = crate::pulp::kit::entry(&text, Kit::ASAP7_MVT.entry_name()).unwrap();
        let synth_list = crate::pulp::kit::synth_dont_use(&e).unwrap();
        let fp = FloorplanRecord::new(
            "asap7sc7p5t",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["M3".into()],
                vertical: vec!["M2".into()],
            },
            &[],
            &[],
        );
        let back = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        let paths = synth_step_paths(BufferOrder::Synthesis, false);
        let skip: std::collections::BTreeSet<String> = ["constraints".to_owned()].into();
        let text = step_dont_use_knobs(&back, &paths, &synth_list, &e.dont_use, &skip).unwrap();
        let t: toml::Table = toml::from_str(&text).unwrap();
        let list_of = |step: &str| -> Vec<String> {
            let s = t["step"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["path"].as_str() == Some(step))
                .unwrap_or_else(|| panic!("no step {step}"));
            s["knobs"]["synth.dont_use"]
                .as_array()
                .unwrap()
                .iter()
                .map(|x| x.as_str().unwrap().to_owned())
                .collect()
        };
        for step in ["clock_gate", "datapath", "map", "remap", "buffer"] {
            let l = list_of(step);
            assert!(l.contains(&"*_75t_L".to_owned()), "{step}: {l:?}");
            assert!(l.contains(&"*_75t_SL".to_owned()), "{step}: {l:?}");
            assert!(!l.contains(&"*_75t_R".to_owned()), "{step}: {l:?}");
        }
        assert!(
            t["step"]
                .as_array()
                .unwrap()
                .iter()
                .any(|s| { s["path"].as_str() == Some("constraints") && s.get("knobs").is_none() })
        );
        for step in ["place_check", "global"] {
            assert_eq!(list_of(step), e.dont_use, "{step}");
        }
        // The knobs a step had stay.
        let global = t["step"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["path"].as_str() == Some("global"))
            .unwrap();
        assert!(global["knobs"].get("place.global.target_density").is_some());
        // The pair of the global `--set` goes, the others stay.
        let sets = without_dont_use(vec![
            "--set".into(),
            "a=1".into(),
            "--set".into(),
            "synth.dont_use=[]".into(),
            "--set".into(),
            "b=2".into(),
        ]);
        assert_eq!(sets, ["--set", "a=1", "--set", "b=2"]);
    }

    /// The registry names the step that cannot read the knob; a flow whose knobs all resolve has
    /// none.
    #[test]
    fn a_step_that_cannot_read_the_dont_use_knob_is_named() {
        let step = |path: &str, command: &str| {
            format!(
                "[[step]]\npath = \"{path}\"\ncommand = \"{command}\"\nparams = {{}}\n\
                 knobs = {{ \"synth.dont_use\" = [\"a\"] }}\n"
            )
        };
        let bad = step("constraints", "io.read_sdc");
        assert_eq!(
            unreadable_dont_use(&bad).unwrap().as_deref(),
            Some("constraints")
        );
        let good = step("opt", "synthesize");
        assert_eq!(unreadable_dont_use(&good).unwrap(), None);
    }

    #[test]
    fn the_flow_carries_the_clock_and_resets_of_a_variant_with_an_entry() {
        let kit = crate::pulp::kit::BufferingKit::new(
            "sky130_hd",
            &["sky130_fd_sc_hd__buf_2".to_owned()],
            Some("unithd"),
            crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            Some(crate::pulp::kit_wire::flow_wire(&config_text(), Kit::SKY130).unwrap()),
            Some(0.6),
        )
        .unwrap();
        let table = equiv_table(
            "[[variant]]\nid = \"a.b\"\nclock = [\"clk_i\", \"posedge\"]\n\
             resets = { rst_ni = \"low\" }\n",
        )
        .unwrap();
        let sets = set_args(
            &Variant {
                id: "a.b".into(),
                ..Variant::default()
            },
            &[],
            &kit,
            &table,
        )
        .unwrap();
        for want in [
            "equiv.clock=[\"clk_i\",\"posedge\"]",
            "equiv.resets={ \"rst_ni\" = \"low\" }",
        ] {
            assert!(sets.iter().any(|s| s == want), "{want} in {sets:?}");
        }
        // A variant without an entry gets neither, as in `synth::run`.
        let other = set_args(
            &Variant {
                id: "c.d".into(),
                ..Variant::default()
            },
            &[],
            &kit,
            &table,
        )
        .unwrap();
        assert!(other.iter().all(|s| !s.starts_with("equiv.")), "{other:?}");
        // The pnr netlists keep the self-checks of our own work, which are off in production.
        for sets in [&sets, &other] {
            assert!(
                sets.iter().any(|s| s == "run.self_check=true"),
                "run.self_check in {sets:?}"
            );
        }
    }

    #[test]
    fn timing_wire_is_a_step_knob_and_never_a_global_set() {
        let kit = crate::pulp::kit::BufferingKit::new(
            "sky130_hd",
            &["sky130_fd_sc_hd__buf_2".to_owned()],
            Some("unithd"),
            crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            Some(crate::pulp::kit_wire::flow_wire(&config_text(), Kit::SKY130).unwrap()),
            Some(0.6),
        )
        .unwrap();
        let v = Variant {
            id: "v".into(),
            ..Variant::default()
        };
        let sets = set_args(&v, &[], &kit, &BTreeMap::new()).unwrap();
        // The trial placement of the stage `buffer` takes the density of the global placements.
        assert!(
            sets.contains(&"place.global.target_density=0.6".to_owned()),
            "{sets:?}"
        );
        assert!(
            !sets.iter().any(|s| s.contains("timing.wire")),
            "a global --set overrides the knobs of cts_report: {sets:?}"
        );
        // rtl-bench frontend knobs do not inherit the PULP compatibility mode.
        let rtl_sets = set_args_with(
            "occamy.q2c2",
            &crate::pulp::rtl_bench::knobs(
                &[
                    "--allow-use-before-declare".to_owned(),
                    "-Wno-duplicate-definition".to_owned(),
                ],
                &[],
            )
            .unwrap(),
            &[],
            &kit,
            &BTreeMap::new(),
        )
        .unwrap();
        assert!(!rtl_sets.iter().any(|s| s.starts_with("frontend.compat=")));
        assert!(rtl_sets.contains(&"frontend.allow_use_before_declare=true".to_owned()));
        let steps = flow_steps(Some(&cts_data()), None);
        let wire = |p: &str| {
            steps
                .iter()
                .find(|s| s["path"].as_str() == Some(p))
                .unwrap()
                .get("knobs")
                .and_then(|k| k.get("timing.wire"))
                .and_then(toml::Value::as_str)
                .map(str::to_owned)
        };
        assert_eq!(wire("drc_before").as_deref(), Some("none"));
        assert_eq!(wire("drc_after").as_deref(), Some("none"));
        assert_eq!(wire("cts_report").as_deref(), Some("steiner"));
        assert_eq!(wire("cts_check"), None);
        assert_eq!(wire("cts"), None);
        assert_eq!(wire("buffer"), None);
    }

    #[test]
    fn the_clock_tree_steps_run_the_cts_commands_with_the_kit_knobs() {
        let steps = flow_steps(Some(&cts_data()), None);
        let by = |p: &str| {
            steps
                .iter()
                .find(|s| s["path"].as_str() == Some(p))
                .unwrap()
        };
        for (p, c) in [
            ("cts_check", "cts.check"),
            ("cts", "cts.build"),
            ("cts_refine", "cts.refine"),
            ("cts_report", "cts.report"),
        ] {
            assert_eq!(by(p)["command"].as_str(), Some(c));
            let k = &by(p)["knobs"];
            if p == "cts_report" {
                // A step cannot set a knob outside its namespaces (`APP0206`).
                assert!(k.get("cts.cells").is_none() && k.get("cts.max_slew_ps").is_none());
            } else {
                assert_eq!(k["cts.max_slew_ps"].as_float(), Some(400.0), "{p}");
                let cells = k["cts.cells"].as_array().unwrap();
                assert_eq!(cells.len(), 3, "{p}");
                assert_eq!(cells[0].as_str(), Some("sky130_fd_sc_hd__clkbuf_4"));
            }
            assert_eq!(k["wire.clock_c_ff_per_um"].as_float(), Some(0.214_962));
            assert_eq!(k["wire.clock_r_kohm_per_um"].as_float(), Some(1.662_81E-4));
            assert_eq!(k["timing.delay_calc"].as_str(), Some("correlate"), "{p}");
        }
        // Propagated clocks and the Steiner wire model on the report only.
        let r = &by("cts_report")["knobs"];
        assert_eq!(r["timing.clocks"].as_str(), Some("propagated"));
        assert_eq!(r["timing.wire"].as_str(), Some("steiner"));
        for p in ["cts_check", "cts", "cts_refine"] {
            let k = by(p)["knobs"].as_table().unwrap();
            assert!(
                !k.contains_key("timing.clocks") && !k.contains_key("timing.wire"),
                "{p}"
            );
        }
        // No step before has a knob table but the first placement and the
        // design-rule checks (the delay mode of their own report), so no other earlier
        // checkpoint changes.
        let first = steps
            .iter()
            .position(|s| s["path"].as_str() == Some("cts_check"))
            .unwrap();
        assert!(steps[..first].iter().all(no_flow_knobs));
        // The final check comes after, unchanged.
        assert_eq!(
            by("place_check")["params"]["require"].as_str(),
            Some("legal")
        );
        assert!(by("place_check").get("knobs").is_none());
        // A kit without clock tree data has none of it.
        let plain = flow_steps(None, None);
        assert!(
            plain
                .iter()
                .all(|s| !s["path"].as_str().unwrap().starts_with("cts"))
        );
        assert!(plain.iter().all(no_flow_knobs));
    }

    /// A step without knobs, a global placement, or a design-rule check of synthesis whose
    /// only knobs are its delay mode and no wires.
    fn no_flow_knobs(s: &toml::Value) -> bool {
        match s.get("knobs").and_then(toml::Value::as_table) {
            None => true,
            Some(k) => {
                matches!(
                    s["path"].as_str(),
                    Some("global_first" | "global" | "gate_arrivals")
                ) || (s["command"].as_str() == Some("timing.drc")
                    && k.len() == 2
                    && k.get("timing.delay_calc").and_then(toml::Value::as_str)
                        == Some("correlate")
                    && k.get("timing.wire").and_then(toml::Value::as_str) == Some("none"))
            }
        }
    }

    /// The steps of the flow without routing, with clock tree data when `cts`, the timing steps
    /// `timing` and the buffer order `order`.
    fn plain_steps(cts: bool, timing: &[&str], order: BufferOrder) -> Vec<&'static str> {
        steps_timed(cts, false, MacroFlow::None, false, timing, order, false)
    }

    fn index_of(v: &[&str], n: &str) -> Option<usize> {
        v.iter().position(|p| *p == n)
    }

    #[test]
    fn gate_arrivals_runs_once_right_before_the_first_setup_repair() {
        let v = plain_steps(true, &TIMING_STEPS, BufferOrder::Synthesis);
        assert_eq!(v.iter().filter(|p| **p == "gate_arrivals").count(), 1);
        assert_eq!(
            index_of(&v, "gate_arrivals"),
            index_of(&v, "repair").map(|k| k + 1)
        );
        assert_eq!(
            index_of(&v, "timing_gp"),
            index_of(&v, "gate_arrivals").map(|k| k + 1)
        );
        // The placed order has the final rebuffer before it.
        let v = plain_steps(true, &TIMING_STEPS, BufferOrder::Placed);
        assert_eq!(
            index_of(&v, "gate_arrivals"),
            index_of(&v, "rebuffer_final").map(|k| k + 1)
        );
        assert_eq!(
            index_of(&v, "timing_gp"),
            index_of(&v, "gate_arrivals").map(|k| k + 1)
        );
        assert!(index_of(&v, "gate_arrivals") < index_of(&v, "cts_check"));
        // The front flow, which stops before the clock tree, has it as well.
        for order in [BufferOrder::Synthesis, BufferOrder::Placed] {
            let f = front_steps(true, MacroFlow::None, false, &TIMING_STEPS, order, false);
            assert!(index_of(&f, "gate_arrivals").is_some());
            assert_eq!(
                index_of(&f, "timing_gp"),
                index_of(&f, "gate_arrivals").map(|k| k + 1)
            );
            let f = front_steps(false, MacroFlow::None, false, &TIMING_STEPS, order, false);
            assert!(index_of(&f, "gate_arrivals").is_none());
        }
        assert_eq!(stage_of("gate_arrivals"), Some("placement"));
        assert!(all_step_commands().contains(&("gate_arrivals", "cts.annotate")));
    }

    #[test]
    fn gate_arrivals_needs_clock_tree_data_and_the_first_setup_repair() {
        for order in [BufferOrder::Synthesis, BufferOrder::Placed] {
            // A kit without clock tree data.
            let v = plain_steps(false, &TIMING_STEPS, order);
            assert!(index_of(&v, "timing_gp").is_some());
            assert!(index_of(&v, "gate_arrivals").is_none());
            // `--timing-steps` without `timing_gp`, with and without the others.
            for timing in [&["timing_legal", "timing_cts"][..], &[]] {
                let v = plain_steps(true, timing, order);
                assert!(index_of(&v, "cts_check").is_some(), "{v:?}");
                assert!(index_of(&v, "gate_arrivals").is_none(), "{timing:?} {v:?}");
            }
            let v = plain_steps(true, &["timing_gp"], order);
            assert!(index_of(&v, "gate_arrivals").is_some());
        }
    }

    /// The trial tree is the build of `cts`: the step has every knob of `cts` with its value, and
    /// the timer knobs of the timed steps besides.
    #[test]
    fn gate_arrivals_has_the_knobs_of_cts_and_of_the_timed_steps() {
        let fp = placed_fp();
        let timer = "knobs = { \"timing.wire\" = \"steiner\", \"wire.signal_detour_by_sinks\" = [\"1:1\"] }\n";
        let cts = cts_data();
        let text = back_steps_timed(
            Path::new("/x/s.sdc"),
            &fp,
            &tap(),
            Some(&cts),
            None,
            timer,
            &TIMING_STEPS,
        )
        .unwrap();
        let t: toml::Value = toml::from_str(&text).unwrap();
        let by = |p: &str| {
            t["step"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["path"].as_str() == Some(p))
                .unwrap_or_else(|| panic!("no step {p}"))
                .clone()
        };
        let g = by("gate_arrivals");
        assert_eq!(g["command"].as_str(), Some("cts.annotate"));
        assert!(g["params"].as_table().unwrap().is_empty());
        let gk = g["knobs"].as_table().unwrap().clone();
        let ck = by("cts")["knobs"].as_table().unwrap().clone();
        assert!(ck.contains_key("cts.cells") && ck.contains_key("cts.max_slew_ps"));
        for (k, v) in &ck {
            assert_eq!(gk.get(k), Some(v), "the knob {k} of cts");
        }
        assert_eq!(gk["timing.wire"].as_str(), Some("steiner"));
        assert_eq!(
            gk["wire.signal_detour_by_sinks"].as_array().unwrap().len(),
            1
        );
        // A timed step has the timer knobs and no `cts.*` one.
        let r = by("timing_gp")["knobs"].as_table().unwrap().clone();
        assert!(r.keys().all(|k| !k.starts_with("cts.")));
        // The value of `cts` wins where both set one.
        let both =
            gate_arrivals_knobs(&cts, "knobs = { \"timing.delay_calc\" = \"liberty\" }\n").unwrap();
        assert_eq!(both["timing.delay_calc"].as_str(), Some("correlate"));
        assert!(gate_arrivals_knobs(&cts, "x = [").is_err());
        // A flow with no timer knobs has those of `cts` alone.
        assert_eq!(gate_arrivals_knobs(&cts, "").unwrap(), cts.knobs());
    }

    #[test]
    fn the_kit_data_has_clock_tree_knobs_for_both_kits() {
        let cfg = config_text();
        let k = cts_data();
        assert_eq!(k.max_slew_ps, Some(400.0));
        assert!(k.cells.iter().all(|c| c.contains("clkbuf")));
        let a = crate::pulp::kit::cts_kit(&cfg, Kit::ASAP7)
            .unwrap()
            .unwrap();
        assert_eq!(a.max_slew_ps, Some(100.0));
        assert_eq!(
            a.cells,
            [
                "BUFx3_ASAP7_75t_R",
                "BUFx6f_ASAP7_75t_R",
                "BUFx12_ASAP7_75t_R"
            ]
        );
        // The clock cells are buffers the kit may use: none is out by the `x1p`, `xp` or `SDF`
        // patterns of `dont_use`.
        let e = crate::pulp::kit::entry(&cfg, "asap7").unwrap();
        assert_eq!(e.dont_use, ["*x1p*_ASAP7*", "*xp*_ASAP7*", "SDF*"]);
        for c in &a.cells {
            assert!(e.buffers.contains(c), "{c}");
            assert!(
                !c.contains("x1p") && !c.contains("xp") && !c.starts_with("SDF"),
                "{c}"
            );
        }
        // A slew limit with no cells, or one that is not above 0, is refused.
        let no_cells = cfg.replace("cts_cells = [", "cts_cells_x = [");
        let e = crate::pulp::kit::cts_kit(&no_cells, Kit::SKY130);
        assert!(e.is_err());
        let bad = cfg.replace("cts_max_slew_ps = 400.0", "cts_max_slew_ps = 0.0");
        let e = crate::pulp::kit::cts_kit(&bad, Kit::SKY130).unwrap_err();
        assert!(format!("{e}").contains("not above 0"), "{e}");
    }

    #[test]
    fn the_clock_tree_row_is_read_from_the_report() {
        let r = cts_row(REPORT).unwrap();
        assert_eq!(r.trees, 2);
        assert_eq!(r.sinks, 2004);
        assert_eq!(r.levels, 3);
        assert_eq!(r.buffers, 143);
        assert_eq!(r.wire_dbu, 91_000);
        assert!((r.buffer_area_um2 - 4030.5).abs() < 1e-9);
        assert!((r.latency_min_ps.unwrap() - 100.0).abs() < 1e-9);
        assert!((r.latency_max_ps.unwrap() - 238.0).abs() < 1e-9);
        // Rise: 100 to 238; fall: 110 to 200. The skew is the larger.
        assert!((r.skew_ps.unwrap() - 138.0).abs() < 1e-9);
    }

    #[test]
    fn a_report_without_latency_or_with_an_ideal_clock_is_refused() {
        let none = r#"{"trees": [{"sinks": 4, "levels": 1, "buffers": 1, "inverters": 0, "latency": []}]}"#;
        let e = cts_row(none).unwrap_err();
        assert!(format!("{e}").contains("no latency"), "{e}");
        let ideal = REPORT.replacen("\"propagated\": true", "\"propagated\": false", 1);
        let e = cts_row(&ideal).unwrap_err();
        assert!(
            format!("{e}").contains("clock clk is not propagated"),
            "{e}"
        );
        assert!(cts_row("{}").is_err());
    }

    #[test]
    fn a_report_with_no_tree_gives_a_row_that_says_none() {
        let r = cts_row(r#"{"trees": []}"#).unwrap();
        assert_eq!((r.trees, r.sinks, r.buffers, r.wire_dbu), (0, 0, 0, 0));
        assert_eq!(r.skew_ps, None);
        assert_eq!(r.latency_min_ps, None);
        assert_eq!(r.latency_max_ps, None);
    }

    /// A tree below a clock gate that drives only further gates, as `cts.report` gives it: no
    /// register sink, so its clock has no latency and is not propagated at any sink.
    const GATES_ONLY: &str = r#"{"sinks": 0, "gates": 128, "levels": 4, "buffers": 67, "inverters": 0,
       "repeater_area_um2": 500.0, "steiner_wire_dbu": 7000,
       "latency": [{"clock": "clk", "propagated": false, "sinks": 0, "rise": null, "fall": null}]}"#;

    #[test]
    fn a_tree_of_gates_only_has_no_latency_and_counts_in_the_rest_of_the_row() {
        let with = REPORT.replacen(
            r#"{"trees": ["#,
            &format!(r#"{{"trees": [{GATES_ONLY},"#),
            1,
        );
        let r = cts_row(&with).unwrap();
        let plain = cts_row(REPORT).unwrap();
        // Its structure counts.
        assert_eq!(r.trees, plain.trees + 1);
        assert_eq!(r.sinks, plain.sinks);
        assert_eq!(r.levels, plain.levels.max(4));
        assert_eq!(r.buffers, plain.buffers + 67);
        assert_eq!(r.wire_dbu, plain.wire_dbu + 7000);
        assert!((r.buffer_area_um2 - (plain.buffer_area_um2 + 500.0)).abs() < 1e-9);
        // The latency and the skew are those of the trees with sinks, bit for bit.
        let bits = |v: Option<f64>| v.unwrap().to_bits();
        assert_eq!(bits(r.latency_min_ps), bits(plain.latency_min_ps));
        assert_eq!(bits(r.latency_max_ps), bits(plain.latency_max_ps));
        assert_eq!(bits(r.skew_ps), bits(plain.skew_ps));
    }

    #[test]
    fn a_report_where_no_tree_has_a_sink_is_refused() {
        let e = cts_row(&format!(r#"{{"trees": [{GATES_ONLY}]}}"#)).unwrap_err();
        assert_eq!(format!("{e}"), "cts.report has no latency");
    }

    #[test]
    fn a_row_with_no_latency_names_the_note_that_says_why() {
        let e = "cts.report has no latency";
        let timer = "note[CTR0305]: the timer cannot be built: TIM0404";
        let log = format!("info: a tree\n  {timer}\n{{\"trees\": []}}\n");
        assert_eq!(cts_error(e, &log), format!("{e}: {timer}"));
        let none = "note[CTR0303]: the design has no constraints";
        assert_eq!(cts_error(e, none), format!("{e}: {none}"));
        assert_eq!(cts_error(e, "note[CTR0304]: another note"), e);
    }

    #[test]
    fn only_an_entry_that_says_it_has_no_sink_is_skipped() {
        // The same entry without the count is an ideal clock as far as the row can tell.
        let no_count = GATES_ONLY.replacen(
            r#""propagated": false, "sinks": 0,"#,
            r#""propagated": false,"#,
            1,
        );
        let e = cts_row(&format!(r#"{{"trees": [{no_count}]}}"#)).unwrap_err();
        assert!(
            format!("{e}").contains("clock clk is not propagated"),
            "{e}"
        );
        // An ideal clock with sinks beside a tree of gates only is still refused.
        let ideal = REPORT.replacen("\"propagated\": true", "\"propagated\": false", 1);
        let both = ideal.replacen(
            r#"{"trees": ["#,
            &format!(r#"{{"trees": [{GATES_ONLY},"#),
            1,
        );
        let e = cts_row(&both).unwrap_err();
        assert!(
            format!("{e}").contains("clock clk is not propagated"),
            "{e}"
        );
    }

    #[test]
    fn taps_follow_the_floorplan_with_the_kit_cell_and_distance() {
        let fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        let at = |c: &str| text.find(&format!("command = \"{c}\"")).unwrap();
        assert!(at("floorplan.init") < at("floorplan.tapcells"), "{text}");
        assert!(at("floorplan.tapcells") < at("place.global"), "{text}");
        // The pins between a first and a second global placement.
        let second = text.rfind("command = \"place.global\"").unwrap();
        assert!(at("place.global") < at("floorplan.place_pins"), "{text}");
        assert!(at("floorplan.place_pins") < second, "{text}");
        let again = text.rfind("command = \"floorplan.place_pins\"").unwrap();
        assert!(second < again && again < at("place.legalize"), "{text}");
        let step = text
            .split("[[step]]")
            .find(|s| s.contains("floorplan.tapcells"))
            .unwrap();
        assert!(step.contains("path = \"taps\""), "{step}");
        assert!(step.contains(r#"tap_master = "t""#), "{step}");
        assert!(step.contains("distance_um = 14.0"), "{step}");
        assert!(!step.contains("endcap_master"), "{step}");
        let with = TapKit {
            endcap_master: Some("e".into()),
            ..tap()
        };
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &with, None, None).unwrap();
        assert!(text.contains(r#"endcap_master = "e""#), "{text}");
    }

    /// The counts of the timer diagnostics of a step log: the lines shown and the lines the log
    /// counts as more, `TIM0505` by its endpoints, other prefixes left out.
    #[test]
    fn the_codes_of_a_log_are_counted_with_the_lines_it_leaves_out() {
        let log = "note[TIM0505]: 263 endpoints have a capture clock and no launch reaches them\n\
                   warning[TIM0253]: a\nwarning[TIM0253]: b\nwarning[TIM0240]: c\n\
                   note[OPT0005]: not counted\nnote: 243 more TIM0253 in the run record\n\
                   note: 100 more TIM0240 in the run record\nnote: 5 more OPT0005 in the run record\n";
        let m = code_counts(log, "TIM");
        assert_eq!(m.get("TIM0505"), Some(&263));
        assert_eq!(m.get("TIM0253"), Some(&245));
        assert_eq!(m.get("TIM0240"), Some(&101));
        assert_eq!(m.get("TIM0103"), None);
        assert_eq!(m.len(), 3, "{m:?}");
    }

    /// The flow of a chip floorplan has the synthesis steps and then the pad, macro, grid and check
    /// steps in order, with the die, the core, the rule file and the ring of the row, and no
    /// placement step.
    #[test]
    fn a_chip_floorplan_has_the_pad_and_grid_steps_and_no_placement() {
        let io = crate::pulp::kit::IoLayers {
            horizontal: vec!["met3".into()],
            vertical: vec!["met2".into()],
        };
        let mut fp = FloorplanRecord::new("unithd", 0.6, &io, &[], &[]);
        fp.pdn = Some(PdnKit {
            supply_nets: serde_json::json!([{"name": "VPWR", "use": "power", "pins": ["VPWR"]}]),
            plan: serde_json::json!({}),
            macro_patterns: BTreeMap::new(),
        });
        fp.chip = Some(chip::ChipRecord {
            die_um: [1100.0, 1000.0],
            core_um: [100.0, 100.0, 900.0, 900.0],
            pin_rules: PathBuf::from("/x/pads.toml"),
            ring_width_um: 2.0,
            ring_spacing_um: 1.0,
            ring_offset_um: 3.0,
            pad_strap_layer: "met3".into(),
            pad_strap_width_um: 2.0,
        });
        fp.macros = Some(MacroRecord {
            halo_um: 2.0,
            lefs: Vec::new(),
            libertys: Vec::new(),
            placement: None,
            placer: Some("hier".into()),
            channel_um: Some([80.0, 80.0]),
        });
        let t = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        let cmds: Vec<&str> = t
            .lines()
            .filter_map(|l| l.strip_prefix("command = \""))
            .map(|l| l.trim_end_matches('"'))
            .collect();
        let at = |c: &str| {
            cmds.iter()
                .rposition(|x| *x == c)
                .unwrap_or_else(|| panic!("{c}"))
        };
        for w in [
            "design.flatten",
            "floorplan.init",
            "floorplan.pin_rules",
            "floorplan.place_pads",
            "floorplan.finish_io",
            "floorplan.place_macros",
            "floorplan.macro_halos",
            "floorplan.tapcells",
            "floorplan.supply_nets",
            "floorplan.pdn_plan",
            "floorplan.pdn",
            "floorplan.pdn_check",
            "floorplan.pin_check",
            "timing.drc",
            "io.write_def",
        ]
        .windows(2)
        {
            assert!(at(w[0]) < at(w[1]), "{} before {}: {cmds:?}", w[0], w[1]);
        }
        assert!(at("synth.check") < at("design.flatten"));
        assert!(!cmds.contains(&"place.global"), "{cmds:?}");
        assert_eq!(cmds.last(), Some(&"io.write_def"));
        assert!(t.contains("[[step]]\npath = \"timing_flat\""), "{t}");
        assert!(t.contains("die_um = [1100.0, 1000.0]"), "{t}");
        assert!(t.contains("core_um = [100.0, 100.0, 900.0, 900.0]"), "{t}");
        assert!(t.contains(r#"file = "/x/pads.toml""#), "{t}");
        assert!(t.contains(r#"macros = "movable""#), "{t}");
        assert!(
            t.contains(r#"kind = "ring""#) && t.contains("[[step]]"),
            "{t}"
        );
        let checks = t.matches(r#"require = "clean""#).count();
        assert_eq!(checks, 3, "place_pads, pdn_check and pin_check: {t}");
        assert!(t.contains(r#"kind = "macro_pins""#), "{t}");
        // Without macros the macro steps are left out.
        fp.macros = None;
        let t = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        assert!(!t.contains("floorplan.place_macros"), "{t}");
        assert!(!t.contains(r#"macros = "movable""#), "{t}");
        assert_eq!(t.matches(r#"require = "clean""#).count(), 3, "{t}");
    }

    /// A kit with filler masters fills the rows right after the detailed routing and checks that
    /// every row site is covered once last; a kit without them has neither.
    #[test]
    fn a_kit_with_fillers_fills_after_the_detailed_routing() {
        let fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let with = TapKit {
            fill_masters: vec!["f1".into(), "f2".into()],
            decap_masters: vec!["d1".into()],
            ..tap()
        };
        let g = grid();
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &with, None, Some(&g)).unwrap();
        let at = |n: &str| text.find(&format!("path = \"{n}\"")).unwrap();
        assert!(at("droute") < at("fill"), "{text}");
        assert!(at("fill") < at("routed_def"), "{text}");
        assert!(at("routed_def") < at("antenna"), "{text}");
        assert!(at("antenna") < at("timing_route"), "{text}");
        assert!(at("routed_def") < at("fill_check"), "{text}");
        assert!(text.contains(r#"filler_masters = ["f1", "f2"]"#), "{text}");
        assert!(text.contains(r#"decap_masters = ["d1"]"#), "{text}");
        assert_eq!(text.matches("require_filled = true").count(), 1, "{text}");
        let check = text
            .split("[[step]]")
            .find(|s| s.contains("path = \"place_check\""))
            .unwrap();
        assert!(!check.contains("require_filled"), "{check}");
        let without = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, Some(&g)).unwrap();
        assert!(!without.contains("finish.fillers"), "{without}");
        assert!(!without.contains("fill_check"), "{without}");
    }

    #[test]
    fn a_variant_with_macros_blocks_the_halos_after_the_legalisation() {
        let mut fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        // Without macros there is no halo step.
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        assert!(!text.contains("floorplan.macro_halos"), "{text}");
        assert!(!text.contains("cgp_overflow_stop"), "{text}");
        assert!(!steps_with(false, false, MacroFlow::None, false).contains(&"halos"));
        fp.macros = Some(MacroRecord {
            halo_um: 2.0,
            lefs: Vec::new(),
            libertys: Vec::new(),
            placement: None,
            placer: None,
            channel_um: None,
        });
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        let step = |path: &str| {
            text.split("[[step]]")
                .find(|s| s.contains(&format!("path = \"{path}\"")))
                .unwrap_or_else(|| panic!("{path}: {text}"))
                .to_owned()
        };
        assert!(step("halos").contains("halo_um = 2.0"), "{text}");
        // The first placement stops both mixed-size phases early; the second keeps the defaults,
        // starts from the first, and no tap is there yet for either.
        let reg = sc_app::Registry::standard(&sc_cmd_base::BuildId::from_parts("0", None, false))
            .unwrap();
        let flow = sc_app::flow::Flow::parse(&text, "flow.toml", &reg).unwrap();
        let res = sc_app::resolve::resolve(&reg, &flow, &[]).unwrap();
        let knob = |p: &str, k: &str| {
            let at = flow.steps.iter().position(|s| s.path.as_str() == p);
            res.for_step(&reg, &flow, at.unwrap()).get(k).cloned()
        };
        let (mgp, cgp) = (
            "place.global.overflow_stop",
            "place.global.cgp_overflow_stop",
        );
        assert_eq!(knob("global_first", mgp), Some(KnobValue::Float(0.5)));
        assert_eq!(knob("global_first", cgp), Some(KnobValue::Float(0.5)));
        assert_eq!(knob("global", mgp), Some(KnobValue::Float(0.1)));
        assert_eq!(knob("global", cgp), Some(KnobValue::Float(0.07)));
        let density = "place.global.target_density";
        assert_eq!(knob("global_first", density), Some(KnobValue::Float(0.6)));
        assert_eq!(knob("global", density), Some(KnobValue::Float(0.6)));
        assert!(step("global").contains(r#"init = "current""#), "{text}");
        assert!(step("legalize").contains(r#"scope = "all""#), "{text}");
        assert!(step("legalize_halo").contains(r#"scope = "all""#), "{text}");
        assert!(step("taps").contains(r#"cover = "fixed""#), "{text}");
        let all = steps_with(true, true, MacroFlow::Mixed, false);
        let at = |p: &str| all.iter().position(|s| *s == p).unwrap();
        // No tap step between the floorplan and the first global placement.
        assert_eq!(at("split_ties"), at("floorplan") + 1);
        assert_eq!(at("global_first"), at("split_ties") + 1);
        assert_eq!(at("halos"), at("legalize") + 1);
        assert_eq!(at("taps"), at("halos") + 1);
        assert_eq!(at("legalize_halo"), at("taps") + 1);
        assert_eq!(all.iter().filter(|s| **s == "taps").count(), 1);
        // The second repair sees the macros fixed, the halos blocked and the tap cells.
        assert_eq!(at("detailed"), at("legalize_halo") + 1);
        assert_eq!(at("repair_legal"), at("detailed") + 1);
        assert_eq!(at("timing_legal"), at("repair_legal") + 1);
        assert_eq!(at("legalize_new"), at("timing_legal") + 1);
        assert_eq!(at("pins"), at("global_first") + 1);
        assert_eq!(at("global"), at("pins") + 1);
        assert_eq!(at("repair"), at("pins_again") + 1);
        assert_eq!(at("gate_arrivals"), at("repair") + 1);
        assert_eq!(at("timing_gp"), at("gate_arrivals") + 1);
        assert_eq!(at("legalize"), at("timing_gp") + 1);
        assert_eq!(at("groute"), at("def") + 1);
        // The flow text and the step list agree.
        let order: Vec<&str> = all
            .iter()
            .copied()
            .filter(|p| text.contains(&format!("path = \"{p}\"")))
            .collect();
        assert!(order.contains(&"halos") && order.contains(&"legalize_halo"));
    }

    /// The floorplan record of `cva6.default` on sky130 from the corpus data, as `prepare`
    /// builds it without `--macro-def` and `--macro-placer`.
    fn hand_fp(def_dir: &Path) -> FloorplanRecord {
        let data = crate::pulp::macros::MacroData::builtin().unwrap();
        let h = data
            .hand_floorplan("cva6.default", Kit::SKY130, def_dir)
            .unwrap()
            .expect("hand floorplan");
        let mut fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into(), "met4".into()],
            },
            &[],
            &[],
        );
        fp.macros = Some(MacroRecord {
            halo_um: 2.0,
            lefs: Vec::new(),
            libertys: Vec::new(),
            placement: Some(h.def.clone()),
            placer: None,
            channel_um: Some([80.0, 80.0]),
        });
        fp.hand = Some(HandRecord {
            die_um: h.die_um,
            core_um: h.core_um,
            blockages: h.blockage_rects_um,
            pin_rules: h.pin_rules,
            pin_method: h.pin_method,
            step_knobs: h.step_knobs,
        });
        fp
    }

    /// The flow of `cva6.default` on sky130 has the die and core of the hand floorplan in place
    /// of the utilisation, fixes the macros of its DEF, blocks their halos and then the corner
    /// rectangles, before the tap cells.
    #[test]
    fn a_hand_floorplan_gives_the_die_the_macros_and_the_blockages() {
        let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("..");
        let fp = hand_fp(&root);
        assert_eq!(fp.macro_flow(), MacroFlow::Hand);
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        let step = |path: &str| {
            text.split("[[step]]")
                .find(|s| s.contains(&format!("path = \"{path}\"")))
                .unwrap_or_else(|| panic!("{path}: {text}"))
                .to_owned()
        };
        let init = step("floorplan");
        assert!(init.contains("die_um = [4553.54, 5203.36]"), "{init}");
        assert!(
            init.contains("core_um = [5.06, 5.44, 4548.48, 5197.92]"),
            "{init}"
        );
        for k in ["utilisation", "aspect_ratio", "core_margin_um"] {
            assert!(!init.contains(k), "{k}: {init}");
        }
        assert!(init.contains("macros = \"movable\""), "{init}");
        let place = step("place_macros");
        assert!(
            place.contains(r#"command = "floorplan.place_macro""#),
            "{place}"
        );
        assert!(
            place.contains("floorplans/cva6.default-sky130.def"),
            "{place}"
        );
        assert!(place.contains(r#"status = "fixed""#), "{place}");
        assert!(!text.contains("floorplan.place_macros"), "{text}");
        assert!(step("halos").contains("halo_um = 2.0"), "{text}");
        let gaps = step("corner_gaps");
        assert!(gaps.contains(r#"command = "floorplan.blockage""#), "{gaps}");
        assert!(
            gaps.contains(
                "rects_um = [[1041.02, 2258.4, 1161.02, 2298.4], [1121.02, 2298.4, 1161.02, 2378.4], [1041.02, 2069.92, 1161.02, 2109.92], [1121.02, 1989.92, 1161.02, 2069.92], [3372.52, 3620.32, 3552.52, 3680.32], [3372.52, 3500.32, 3432.52, 3620.32], [3392.52, 3748.96, 3512.52, 3788.96], [3392.52, 3788.96, 3432.52, 3868.96]]"
            ),
            "{gaps}"
        );
        let reg = sc_app::Registry::standard(&sc_cmd_base::BuildId::from_parts("0", None, false))
            .unwrap();
        sc_app::flow::Flow::parse(&text, "flow.toml", &reg).unwrap();
        let all = steps_with(true, true, MacroFlow::Hand, false);
        let at = |p: &str| all.iter().position(|s| *s == p).unwrap();
        assert_eq!(at("place_macros"), at("floorplan") + 1);
        assert_eq!(at("halos"), at("place_macros") + 1);
        assert_eq!(at("corner_gaps"), at("halos") + 1);
        assert_eq!(at("pin_rules"), at("corner_gaps") + 1);
        assert_eq!(at("taps"), at("pin_rules") + 1);
        assert_eq!(stage_of("corner_gaps"), Some("placement"));
        assert_eq!(stage_of("pin_rules"), Some("placement"));
    }

    /// The hand floorplan emits the pin rule file after the blockages, the method of its data
    /// for both pin steps (anchor and slots as the harness has them) and its target density on
    /// both global placements, next to the knobs of the harness.
    #[test]
    fn a_hand_floorplan_gives_pin_rules_pin_method_and_density() {
        let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("..");
        let fp = hand_fp(&root);
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        let step = |path: &str| {
            text.split("[[step]]")
                .find(|s| s.contains(&format!("path = \"{path}\"")))
                .unwrap_or_else(|| panic!("{path}: {text}"))
                .to_owned()
        };
        let rules = step("pin_rules");
        assert!(
            rules.contains(r#"command = "floorplan.pin_rules""#),
            "{rules}"
        );
        assert!(
            rules.contains("floorplans/cva6.default-sky130-pins.toml"),
            "{rules}"
        );
        for path in ["pins", "pins_again"] {
            let pins = step(path);
            assert!(pins.contains(r#"method = "nearest""#), "{pins}");
            assert!(pins.contains(r#"anchor = "net""#), "{pins}");
            assert!(pins.contains("section_slots = 200"), "{pins}");
        }
        let first = step("global_first");
        assert!(
            first.contains("\"place.global.target_density\" = 0.35"),
            "{first}"
        );
        assert!(
            first.contains("\"place.global.overflow_stop\" = 0.5"),
            "{first}"
        );
        assert!(!first.contains("target_density = 0.6"), "{first}");
        let second = step("global");
        assert!(
            second.contains("\"place.global.target_density\" = 0.35"),
            "{second}"
        );
        assert!(!second.contains("target_density = 0.6"), "{second}");
        let reg = sc_app::Registry::standard(&sc_cmd_base::BuildId::from_parts("0", None, false))
            .unwrap();
        sc_app::flow::Flow::parse(&text, "flow.toml", &reg).unwrap();
    }

    /// A record without a hand floorplan keeps the utilisation die, the harness pin method and
    /// target density, and has none of its steps.
    #[test]
    fn without_hand_data_the_flow_is_the_one_of_the_placer() {
        let root = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("..");
        let mut fp = hand_fp(&root);
        fp.hand = None;
        fp.macros.as_mut().unwrap().placement = None;
        fp.macros.as_mut().unwrap().placer = Some("hier".into());
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        assert!(text.contains("utilisation = 0.5"), "{text}");
        assert!(
            !text.contains("die_um") && !text.contains("floorplan.blockage"),
            "{text}"
        );
        assert!(text.contains("floorplan.place_macros"), "{text}");
        assert!(!text.contains("floorplan.pin_rules"), "{text}");
        assert!(text.contains(r#"method = "assign""#), "{text}");
        assert!(!text.contains("method = \"nearest\""), "{text}");
        assert!(
            text.contains("\"place.global.target_density\" = 0.6"),
            "{text}"
        );
        assert!(!text.contains("target_density = 0.35"), "{text}");
        let json = serde_json::to_string(&fp).unwrap();
        assert!(!json.contains("hand"), "{json}");
    }

    /// The die of a hand floorplan is not patched with a utilisation: the flow file is the one
    /// as written.
    #[test]
    fn a_hand_floorplan_keeps_its_flow_file() {
        let dir = std::env::temp_dir().join(format!("die-hand-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("out/netlist.v"), "module top;\nendmodule\n").unwrap();
        let mut p = die_prepared(
            Some(MacroRecord {
                halo_um: 2.0,
                lefs: Vec::new(),
                libertys: Vec::new(),
                placement: Some(PathBuf::from("/x/m.def")),
                placer: None,
                channel_um: None,
            }),
            &dir,
        );
        p.macros = MacroFlow::Hand;
        let got = floorplan_flow_of(&BTreeMap::new(), &p, &dir, "floorplan", None).unwrap();
        assert_eq!(got, p.flow);
        assert!(!dir.join("flow-floorplan.toml").exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// With a placed DEF of macro positions the macros are fixed right after the floorplan,
    /// their halos follow, then the tap cells and the placement; no mixed-size knob and no halo
    /// step after the legalisation.
    #[test]
    fn a_macro_def_fixes_the_macros_after_the_floorplan() {
        let mut fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        fp.macros = Some(MacroRecord {
            halo_um: 2.0,
            lefs: Vec::new(),
            libertys: Vec::new(),
            placement: Some(PathBuf::from("/x/orfs.def")),
            placer: None,
            channel_um: None,
        });
        assert_eq!(fp.macro_flow(), MacroFlow::Manual);
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        let step = |path: &str| {
            text.split("[[step]]")
                .find(|s| s.contains(&format!("path = \"{path}\"")))
                .unwrap_or_else(|| panic!("{path}: {text}"))
                .to_owned()
        };
        let place = step("place_macros");
        assert!(
            place.contains(r#"command = "floorplan.place_macro""#),
            "{place}"
        );
        assert!(place.contains(r#"def = "/x/orfs.def""#), "{place}");
        assert!(place.contains(r#"status = "fixed""#), "{place}");
        assert!(!text.contains("cgp_overflow_stop"), "{text}");
        assert!(!text.contains("legalize_halo"), "{text}");
        let reg = sc_app::Registry::standard(&sc_cmd_base::BuildId::from_parts("0", None, false))
            .unwrap();
        sc_app::flow::Flow::parse(&text, "flow.toml", &reg).unwrap();
        let all = steps_with(true, true, MacroFlow::Manual, false);
        let at = |p: &str| all.iter().position(|s| *s == p).unwrap();
        assert_eq!(at("place_macros"), at("floorplan") + 1);
        assert_eq!(at("halos"), at("place_macros") + 1);
        assert_eq!(at("taps"), at("halos") + 1);
        assert_eq!(at("split_ties"), at("taps") + 1);
        assert_eq!(at("global_first"), at("split_ties") + 1);
        assert!(!all.contains(&"legalize_halo"));
        assert_eq!(all.iter().filter(|s| **s == "halos").count(), 1);
    }

    /// The placer of the macro data unless `--macro-placer` names another; `mixed` and a
    /// placed DEF select no placer.
    #[test]
    fn the_macro_placer_comes_from_the_data_unless_the_option_names_one() {
        let mut o = Options {
            variants: Vec::new(),
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: None,
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            kit: crate::pulp::kit::Kit::SKY130,
            threads: 1,
            compare: false,
            extra_sets: Vec::new(),
            stop_after: None,
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            front: FrontMode::Off,
            front_at: Vec::new(),
            arm: Arm::default(),
            margin: Margin::Meet,
            flow: Flow::Ours,
            keep_steps: Vec::new(),
            equiv: None,
            logs: None,
            period_ps: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: Vec::new(),
            buffer_order: BufferOrder::Synthesis,
            buffer_order_given: false,
            rtl_trace: None,
            summary: None,
        };
        assert_eq!(macro_placer(&o, "hier").as_deref(), Some("hier"));
        o.macro_placer = Some("re2map".into());
        assert_eq!(macro_placer(&o, "hier").as_deref(), Some("re2map"));
        o.macro_placer = Some(MIXED.into());
        assert_eq!(macro_placer(&o, "hier"), None);
        o.macro_placer = None;
        o.macro_def = Some(PathBuf::from("/x/orfs.def"));
        assert_eq!(macro_placer(&o, "hier"), None);
        assert_eq!(
            crate::pulp::macros::MacroData::builtin().unwrap().placer,
            "hier"
        );
    }

    /// With an automatic macro placer the macros are placed and fixed right after the
    /// floorplan with the halo and channel of the kit, their halos follow, then the tap cells
    /// and the placement; no mixed-size knob and no halo steps after the legalisation.
    #[test]
    fn a_macro_placer_places_the_macros_after_the_floorplan() {
        let mut fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        fp.macros = Some(MacroRecord {
            halo_um: 2.0,
            lefs: Vec::new(),
            libertys: Vec::new(),
            placement: None,
            placer: Some("hier".into()),
            channel_um: Some([80.0, 40.0]),
        });
        assert_eq!(fp.macro_flow(), MacroFlow::Auto);
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        let step = |path: &str| {
            text.split("[[step]]")
                .find(|s| s.contains(&format!("path = \"{path}\"")))
                .unwrap_or_else(|| panic!("{path}: {text}"))
                .to_owned()
        };
        let place = step("place_macros");
        assert!(
            place.contains(r#"command = "floorplan.place_macros""#),
            "{place}"
        );
        assert!(place.contains(r#"placer = "hier""#), "{place}");
        assert!(place.contains("channel_um = [80.0, 40.0]"), "{place}");
        assert!(place.contains("halo_um = 2.0"), "{place}");
        assert!(!text.contains("cgp_overflow_stop"), "{text}");
        assert!(!text.contains("legalize_halo"), "{text}");
        let reg = sc_app::Registry::standard(&sc_cmd_base::BuildId::from_parts("0", None, false))
            .unwrap();
        sc_app::flow::Flow::parse(&text, "flow.toml", &reg).unwrap();
        let all = steps_with(true, true, MacroFlow::Auto, false);
        let at = |p: &str| all.iter().position(|s| *s == p).unwrap();
        assert_eq!(at("place_macros"), at("floorplan") + 1);
        assert_eq!(at("halos"), at("place_macros") + 1);
        assert_eq!(at("taps"), at("halos") + 1);
        assert!(!all.contains(&"legalize_halo"));
    }

    /// The flow of each kit gets the tap settings of `bench/reference/synth.toml`.
    #[test]
    fn the_flow_of_each_kit_has_its_reference_tap_settings() {
        let cfg = std::fs::read_to_string(
            crate::xtask_dir()
                .join("..")
                .join("bench/reference/synth.toml"),
        )
        .unwrap();
        let fp = |site: &str| {
            FloorplanRecord::new(
                site,
                0.6,
                &crate::pulp::kit::IoLayers {
                    horizontal: vec!["h".into()],
                    vertical: vec!["v".into()],
                },
                &[],
                &[],
            )
        };
        let step = |kit: Kit| {
            let tap = crate::pulp::kit::tap_kit(&cfg, kit).unwrap();
            let text = back_steps(Path::new("/x/s.sdc"), &fp("s"), &tap, None, None).unwrap();
            text.split("[[step]]")
                .find(|s| s.contains("floorplan.tapcells"))
                .unwrap()
                .to_owned()
        };
        let s = step(Kit::SKY130);
        assert!(
            s.contains(r#"tap_master = "sky130_fd_sc_hd__tapvpwrvgnd_1""#),
            "{s}"
        );
        assert!(
            s.contains("distance_um = 14.0") && !s.contains("endcap_master"),
            "{s}"
        );
        // The design-rule steps of synthesis read the Liberty tables, and of the steps without
        // timed knobs (empty in this flow text) only they set the delay mode.
        let tap = crate::pulp::kit::tap_kit(&cfg, Kit::SKY130).unwrap();
        let text = back_steps(Path::new("/x/s.sdc"), &fp("s"), &tap, None, None).unwrap();
        let parsed: toml::Value = toml::from_str(&text).unwrap();
        let steps = parsed["step"].as_array().unwrap();
        assert_eq!(
            steps
                .iter()
                .filter(|s| s["command"].as_str() == Some("timing.drc"))
                .count(),
            3
        );
        for s in steps {
            let drc = matches!(s["path"].as_str(), Some("drc_before" | "drc_after"));
            assert_eq!(
                s.get("knobs")
                    .and_then(|k| k.get("timing.delay_calc"))
                    .and_then(toml::Value::as_str),
                drc.then_some("correlate"),
                "{s}"
            );
        }
        let a = step(Kit::ASAP7);
        assert!(a.contains(r#"tap_master = "TAPCELL_ASAP7_75t_R""#), "{a}");
        assert!(a.contains("distance_um = 25.0"), "{a}");
        assert!(
            a.contains(r#"endcap_master = "TAPCELL_ASAP7_75t_R""#),
            "{a}"
        );
    }

    #[test]
    fn the_timing_steps_are_chosen_one_by_one_and_need_the_clock_tree_for_the_last() {
        let pos = |v: &[&str], n: &str| v.iter().position(|s| *s == n);
        for pick in TIMING_STEPS {
            let v = steps_timed(
                true,
                false,
                MacroFlow::None,
                false,
                &[pick],
                BufferOrder::Synthesis,
                false,
            );
            for other in TIMING_STEPS {
                assert_eq!(v.contains(&other), other == pick, "{pick}: {v:?}");
            }
        }
        let none = steps_timed(
            true,
            true,
            MacroFlow::None,
            false,
            &[],
            BufferOrder::Synthesis,
            false,
        );
        // The timing of the routed design is a step of the routing, not a repair of the timing
        // steps.
        assert!(
            !none.iter().any(|s| s.starts_with("timing_")
                && *s != "timing_route"
                && *s != "timing_pre_antenna"),
            "{none:?}"
        );
        assert!(none.contains(&"timing_route"), "{none:?}");
        // The four timing steps and the trial tree of the gates, which needs `timing_gp`.
        assert_eq!(none.len() + 5, steps(true, true).len());
        // A kit without clock tree data has the two placement steps only.
        let no_cts = steps_timed(
            false,
            false,
            MacroFlow::None,
            false,
            &TIMING_STEPS,
            BufferOrder::Synthesis,
            false,
        );
        assert!(no_cts.contains(&"timing_gp") && no_cts.contains(&"timing_legal"));
        assert!(!no_cts.contains(&"timing_cts"), "{no_cts:?}");
        let all = steps(true, false);
        assert_eq!(
            pos(&all, "gate_arrivals"),
            pos(&all, "repair").map(|p| p + 1)
        );
        assert_eq!(
            pos(&all, "timing_gp"),
            pos(&all, "gate_arrivals").map(|p| p + 1)
        );
        assert_eq!(
            pos(&all, "timing_legal"),
            pos(&all, "repair_legal").map(|p| p + 1)
        );
        assert_eq!(
            pos(&all, "timing_cts"),
            pos(&all, "repair_last").map(|p| p + 1)
        );
        assert_eq!(
            pos(&all, "timing_hold"),
            pos(&all, "timing_cts").map(|p| p + 1)
        );
        // The option names a subset, in flow order.
        let chosen = vec!["timing_cts".to_owned(), "timing_gp".to_owned()];
        assert_eq!(selected_timing(&chosen), ["timing_gp", "timing_cts"]);
    }

    #[test]
    fn the_timing_steps_run_the_resize_rounds_with_the_timer_knobs() {
        let fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let knobs =
            "knobs = { \"timing.wire\" = \"steiner\", \"timing.delay_calc\" = \"correlate\" }\n";
        let cts = cts_data();
        let text = back_steps_timed(
            Path::new("/x/s.sdc"),
            &fp,
            &tap(),
            Some(&cts),
            None,
            knobs,
            &TIMING_STEPS,
        )
        .unwrap();
        let t: toml::Value = toml::from_str(&text).unwrap();
        let steps = t["step"].as_array().unwrap();
        for name in TIMING_STEPS {
            let s = steps
                .iter()
                .find(|s| s["path"].as_str() == Some(name))
                .unwrap_or_else(|| panic!("{name}: {text}"));
            assert_eq!(s["command"].as_str(), Some("optimize"), "{name}");
            let phases: Vec<&str> = s["params"]["phases"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p.as_str().unwrap())
                .collect();
            let want: &[&str] = match name {
                "timing_hold" => &["hold"],
                // The first placement is restructured after its setup repair, and every
                // setup step ends with the area recovery.
                "timing_gp" => &["setup", "restructure", "recovery"],
                _ => &["setup", "recovery"],
            };
            assert_eq!(phases, want, "{name}");
            assert_eq!(
                s["params"]["stage"].as_str(),
                Some(if matches!(name, "timing_cts" | "timing_hold") {
                    "post_cts"
                } else {
                    "placed"
                }),
                "{name}"
            );
            assert!(s["params"].get("mode").is_none(), "{name}");
            // The legalisation of the flow follows `timing_gp` right after.
            assert_eq!(
                s["params"]["legalize_changed"].as_bool(),
                Some(name != "timing_gp"),
                "{name}"
            );
            let k = &s["knobs"];
            assert_eq!(k["timing.wire"].as_str(), Some("steiner"), "{name}");
            assert_eq!(k["timing.delay_calc"].as_str(), Some("correlate"), "{name}");
            assert_eq!(
                k.get("timing.clocks").and_then(toml::Value::as_str),
                matches!(name, "timing_cts" | "timing_hold").then_some("propagated"),
                "{name}"
            );
        }
    }

    #[test]
    fn the_io_latency_step_has_the_timer_knobs_and_propagated_clocks() {
        assert!(TIMED_STEPS.contains(&"io_latency"));
        let fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let knobs =
            "knobs = { \"timing.wire\" = \"steiner\", \"timing.delay_calc\" = \"correlate\" }\n";
        let cts = cts_data();
        let text = back_steps_timed(
            Path::new("/x/s.sdc"),
            &fp,
            &tap(),
            Some(&cts),
            None,
            knobs,
            &[],
        )
        .unwrap();
        let t: toml::Value = toml::from_str(&text).unwrap();
        let steps = t["step"].as_array().unwrap();
        let s = steps
            .iter()
            .find(|s| s["path"].as_str() == Some("io_latency"))
            .unwrap_or_else(|| panic!("{text}"));
        assert_eq!(s["command"].as_str(), Some("timing.set_io_latency"));
        let k = &s["knobs"];
        assert_eq!(k["timing.clocks"].as_str(), Some("propagated"));
        assert_eq!(k["timing.wire"].as_str(), Some("steiner"));
        assert_eq!(k["timing.delay_calc"].as_str(), Some("correlate"));
    }

    #[test]
    fn the_route_timing_step_reports_with_the_timer_knobs_and_propagated_clocks() {
        assert!(TIMED_STEPS.contains(&"timing_route"));
        let fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let knobs =
            "knobs = { \"timing.wire\" = \"steiner\", \"timing.delay_calc\" = \"correlate\" }\n";
        let cts = cts_data();
        let g = grid();
        for (with_cts, clocks) in [(Some(&cts), Some("propagated")), (None, None)] {
            let text = back_steps_timed(
                Path::new("/x/s.sdc"),
                &fp,
                &tap(),
                with_cts,
                Some(&g),
                knobs,
                &[],
            )
            .unwrap();
            let t: toml::Value = toml::from_str(&text).unwrap();
            let steps = t["step"].as_array().unwrap();
            let s = steps
                .iter()
                .find(|s| s["path"].as_str() == Some("timing_route"))
                .unwrap_or_else(|| panic!("{text}"));
            assert_eq!(s["command"].as_str(), Some("timing.report"));
            assert_eq!(s["params"]["out_dir"].as_str(), Some("out/timing_route"));
            let k = &s["knobs"];
            assert_eq!(k["timing.wire"].as_str(), Some("steiner"));
            assert_eq!(k["timing.delay_calc"].as_str(), Some("correlate"));
            assert_eq!(k.get("timing.clocks").and_then(toml::Value::as_str), clocks);
        }
    }

    #[test]
    fn the_timing_step_row_holds_the_figures_and_the_counts() {
        let log = r#"{
"start": {"setup_wns_ps": -300.0, "setup_tns_ps": -9000.0, "violating": 40,
            "hold_wns_ps": 12.0, "hold_tns_ps": 0.0},
            "end": {"setup_wns_ps": -250.0, "setup_tns_ps": -7000.0, "violating": 30,
            "hold_wns_ps": 11.0, "hold_tns_ps": 0.0},
            "rounds": [{"kept": true, "hold_endpoints": 0, "hold_worst_ps": null},
                       {"kept": false, "hold_endpoints": 7, "hold_worst_ps": -12.5}],
            "placement_hold_endpoints": 0, "placement_hold_worst_ps": null,
            "placement_kept_rounds": 3, "placements_tried": 1,
            "kept_rounds": 3, "undone_rounds": 1, "upsized": 20, "downsized": 4,
            "area_delta_um2": 12.5, "stop": "patience", "undone": false,
            "legalized": {"cells": 5, "moved": 5}}"#;
        let s = step_output(Status::Ok, log).unwrap();
        assert_eq!(s["start"]["setup_wns_ps"], -300.0);
        assert_eq!(s["end"]["violating"], 30);
        assert_eq!(s["end"]["hold_wns_ps"], 11.0);
        assert_eq!(s["kept_rounds"], 3);
        assert_eq!(s["undone_rounds"], 1);
        assert_eq!(s["upsized"], 20);
        assert_eq!(s["downsized"], 4);
        assert_eq!(s["area_delta_um2"], 12.5);
        assert_eq!(s["stop"], "patience");
        assert_eq!(s["undone"], false);
        assert_eq!(s["legalized"]["moved"], 5);
        assert_eq!(s["rounds"].as_array().unwrap().len(), 2);
        assert_eq!(s["rounds"][1]["hold_endpoints"], 7);
        assert_eq!(s["rounds"][1]["hold_worst_ps"], -12.5);
        assert_eq!(s["placement_hold_endpoints"], 0);
        assert_eq!(s["placement_kept_rounds"], 3);
        assert_eq!(s["placements_tried"], 1);
        assert_eq!(step_output(Status::Error, log), None);
    }

    #[test]
    fn the_step_list_is_the_synthesis_flow_then_floorplan_and_placement() {
        assert_eq!(
            steps(true, true),
            [
                "load",
                "read",
                "elaborate",
                "constraints",
                "lower",
                "sweep",
                "opt",
                "clock_gate",
                "datapath",
                "map",
                "uniquify",
                "remap",
                "ties",
                "drc_before",
                "buffer",
                "drc_after",
                "check",
                "clock_report",
                "verilog",
                "flatten",
                "floorplan",
                "taps",
                "split_ties",
                "global_first",
                "pins",
                "global",
                "pins_again",
                "repair",
                "gate_arrivals",
                "timing_gp",
                "legalize",
                "detailed",
                "repair_legal",
                "timing_legal",
                "legalize_new",
                "pre_cts_def",
                "cts_check",
                "cts",
                "cts_refine",
                "io_latency",
                "repair_last",
                "timing_cts",
                "timing_hold",
                "cts_report",
                "place_check",
                "drc",
                "def",
                "groute",
                "guides",
                "droute",
                "extract_pre_antenna",
                "timing_pre_antenna",
                "setup_repair",
                "antenna_repair",
                "fill",
                "routed_def",
                "antenna",
                "extract",
                "timing_route",
                "fill_check",
                "gds",
                "power",
            ]
        );
        // Without routing data the filler steps follow the final steps, then the power step.
        let plain = steps(true, false);
        assert_eq!(plain.last(), Some(&"power"));
        assert_eq!(plain[plain.len() - 2], "fill_check");
    }

    /// A failing power step leaves the run finished (the cells are counted); a failing step
    /// before it does not.
    #[test]
    fn a_failing_power_step_leaves_the_run_finished_and_another_step_does_not() {
        let all = ["place_check", "gds", "power"];
        assert!(run_finished(&all, Some("power"), false));
        assert!(run_finished(&all, Some("gds"), true));
        assert!(!run_finished(&all, Some("gds"), false));
        assert!(!run_finished(&all, Some("place_check"), false));
        assert!(!run_finished(&["a", "b"], Some("a"), true));
        // A failing last step that is not the power step is not covered by the exception.
        assert!(!run_finished(&["a", "b", "c"], Some("b"), true));
    }

    fn grid() -> RouteGrid {
        RouteGrid {
            tile_um: 6.9,
            min_layer: "met1".into(),
            max_layer: "met5".into(),
            reserve: None,
        }
    }

    #[test]
    fn the_routing_steps_follow_the_def_and_run_the_router_on_the_kit_grid() {
        let with = steps(true, true);
        let at = |n: &str| with.iter().position(|s| *s == n).unwrap();
        assert_eq!(at("groute"), at("def") + 1);
        assert_eq!(at("guides"), at("groute") + 1);
        assert_eq!(at("droute"), at("guides") + 1);
        // The routed DEF is written before the timing report: a failing report keeps it.
        // The rows are filled right after the detailed routing, so the routed DEF has the
        // fillers; the check of the rows comes last and loses nothing when it fails.
        // The antenna repair is between the detailed routing and the fillers, with the timing
        // of the routed design before it.
        assert_eq!(at("extract_pre_antenna"), at("droute") + 1);
        assert_eq!(at("timing_pre_antenna"), at("extract_pre_antenna") + 1);
        assert_eq!(at("setup_repair"), at("timing_pre_antenna") + 1);
        assert_eq!(at("antenna_repair"), at("setup_repair") + 1);
        assert_eq!(at("fill"), at("antenna_repair") + 1);
        assert_eq!(at("routed_def"), at("fill") + 1);
        assert_eq!(at("fill_check"), at("timing_route") + 1);
        // The antenna check reads the routed design, after the DEF is written.
        assert_eq!(at("antenna"), at("routed_def") + 1);
        // The extraction of the routed wires comes before the report, so the routed design is
        // timed on them.
        assert_eq!(at("extract"), at("antenna") + 1);
        assert_eq!(at("timing_route"), at("extract") + 1);
        // The stream is written last, from the filled and routed design.
        assert_eq!(at("gds"), at("fill_check") + 1);
        // The power report comes last, so a failing report loses nothing.
        assert_eq!(at("power"), at("gds") + 1);
        assert_eq!(at("power"), with.len() - 1);
        let g = grid();
        let steps = flow_steps(Some(&cts_data()), Some(&g));
        let by = |p: &str| {
            steps
                .iter()
                .find(|s| s["path"].as_str() == Some(p))
                .unwrap()
        };
        assert_eq!(by("groute")["command"].as_str(), Some("route.global"));
        let p = &by("groute")["params"];
        assert_eq!(p["tile_um"].as_float(), Some(6.9));
        assert_eq!(p["min_layer"].as_str(), Some("met1"));
        assert_eq!(p["max_layer"].as_str(), Some("met5"));
        assert_eq!(p["map_out"].as_str(), Some("out/groute-map.tsv"));
        assert_eq!(by("guides")["command"].as_str(), Some("io.write_guides"));
        assert_eq!(
            by("guides")["params"]["out"].as_str(),
            Some("out/design.guide")
        );
        assert_eq!(by("droute")["command"].as_str(), Some("route.detailed"));
        assert_eq!(
            by("antenna")["command"].as_str(),
            Some("route.antenna_check")
        );
        assert_eq!(by("antenna")["params"]["require"].as_str(), Some("report"));
        let rep = &by("antenna_repair");
        assert_eq!(rep["command"].as_str(), Some("route.repair_antennas"));
        assert_eq!(rep["params"]["require"].as_str(), Some("report"));
        assert_eq!(rep["params"]["max_rounds"].as_integer(), Some(5));
        // No filler exists before the fillers step: the repair refuses one instead of deleting it.
        assert_eq!(rep["params"]["fillers"].as_str(), Some("refuse"));
        assert_eq!(
            by("timing_pre_antenna")["command"].as_str(),
            Some("timing.report")
        );
        assert_eq!(by("routed_def")["command"].as_str(), Some("io.write_def"));
        let p = &by("routed_def")["params"];
        assert_eq!(p["out"].as_str(), Some("out/routed.def"));
        assert_eq!(p["special_via_form"].as_str(), Some("path"));
        // The placed DEF stays the one before routing.
        assert_eq!(by("def")["params"]["out"].as_str(), Some("out/placed.def"));
        // Without routing data the flow has none of the steps.
        let plain = flow_steps(Some(&cts_data()), None);
        assert!(plain.iter().all(|s| {
            ![
                "groute",
                "guides",
                "droute",
                "routed_def",
                "antenna",
                "antenna_repair",
                "setup_repair",
                "timing_pre_antenna",
            ]
            .contains(&s["path"].as_str().unwrap())
        }));
    }

    #[test]
    fn the_power_step_follows_the_timing_report_with_its_wires_and_clocks() {
        let with = steps(true, true);
        let at = |n: &str| with.iter().position(|s| *s == n).unwrap();
        assert!(at("power") > at("timing_route"));
        assert!(at("power") > at("routed_def"));
        // Without routing data the power step still follows the last report of the flow.
        let plain = steps(true, false);
        assert_eq!(plain.last(), Some(&"power"));
        assert_eq!(stage_of("power"), Some("routing"));
        assert!(TIMED_STEPS.contains(&"power"));
        let fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let knobs =
            "knobs = { \"timing.wire\" = \"steiner\", \"timing.delay_calc\" = \"correlate\" }\n";
        let cts = cts_data();
        let g = grid();
        for (with_cts, clocks) in [(Some(&cts), Some("propagated")), (None, None)] {
            let text = back_steps_timed(
                Path::new("/x/s.sdc"),
                &fp,
                &tap(),
                with_cts,
                Some(&g),
                knobs,
                &[],
            )
            .unwrap();
            let t: toml::Value = toml::from_str(&text).unwrap();
            let steps = t["step"].as_array().unwrap();
            let by = |p: &str| {
                steps
                    .iter()
                    .find(|s| s["path"].as_str() == Some(p))
                    .unwrap_or_else(|| panic!("{text}"))
            };
            let (route, power) = (by("timing_route"), by("power"));
            assert_eq!(power["command"].as_str(), Some("power.report"));
            // The default activity: no parameter chooses another.
            assert!(
                power
                    .get("params")
                    .is_none_or(|p| p.as_table().is_none_or(toml::Table::is_empty)),
                "{power}"
            );
            // The wires and clocks of the timing report of the stage.
            assert_eq!(power["knobs"], route["knobs"]);
            assert_eq!(
                power["knobs"]
                    .get("timing.clocks")
                    .and_then(toml::Value::as_str),
                clocks
            );
        }
    }

    #[test]
    fn the_kit_reserve_sets_the_knobs_of_the_global_route_step_and_nothing_else() {
        let mut g = grid();
        let steps = flow_steps(Some(&cts_data()), Some(&g));
        let groute = |s: &[toml::Value]| {
            s.iter()
                .find(|s| s["path"].as_str() == Some("groute"))
                .unwrap()
                .clone()
        };
        // No reserve in the kit: the knobs keep their defaults.
        assert!(groute(&steps).get("knobs").is_none());
        g.reserve = Some(crate::pulp::kit_wire::ReserveKit {
            max: Some(1.0),
            min: Some(0.7),
            mid: None,
            slope: Some(4.0),
            rudy_weight: None,
            layers: vec!["met2".into(), "met3".into()],
        });
        let steps = flow_steps(Some(&cts_data()), Some(&g));
        let k = &groute(&steps)["knobs"];
        assert_eq!(k["route.estimate.reserve_max"].as_float(), Some(1.0));
        assert_eq!(k["route.estimate.reserve_min"].as_float(), Some(0.7));
        assert_eq!(k["route.estimate.reserve_slope"].as_float(), Some(4.0));
        assert!(k.get("route.estimate.reserve_mid").is_none());
        assert!(k.get("route.estimate.reserve_rudy_weight").is_none());
        assert_eq!(
            k["route.estimate.reserve_layers"].as_array().unwrap().len(),
            2
        );
        let other = steps
            .iter()
            .find(|s| s["path"].as_str() == Some("droute"))
            .unwrap();
        assert!(
            other
                .get("knobs")
                .and_then(|k| k.get("route.estimate.reserve_max"))
                .is_none()
        );
        // The checks and the second placement count against the same capacity.
        for path in ["place_check", "global"] {
            let step = steps
                .iter()
                .find(|s| s["path"].as_str() == Some(path))
                .unwrap();
            assert_eq!(
                step["knobs"]["route.estimate.reserve_min"].as_float(),
                Some(0.7),
                "{path}"
            );
        }
    }

    /// The output of `route.detailed` on a routed design, as `--print-output` shows it.
    const DETAILED_OUT: &str = r#"{"nets": 9, "windows": 4, "colours": 3, "pieces": 20,
        "searches": 25, "crossings": 2, "max_nodes": 100, "max_states": 120, "wires": 40,
        "vias": 31, "wire_dbu": 123456, "extended": 1, "opens": 2, "pins_without_access": 1,
        "violations": 7, "rules": [
          {"code": "DRC0001", "rule": "short", "count": 5, "layers": {"met1": 5}},
          {"code": "DRC0002", "rule": "spacing", "count": 2, "layers": {"met2": 2}}]}"#;

    /// The output of `route.antenna_check`, as `--print-output` shows it.
    const ANTENNA_OUT: &str = r#"{"nets_checked": 120, "nets_without_gates": 3, "violations": 5,
        "kinds": [
          {"code": "DRC0201", "kind": "partial_area", "count": 3, "layers": {"met1": 2, "met2": 1}},
          {"code": "DRC0203", "kind": "cumulative_area", "count": 2, "layers": {"met2": 2}}],
        "layers": [{"layer": "met1", "violations": 2, "worst_ratio_over_limit": 1.5}]}"#;

    #[test]
    fn the_antenna_row_is_read_from_the_output_and_the_step() {
        let r = antenna_row(ANTENNA_OUT, 1.5, 6.0, 120).unwrap();
        assert_eq!(
            (r.nets_checked, r.nets_without_gates, r.violations),
            (120, 3, 5)
        );
        assert_eq!(r.violations_by_kind.get("partial_area"), Some(&3));
        assert_eq!(r.violations_by_kind.get("cumulative_area"), Some(&2));
        assert_eq!((r.wall_s, r.cpu_s, r.max_rss_mib), (1.5, 6.0, 120));
        let e = antenna_row(
            &ANTENNA_OUT.replace("\"nets_checked\": 120,", ""),
            1.0,
            1.0,
            1,
        )
        .unwrap_err();
        assert!(
            format!("{e:#}").contains("route.antenna_check has no `nets_checked`"),
            "{e:#}"
        );
    }

    #[test]
    fn the_detailed_route_row_is_read_from_the_output_and_the_step() {
        let r = detailed_row(DETAILED_OUT, 4.5, 20.0, 310).unwrap();
        assert_eq!(r.violations, 7);
        assert_eq!(r.violations_by_rule.get("short"), Some(&5));
        assert_eq!(r.violations_by_rule.get("spacing"), Some(&2));
        assert_eq!(r.wire_dbu, 123_456);
        assert_eq!(r.vias, 31);
        assert_eq!(r.opens, 2);
        assert_eq!(r.pins_without_access, 1);
        assert_eq!((r.wall_s, r.cpu_s, r.max_rss_mib), (4.5, 20.0, 310));
        // A report without a figure is an error: the row would not be the router's.
        let e = detailed_row(&DETAILED_OUT.replace("\"opens\": 2,", ""), 1.0, 1.0, 1).unwrap_err();
        assert!(
            format!("{e:#}").contains("route.detailed has no `opens`"),
            "{e:#}"
        );
    }

    #[test]
    fn the_kit_has_a_placement_density_and_the_global_placements_take_it() {
        let cfg = config_text();
        let kit = |k| crate::pulp::kit::place_density(&cfg, k).unwrap();
        assert_eq!(kit(Kit::SKY130), 0.6);
        assert_eq!(kit(Kit::ASAP7), 0.7);
        // No entry is an error naming the key, for each kit.
        let e =
            crate::pulp::kit::place_density(&cfg.replace("place_density = 0.6", ""), Kit::SKY130)
                .unwrap_err();
        assert!(
            format!("{e:#}").contains("kit `sky130_hd` has no `place_density`"),
            "{e:#}"
        );
        let e =
            crate::pulp::kit::place_density(&cfg.replace("place_density = 0.7", ""), Kit::ASAP7)
                .unwrap_err();
        assert!(
            format!("{e:#}").contains("kit `asap7` has no `place_density`"),
            "{e:#}"
        );
        let e = crate::pulp::kit::place_density(
            &cfg.replace("place_density = 0.7", "place_density = 1.5"),
            Kit::ASAP7,
        )
        .unwrap_err();
        assert!(format!("{e:#}").contains("outside (0, 1]"), "{e:#}");
        // The record decides the knob of both global placements.
        let mut fp = FloorplanRecord::new(
            "unithd",
            0.7,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        let t: toml::Value = toml::from_str(&text).unwrap();
        for p in ["global_first", "global"] {
            let step = t["step"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["path"].as_str() == Some(p))
                .unwrap();
            assert_eq!(
                step["knobs"]["place.global.target_density"].as_float(),
                Some(0.7),
                "{p}"
            );
        }
        fp.place_density = 0.55;
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        assert!(text.contains("0.55"), "{text}");
    }

    #[test]
    fn the_kit_data_has_a_routing_grid_per_kit() {
        let cfg = config_text();
        let g = crate::pulp::kit::route_kit(&cfg, Kit::SKY130)
            .unwrap()
            .unwrap();
        // sky130 plans without a reserve (the capacity counts the pads and the pins); the rest is the plain grid.
        let reserve = g.reserve.clone().unwrap();
        assert_eq!((reserve.max, reserve.min), (Some(1.0), Some(1.0)));
        assert_eq!((reserve.mid, reserve.slope), (None, None));
        assert_eq!(reserve.layers.len(), 0);
        assert_eq!(
            crate::pulp::kit_wire::RouteGrid { reserve: None, ..g },
            grid()
        );
        let asap7 = crate::pulp::kit::route_kit(&cfg, Kit::ASAP7)
            .unwrap()
            .unwrap();
        assert_eq!(asap7.min_layer, "M2");
        assert_eq!(asap7.max_layer, "M7");
        assert!(asap7.reserve.is_none());
        let no_tile = cfg.replace("route_tile_um = 6.9", "route_tile_um_x = 6.9");
        assert!(crate::pulp::kit::route_kit(&no_tile, Kit::SKY130).is_err());
        let zero = cfg.replace("route_tile_um = 6.9", "route_tile_um = 0.0");
        let e = crate::pulp::kit::route_kit(&zero, Kit::SKY130).unwrap_err();
        assert!(format!("{e:#}").contains("not above 0"), "{e:#}");
        let one_layer = cfg.replace("route_max_layer = \"met5\"", "");
        let e = crate::pulp::kit::route_kit(&one_layer, Kit::SKY130).unwrap_err();
        assert!(format!("{e:#}").contains("both routing layers"), "{e:#}");
    }

    const ROUTE_OUT: &str = r#"{"overflow_um": 12.5, "overflow_gcell_layers": 7,
        "peak_utilisation": 1.25, "grid_wirelength_um": 1000.5, "run_wirelength_um": 1200.0,
        "vias": 345, "stop": "bound", "kept_iteration": 3,
        "iterations": [{"iteration": 0}, {"iteration": 1}, {"iteration": 2}, {"iteration": 3}]}"#;

    #[test]
    fn the_route_row_is_read_from_the_output_and_the_step() {
        let r = route_row(ROUTE_OUT, 4.5, 20.0, 310).unwrap();
        assert_eq!(r.overflow_um, 12.5);
        assert_eq!(r.overflow_gcell_layers, 7);
        assert_eq!(r.peak_utilisation, 1.25);
        assert_eq!(r.grid_wirelength_um, 1000.5);
        assert_eq!(r.run_wirelength_um, 1200.0);
        assert_eq!(r.vias, 345);
        assert_eq!(r.iterations, 3);
        assert_eq!(r.kept_iteration, 3);
        assert_eq!(r.stop, "bound");
        assert_eq!((r.wall_s, r.cpu_s, r.max_rss_mib), (4.5, 20.0, 310));
        // The cost is not a figure of the route: two thread counts differ in it.
        assert_eq!(
            r.figures(),
            route_row(ROUTE_OUT, 9.0, 5.0, 99).unwrap().figures()
        );
        let e = route_row(&ROUTE_OUT.replace("\"vias\": 345,", ""), 1.0, 1.0, 1).unwrap_err();
        assert!(format!("{e:#}").contains("no `vias`"), "{e:#}");
    }

    #[test]
    fn the_resume_chain_links_every_step_to_the_one_before() {
        let sc = Path::new("/bin/siliconcraft");
        let flow = Path::new("/work/a.x/flow.toml");
        let all = steps(true, true);
        let sets = vec!["--set".to_owned(), "x=1".to_owned()];
        let a0 = step_argv(sc, flow, &all, 0, &sets);
        assert!(!a0.contains(&"--input-run".to_owned()), "{a0:?}");
        assert_eq!(a0[2], "/work/a.x/flow.toml");
        for i in 1..all.len() {
            let a = step_argv(sc, flow, &all, i, &sets);
            let p = a.iter().position(|x| x == "--input-run").unwrap();
            assert_eq!(a[p + 1], format!("run-{}", all[i - 1]), "step {}", all[i]);
            assert_eq!(a[a.len() - 2], "--set");
            assert_eq!(a[a.len() - 1], "x=1");
        }
    }

    fn die_prepared(macros: Option<MacroRecord>, dir: &Path) -> Prepared {
        let flow = dir.join("flow.toml");
        std::fs::write(
            &flow,
            "[[step]]\npath = \"floorplan\"\ncommand = \"floorplan.init\"\nparams = { aspect_ratio = 1.0, utilisation = 0.5 }\n",
        )
        .unwrap();
        Prepared {
            work: dir.to_path_buf(),
            flow,
            sets: vec![],
            macros: MacroFlow::Auto,
            macro_record: macros,
            utilisation: FLOORPLAN_UTILISATION,
            arm: crate::pulp::arm_sets::ArmSets::default(),
            chip: false,
        }
    }

    /// A design with no macro reads the flow file as written: its die is the one of the corpus
    /// utilisation, exactly as before.
    #[test]
    fn a_variant_without_macros_keeps_its_flow_and_its_die() {
        let dir = std::env::temp_dir().join(format!("die-none-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("out")).unwrap();
        std::fs::write(dir.join("out/netlist.v"), "module top;\nendmodule\n").unwrap();
        let p = die_prepared(None, &dir);
        let got = floorplan_flow_of(&BTreeMap::new(), &p, &dir, "floorplan", None).unwrap();
        assert_eq!(got, p.flow);
        assert!(
            std::fs::read_to_string(&got)
                .unwrap()
                .contains("utilisation = 0.5 }")
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A variant with macros gets the utilisation of the macro footprint plus the cells at 0.5,
    /// in a flow file of its own, and only for the floorplan step.
    #[test]
    fn a_variant_with_macros_gets_the_macro_plus_cell_die() {
        let dir = std::env::temp_dir().join(format!("die-macros-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("out")).unwrap();
        let lef = dir.join("ram.lef");
        std::fs::write(&lef, "MACRO ram\n  SIZE 700 BY 500 ;\nEND ram\n").unwrap();
        std::fs::write(
            dir.join("out/netlist.v"),
            "module top (a);\n  ram r0 (.a(a));\n  ram r1 (.a(a));\n  inv g (.A(a));\nendmodule\n",
        )
        .unwrap();
        let mut kit = LibCells::new();
        kit.insert(
            "inv".into(),
            crate::synth_area::LibCell {
                area: 1.85e6,
                kind: crate::synth_area::CellKind::Other,
                class: "",
            },
        );
        let rec = MacroRecord {
            halo_um: 2.0,
            lefs: vec![lef],
            libertys: vec![],
            placement: None,
            placer: Some("hier".into()),
            channel_um: Some([80.0, 80.0]),
        };
        let p = die_prepared(Some(rec), &dir);
        assert_eq!(
            floorplan_flow_of(&kit, &p, &dir, "taps", None).unwrap(),
            p.flow
        );
        let got = floorplan_flow_of(&kit, &p, &dir, "floorplan", None).unwrap();
        assert_ne!(got, p.flow);
        // The steps after it read the same file.
        assert_eq!(
            floorplan_flow_of(&kit, &p, &dir, "taps", None).unwrap(),
            got
        );
        let text = std::fs::read_to_string(&got).unwrap();
        // Core 4_604_800 um2 holds 1.85e6 + 700000 of macro: 2_550_000 / 4_604_800.
        let u = 2_550_000.0 / 4_604_800.0;
        let at = text.find("utilisation = ").unwrap() + "utilisation = ".len();
        let got_u: f64 = text[at..].split(' ').next().unwrap().parse().unwrap();
        assert!((got_u - u).abs() < 1e-12, "{text} {u:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The die of a variant with macros takes the utilisation of the variant: the cells of the
    /// same netlist at 0.35 need a larger core than at 0.5.
    #[test]
    fn the_macro_die_takes_the_utilisation_of_the_variant() {
        let dir = std::env::temp_dir().join(format!("die-util-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("out")).unwrap();
        let lef = dir.join("ram.lef");
        std::fs::write(&lef, "MACRO ram\n  SIZE 700 BY 500 ;\nEND ram\n").unwrap();
        std::fs::write(
            dir.join("out/netlist.v"),
            "module top (a);\n  ram r0 (.a(a));\n  ram r1 (.a(a));\n  inv g (.A(a));\nendmodule\n",
        )
        .unwrap();
        let mut kit = LibCells::new();
        kit.insert(
            "inv".into(),
            crate::synth_area::LibCell {
                area: 1.85e6,
                kind: crate::synth_area::CellKind::Other,
                class: "",
            },
        );
        let rec = MacroRecord {
            halo_um: 2.0,
            lefs: vec![lef],
            libertys: vec![],
            placement: None,
            placer: Some("hier".into()),
            channel_um: Some([80.0, 80.0]),
        };
        let mut p = die_prepared(Some(rec), &dir);
        p.utilisation = 0.35;
        let got = floorplan_flow_of(&kit, &p, &dir, "floorplan", None).unwrap();
        let text = std::fs::read_to_string(&got).unwrap();
        // Footprint 904_800 um2, cells 1.85e6 / 0.35.
        let u = 2_550_000.0 / (904_800.0 + 1.85e6 / 0.35);
        let at = text.find("utilisation = ").unwrap() + "utilisation = ".len();
        let got_u: f64 = text[at..].split(' ').next().unwrap().parse().unwrap();
        assert!((got_u - u).abs() < 1e-9, "{text} {u:?}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn floorplan_init_gets_the_corpus_utilisation_and_the_kit_site_and_layer() {
        let text = back_steps(
            Path::new("/x/default.sdc"),
            &FloorplanRecord::new(
                "unithd",
                0.6,
                &crate::pulp::kit::IoLayers {
                    horizontal: vec!["met3".into()],
                    vertical: vec!["met2".into()],
                },
                &[],
                &[],
            ),
            &tap(),
            None,
            None,
        )
        .unwrap();
        let floor = text
            .split("[[step]]")
            .find(|s| s.contains("floorplan.init"))
            .unwrap();
        assert!(floor.contains("utilisation = 0.5"), "{floor}");
        assert!(floor.contains("aspect_ratio = 1.0"), "{floor}");
        assert!(floor.contains("core_margin_um = 5.0"), "{floor}");
        assert!(floor.contains(r#"site = "unithd""#), "{floor}");
        assert!(
            floor.contains(r#"io_layers_horizontal = ["met3"]"#),
            "{floor}"
        );
        assert!(
            floor.contains(r#"io_layers_vertical = ["met2"]"#),
            "{floor}"
        );
        assert!(floor.contains(r#"pins = "none""#), "{floor}");
        let pins = text
            .split("[[step]]")
            .find(|s| s.contains("floorplan.place_pins"))
            .unwrap();
        assert!(pins.contains(r#"method = "assign""#), "{pins}");
        assert!(pins.contains(r#"anchor = "net""#), "{pins}");
        let global = text
            .split("[[step]]")
            .find(|s| s.contains("place.global"))
            .unwrap();
        assert!(global.contains(r#"init = "center""#), "{global}");
        let check = text
            .split("[[step]]")
            .find(|s| s.contains("place.check"))
            .unwrap();
        assert!(check.contains(r#"require = "legal""#), "{check}");
        // `verilog` keeps the netlist, and the constraint file is the one given.
        assert!(text.contains(r#"files = ["/x/default.sdc"]"#), "{text}");
        assert!(text.contains(r#"out = "out/netlist.v""#), "{text}");
    }

    /// The buffers come out before global placement, the repair runs on it before
    /// legalisation, the check after the placement check; only the repair and the check carry
    /// the timing knobs.
    #[test]
    #[allow(clippy::too_many_lines, reason = "one flow text, checked step by step")]
    fn the_repair_runs_on_the_global_placement_with_the_timing_knobs() {
        let fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        let knobs = "knobs = { \"timing.wire\" = \"steiner\" }\n";
        let text = back_steps_timed(
            Path::new("/x/s.sdc"),
            &fp,
            &tap(),
            None,
            None,
            knobs,
            &TIMING_STEPS,
        )
        .unwrap();
        let at = |c: &str| text.find(&format!("command = \"{c}\"")).unwrap();
        // The buffers of the stage `buffer` stay through global placement.
        assert!(!text.contains("path = \"unbuffer\""), "{text}");
        assert!(at("floorplan.tapcells") < at("place.global"), "{text}");
        let repair = text.find("path = \"repair\"").unwrap();
        assert!(at("place.global") < repair, "{text}");
        assert!(repair < at("place.legalize"), "{text}");
        let drc = text.find("path = \"drc\"").unwrap();
        assert!(at("place.check") < drc, "{text}");
        assert!(drc < at("io.write_def"), "{text}");
        let flow0: toml::Value = toml::from_str(&text).unwrap();
        let wired: Vec<(&str, &str)> = flow0["step"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| {
                let w = s.get("knobs")?.get("timing.wire")?.as_str()?;
                Some((s["path"].as_str()?, w))
            })
            .collect();
        assert_eq!(
            wired,
            [
                ("drc_before", "none"),
                ("drc_after", "none"),
                ("global", "steiner"),
                ("repair", "steiner"),
                ("timing_gp", "steiner"),
                ("legalize", "steiner"),
                ("detailed", "steiner"),
                ("repair_legal", "steiner"),
                ("timing_legal", "steiner"),
                ("repair_last", "steiner"),
                ("drc", "steiner"),
                ("power", "steiner")
            ],
            "{text}"
        );
        // The flow has the one area map and one `uniquify` stage.
        assert_eq!(text.matches("from = \"map\"").count(), 1, "{text}");
        assert_eq!(text.matches("from = \"uniquify\"").count(), 1);
        let legal = |p: &str| {
            flow0["step"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["path"].as_str() == Some(p))
                .unwrap()["params"]["scope"]
                .as_str()
                .map(str::to_owned)
        };
        assert_eq!(legal("legalize").as_deref(), Some("all"));
        // The repairs run the phase `design_rules` with the margins and the recovery of no knob.
        let repair_step = |p: &str| {
            flow0["step"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["path"].as_str() == Some(p))
                .cloned()
        };
        // `drc_coarse` is a step of the placed order only.
        for p in DESIGN_RULE_STEPS.iter().filter(|p| **p != "drc_coarse") {
            let st = repair_step(p).unwrap_or_else(|| panic!("{p}: {text}"));
            assert_eq!(st["command"].as_str(), Some(OPTIMIZE), "{p}");
            assert_eq!(
                st["params"]["phases"][0].as_str(),
                Some("design_rules"),
                "{p}"
            );
            let k = st["knobs"].as_table().unwrap();
            assert!(
                k.keys().all(|n| !n.starts_with("opt.buffer.")),
                "{p}: {k:?}"
            );
        }
        assert_eq!(
            repair_step("repair_last").unwrap()["params"]["stage"].as_str(),
            Some("post_cts")
        );
        // The repairs on a legal placement put only the cells they changed on free sites.
        let changed = |p: &str| {
            flow0["step"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["path"].as_str() == Some(p))
                .unwrap()["params"]
                .get("legalize_changed")
                .and_then(toml::Value::as_bool)
        };
        assert_eq!(changed("repair"), Some(false));
        assert_eq!(legal("legalize_new").as_deref(), Some("illegal"));
        for p in ["repair_legal", "repair_last"] {
            assert_eq!(changed(p), Some(true), "{p}");
        }
        let flow: toml::Value = toml::from_str(&text).unwrap();
        let drc = flow["step"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| {
                s["command"].as_str() == Some("timing.drc") && s["path"].as_str() == Some("drc")
            })
            .unwrap();
        assert_eq!(drc["knobs"]["timing.wire"].as_str(), Some("steiner"));
    }

    #[test]
    fn the_row_keeps_the_counts_and_the_short_list_of_the_check() {
        let log = "noise\n{\n\"nets\": \"all\", \"transition\": {\"checked\": 9, \"violations\": 2}, \"capacitance\": {\"checked\": 3, \"violations\": 1}, \"fanout\": {\"checked\": 0, \"violations\": 0}, \"no_fanout_limit\": 3, \"violations\": [1, 2, 3]}\n";
        let s = step_output(Status::Ok, log).unwrap();
        assert_eq!(s["transition"]["violations"], 2);
        assert_eq!(s["capacitance"]["violations"], 1);
        assert_eq!(s["violations"].as_array().unwrap().len(), 3);
        assert_eq!(step_output(Status::Error, log), None);
    }

    #[test]
    fn the_place_and_route_flow_takes_the_wrapper_top_of_a_source_copy() {
        let m = rtl_bench::Manifest::parse(
            &std::fs::read_to_string(crate::xtask_dir().join("../bench/corpus/rtl-bench.toml"))
                .unwrap(),
        )
        .unwrap();
        let get = |id: &str| m.variant.iter().find(|v| v.id == id).unwrap();
        // cva6.default: the wrapper without probe and coprocessor ports, never the top of the
        // package, and the same top where the variant has no wrapper.
        assert_eq!(get("cva6.default").top, "cva6");
        assert_eq!(pnr_variant(get("cva6.default")).top, "cva6_noprobe");
        for id in ["cva6.narrow", "pulp_c910.default", "ibex.minimal"] {
            assert_eq!(pnr_variant(get(id)).top, get(id).top, "{id}");
        }
    }

    #[test]
    fn a_variant_that_does_not_run_place_and_route_is_skipped_with_its_own_reason() {
        let m = rtl_bench::Manifest::parse(
            &std::fs::read_to_string(crate::xtask_dir().join("../bench/corpus/rtl-bench.toml"))
                .unwrap(),
        )
        .unwrap();
        let get = |id: &str| m.variant.iter().find(|v| v.id == id).unwrap();
        let mut o = options_for_arm();
        o.kit = Kit::SKY130;
        // A variant of the place and route set runs.
        assert_eq!(
            pnr_skip_reason(get("ibex.minimal"), false, false, &o, true),
            None
        );
        // Blocks are synthesis only, whatever else the row says.
        assert_eq!(
            pnr_skip_reason(get("occamy.q2c2_blocks"), false, true, &o, true).as_deref(),
            Some("blocks: synthesis only")
        );
        // A variant that is not in the set.
        assert_eq!(
            pnr_skip_reason(get("occamy.q2c2"), false, true, &o, true).as_deref(),
            Some("the pnr target does not apply")
        );
        // Memory macros need views of the sram generator or a chip floorplan.
        let ot = get("opentitan.earlgrey");
        assert!(ot.pnr && !ot.macros.is_empty());
        assert_eq!(
            pnr_skip_reason(ot, false, false, &o, true).as_deref(),
            Some(
                "no row for sky130 in bench/corpus/rtl-bench-floorplan.toml for its memory macros"
            )
        );
        assert_eq!(pnr_skip_reason(ot, true, false, &o, true), None);
        assert_eq!(pnr_skip_reason(ot, false, true, &o, true), None);
        // A variant that the sweep names runs whatever its `pnr` flag says, but a memory macro
        // without views or a chip floorplan stays a reason.
        o.variants = vec!["occamy.q2c2".to_owned(), "opentitan.earlgrey".to_owned()];
        assert_eq!(
            pnr_skip_reason(get("occamy.q2c2"), false, true, &o, true),
            None
        );
        assert!(
            pnr_skip_reason(ot, false, false, &o, true)
                .unwrap()
                .starts_with("no row for sky130")
        );
        o.variants.clear();
        o.record = true;
        assert_eq!(
            pnr_skip_reason(ot, false, true, &o, true).as_deref(),
            Some("the chip floorplan takes neither --record nor pnr-determinism")
        );
    }

    #[test]
    fn set_run_threads_and_record_with_set_are_refused() {
        let base = || Options {
            variants: Vec::new(),
            max_cells: 1,
            max_size: "1".into(),
            cpu_limit_s: None,
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: true,
            record: false,
            kit: Kit::SKY130,
            threads: 1,
            compare: false,
            extra_sets: Vec::new(),
            stop_after: None,
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            front: FrontMode::Off,
            front_at: Vec::new(),
            arm: Arm::default(),
            margin: Margin::Meet,
            flow: Flow::Ours,
            keep_steps: Vec::new(),
            equiv: None,
            logs: None,
            period_ps: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: Vec::new(),
            buffer_order: BufferOrder::Synthesis,
            buffer_order_given: false,
            rtl_trace: None,
            summary: None,
        };
        let mut o = base();
        o.extra_sets = vec!["run.threads=4".into()];
        let e = run(Path::new("/nonexistent"), &o).unwrap_err();
        assert_eq!(
            e.to_string(),
            "--set run.threads is refused: the thread count is the option --threads"
        );
        let mut o = base();
        o.record = true;
        o.extra_sets = vec!["foo=1".into()];
        let e = run(Path::new("/nonexistent"), &o).unwrap_err();
        assert_eq!(
            e.to_string(),
            "--record does not take --set: a recorded run uses the default knobs"
        );
        let mut o = base();
        o.record = true;
        o.cpu_limit_s = Some(20_000);
        let e = run(Path::new("/nonexistent"), &o).unwrap_err();
        assert_eq!(
            e.to_string(),
            "--record does not take --cpu-limit: a recorded run uses the stage budgets of \
             bench/corpus/pnr-budgets.toml"
        );
        let mut o = base();
        o.record = true;
        o.macro_def = Some(PathBuf::from("/x/orfs.def"));
        let e = run(Path::new("/nonexistent"), &o).unwrap_err();
        assert_eq!(
            e.to_string(),
            "--record does not take --macro-def: a recorded run places its own macros"
        );
    }

    #[test]
    fn record_with_a_period_override_is_refused() {
        let mut o = Options {
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(1),
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: true,
            kit: Kit::SKY130,
            threads: 1,
            compare: false,
            extra_sets: Vec::new(),
            stop_after: None,
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            front: FrontMode::Off,
            front_at: Vec::new(),
            arm: Arm::default(),
            margin: Margin::Meet,
            flow: Flow::Ours,
            keep_steps: Vec::new(),
            equiv: None,
            logs: None,
            period_ps: Some(9000),
            macro_def: None,
            macro_placer: None,
            timing_steps: Vec::new(),
            buffer_order: BufferOrder::Synthesis,
            buffer_order_given: false,
            rtl_trace: None,
            summary: None,
        };
        let e = run(Path::new("/nonexistent"), &o).unwrap_err();
        assert_eq!(
            e.to_string(),
            "--record does not take --period-ps: a recorded run uses the period of the manifest"
        );
        o.record = false;
        let e = run(Path::new("/nonexistent"), &o).unwrap_err();
        assert!(!e.to_string().contains("--period-ps"), "{e}");
    }

    /// The variant `id` of the checked-in manifest in the shape of the sweep, read from the copy
    /// under `root`.
    fn shaped_variant(root: &Path, id: &str) -> Variant {
        rtl_bench::variant_of(root, id).unwrap()
    }

    /// The manifest of the fake package of the tests, written under `root`.
    fn fixture_manifest(root: &Path) -> (PathBuf, rtl_bench::Manifest) {
        let pkg = crate::pulp::testpkg::write(root);
        let text = std::fs::read_to_string(root.join("bench/corpus/rtl-bench.toml")).unwrap();
        (pkg, rtl_bench::Manifest::parse(&text).unwrap())
    }

    #[test]
    fn a_named_variant_that_cannot_run_is_an_error_and_an_unnamed_sweep_skips_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (pkg, m) = fixture_manifest(tmp.path());
        let mut o = options_for_arm();
        // The unnamed sweep: the variant without a place and route row is skipped with a reason.
        let (run, skipped) = select_from(&m, &pkg, &o).unwrap();
        let ids: Vec<&str> = run.iter().map(|v| v.id.as_str()).collect();
        assert!(!ids.contains(&"caliptra.core"), "{ids:?}");
        assert!(ids.contains(&"ibex.minimal"), "{ids:?}");
        assert!(
            skipped.iter().any(|s| s.design_id == "caliptra.core"),
            "{skipped:?}"
        );
        // Named: it passes the `pnr` flag, and then fails for the missing period, before any run.
        o.variants = vec!["caliptra.core".to_owned()];
        let e = select_from(&m, &pkg, &o).unwrap_err().to_string();
        assert!(e.starts_with("caliptra.core cannot run: "), "{e}");
        assert!(e.contains("period_ps for kit sky130"), "{e}");
        // A named variant that can run is selected.
        o.variants = vec!["ibex.minimal".to_owned()];
        let (run, skipped) = select_from(&m, &pkg, &o).unwrap();
        assert_eq!((run.len(), skipped.len()), (1, 0));
    }

    #[test]
    fn a_variant_that_reads_its_constraint_files_as_they_are_refuses_the_options_it_cannot_take() {
        type Set = fn(&mut Options);
        let tmp = tempfile::tempdir().unwrap();
        let (pkg, m) = fixture_manifest(tmp.path());
        let earl = "opentitan.earlgrey";
        let options: [(&str, Set); 4] = [
            ("--period-ps", |o| o.period_ps = Some(9000)),
            ("--front", |o| o.front = FrontMode::Front),
            ("corpus.scan", |o| {
                o.extra_sets = vec!["corpus.scan=true".to_owned()];
            }),
            ("--buffer-order placed", |o| {
                o.buffer_order = BufferOrder::Placed;
                o.buffer_order_given = true;
            }),
        ];
        for (name, set) in options {
            // Named: an error that names the variant and the option.
            let mut o = options_for_arm();
            set(&mut o);
            o.variants = vec![earl.to_owned()];
            let e = select_from(&m, &pkg, &o).unwrap_err().to_string();
            assert!(e.contains(&format!("{earl} cannot run")), "{name}: {e}");
            assert!(
                e.contains("reads its constraint files as they are"),
                "{name}: {e}"
            );
            assert!(e.contains(name), "{name}: {e}");
            // Unnamed: skipped with the same reason, and the variants with a period go on.
            let mut o = options_for_arm();
            set(&mut o);
            let (run, skipped) = select_from(&m, &pkg, &o).unwrap();
            assert!(run.iter().all(|v| v.id != earl), "{name}");
            assert!(
                skipped
                    .iter()
                    .any(|s| s.design_id == "opentitan.earlgrey" && s.reason.contains(name)),
                "{name}: {skipped:?}"
            );
            assert!(run.iter().any(|v| v.id == "ibex.minimal"), "{name}");
        }
        // Without the options it runs.
        let (run, _) = select_from(&m, &pkg, &options_for_arm()).unwrap();
        assert!(run.iter().any(|v| v.id == earl));
    }

    #[test]
    fn a_run_to_synth_has_no_floorplan_and_the_small_designs_come_first() {
        let tmp = tempfile::tempdir().unwrap();
        let (pkg, m) = fixture_manifest(tmp.path());
        let mut o = options_for_arm();
        o.variants = ["opentitan.earlgrey", "serial_link.default", "ibex.minimal"]
            .map(str::to_owned)
            .to_vec();
        // `opentitan.earlgrey` has a chip floorplan that takes no `--record`: a run that ends
        // in synthesis has no floorplan, so it runs.
        o.record = true;
        o.to = [
            ("opentitan.earlgrey", "synth"),
            ("serial_link.default", "routing"),
        ]
        .map(|(i, s)| (i.to_owned(), s.to_owned()))
        .into();
        let (run, skipped) = select_from(&m, &pkg, &o).unwrap();
        assert_eq!(skipped, []);
        // By the cells of the periods file.
        assert_eq!(
            run.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
            ["serial_link.default", "ibex.minimal", "opentitan.earlgrey"]
        );
        // A variant of unknown size comes last, and every stage needs the period of the kit.
        o.variants.push("caliptra.core".to_owned());
        o.to.insert("caliptra.core".to_owned(), "elaborate".to_owned());
        let e = select_from(&m, &pkg, &o).unwrap_err().to_string();
        assert!(
            e.starts_with("caliptra.core cannot run: ") && e.contains("period_ps for kit sky130"),
            "{e}"
        );
        // The same variant to the placement has the chip rule again.
        o.variants.pop();
        o.to.insert("opentitan.earlgrey".to_owned(), "placement".to_owned());
        let e = select_from(&m, &pkg, &o).unwrap_err().to_string();
        assert_eq!(
            e,
            "opentitan.earlgrey cannot run: the chip floorplan takes neither --record nor pnr-determinism"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one stub environment and its checks")]
    fn a_variant_runs_the_flow_up_to_the_last_step_of_its_stage() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = crate::pulp::testpkg::write(tmp.path());
        let logs = tmp.path().join("logs");
        let kit = BufferingKit {
            buffers: vec![],
            site: String::new(),
            io_layers: crate::pulp::kit::IoLayers::default(),
            wire: Some(crate::pulp::kit_wire::WireRc::default()),
            tap: None,
            reference: None,
            tie_cells: std::collections::BTreeMap::new(),
            place_density: 0.6,
        };
        let tap = TapKit {
            master: "t".into(),
            distance_um: 1.0,
            endcap_master: None,
            fill_masters: Vec::new(),
            decap_masters: Vec::new(),
            gds: None,
        };
        let areas = BTreeMap::new();
        let mut o = options_for_arm();
        let budgets = budget::Budgets::load().unwrap();
        macro_rules! stage {
            ($o:expr) => {
                Env {
                    shared: false,
                    tag: None,
                    front: None,
                    clock_judge: None,
                    pkg: &pkg,
                    root: tmp.path(),
                    exe: Path::new("/nonexistent/xtask"),
                    sc: Path::new("/nonexistent/siliconcraft"),
                    sclibs: &[],
                    libertys: &[],
                    logs: &logs,
                    dont_use: &[],
                    synth_dont_use: &[],
                    buffering_kit: &kit,
                    place_density: 0.6,
                    tracks: &[],
                    tap: &tap,
                    cts: None,
                    route: None,
                    pdn: None,
                    areas: &areas,
                    o: &$o,
                    budgets: &budgets,
                    mem_cap_mib: 1024,
                    timer_knobs: "",
                    equiv: &BTreeMap::new(),
                    snap: None,
                }
            };
        }
        let v = shaped_variant(tmp.path(), "serial_link.default");
        let whole = super::flow_steps(&stage!(o), MacroFlow::None, false);
        for (to, last) in [
            ("elaborate", "constraints"),
            ("synth", "flatten"),
            // The stub kit has no clock tree and no routing data: placement runs to the end.
            ("placement", "power"),
        ] {
            o.to.insert(v.id.clone(), to.to_owned());
            let got = flow_steps_of(&stage!(o), &v, MacroFlow::None, false).unwrap();
            assert_eq!(got.last().copied(), Some(last), "{to}");
            assert_eq!(got[..], whole[..got.len()], "{to}");
        }
        // The stage of a flow with no clock tree and no routing data is not there.
        o.to.insert(v.id.clone(), "routing".to_owned());
        let e = flow_steps_of(&stage!(o), &v, MacroFlow::None, false)
            .unwrap_err()
            .to_string();
        assert_eq!(
            e,
            "the flow has no stage `routing`: it has no step `groute`"
        );
    }

    #[test]
    fn the_size_filter_skips_a_variant_above_the_limit_and_a_named_one_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let (pkg, m) = fixture_manifest(tmp.path());
        let mut o = options_for_arm();
        o.max_cells = 100_000;
        o.max_size = "100k".to_owned();
        let (run, skipped) = select_from(&m, &pkg, &o).unwrap();
        let ids: Vec<&str> = run.iter().map(|v| v.id.as_str()).collect();
        // earlgrey has 1.16M cells in the periods file: above the limit.
        assert!(!ids.contains(&"opentitan.earlgrey"), "{ids:?}");
        let why = skipped
            .iter()
            .find(|s| s.design_id == "opentitan.earlgrey")
            .unwrap();
        assert_eq!(why.reason, "1160000 cells is above --max-size 100k");
        // Named, it runs whatever its size.
        o.variants = vec!["opentitan.earlgrey".to_owned()];
        let (run, _) = select_from(&m, &pkg, &o).unwrap();
        assert_eq!(run.len(), 1);
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one flow file and its checks")]
    fn the_flow_sdc_of_a_sky130_variant_has_its_period_and_the_ratios_of_its_clocks() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = crate::pulp::testpkg::write(tmp.path());
        let p8 = crate::pulp::rtl_bench::Period {
            ps: 8000,
            source: "test".to_owned(),
            in_sdc: true,
        };
        let logs = tmp.path().join("logs");
        let kit = BufferingKit {
            buffers: vec![],
            site: String::new(),
            io_layers: crate::pulp::kit::IoLayers::default(),
            wire: Some(crate::pulp::kit_wire::WireRc::default()),
            tap: None,
            reference: None,
            tie_cells: std::collections::BTreeMap::new(),
            place_density: 0.6,
        };
        let tap = TapKit {
            master: "t".into(),
            distance_um: 1.0,
            endcap_master: None,
            fill_masters: Vec::new(),
            decap_masters: Vec::new(),
            gds: None,
        };
        let areas = BTreeMap::new();
        let o = Options {
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(1),
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            kit: Kit::SKY130,
            threads: 1,
            compare: false,
            extra_sets: Vec::new(),
            stop_after: None,
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            front: FrontMode::Off,
            front_at: Vec::new(),
            arm: Arm::default(),
            margin: Margin::Meet,
            flow: Flow::Ours,
            keep_steps: Vec::new(),
            equiv: None,
            logs: None,
            period_ps: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: Vec::new(),
            buffer_order: BufferOrder::Synthesis,
            buffer_order_given: false,
            rtl_trace: None,
            summary: None,
        };
        let env = Env {
            shared: false,
            tag: None,
            front: None,
            clock_judge: None,
            pkg: &pkg,
            root: tmp.path(),
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[],
            libertys: &[],
            logs: &logs,
            dont_use: &[],
            synth_dont_use: &[],
            buffering_kit: &kit,
            place_density: 0.6,
            tracks: &[],
            tap: &tap,
            cts: None,
            route: None,
            pdn: None,
            areas: &areas,
            o: &o,
            budgets: &budget::Budgets::load().unwrap(),
            mem_cap_mib: 1024,
            timer_knobs: "",
            equiv: &BTreeMap::new(),
            snap: None,
        };
        let mut v = shaped_variant(tmp.path(), "serial_link.default");
        // The later steps of the preparation may fail in this stub environment; the constraint
        // copy is written before them.
        let _ = prepare(&env, &v, Some(&p8));
        let text =
            std::fs::read_to_string(logs.join("serial_link.default").join(KEPT_SDC)).unwrap();
        // The placed order reaches the floorplan record and the flow file: the record says
        // `placed` and every step of the flow list is a step of the file.
        let placed = Options {
            buffer_order: BufferOrder::Placed,
            buffer_order_given: false,
            rtl_trace: None,
            ..o.clone()
        };
        let env_placed = Env { o: &placed, ..env };
        let _ = prepare(&env_placed, &v, Some(&p8));
        let work = logs.join("serial_link.default");
        let fp = std::fs::read_to_string(work.join(KEPT_FLOORPLAN)).unwrap();
        assert!(fp.contains("\"buffer_order\": \"placed\""), "{fp}");
        let flow = std::fs::read_to_string(work.join("flow.toml")).unwrap();
        for name in super::flow_steps(&env_placed, MacroFlow::None, false) {
            // The fill steps are left out when the kit has no fill cells.
            if FILL_STEPS.iter().any(|(p, _)| *p == name) {
                continue;
            }
            // The steps of the front flow (`load`, `read`, `elaborate`) are written by the
            // frontend job, with the same layout.
            assert!(flow.contains(&format!("path = \"{name}\"")), "{name}");
        }
        assert!(flow.contains("path = \"unbuffer\"") && flow.contains("path = \"trees_logical\""));
        let sets_txt = std::fs::read_to_string(work.join("sets.txt")).unwrap();
        let compat_set = crate::pulp::synth::pulp_compat_set();
        assert!(
            sets_txt.contains(&compat_set),
            "PULP pnr::prepare must write the PULP compatibility mode into sets.txt: {sets_txt}"
        );
        // The last argument ends with a newline too, so a shell `read` loop sees it.
        assert!(
            sets_txt.ends_with('\n') && !sets_txt.ends_with("\n\n"),
            "{sets_txt:?}"
        );
        // `--rtl-trace`: the names of the flow list, the flow file and the floorplan record all
        // carry the replay steps and the traces.
        let traced = Options {
            rtl_trace: Some(rtl_traces()),
            ..o.clone()
        };
        let env_rtl = Env { o: &traced, ..env };
        let names = super::flow_steps(&env_rtl, MacroFlow::None, false);
        let tail: Vec<&str> = RTL_STEPS.iter().map(|s| s.0).collect();
        assert_eq!(names[names.len() - 8..], tail[..]);
        assert!(!super::flow_steps(&env, MacroFlow::None, false).contains(&"replay_cts_muldiv"));
        let _ = prepare(&env_rtl, &v, Some(&p8));
        let fp = std::fs::read_to_string(work.join(KEPT_FLOORPLAN)).unwrap();
        assert!(
            fp.contains("/t/muldiv/trace.fst") && fp.contains("\"begin\": 22"),
            "{fp}"
        );
        let flow = std::fs::read_to_string(work.join("flow.toml")).unwrap();
        assert!(flow.contains("path = \"replay_cts_muldiv\""), "{flow}");
        assert!(flow.contains("after = \"timing_cts\""), "{flow}");
        assert!(text.contains("set clk_period 8\n"), "{text}");
        assert!(
            text.contains("-name slink_rcv_clk -period 128 [get_ports slink_rcv_clk_i]"),
            "{text}"
        );
        // A variant without a period never reaches the copy.
        v.period_ps.clear();
        let e = v.period_ps(Kit::SKY130, None).unwrap_err();
        assert!(
            e.to_string().contains("has no period_ps for kit sky130"),
            "{e}"
        );
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one flow file and its checks")]
    fn the_front_runs_of_the_pnr_flow_read_the_overlay_and_the_full_flow_does_not() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = crate::pulp::testpkg::write(tmp.path());
        let p8 = crate::pulp::rtl_bench::Period {
            ps: 8000,
            source: "test".to_owned(),
            in_sdc: true,
        };
        let logs = tmp.path().join("logs");
        let kit = BufferingKit {
            buffers: vec![],
            site: String::new(),
            io_layers: crate::pulp::kit::IoLayers::default(),
            wire: Some(crate::pulp::kit_wire::WireRc::default()),
            tap: None,
            reference: None,
            tie_cells: std::collections::BTreeMap::new(),
            place_density: 0.6,
        };
        let tap = TapKit {
            master: "t".into(),
            distance_um: 1.0,
            endcap_master: None,
            fill_masters: Vec::new(),
            decap_masters: Vec::new(),
            gds: None,
        };
        let areas = BTreeMap::new();
        let o = Options {
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(1),
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            kit: Kit::SKY130,
            threads: 1,
            compare: false,
            extra_sets: Vec::new(),
            stop_after: None,
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            front: FrontMode::Off,
            front_at: Vec::new(),
            arm: Arm::default(),
            margin: Margin::Meet,
            flow: Flow::Ours,
            keep_steps: Vec::new(),
            equiv: None,
            logs: None,
            period_ps: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: Vec::new(),
            buffer_order: BufferOrder::Synthesis,
            buffer_order_given: false,
            summary: None,
            rtl_trace: None,
        };
        let env = Env {
            shared: false,
            tag: None,
            front: None,
            clock_judge: None,
            pkg: &pkg,
            root: tmp.path(),
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[],
            libertys: &[],
            logs: &logs,
            dont_use: &[],
            synth_dont_use: &[],
            buffering_kit: &kit,
            place_density: 0.6,
            tracks: &[],
            tap: &tap,
            cts: None,
            route: None,
            pdn: None,
            areas: &areas,
            o: &o,
            budgets: &budget::Budgets::load().unwrap(),
            mem_cap_mib: 1024,
            timer_knobs: "",
            equiv: &BTreeMap::new(),
            snap: None,
        };
        let v = shaped_variant(tmp.path(), "serial_link.default");
        // The later steps of the preparation may fail in this stub environment; the constraint
        // copy is written before them.
        let kept = logs.join("serial_link.default").join(KEPT_SDC);
        // The full flow (no front) reads the package file as it is (#1444).
        let _ = prepare(&env, &v, Some(&p8));
        let text = std::fs::read_to_string(&kept).unwrap();
        assert!(!text.contains("clk_slow"), "{text}");
        std::fs::remove_file(&kept).unwrap();
        // Every front mode reads the overlay.
        for mode in [FrontMode::Front, FrontMode::MinSearch, FrontMode::FrontAt] {
            let front = Options {
                front: mode,
                ..o.clone()
            };
            let env_front = Env { o: &front, ..env };
            let _ = prepare(&env_front, &v, Some(&p8));
            let text = std::fs::read_to_string(&kept).unwrap();
            assert!(
                text.contains("create_generated_clock -name clk_slow"),
                "{mode:?}: {text}"
            );
            assert!(
                text.contains("[get_nets -hierarchical *clk_slow]"),
                "{mode:?}: {text}"
            );
            std::fs::remove_file(&kept).unwrap();
        }
    }

    fn step(name: &str, status: Status) -> StepRow {
        StepRow {
            step: name.into(),
            status,
            wall_s: 1.5,
            cpu_s: 1.2,
            max_rss_mib: 100,
            sampled_peak_mib: 120,
            exit_code: Some(i32::from(status != Status::Ok)),
            signal: None,
            first_error: None,
            loadavg: None,
            phases: Vec::new(),
            output_bytes: None,
        }
    }

    /// A finished row, for the tests of the front runs.
    pub(super) fn empty_row() -> Row {
        sweep().rows.remove(0)
    }

    #[test]
    fn the_front_flow_ends_with_the_measuring_point_def_and_a_global_route() {
        let steps = front_steps(
            true,
            MacroFlow::None,
            true,
            &TIMING_STEPS,
            BufferOrder::Synthesis,
            false,
        );
        let n = steps.len();
        assert_eq!(
            steps[n - 5..],
            [
                "repair_legal",
                "timing_legal",
                "legalize_new",
                "front_def",
                "front_grt"
            ]
        );
        // No clock tree and no later repair.
        assert!(steps.iter().all(|s| {
            !s.starts_with("cts")
                && ![
                    "io_latency",
                    "timing_cts",
                    "timing_hold",
                    "repair_last",
                    "def",
                ]
                .contains(s)
        }));
        assert!(steps.contains(&"timing_gp"));
        // The same steps as text: the DEF has its own file, and the route runs on the kit grid.
        let mut fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        );
        fp.front = true;
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), Some(&cts_data()), None).unwrap();
        let t: toml::Value = toml::from_str(&text).unwrap();
        let all = t["step"].as_array().unwrap();
        let last = &all[all.len() - 2..];
        assert_eq!(last[0]["path"].as_str(), Some("front_def"));
        assert_eq!(last[0]["command"].as_str(), Some("io.write_def"));
        assert_eq!(last[0]["params"]["out"].as_str(), Some("out/front.def"));
        assert_eq!(last[1]["path"].as_str(), Some("front_grt"));
        assert_eq!(last[1]["command"].as_str(), Some("route.global"));
        // Both steps belong to the placement stage and are registered.
        assert_eq!(stage_of("front_def"), Some("placement"));
        assert_eq!(stage_of("front_grt"), Some("placement"));
        assert!(all_step_commands().contains(&("front_grt", "route.global")));
        assert!(KEPT_OUTPUTS.contains(&KEPT_FRONT_DEF));
    }

    pub(super) fn sweep() -> Sweep {
        Sweep {
            schema_version: SCHEMA_VERSION,
            id: "20261030T120000Z-sc-pnr-sky130".into(),
            target_id: "sc-pnr-sky130".into(),
            corpus_version: "v0.1.0".into(),
            corpus_commit: "03d3".into(),
            corpus_path: "/nix/store/x".into(),
            siliconcraft_commit: "abc".into(),
            siliconcraft_dirty: false,
            flake_lock_sha256: "f".into(),
            tool_version: "workers w".into(),
            library: "sky130".into(),
            dont_use: vec!["x".into()],
            cpu_limit_s: Some(2200),
            wall_limit_s: Some(8800),
            mem_cap_mib: 24_576,
            threads: 8,
            machine: Machine {
                host_id: "0123456789abcdef".into(),
                cpu_model: "cpu".into(),
                cores: 16,
                mem_total_mib: 1024,
                kernel: "6.12".into(),
            },
            rows: vec![Row {
                design_id: "ibex.minimal".into(),
                cells_estimate: 20_000,
                status: Status::Ok,
                until: None,
                failed_step: None,
                first_error: None,
                error_code: None,
                cells: Some(18_000),
                hpwl_dbu: Some(123_456.0),
                hpwl_after_repair_dbu: Some(123_789.0),
                overflow: Some(0.09),
                hpwl_after_cts_dbu: Some(124_000.0),
                cts: Some(cts_row(REPORT).unwrap()),
                outputs: BTreeMap::new(),
                clock_period_ps: Some(8000),
                period_source: Some("v0: test".into()),
                front_index: None,
                setup_margin_ps: None,
                beside: 0,
                resumed: None,
                equiv: None,
                route: Some(route_row(ROUTE_OUT, 4.5, 20.0, 310).unwrap()),
                detailed: Some(detailed_row(DETAILED_OUT, 4.5, 20.0, 310).unwrap()),
                antenna: Some(antenna_row(ANTENNA_OUT, 1.5, 6.0, 120).unwrap()),
                runs: vec![
                    ThreadRun {
                        threads: 1,
                        steps: vec![step("detailed", Status::Ok)],
                        wall_s: 30.0,
                        cpu_s: 28.0,
                        max_rss_mib: 500,
                        sampled_peak_mib: 520,
                    },
                    ThreadRun {
                        threads: 8,
                        steps: vec![step("detailed", Status::Ok)],
                        wall_s: 10.0,
                        cpu_s: 32.0,
                        max_rss_mib: 510,
                        sampled_peak_mib: 530,
                    },
                ],
                stages: vec![
                    StageRow {
                        stage: "synth_place".into(),
                        first_step: "load".into(),
                        cpu_s: 812.4,
                        wall_s: 300.0,
                        budget_cpu_s: 1000,
                        steps: 31,
                    },
                    StageRow {
                        stage: "cts".into(),
                        first_step: "cts_check".into(),
                        cpu_s: 90.0,
                        wall_s: 20.5,
                        budget_cpu_s: 300,
                        steps: 10,
                    },
                ],
                kept_step: Some("place_check".into()),
                loadavg_start: "1.00 2.00 3.00".into(),
                loadavg_end: "1.10 2.00 3.00".into(),
                log_dir: "out/corpus/x/ibex.minimal".into(),
            }],
            missing: Vec::new(),
            skipped: vec![Skipped {
                design_id: "redmule.default".into(),
                reason: "100M cells is above --max-size 5M".into(),
            }],
            issues: BTreeMap::new(),
        }
    }

    #[test]
    fn a_recorded_sweep_carries_the_issues_of_its_classes() {
        let tmp = tempfile::tempdir().unwrap();
        let mut old = sweep();
        old.id = "20261101T000000Z-t".into();
        old.target_id = "t".into();
        old.issues = BTreeMap::from([("place/timeout".to_owned(), 5), ("cts/error".to_owned(), 6)]);
        write_new(tmp.path(), "t", &old.id, &old.text().unwrap()).unwrap();
        let mut new = sweep();
        new.id = "20261102T000000Z-t".into();
        new.target_id = "t".into();
        new.rows[0].failed_step = Some("place".into());
        new.rows[0].status = Status::Timeout;
        new.rows[0].error_code = None;
        new.issues = BTreeMap::new();
        assert_eq!(
            new.failure_classes(),
            BTreeSet::from(["place/timeout".to_owned()])
        );
        new.carry_issues(tmp.path());
        assert_eq!(
            new.issues,
            BTreeMap::from([("place/timeout".to_owned(), 5)])
        );
    }

    #[test]
    fn the_row_and_the_table_report_each_stage_against_its_budget() {
        let s = sweep();
        let text = s.text().unwrap();
        assert!(text.contains("\"budget_cpu_s\": 300"), "{text}");
        let summary = s.summary();
        let mut lines = summary.lines();
        let cols: Vec<&str> = lines.next().unwrap().split('\t').collect();
        let vals: Vec<&str> = lines.next().unwrap().split('\t').collect();
        let at = cols
            .iter()
            .position(|c| *c == "stages_cpu_s/budget")
            .unwrap();
        assert_eq!(vals[at], "synth_place 812/1000, cts 90/300");
        assert_eq!(
            s.stage_table(),
            "variant\tstage\tfirst_step\tsteps\tcpu_s\tbudget_cpu_s\tshare\twall_s\n\
             ibex.minimal\tsynth_place\tload\t31\t812.4\t1000\t0.81\t300.0\n\
             ibex.minimal\tcts\tcts_check\t10\t90.0\t300\t0.30\t20.5\n"
        );
        assert!(summary.contains(&s.stage_table()), "{summary}");
        let mut none = sweep();
        none.rows[0].stages.clear();
        assert_eq!(none.stage_table(), "");
        let text = none.text().unwrap();
        assert!(!text.contains("\"stages\""), "{text}");
        assert_eq!(Sweep::parse(&text).unwrap(), none);
    }

    #[test]
    fn the_committed_budgets_cover_the_flow_of_every_sky130_pnr_variant() {
        let b = budget::Budgets::load().unwrap();
        let m = rtl_bench::Manifest::parse(
            &read(
                &crate::xtask_dir()
                    .join("..")
                    .join(super::super::set::MANIFEST),
            )
            .unwrap(),
        )
        .unwrap();
        let mut seen = 0;
        for v in m.variant.iter().filter(|v| v.pnr) {
            for macros in [MacroFlow::None, MacroFlow::Mixed] {
                let all = steps_with(true, true, macros, true);
                let p = b.plan("sky130", &v.id, &all).unwrap();
                assert_eq!(
                    p.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
                    ["elaborate", "synth", "placement", "cts", "routing"]
                );
                seen += 1;
            }
        }
        assert!(seen > 0);
        // The boundaries: the stage before the clock tree ends at `legalize_new`, the clock
        // tree stage ends at the placed DEF, routing runs to the routed DEF.
        let all = steps(true, true);
        let p = b.plan("sky130", "ibex.full", &all).unwrap();
        let of = budget::stage_of(&p, &all);
        let at = |n: &str| of[all.iter().position(|s| *s == n).unwrap()];
        assert_eq!((at("legalize_new"), at("cts_check")), (2, 3));
        assert_eq!((at("def"), at("groute"), at("routed_def")), (3, 4, 4));
        assert_eq!((at("droute"), at("timing_route")), (4, 4));
        // The frontend, the synthesis and the placement are stages of their own.
        assert_eq!(
            (
                at("elaborate"),
                at("constraints"),
                at("lower"),
                at("verilog")
            ),
            (0, 0, 1, 1)
        );
        assert_eq!((at("flatten"), at("floorplan"), at("global")), (1, 2, 2));
        assert_eq!(stage_of("timing_route"), Some("routing"));
    }

    #[test]
    fn the_run_folder_of_a_commit_is_named_by_its_time_and_the_target() {
        // 2026-12-26T00:00:00Z
        let d = run_dir_of(1_798_243_200, Kit::SKY130);
        assert_eq!(
            d,
            Path::new(super::super::set::LOGS_DIR).join("20261226T000000Z-sc-pnr-sky130")
        );
        assert!(
            run_dir_of(1_798_243_200, Kit::ASAP7)
                .to_string_lossy()
                .ends_with("-sc-pnr-asap7")
        );
    }

    #[test]
    fn a_resumed_sweep_clears_the_folder_of_an_unfinished_variant_only_with_resume() {
        let t = tempfile::tempdir().unwrap();
        let work = t.path().join("a.x");
        open_work_dir(&work, true).unwrap();
        std::fs::create_dir_all(work.join("t8/run-flatten")).unwrap();
        open_work_dir(&work, false).unwrap();
        assert!(work.join("t8/run-flatten").exists());
        open_work_dir(&work, true).unwrap();
        assert_eq!(std::fs::read_dir(&work).unwrap().count(), 0);
    }

    #[test]
    fn a_run_to_a_stage_ends_with_its_last_step() {
        let b = budget::Budgets::load().unwrap();
        let all = steps_with(true, true, MacroFlow::None, true);
        let last = |stage: &str| b.last_step(stage, &all).unwrap();
        assert_eq!(last("elaborate"), "constraints");
        assert_eq!(last("synth"), "flatten");
        assert_eq!(last("placement"), "pre_cts_def");
        assert_eq!(last("cts"), "def");
        assert_eq!(Some(last("routing")), all.last().copied());
        // The step after the last step of a stage is the first of the next.
        for (stage, next) in [
            ("elaborate", "lower"),
            ("synth", "floorplan"),
            ("placement", "cts_check"),
            ("cts", "groute"),
        ] {
            let k = all.iter().position(|s| *s == last(stage)).unwrap();
            assert_eq!(all[k + 1], next, "{stage}");
        }
        // A flow without clock tree and routing steps has the stages it has: placement runs to the end.
        let placed = steps_with(false, false, MacroFlow::None, false);
        let end = b.last_step("placement", &placed).unwrap();
        assert_eq!(Some(end), placed.last().copied());
        let e = b.last_step("routing", &placed).unwrap_err().to_string();
        assert_eq!(
            e,
            "the flow has no stage `routing`: it has no step `groute`"
        );
        assert_eq!(b.last_stage(&placed), Some("placement"));
        assert_eq!(b.last_stage(&all), Some("routing"));
        let e = b.last_step("tape_out", &all).unwrap_err().to_string();
        assert!(
            e.contains("the stages are elaborate, synth, placement, cts, routing"),
            "{e}"
        );
        // The stages come in the order of the flow.
        assert!(b.before("synth", "placement").unwrap() && !b.before("routing", "cts").unwrap());
    }

    #[test]
    fn the_budgets_of_a_run_to_a_stage_are_those_of_the_stages_it_has() {
        let b = budget::Budgets::load().unwrap();
        let all = steps_with(true, true, MacroFlow::None, true);
        let k = all.iter().position(|s| *s == "flatten").unwrap();
        let p = b.plan("sky130", "ibex.minimal", &all[..=k]).unwrap();
        assert_eq!(
            p.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(),
            ["elaborate", "synth"]
        );
        // The stages are the stages of the benchmark pages, step by step.
        let full = steps_with(true, true, MacroFlow::None, true);
        let plan = b.plan("sky130", "ibex.minimal", &full).unwrap();
        let of = budget::stage_of(&plan, &full);
        for (i, step) in full.iter().enumerate() {
            assert_eq!(
                Some(plan[of[i]].name.as_str()),
                stage_of(step),
                "the stage of `{step}`"
            );
        }
        let p = b.plan("sky130", "ibex.minimal", &all[..3]).unwrap();
        assert_eq!(p.len(), 1);
    }

    #[test]
    fn the_notes_of_the_summary_count_the_designs_by_the_stage_asked_and_the_missing_ones() {
        let mut s = sweep();
        let mut a = empty_row();
        a.design_id = "a.x".to_owned();
        a.until = Some("synth".to_owned());
        let mut b = a.clone();
        b.design_id = "b.y".to_owned();
        b.status = Status::Timeout;
        let mut c = a.clone();
        c.design_id = "c.z".to_owned();
        c.until = Some("routing".to_owned());
        s.rows = vec![a, b, c];
        // `b` timed out at a step; no issue is known for the class, so the summary names it.
        s.rows[1].failed_step = Some("synth_check".to_owned());
        s.issues.clear();
        assert_eq!(
            s.notes(),
            [
                "Ok up to the stage asked: routing 1 of 1, synth 1 of 2",
                "New failures, no issue yet: 1 (b.y synth_check/timeout)"
            ]
        );
        s.issues.insert("synth_check/timeout".to_owned(), 7);
        assert_eq!(s.notes().len(), 1);
        s.missing = vec!["d.w".to_owned(), "e.v".to_owned()];
        assert_eq!(
            s.notes()[1],
            "Not run, the job was stopped: 2 designs (d.w, e.v)"
        );
        // A sweep that ended has no line about missing designs.
        s.missing.clear();
        assert_eq!(s.notes().len(), 1);
        let text = s.text().unwrap();
        assert!(!text.contains("\"missing\""), "{text}");
    }

    #[test]
    fn the_file_round_trips_and_keeps_both_thread_runs() {
        let s = sweep();
        let text = s.text().unwrap();
        assert_eq!(Sweep::parse(&text).unwrap(), s);
        assert!(text.contains("\"threads\": 1"), "{text}");
        assert!(text.contains("\"threads\": 8"), "{text}");
        assert!(text.contains("\"hpwl_dbu\": 123456.0"), "{text}");
        assert!(text.contains("\"kept_step\": \"place_check\""), "{text}");
        let old = text.replacen("\"schema_version\": 1", "\"schema_version\": 2", 1);
        assert_eq!(
            Sweep::parse(&old).unwrap_err().to_string(),
            "pnr sweep schema version 2 is not 1"
        );
    }

    #[test]
    fn the_row_carries_the_wire_ratio_and_the_demand_ratio() {
        let mut s = sweep();
        let row = &mut s.rows[0];
        assert_eq!((row.wire_ratio(), row.demand_ratio()), (None, None));
        row.outputs.insert(
            "place_check".into(),
            step_output(
                Status::Ok,
                "{\n\"hpwl_um\": 1.0,\n\"wire\": {\"wire_ratio\": 0.4126}\n}\n",
            )
            .unwrap(),
        );
        row.outputs.insert(
            "groute".into(),
            step_output(Status::Ok, "{\n\"demand_ratio\": 0.5\n}\n").unwrap(),
        );
        assert_eq!(row.wire_ratio(), Some(0.4126));
        assert_eq!(row.demand_ratio(), Some(0.5));
        let text = s.summary();
        let mut lines = text.lines();
        let head: Vec<&str> = lines.next().unwrap().split('\t').collect();
        let cols: Vec<&str> = lines.next().unwrap().split('\t').collect();
        let at = |name: &str| head.iter().position(|c| *c == name).unwrap();
        assert_eq!(cols[at("wire_ratio")], "0.413");
        assert_eq!(cols[at("demand_ratio")], "0.500");
    }

    #[test]
    fn a_failed_step_keeps_its_cost_and_has_no_output_in_the_row() {
        let mut s = sweep();
        let row = &mut s.rows[0];
        row.runs[0].steps = vec![step("detailed", Status::Ok), step("droute", Status::Error)];
        row.outputs.insert(
            "detailed".into(),
            step_output(Status::Ok, "{\n\"hpwl_dbu\": 7.0\n}\n").unwrap(),
        );
        let text = s.text().unwrap();
        let back = Sweep::parse(&text).unwrap();
        let row = &back.rows[0];
        assert_eq!(row.outputs.keys().collect::<Vec<_>>(), ["detailed"]);
        assert_eq!(row.outputs["detailed"]["hpwl_dbu"], 7.0);
        let droute = &row.runs[0].steps[1];
        assert_eq!(
            (droute.step.as_str(), droute.status),
            ("droute", Status::Error)
        );
        assert_eq!(
            (droute.wall_s, droute.cpu_s, droute.max_rss_mib),
            (1.5, 1.2, 100)
        );
    }

    #[test]
    fn the_wire_after_the_repair_is_read_from_the_repair_on_the_legal_placement_only() {
        let log = "note: x\n{\n\"buffers\": 3,\n\"legalized\": {\"cells\": 3, \
                   \"hpwl_dbu\": 461534040.0}\n}\n";
        let out = step_output(Status::Ok, log);
        assert_eq!(
            read_after_repair("repair_legal", out.as_ref()),
            Some(461_534_040.0)
        );
        assert_eq!(read_after_repair("repair", out.as_ref()), None);
        assert_eq!(read_after_repair("repair_last", out.as_ref()), None);
        assert_eq!(read_after_repair("repair_legal", None), None);
        let none = step_output(Status::Ok, "{\"legalized\": null}");
        assert_eq!(read_after_repair("repair_legal", none.as_ref()), None);
    }

    #[test]
    fn the_wire_after_the_repair_is_absent_when_the_step_did_not_run() {
        let with = sweep();
        let text = with.text().unwrap();
        assert!(
            text.contains("\"hpwl_after_repair_dbu\": 123789.0"),
            "{text}"
        );
        let header = with.summary();
        let mut lines = header.lines();
        let cols: Vec<&str> = lines.next().unwrap().split('\t').collect();
        let vals: Vec<&str> = lines.next().unwrap().split('\t').collect();
        assert_eq!(cols.len(), vals.len(), "{header}");
        let at = cols
            .iter()
            .position(|c| *c == "hpwl_after_repair_dbu")
            .unwrap();
        assert_eq!(cols[at - 1], "hpwl_dbu");
        assert_eq!(vals[at], "123789");

        let mut none = sweep();
        none.rows[0].hpwl_after_repair_dbu = None;
        let text = none.text().unwrap();
        assert!(!text.contains("hpwl_after_repair_dbu"), "{text}");
        assert_eq!(Sweep::parse(&text).unwrap(), none);
        let summary = none.summary();
        let vals: Vec<&str> = summary.lines().nth(1).unwrap().split('\t').collect();
        assert_eq!(vals[at], "-");
    }

    #[test]
    fn a_result_file_is_never_rewritten() {
        let tmp = tempfile::tempdir().unwrap();
        let p = sweep().write(tmp.path()).unwrap();
        assert_eq!(
            p,
            tmp.path()
                .join("sc-pnr-sky130/20261030T120000Z-sc-pnr-sky130.json")
        );
        let e = sweep().write(tmp.path()).unwrap_err();
        assert!(e.to_string().contains("results are never rewritten"), "{e}");
    }

    #[test]
    fn the_summary_lists_cells_hpwl_and_overflow() {
        let s = sweep().summary();
        assert!(
            s.contains("ibex.minimal\tok\t-\t18000\t123456\t123789\t0.090\t124000\t138.0\t143\t10.0\t32.0\t510\tsynth_place 812/1000, cts 90/300\t-\t-\t-\n"),
            "{s}"
        );
        assert!(s.contains("redmule.default\tskipped\t"), "{s}");
        assert!(s.contains("status: ok 1\n"), "{s}");
    }

    #[test]
    fn checkpoint_hash_reads_the_checkpoint_or_the_alias_and_detects_a_difference() {
        let tmp = tempfile::tempdir().unwrap();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        for d in [&a, &b] {
            std::fs::create_dir_all(d.join("run-detailed/checkpoints")).unwrap();
            std::fs::write(d.join("run-detailed/checkpoints/detailed.sckpt"), b"same").unwrap();
            std::fs::create_dir_all(d.join("run-place_check/checkpoints")).unwrap();
            std::fs::write(
                d.join("run-place_check/checkpoints/place_check.alias"),
                b"x",
            )
            .unwrap();
        }
        assert_eq!(
            checkpoint_hash(&a, "detailed"),
            checkpoint_hash(&b, "detailed")
        );
        assert!(checkpoint_hash(&a, "global").is_none());
        assert_eq!(checkpoint_mismatch(&steps(true, true), &a, &b), None);
        std::fs::write(
            b.join("run-detailed/checkpoints/detailed.sckpt"),
            b"different",
        )
        .unwrap();
        assert_eq!(
            checkpoint_mismatch(&steps(true, true), &a, &b),
            Some("detailed".to_owned())
        );
    }

    #[test]
    fn the_stream_survives_the_clean_of_the_kept_run() {
        let tmp = tempfile::tempdir().unwrap();
        let (run, work) = (tmp.path().join("run"), tmp.path().join("work"));
        std::fs::create_dir_all(run.join("out")).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(run.join("out").join(KEPT_GDS), "gds").unwrap();
        for name in KEPT_OUTPUTS {
            keep_output(&run, &work, name).unwrap();
        }
        clean_kept(&run, &[]);
        assert!(!run.join("out").exists());
        assert_eq!(std::fs::read_to_string(work.join(KEPT_GDS)).unwrap(), "gds");
    }

    #[test]
    fn clean_kept_removes_every_run_folder_but_the_one_to_keep() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for step in ["global", "legalize", "detailed", "place_check"] {
            std::fs::create_dir_all(dir.join(format!("run-{step}"))).unwrap();
        }
        std::fs::create_dir_all(dir.join("out")).unwrap();
        clean_kept(dir, &["place_check"]);
        assert!(!dir.join("run-global").exists());
        assert!(!dir.join("run-legalize").exists());
        assert!(!dir.join("run-detailed").exists());
        assert!(dir.join("run-place_check").exists());
        assert!(!dir.join("out").exists());
    }

    #[test]
    fn clean_kept_with_no_step_to_keep_removes_everything() {
        // A run whose first step already failed has no `last_ok`; `run_variant` then calls
        // `clean_kept` with an empty keep string, which no step name ever equals.
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        std::fs::create_dir_all(dir.join("run-load")).unwrap();
        std::fs::create_dir_all(dir.join("out")).unwrap();
        clean_kept(dir, &[""]);
        assert!(!dir.join("run-load").exists());
        assert!(!dir.join("out").exists());
    }

    fn outcome(
        failure: Option<Failure>,
        cells: Option<u64>,
        hpwl_dbu: Option<f64>,
    ) -> ThreadOutcome {
        ThreadOutcome {
            steps: Vec::new(),
            failure,
            cells,
            hpwl_dbu,
            hpwl_after_repair_dbu: None,
            overflow: None,
            hpwl_after_cts_dbu: None,
            outputs: BTreeMap::new(),
            cts: None,
            route: None,
            detailed: None,
            antenna: None,
            last_ok: None,
            stopped: None,
        }
    }

    #[test]
    fn compare_runs_flags_one_run_finishing_without_the_other() {
        let tmp = tempfile::tempdir().unwrap();
        let (a_dir, b_dir) = (tmp.path().join("a"), tmp.path().join("b"));
        let ok = outcome(None, Some(100), Some(1.0));
        let failed = outcome(
            Some(("map".to_owned(), Status::Error, None, None)),
            None,
            None,
        );
        assert_eq!(
            compare_runs(&steps(true, true), &ok, &a_dir, &failed, &b_dir),
            Some("the flow finished at one thread count and not the other".to_owned())
        );
    }

    #[test]
    fn compare_runs_flags_a_failure_at_different_steps_but_not_the_same_step() {
        let tmp = tempfile::tempdir().unwrap();
        let (a_dir, b_dir) = (tmp.path().join("a"), tmp.path().join("b"));
        let at_map = outcome(
            Some(("map".to_owned(), Status::Error, None, None)),
            None,
            None,
        );
        let at_buffer = outcome(
            Some(("buffer".to_owned(), Status::Timeout, None, None)),
            None,
            None,
        );
        assert_eq!(
            compare_runs(&steps(true, true), &at_map, &a_dir, &at_buffer, &b_dir),
            Some(
                "the flow failed at different steps at 1 and N threads: `map` and `buffer`"
                    .to_owned()
            )
        );
        // The same step on both sides is not a determinism finding; it is already the row's
        // failed step and status.
        let at_map_too = outcome(
            Some(("map".to_owned(), Status::Error, None, None)),
            None,
            None,
        );
        assert_eq!(
            compare_runs(&steps(true, true), &at_map, &a_dir, &at_map_too, &b_dir),
            None
        );
    }

    #[test]
    fn compare_runs_flags_differing_cells_and_hpwl_and_agrees_otherwise() {
        let tmp = tempfile::tempdir().unwrap();
        let (a_dir, b_dir) = (tmp.path().join("a"), tmp.path().join("b"));
        for d in [&a_dir, &b_dir] {
            std::fs::create_dir_all(d).unwrap();
        }
        let a = outcome(None, Some(100), Some(1.0));
        let b = outcome(None, Some(101), Some(1.0));
        assert_eq!(
            compare_runs(&steps(true, true), &a, &a_dir, &b, &b_dir),
            Some("cells differ: Some(100) at 1 thread, Some(101) at N".to_owned())
        );
        let b = outcome(None, Some(100), Some(2.0));
        assert_eq!(
            compare_runs(&steps(true, true), &a, &a_dir, &b, &b_dir),
            Some("HPWL differs: Some(1.0) dbu at 1 thread, Some(2.0) dbu at N".to_owned())
        );
        let b = outcome(None, Some(100), Some(1.0));
        assert_eq!(
            compare_runs(&steps(true, true), &a, &a_dir, &b, &b_dir),
            None
        );
    }

    #[test]
    fn compare_runs_flags_a_netlist_that_differs_between_the_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let (a_dir, b_dir) = (tmp.path().join("a"), tmp.path().join("b"));
        for d in [&a_dir, &b_dir] {
            std::fs::create_dir_all(d.join("out")).unwrap();
        }
        std::fs::write(a_dir.join("out/netlist.v"), "module a;\nendmodule\n").unwrap();
        std::fs::write(b_dir.join("out/netlist.v"), "module a;\nendmodule\n").unwrap();
        let a = outcome(None, Some(1), Some(1.0));
        let b = outcome(None, Some(1), Some(1.0));
        assert_eq!(
            compare_runs(&steps(true, true), &a, &a_dir, &b, &b_dir),
            None
        );
        std::fs::write(b_dir.join("out/netlist.v"), "module b;\nendmodule\n").unwrap();
        assert_eq!(
            compare_runs(&steps(true, true), &a, &a_dir, &b, &b_dir),
            Some("the netlist differs at 1 and N threads".to_owned())
        );
    }

    /// The kept netlist is a byte copy of the kept run's, and survives `clean_kept`.
    #[test]
    fn keep_netlist_copies_the_bytes_and_survives_the_clean() {
        let tmp = tempfile::tempdir().unwrap();
        let (run, work) = (tmp.path().join("t1"), tmp.path().to_path_buf());
        std::fs::create_dir_all(run.join("out")).unwrap();
        assert!(
            !keep_output(&run, &work, KEPT_NETLIST).unwrap(),
            "no netlist written yet"
        );
        std::fs::write(run.join("out/netlist.v"), b"module m;\nendmodule\n").unwrap();
        assert!(keep_output(&run, &work, KEPT_NETLIST).unwrap());
        clean_kept(&run, &[""]);
        assert!(!run.join("out").exists());
        assert_eq!(
            std::fs::read(work.join(KEPT_NETLIST)).unwrap(),
            b"module m;\nendmodule\n"
        );
    }

    /// The benchmark runs once, at `threads`; the determinism check runs 1 thread first and
    /// then `threads`. A mutation that ignores `compare` fails the asserts.
    #[test]
    fn the_benchmark_runs_once_and_the_determinism_check_twice() {
        let w = Path::new("/w");
        assert_eq!(run_dirs(w, 8, false), [(8, PathBuf::from("/w/t8"))]);
        assert_eq!(
            run_dirs(w, 8, true),
            [(1, PathBuf::from("/w/t1")), (8, PathBuf::from("/w/t8"))]
        );
        assert_eq!(run_dirs(w, 1, true), [(1, PathBuf::from("/w/t1"))]);
        assert_eq!(run_dirs(w, 1, false), [(1, PathBuf::from("/w/t1"))]);
    }

    /// A file that one run wrote and the other did not is a difference, not a skipped check.
    #[test]
    fn compare_runs_flags_a_file_only_one_run_wrote() {
        let tmp = tempfile::tempdir().unwrap();
        let (a_dir, b_dir) = (tmp.path().join("a"), tmp.path().join("b"));
        for d in [&a_dir, &b_dir] {
            std::fs::create_dir_all(d.join("out")).unwrap();
        }
        let a = outcome(None, Some(1), Some(1.0));
        let b = outcome(None, Some(1), Some(1.0));
        assert_eq!(
            compare_runs(&steps(true, true), &a, &a_dir, &b, &b_dir),
            None
        );
        std::fs::write(a_dir.join("out/netlist.v"), "x").unwrap();
        assert_eq!(
            compare_runs(&steps(true, true), &a, &a_dir, &b, &b_dir),
            Some("the netlist differs at 1 and N threads".to_owned())
        );
        std::fs::write(b_dir.join("out/netlist.v"), "x").unwrap();
        std::fs::write(b_dir.join("out/placed.def"), "d").unwrap();
        assert_eq!(
            compare_runs(&steps(true, true), &a, &a_dir, &b, &b_dir),
            Some("the placed DEF differs at 1 and N threads".to_owned())
        );
    }

    #[test]
    fn the_determinism_check_refuses_one_thread() {
        let o = Options {
            variants: Vec::new(),
            max_cells: 1,
            max_size: "1".into(),
            cpu_limit_s: Some(1),
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: true,
            record: false,
            kit: Kit::SKY130,
            threads: 1,
            compare: true,
            extra_sets: Vec::new(),
            stop_after: None,
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            front: FrontMode::Off,
            front_at: Vec::new(),
            arm: Arm::default(),
            margin: Margin::Meet,
            flow: Flow::Ours,
            keep_steps: Vec::new(),
            equiv: None,
            logs: None,
            period_ps: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: Vec::new(),
            buffer_order: BufferOrder::Synthesis,
            buffer_order_given: false,
            rtl_trace: None,
            summary: None,
        };
        let e = run(Path::new("/nonexistent"), &o).unwrap_err();
        assert!(e.to_string().contains("--threads must be 2 or more"), "{e}");
    }

    /// The flow text takes the floorplan from the record.
    #[test]
    fn the_floorplan_record_is_what_floorplan_init_gets() {
        let mut fp = FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &["a=1".to_owned()],
            &[crate::pulp::kit::TrackRow {
                layer: "M2".into(),
                x_offset_um: 0.009,
                x_pitch_um: 0.036,
                y_offset_um: 0.045,
                y_pitch_um: 0.27,
            }],
        );
        fp.utilisation = 0.7;
        let text = back_steps(Path::new("/x/s.sdc"), &fp, &tap(), None, None).unwrap();
        assert!(text.contains("utilisation = 0.7"), "{text}");
        assert!(text.contains("tracks = [{"), "{text}");
        assert!(text.contains("y_offset_um = 0.045"), "{text}");
        let json = serde_json::to_string(&fp).unwrap();
        assert_eq!(serde_json::from_str::<FloorplanRecord>(&json).unwrap(), fp);
        assert!(
            text.contains("path = \"def\"") && text.contains("out/placed.def"),
            "{text}"
        );
    }

    #[test]
    fn the_remap_step_belongs_to_the_synthesis_stage_and_follows_uniquify() {
        assert_eq!(stage_of("remap"), stage_of("uniquify"));
        assert_eq!(stage_of("remap"), Some("synth"));
        let steps = synth_steps(BufferOrder::Synthesis, false);
        let at = |k: &str| steps.iter().position(|(p, _)| *p == k).unwrap();
        assert_eq!(at("remap"), at("uniquify") + 1);
        assert_eq!(at("ties"), at("remap") + 1);
        assert_eq!(steps[at("remap")].1, "synthesize:remap");
    }

    fn test_fp() -> FloorplanRecord {
        FloorplanRecord::new(
            "unithd",
            0.6,
            &crate::pulp::kit::IoLayers {
                horizontal: vec!["met3".into()],
                vertical: vec!["met2".into()],
            },
            &[],
            &[],
        )
    }

    #[test]
    fn pnr_synthesis_steps_are_those_of_synth_for_each_mode() {
        use crate::pulp::synth::{Buffering, back_steps_of};
        // The flow of today is the full mode, step for step.
        assert_eq!(
            synth_steps(BufferOrder::Synthesis, false),
            back_steps_of(Buffering::Full)
        );
        // The text of the flow says the same as synth's own text for those steps.
        let cons = crate::pulp::synth::Constraints::one(Path::new("/x/s.sdc"));
        let text = back_steps_with(
            &cons,
            &test_fp(),
            &tap(),
            None,
            None,
            TimerSteps {
                knobs: "",
                timing: &TIMING_STEPS,
            },
            None,
        )
        .unwrap();
        for (p, c) in back_steps_of(Buffering::Full) {
            assert!(text.contains(&format!("path = \"{p}\"")), "{p}");
            match c.strip_prefix(crate::corpus::STAGE_PREFIX) {
                Some(stage) => assert!(text.contains(&format!("from = \"{stage}\"")), "{c}"),
                None => assert!(text.contains(&format!("command = \"{c}\"")), "{c}"),
            }
        }
        // The logical step is a synthesis step of the stage `synth` and has its command.
        assert_eq!(stage_of(crate::pulp::synth::TREES_LOGICAL), Some("synth"));
        assert!(all_step_commands().contains(&(
            crate::pulp::synth::TREES_LOGICAL,
            "synthesize:logical_trees"
        )));
    }

    #[test]
    fn the_synthesis_order_is_the_step_list_of_main() {
        // The paths and commands of the synthesis steps of the flow, pinned.
        let pinned: [(&str, &str); 16] = [
            ("constraints", "io.read_sdc"),
            ("lower", "synthesize:lower"),
            ("sweep", "synthesize:dce"),
            ("opt", "synthesize:logic_opt"),
            ("clock_gate", "synthesize:clock_gating"),
            ("datapath", "synthesize:datapath"),
            ("map", "synthesize:map"),
            ("uniquify", "synthesize:uniquify"),
            ("remap", "synthesize:remap"),
            ("ties", "synthesize:ties"),
            ("drc_before", "timing.drc"),
            ("buffer", "synthesize:buffer"),
            ("drc_after", "timing.drc"),
            ("check", "synth.check"),
            ("clock_report", "synth.report_clock_gating"),
            ("verilog", "io.write_verilog"),
        ];
        assert_eq!(synth_steps(BufferOrder::Synthesis, false), pinned);
        // And their text, built here by hand: the step text of each, the knobs of the rule
        // checks, a blank line.
        let cons = crate::pulp::synth::Constraints::one(Path::new("/x/s.sdc"));
        let text = back_steps_with(
            &cons,
            &test_fp(),
            &tap(),
            None,
            None,
            TimerSteps {
                knobs: "",
                timing: &TIMING_STEPS,
            },
            None,
        )
        .unwrap();
        let mut want = String::new();
        for (path, command) in pinned {
            let params = if command == "io.write_verilog" {
                serde_json::json!({"out": "out/netlist.v", "hierarchy": "stored"})
            } else if command == "io.read_sdc" {
                cons.params()
            } else {
                serde_json::json!({})
            };
            want += &crate::corpus::step_text(path, command, &params).unwrap();
            if command == "timing.drc" {
                want += DRC_NO_WIRE_KNOBS;
            }
            want.push('\n');
        }
        assert!(text.starts_with(&want), "{text}");
    }

    fn placed_fp() -> FloorplanRecord {
        let mut fp = test_fp();
        fp.buffer_order = BufferOrder::Placed;
        fp
    }

    #[test]
    fn rebuffer_puts_the_steps_at_the_reference_slots() {
        for macros in [MacroFlow::None, MacroFlow::Mixed] {
            for v in [
                steps_timed(
                    true,
                    true,
                    macros,
                    true,
                    &TIMING_STEPS,
                    BufferOrder::Placed,
                    false,
                ),
                front_steps(
                    true,
                    macros,
                    true,
                    &TIMING_STEPS,
                    BufferOrder::Placed,
                    false,
                ),
            ] {
                let at = |n: &str| v.iter().position(|p| *p == n).unwrap_or(usize::MAX);
                assert_eq!(at("rebuffer_coarse"), at("trees_verilog") + 1, "{macros:?}");
                assert_eq!(at("global"), at("rebuffer_coarse") + 1, "{macros:?}");
                assert_eq!(at("rebuffer_final"), at("repair") + 1, "{macros:?}");
                assert_eq!(at("timing_gp"), at("gate_arrivals") + 1, "{macros:?}");
                assert_eq!(at("gate_arrivals"), at("rebuffer_final") + 1, "{macros:?}");
            }
        }
        // Without the timing step the final rebuffer still follows the repair.
        let v = steps_timed(
            false,
            false,
            MacroFlow::None,
            false,
            &[],
            BufferOrder::Placed,
            false,
        );
        let at = |n: &str| v.iter().position(|p| *p == n).unwrap();
        assert_eq!(at("rebuffer_final"), at("repair") + 1);
        assert_eq!(at("legalize"), at("rebuffer_final") + 1);
        for (step, command) in REBUFFER_STEPS {
            assert_eq!(stage_of(step), Some("placement"), "{step}");
            assert!(TIMED_STEPS.contains(&step), "{step}");
            assert!(all_step_commands().contains(&(step, command)), "{step}");
        }
        // The step text: the command, the timer knobs of the timed steps.
        let knobs =
            "knobs = { \"timing.wire\" = \"steiner\", \"timing.delay_calc\" = \"correlate\" }\n";
        let text = back_steps_timed(
            Path::new("/x/s.sdc"),
            &placed_fp(),
            &tap(),
            None,
            None,
            knobs,
            &TIMING_STEPS,
        )
        .unwrap();
        let t: toml::Value = toml::from_str(&text).unwrap();
        for n in ["rebuffer_coarse", "rebuffer_final"] {
            let s = t["step"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["path"].as_str() == Some(n))
                .unwrap_or_else(|| panic!("{n}: {text}"));
            assert_eq!(s["command"].as_str(), Some("optimize"));
            assert_eq!(s["params"]["phases"][0].as_str(), Some("rebuffer"));
            assert_eq!(s["knobs"]["timing.wire"].as_str(), Some("steiner"));
        }
    }

    #[test]
    fn the_steps_of_one_optimize_phase_keep_the_report_of_their_phase() {
        for step in [
            "timing_gp",
            "timing_legal",
            "timing_cts",
            "timing_hold",
            "trees",
            "unbuffer",
            "rebuffer_coarse",
            "rebuffer_final",
            "drc_coarse",
            "repair",
            "repair_legal",
            "repair_last",
        ] {
            assert_eq!(command_of_step(step), "optimize", "{step}");
        }
        assert_eq!(command_of_step("legalize"), "");
        let log = "{\n\"stage\": \"placed\", \"phases\": [{\"phase\": \"trees\", \"ran\": true, \"trees\": {\"buffers\": 4}}]\n}\n";
        let out = step_output_of(Status::Ok, log, command_of_step("trees")).unwrap();
        assert_eq!(out["buffers"], 4, "{out}");
    }

    #[test]
    fn rebuffer_sets_unbuffer_scope_all() {
        let scope = |fp: &FloorplanRecord| {
            let text = back_steps_timed(
                Path::new("/x/s.sdc"),
                fp,
                &tap(),
                None,
                None,
                "",
                &TIMING_STEPS,
            )
            .unwrap();
            let t: toml::Value = toml::from_str(&text).unwrap();
            let s = t["step"]
                .as_array()
                .unwrap()
                .iter()
                .find(|s| s["path"].as_str() == Some("unbuffer"))
                .unwrap_or_else(|| panic!("{text}"))
                .clone();
            s["params"]
                .get("unbuffer_scope")
                .and_then(|v| v.as_str().map(str::to_owned))
        };
        assert_eq!(scope(&placed_fp()).as_deref(), Some("all"));
    }

    #[test]
    fn the_placed_order_runs_unbuffer_trees_drc_the_netlist_and_the_rebuffer_between_the_pins_and_the_second_placement()
     {
        const NEW: [&str; 5] = [
            "unbuffer",
            "trees",
            "drc_coarse",
            "trees_verilog",
            "rebuffer_coarse",
        ];
        for macros in [
            MacroFlow::None,
            MacroFlow::Mixed,
            MacroFlow::Manual,
            MacroFlow::Auto,
        ] {
            for v in [
                steps_timed(
                    true,
                    true,
                    macros,
                    true,
                    &TIMING_STEPS,
                    BufferOrder::Placed,
                    false,
                ),
                steps_timed(
                    false,
                    false,
                    macros,
                    false,
                    &TIMING_STEPS,
                    BufferOrder::Placed,
                    false,
                ),
                front_steps(
                    true,
                    macros,
                    true,
                    &TIMING_STEPS,
                    BufferOrder::Placed,
                    false,
                ),
            ] {
                let at = |n: &str| v.iter().position(|s| *s == n).unwrap_or(usize::MAX);
                let pins = at("pins");
                assert_ne!(pins, usize::MAX, "{macros:?}: {v:?}");
                for (k, n) in NEW.iter().enumerate() {
                    assert_eq!(at(n), pins + 1 + k, "{macros:?} {n}: {v:?}");
                }
                assert_eq!(at("global"), pins + 6, "{macros:?}: {v:?}");
                assert_eq!(at("global_first") + 1, pins, "{macros:?}: {v:?}");
            }
            // The default order has none of them.
            for v in [
                steps_timed(
                    true,
                    true,
                    macros,
                    true,
                    &TIMING_STEPS,
                    BufferOrder::Synthesis,
                    false,
                ),
                front_steps(
                    true,
                    macros,
                    true,
                    &TIMING_STEPS,
                    BufferOrder::Synthesis,
                    false,
                ),
            ] {
                for n in NEW {
                    assert!(!v.contains(&n), "{macros:?} {n}");
                }
            }
        }
    }

    #[test]
    fn the_placed_order_synthesis_is_the_logical_mode() {
        use crate::pulp::synth::{Buffering, TREES_LOGICAL, back_steps_of};
        assert_eq!(
            synth_steps(BufferOrder::Placed, false),
            back_steps_of(Buffering::Logical)
        );
        assert_eq!(
            synth_steps(BufferOrder::Synthesis, false),
            back_steps_of(Buffering::Full)
        );
        let names: Vec<&str> = synth_steps(BufferOrder::Placed, false)
            .into_iter()
            .map(|(p, _)| p)
            .collect();
        assert!(names.contains(&TREES_LOGICAL), "{names:?}");
        for gone in ["buffer", "drc_before", "drc_after"] {
            assert!(!names.contains(&gone), "{gone}");
        }
        // The text: the stage `logical_trees` with the rule-check timer knobs.
        let cons = crate::pulp::synth::Constraints::one(Path::new("/x/s.sdc"));
        let text = back_steps_with(
            &cons,
            &placed_fp(),
            &tap(),
            None,
            None,
            TimerSteps {
                knobs: "",
                timing: &TIMING_STEPS,
            },
            None,
        )
        .unwrap();
        let t: toml::Value = toml::from_str(&text).unwrap();
        let s = t["step"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["path"].as_str() == Some(TREES_LOGICAL))
            .unwrap_or_else(|| panic!("{text}"));
        assert_eq!(s["command"].as_str(), Some("synthesize"));
        assert_eq!(s["params"]["from"].as_str(), Some("logical_trees"));
        assert_eq!(s["params"]["to"].as_str(), Some("logical_trees"));
        assert_eq!(s["params"]["buffering"].as_str(), Some("logical"));
        assert_eq!(s["knobs"]["timing.delay_calc"].as_str(), Some("correlate"));
        assert_eq!(s["knobs"]["timing.wire"].as_str(), Some("none"));
    }

    #[test]
    fn the_tree_and_drc_steps_take_their_params_and_step_knobs() {
        let knobs =
            "knobs = { \"timing.wire\" = \"steiner\", \"timing.delay_calc\" = \"correlate\" }\n";
        let text = back_steps_timed(
            Path::new("/x/s.sdc"),
            &placed_fp(),
            &tap(),
            None,
            None,
            knobs,
            &TIMING_STEPS,
        )
        .unwrap();
        let t: toml::Value = toml::from_str(&text).unwrap();
        let steps = t["step"].as_array().unwrap();
        let get = |n: &str| {
            steps
                .iter()
                .find(|s| s["path"].as_str() == Some(n))
                .unwrap_or_else(|| panic!("{n}: {text}"))
        };
        let unbuffer = get("unbuffer");
        assert_eq!(unbuffer["command"].as_str(), Some("optimize"));
        assert_eq!(unbuffer["params"]["phases"][0].as_str(), Some("unbuffer"));
        assert_eq!(unbuffer["params"]["unbuffer_scope"].as_str(), Some("all"));
        let trees = get("trees");
        assert_eq!(trees["command"].as_str(), Some("optimize"));
        assert_eq!(trees["params"]["phases"][0].as_str(), Some("trees"));
        assert_eq!(trees["params"]["trees_select"].as_str(), Some("stage"));
        assert_eq!(trees["knobs"]["timing.wire"].as_str(), Some("steiner"));
        assert_eq!(
            trees["knobs"]["timing.delay_calc"].as_str(),
            Some("correlate")
        );
        let drc = get("drc_coarse");
        assert_eq!(drc["command"].as_str(), Some("optimize"));
        assert_eq!(drc["params"]["phases"][0].as_str(), Some("design_rules"));
        assert_eq!(drc["params"]["legalize_changed"].as_bool(), Some(false));
        assert_eq!(drc["knobs"]["timing.wire"].as_str(), Some("steiner"));
        assert_eq!(
            drc["knobs"]["timing.delay_calc"].as_str(),
            Some("correlate")
        );
        let nl = get("trees_verilog");
        assert_eq!(nl["command"].as_str(), Some("io.write_verilog"));
        assert_eq!(nl["params"]["out"].as_str(), Some("out/trees.v"));
        // The later repairs keep their params: `repair` does not place the cells it changes.
        assert_eq!(
            get("repair")["params"]["legalize_changed"].as_bool(),
            Some(false)
        );
        // The default order has none of these steps, and its text is unchanged.
        let plain = back_steps_timed(
            Path::new("/x/s.sdc"),
            &test_fp(),
            &tap(),
            None,
            None,
            knobs,
            &TIMING_STEPS,
        )
        .unwrap();
        for n in ["unbuffer", "trees", "drc_coarse", "trees_verilog"] {
            assert!(!plain.contains(&format!("path = \"{n}\"")), "{n}");
        }
    }

    #[test]
    fn every_new_step_has_its_stage_and_metrics() {
        let metrics =
            std::fs::read_to_string(crate::workspace_root().join("bench/metrics.toml")).unwrap();
        let reg = crate::bench_metrics::Registry::load(&crate::workspace_root()).unwrap();
        for (step, command) in PLACED_TREE_STEPS {
            assert_eq!(stage_of(step), Some("placement"), "{step}");
            assert!(all_step_commands().contains(&(step, command)), "{step}");
            let key = format!("cost.{step}.wall_s");
            assert!(
                matches!(
                    reg.lookup(&key),
                    Some(crate::bench_metrics::Registered::Metric(_))
                ),
                "{key} is not a metric"
            );
        }
        assert!(TIMED_STEPS.contains(&"trees") && TIMED_STEPS.contains(&"drc_coarse"));
        assert!(!TIMED_STEPS.contains(&"unbuffer"));
        for key in [
            "trees.nets_selected",
            "trees.buffers",
            "trees.drc_before.fanout",
            "drc_coarse.start.slew",
            "drc_coarse.end.cap",
            "unbuffer.trees",
            "unbuffer.buffers",
        ] {
            assert!(metrics.contains(&format!("key = \"{key}\"")), "{key}");
        }
    }

    #[test]
    fn the_placed_order_is_not_refused_with_record() {
        let o = Options {
            variants: Vec::new(),
            max_cells: 1,
            max_size: "1".into(),
            cpu_limit_s: None,
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: false,
            record: true,
            kit: Kit::SKY130,
            threads: 1,
            compare: false,
            extra_sets: Vec::new(),
            stop_after: None,
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            front: FrontMode::Off,
            front_at: Vec::new(),
            arm: Arm::default(),
            margin: Margin::Meet,
            flow: Flow::Ours,
            keep_steps: Vec::new(),
            equiv: None,
            logs: None,
            period_ps: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: Vec::new(),
            buffer_order: BufferOrder::Placed,
            buffer_order_given: false,
            rtl_trace: None,
            summary: None,
        };
        // The placed order is the default of the PULP corpus on sky130: a record takes it.
        let e = run(Path::new("/nonexistent"), &o).unwrap_err();
        assert!(!e.to_string().contains("--buffer-order"), "{e}");
    }

    fn rtl_traces() -> Vec<crate::timing::RtlTrace> {
        crate::timing::RTL_PROGRAMS
            .iter()
            .zip([11_u64, 22])
            .map(|(p, begin)| crate::timing::RtlTrace {
                program: (*p).to_owned(),
                fst: PathBuf::from(format!("/t/{p}/trace.fst")),
                begin,
            })
            .collect()
    }

    fn rtl_flow(traced: bool) -> Vec<toml::Value> {
        let mut fp = placed_fp();
        if traced {
            fp.rtl_trace = rtl_traces();
        }
        let knobs = "knobs = { \"timing.wire\" = \"steiner\" }\n";
        let text = back_steps_timed(
            Path::new("/x/s.sdc"),
            &fp,
            &tap(),
            Some(&cts_data()),
            Some(&grid()),
            knobs,
            &TIMING_STEPS,
        )
        .unwrap();
        let t: toml::Value = toml::from_str(&text).unwrap();
        t["step"].as_array().unwrap().clone()
    }

    fn path_of(s: &toml::Value) -> &str {
        s["path"].as_str().unwrap()
    }

    #[test]
    fn the_rtl_trace_flag_adds_a_replay_and_a_report_per_program_after_the_power_step() {
        let plain = rtl_flow(false);
        let traced = rtl_flow(true);
        // The power step is the last of the plain flow and is the same in the traced flow: the
        // steps of the flow before the replays are untouched, so no replay annotation reaches it.
        assert_eq!(path_of(plain.last().unwrap()), "power");
        let at = plain.len() - 1;
        assert_eq!(&traced[..=at], &plain[..]);
        let tail: Vec<(&str, &str)> = traced[at + 1..]
            .iter()
            .map(|s| (path_of(s), s["command"].as_str().unwrap()))
            .collect();
        assert_eq!(tail, RTL_STEPS);
        let replay = &traced[at + 1];
        let p = replay["params"].as_table().unwrap();
        assert_eq!(p["waveform"].as_str(), Some("/t/loop_mem/trace.fst"));
        assert_eq!(p["scope"].as_str(), Some("ibex_tb/dut"));
        assert_eq!(p["clock"].as_str(), Some("clk_i"));
        assert_eq!(p["begin"].as_integer(), Some(11));
        assert_eq!(traced[at + 3]["params"]["begin"].as_integer(), Some(22));
        let report = &traced[at + 2];
        assert_eq!(report["params"]["per_instance"].as_bool(), Some(false));
        // The report sees the wires and clocks of the power step.
        assert_eq!(report["knobs"], plain[at]["knobs"]);
        // The replays after the clock tree branch off `timing_cts`; the others follow the step
        // before them.
        for s in &traced[at + 1..] {
            let want = path_of(s)
                .starts_with("replay_cts_")
                .then_some("timing_cts");
            assert_eq!(s.get("after").and_then(toml::Value::as_str), want, "{s}");
        }
        assert!(plain.iter().any(|s| path_of(s) == "timing_cts"));
    }

    #[test]
    fn a_replay_after_the_clock_tree_reads_the_run_of_timing_cts() {
        let mut all = steps(true, true);
        all.extend(RTL_STEPS.iter().map(|s| s.0));
        let argv = |name: &str| {
            let i = all.iter().position(|s| *s == name).unwrap();
            let a = step_argv(
                Path::new("siliconcraft"),
                Path::new("/f.toml"),
                &all,
                i,
                &[],
            );
            let k = a.iter().position(|x| x == "--input-run").unwrap();
            a[k + 1].clone()
        };
        assert_eq!(argv("replay_cts_loop_mem"), "run-timing_cts");
        assert_eq!(argv("replay_cts_muldiv"), "run-timing_cts");
        assert_eq!(argv("power_cts_loop_mem"), "run-replay_cts_loop_mem");
        assert_eq!(argv("replay_route_loop_mem"), "run-power");
        assert_eq!(argv("replay_route_muldiv"), "run-power_route_loop_mem");
    }

    #[test]
    fn the_rtl_trace_steps_have_a_stage_and_every_program_has_its_own() {
        for p in crate::timing::RTL_PROGRAMS {
            assert_eq!(RTL_STEPS.iter().filter(|(s, _)| s.ends_with(p)).count(), 4);
        }
        assert_eq!(stage_of("replay_route_muldiv"), Some("routing"));
        assert_eq!(stage_of("power_cts_loop_mem"), Some("cts"));
        // The vectorless step is before every replay.
        let all = steps(true, true);
        assert_eq!(all.last(), Some(&"power"));
    }

    #[test]
    fn a_failed_measurement_step_still_finishes_a_flow_with_rtl_trace_steps() {
        let all = [
            "place_check",
            "power",
            "replay_route_loop_mem",
            "power_route_loop_mem",
        ];
        assert!(run_finished(&all, Some("place_check"), true));
        assert!(run_finished(&all, Some("power"), true));
        assert!(run_finished(&all, Some("replay_route_loop_mem"), true));
        assert!(!run_finished(&all, Some("place_check"), false));
        assert!(!run_finished(&["a", "b", "power"], Some("a"), true));
        assert!(run_finished(&all, Some("power_route_loop_mem"), false));
    }

    fn replay_output(total: u64, unpaired: u64) -> serde_json::Value {
        let none = serde_json::json!({"count": 0, "first": []});
        serde_json::json!({
            "flops": {
                "total": total, "matched": total - unpaired,
                "ambiguous": none, "bit_absent": none, "array_unfit": none,
                "unreadable": none,
                "register_absent": {"count": unpaired, "first": ["u_a/q_reg[0]", "u_b/q_reg[1]"]},
            },
            "nets": {"simulated_share": 0.8125},
        })
    }

    #[test]
    fn a_flop_that_is_not_paired_fails_the_replay_step_with_its_count_and_names() {
        let ok = check_replay_pairing("replay_cts_muldiv", &replay_output(100, 0)).unwrap();
        assert_eq!(ok, "flops 100/100 paired, simulated share 0.812");
        let e = check_replay_pairing("replay_cts_muldiv", &replay_output(100, 3)).unwrap_err();
        assert_eq!(
            e,
            "replay_cts_muldiv: 3 of 100 flops of the netlist are not paired with the RTL trace, \
             first: u_a/q_reg[0], u_b/q_reg[1]"
        );
    }

    #[test]
    fn the_rtl_trace_summary_has_a_line_per_stage_program_group_and_part() {
        let part = |t: f64| serde_json::json!({"internal_nw": t, "switching_nw": 2.0 * t, "leakage_nw": 0.5, "total_nw": 3.5 * t});
        let mut g = part(1.0);
        g["group"] = "registers".into();
        let report = serde_json::json!({"scenarios": [{"groups": [g], "total": part(2.0)}]});
        let mut outputs = BTreeMap::new();
        outputs.insert("replay_cts_muldiv".to_owned(), replay_output(10, 0));
        outputs.insert("power_cts_muldiv".to_owned(), report);
        outputs.insert("power".to_owned(), serde_json::json!({}));
        assert_eq!(
            rtl_summary_lines(&outputs),
            [
                "rtl_trace cts muldiv: flops 10/10 paired, simulated share 0.812",
                "rtl_trace cts muldiv registers: internal 1.0 switching 2.0 leakage 0.5 total 3.5 nW",
                "rtl_trace cts muldiv total: internal 2.0 switching 4.0 leakage 0.5 total 7.0 nW",
            ]
        );
    }

    fn rtl_options(kit: Kit, variants: Vec<String>) -> Options {
        Options {
            variants,
            max_cells: 1,
            max_size: "1".into(),
            cpu_limit_s: None,
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: true,
            record: false,
            kit,
            threads: 1,
            compare: false,
            extra_sets: Vec::new(),
            stop_after: None,
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            front: FrontMode::Off,
            front_at: Vec::new(),
            arm: Arm::default(),
            margin: Margin::Meet,
            flow: Flow::Ours,
            keep_steps: Vec::new(),
            equiv: None,
            logs: None,
            period_ps: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: TIMING_STEPS.map(str::to_owned).to_vec(),
            buffer_order: BufferOrder::Synthesis,
            buffer_order_given: false,
            rtl_trace: Some(Vec::new()),
            summary: None,
        }
    }

    #[test]
    fn the_rtl_trace_flag_is_refused_for_another_variant() {
        let one = vec!["ibex.minimal".to_owned()];
        check_rtl_trace(&rtl_options(Kit::SKY130, one.clone())).unwrap();
        let e =
            check_rtl_trace(&rtl_options(Kit::SKY130, vec!["cva6.default".into()])).unwrap_err();
        assert!(e.to_string().contains("`ibex.minimal` only"), "{e}");
        let e = check_rtl_trace(&rtl_options(Kit::SKY130, Vec::new())).unwrap_err();
        assert!(e.to_string().contains("`ibex.minimal` only"), "{e}");
        let e = check_rtl_trace(&rtl_options(Kit::ASAP7, one.clone())).unwrap_err();
        assert!(e.to_string().contains("sky130 only"), "{e}");
        let mut o = rtl_options(Kit::SKY130, one.clone());
        o.record = true;
        let e = check_rtl_trace(&o).unwrap_err();
        assert!(e.to_string().contains("--record is refused"), "{e}");
        let mut o = rtl_options(Kit::SKY130, one.clone());
        o.timing_steps = vec!["timing_gp".into()];
        let e = check_rtl_trace(&o).unwrap_err();
        assert!(e.to_string().contains("timing_cts"), "{e}");
        for edit in [
            |o: &mut Options| o.flow = Flow::Orfs,
            |o: &mut Options| o.front = FrontMode::Front,
        ] {
            let mut o = rtl_options(Kit::SKY130, one.clone());
            edit(&mut o);
            let e = check_rtl_trace(&o).unwrap_err();
            assert!(e.to_string().contains("whole flow of ours"), "{e}");
        }
        // Without the flag nothing is refused.
        let mut o = rtl_options(Kit::ASAP7, Vec::new());
        o.rtl_trace = None;
        check_rtl_trace(&o).unwrap();
    }

    #[test]
    fn missing_traces_are_found_before_any_work_and_name_the_command() {
        let root = Path::new("/nonexistent/root");
        let mut o = rtl_options(Kit::SKY130, vec!["ibex.minimal".into()]);
        let e = load_rtl_traces(&mut o, root).unwrap_err();
        assert!(
            e.to_string()
                .contains("bench timing-correlate --design ibex.minimal --rtl-trace"),
            "{e}"
        );
        let mut off = rtl_options(Kit::SKY130, vec!["ibex.minimal".into()]);
        off.rtl_trace = None;
        load_rtl_traces(&mut off, root).unwrap();
        assert!(off.rtl_trace.is_none());
    }

    #[test]
    fn the_default_order_is_placed_for_our_flow_on_sky130() {
        use BufferOrder::{Placed, Synthesis};
        let r = |f, k, s| resolve_order(None, f, k, s);
        assert_eq!(r(Flow::Ours, Kit::SKY130, false), Placed);
        assert_eq!(r(Flow::Ours, Kit::ASAP7, false), Synthesis);
        assert_eq!(r(Flow::Orfs, Kit::SKY130, false), Synthesis);
        assert_eq!(r(Flow::Ours, Kit::SKY130, true), Synthesis);
        // A given order wins.
        let g = resolve_order(Some(Synthesis), Flow::Ours, Kit::SKY130, false);
        assert_eq!(g, Synthesis);
    }

    #[test]
    fn the_placed_order_is_refused_with_orfs_and_with_front_summary() {
        let mk = |flow, order| Options {
            variants: Vec::new(),
            max_cells: 1,
            max_size: "1".into(),
            cpu_limit_s: None,
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: true,
            record: false,
            kit: Kit::SKY130,
            threads: 1,
            compare: false,
            extra_sets: Vec::new(),
            stop_after: None,
            from: None,
            orfs_no_repair: false,
            from_dir: None,
            to: BTreeMap::new(),
            after_row: None,
            snapshots: None,
            resume: false,
            front: FrontMode::Off,
            front_at: Vec::new(),
            arm: Arm::default(),
            margin: Margin::Meet,
            flow,
            keep_steps: Vec::new(),
            equiv: None,
            logs: None,
            period_ps: None,
            macro_def: None,
            macro_placer: None,
            timing_steps: Vec::new(),
            buffer_order: order,
            buffer_order_given: false,
            rtl_trace: None,
            summary: None,
        };
        let placed = BufferOrder::Placed;
        let e = check_buffer_order(&mk(Flow::Orfs, placed), false).unwrap_err();
        assert!(e.to_string().contains("flow of ORFS"), "{e}");
        let e = check_buffer_order(&mk(Flow::Ours, placed), true).unwrap_err();
        assert!(e.to_string().contains("--front-summary"), "{e}");
        check_buffer_order(&mk(Flow::Ours, placed), false).unwrap();
        // The default order is never refused.
        for (f, fs) in [(Flow::Orfs, true), (Flow::Ours, false)] {
            check_buffer_order(&mk(f, BufferOrder::Synthesis), fs).unwrap();
        }
        // `run_flow` refuses before it dispatches.
        let e = run_flow(Path::new("/nonexistent"), &mk(Flow::Orfs, placed)).unwrap_err();
        assert!(e.to_string().contains("flow of ORFS"), "{e}");
    }

    #[test]
    fn the_buffer_order_of_the_floorplan_record_round_trips_and_defaults_to_synthesis() {
        let mut fp = test_fp();
        fp.buffer_order = BufferOrder::Placed;
        let text = serde_json::to_string(&fp).unwrap();
        assert!(text.contains("\"buffer_order\":\"placed\""), "{text}");
        let back: FloorplanRecord = serde_json::from_str(&text).unwrap();
        assert_eq!(back, fp);
        // The default order is left out, and a record without the field reads as synthesis.
        let plain = serde_json::to_string(&test_fp()).unwrap();
        assert!(!plain.contains("buffer_order"), "{plain}");
        let back: FloorplanRecord = serde_json::from_str(&plain).unwrap();
        assert_eq!(back.buffer_order, BufferOrder::Synthesis);
    }

    /// The lists of the steps of every flow shape, one line each, in the form of
    /// `scan-base-steps.txt`.
    fn step_lists(sets: &[String]) -> String {
        use crate::pulp::synth::{Buffering, steps_scan};
        let scan = crate::pulp::scan::on(sets);
        let mut out = String::new();
        for (n, m) in [
            ("off", Buffering::Off),
            ("full", Buffering::Full),
            ("logical", Buffering::Logical),
        ] {
            let _ = writeln!(out, "SYNTH {n}: {}", steps_scan(m, scan).join(" "));
        }
        for macros in [
            MacroFlow::None,
            MacroFlow::Mixed,
            MacroFlow::Manual,
            MacroFlow::Auto,
        ] {
            for (cts, route, grid) in [(true, true, true), (false, false, false)] {
                for order in [BufferOrder::Synthesis, BufferOrder::Placed] {
                    let v = steps_timed(cts, route, macros, grid, &TIMING_STEPS, order, scan);
                    let _ = writeln!(out, "PNR {macros:?} {cts} {order:?}: {}", v.join(" "));
                }
            }
            for order in [BufferOrder::Synthesis, BufferOrder::Placed] {
                let v = front_steps(true, macros, true, &TIMING_STEPS, order, scan);
                let _ = writeln!(out, "FRONT {macros:?} {order:?}: {}", v.join(" "));
            }
        }
        out
    }

    /// Without `corpus.scan` (absent, or false) every step list is the one of the commit before the
    /// scan variant (`scan-base-steps.txt`, captured from it), not the output of this code.
    #[test]
    fn scan_off_step_list_is_unchanged() {
        let base = include_str!("scan-base-steps.txt");
        assert_eq!(step_lists(&[]), base);
        assert_eq!(step_lists(&["corpus.scan=false".to_owned()]), base);
        assert_eq!(
            step_lists(&[
                "corpus.scan=true".to_owned(),
                "corpus.scan=false".to_owned()
            ]),
            base
        );
        // The text of the flow has none of the steps either, and the record file does not name
        // the knob.
        let text = back_steps_with(
            &crate::pulp::synth::Constraints::one(Path::new("/x/s.sdc")),
            &test_fp(),
            &tap(),
            Some(&cts_data()),
            None,
            TimerSteps {
                knobs: "",
                timing: &TIMING_STEPS,
            },
            None,
        )
        .unwrap();
        for (p, _) in crate::pulp::scan::all_steps() {
            assert!(!text.contains(&format!("path = \"{p}\"")), "{p}");
        }
        assert!(!serde_json::to_string(&test_fp()).unwrap().contains("scan"));
    }

    #[test]
    fn scan_on_inserts_the_dft_steps_in_order() {
        let on = ["corpus.scan=true".to_owned()];
        let at = |v: &[&str], n: &str| {
            v.iter()
                .position(|s| *s == n)
                .unwrap_or_else(|| panic!("no {n} in {v:?}"))
        };
        let v = steps_timed(
            true,
            true,
            MacroFlow::None,
            true,
            &TIMING_STEPS,
            BufferOrder::Synthesis,
            crate::pulp::scan::on(&on),
        );
        // The insertion follows the uniquification, the hand-off the netlist.
        let u = at(&v, "uniquify");
        for (k, n) in ["dft_check", "dft_insert", "dft_check_after"]
            .iter()
            .enumerate()
        {
            assert_eq!(at(&v, n), u + 1 + k, "{n}");
        }
        assert_eq!(at(&v, "remap"), u + 4);
        let w = at(&v, "verilog");
        assert_eq!(at(&v, "dft_check_netlist"), w + 1);
        assert_eq!(at(&v, "dft_stil"), w + 2);
        assert_eq!(at(&v, "dft_report"), w + 3);
        assert_eq!(at(&v, "flatten"), w + 4);
        // The reorder and its check follow the second pins, the repair follows them.
        let p = at(&v, "pins_again");
        assert_eq!(at(&v, "dft_reorder"), p + 1);
        assert_eq!(at(&v, "dft_check_placed"), p + 2);
        assert_eq!(at(&v, "repair"), p + 3);
        // The hand-off of the tester comes before the power report, the shift report ends the flow.
        let power = at(&v, "power");
        assert_eq!(
            v[power - 4..power].to_vec(),
            ["scan_check", "scan_def", "scan_stil", "scan_report"]
        );
        assert_eq!(
            v[power + 1..].to_vec(),
            ["shift_sdc", "shift_scenarios", "timing_shift"]
        );
        // The synthesis flow without buffering inserts after the stage `uniquify`.
        let off = crate::pulp::synth::steps_scan(crate::pulp::synth::Buffering::Off, true);
        assert_eq!(at(&off, "dft_check"), at(&off, "uniquify") + 1);
        // Every step of the text has its command, and the steps that name a file or a mode
        // have their parameters.
        let mut fp = test_fp();
        fp.scan = true;
        let text = back_steps_with(
            &crate::pulp::synth::Constraints::one(Path::new("/w/flow.sdc")),
            &fp,
            &tap(),
            Some(&cts_data()),
            None,
            TimerSteps {
                knobs: "",
                timing: &TIMING_STEPS,
            },
            None,
        )
        .unwrap();
        for (p, command) in crate::pulp::scan::all_steps() {
            // A stage of `synthesize` is the command `synthesize` with its window.
            let command = if command.starts_with(crate::corpus::STAGE_PREFIX) {
                "synthesize"
            } else {
                command
            };
            assert!(
                text.contains(&format!("path = \"{p}\"\ncommand = \"{command}\"")),
                "{p}"
            );
        }
        assert!(text.contains("out/scan.def"), "{text}");
        assert!(text.contains("files = [\"/w/shift.sdc\"]"), "{text}");
        assert!(text.contains("mode = \"shift\""), "{text}");
        assert!(text.contains("scenario = \"shift\""), "{text}");
        // The record file names the variant.
        assert!(
            serde_json::to_string(&fp)
                .unwrap()
                .contains("\"scan\":true")
        );
    }
}
