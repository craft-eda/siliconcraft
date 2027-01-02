//! `cargo xtask bench corpus`: the rtl-bench suite as a corpus.
//!
//! The package comes from nix (`SC_RTL_BENCH`, `nix/rtl-bench.nix`) in `nix develop .#synth`
//! and `.#ref`. `manifest` writes or checks `bench/corpus/rtl-bench.toml` from it; `pnr` takes the
//! variants through the flow and writes a result file under `bench/results/corpus/` with
//! `--record`, else `target/bench/`. Results are tracking only.

pub(crate) mod budget;
pub(crate) mod buffering;
pub(crate) mod cpu_limits;
pub(crate) mod die;
pub(crate) mod endpoints;
pub(crate) mod explain;
pub(crate) mod filelist;
pub(crate) mod front;
pub(crate) mod grade;
pub(crate) mod groups;
pub(crate) mod host;
pub(crate) mod identity;
pub(crate) mod identity_equiv;
pub(crate) mod kit;
pub(crate) mod kit_table;
pub(crate) mod kit_wire;
pub(crate) mod macros;
pub(crate) mod module_names;
pub(crate) mod nightly;
pub(crate) mod openroad;
pub(crate) mod optimize_record;
mod orfs_nightly;
pub(crate) mod phases;
pub(crate) mod pnr;
pub(crate) mod proc;
pub(crate) mod proctree;
mod profile;
pub(crate) mod rc_source;
pub(crate) mod results;
#[cfg(test)]
pub(crate) mod routed_reference;
pub(crate) mod rtl_bench;
pub(crate) mod rtl_job;
pub(crate) mod rtl_macros;
pub(crate) mod scan;
pub(crate) mod sdc_overlay;
pub(crate) mod select;
pub(crate) mod set;
pub(crate) mod signoff;
pub(crate) mod stage_record;
pub(crate) mod stale;
pub(crate) mod step_output;
pub(crate) mod summary;
pub(crate) mod synth;
#[cfg(test)]
pub(crate) mod testpkg;
pub(crate) mod timing;
pub(crate) mod utilisation;
pub(crate) mod wire_table;

use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::Subcommand;

/// The options of `bench corpus pnr` that make an arm of the search measurement.
#[derive(clap::Args)]
pub struct ArmArgs {
    /// With `--front-at`: also run each variant at the targets of these sets, one period per
    /// variant from its sky130 `period_ps`: `period` (the period itself) and `tight` (0.9
    /// times it, rounded up to whole ps). Alone it replaces the list of `--front-at`.
    #[arg(
        long,
        value_enum,
        value_delimiter = ',',
        value_name = "SET[,SET...]",
        conflicts_with_all = ["front", "min_search", "period_ps"]
    )]
    target_set: Vec<pnr::TargetSet>,
    /// The folder of the logs and run folders of the sweep (default: a folder named by the
    /// start time under `out/corpus/`); its `rows.jsonl` holds the rows of the sweep.
    #[arg(long, value_name = "DIR")]
    run_dir: Option<std::path::PathBuf>,
    /// The `sc` binary of the run, for every step, instead of the one the workspace builds.
    #[arg(long, value_name = "FILE")]
    sc: Option<std::path::PathBuf>,
}

/// The options of `bench corpus pnr` that are neither switches nor the arms.
#[derive(clap::Args)]
pub struct PnrMore {
    /// Skip variants whose cell count estimate is above this (`20k`, `5M`).
    #[arg(long, value_name = "CELLS", default_value = "5M")]
    max_size: String,
    /// One CPU time limit for a whole run of the flow (the sum over its steps and their
    /// processes), in seconds, instead of the stage budgets of
    /// `bench/corpus/pnr-budgets.toml`; for measurements, refused with `--record`. The wall
    /// time limit is 4 times the limit or budget.
    #[arg(long, value_name = "SECONDS")]
    cpu_limit: Option<u64>,
    /// The memory cap of one step, in GiB (the sum of the resident sets of the tree).
    /// Default: the memory of the host divided by `--jobs`. For `pnr` with `--jobs` above 1 it is the
    /// total for all running designs (the memory of the host less an eighth by default).
    #[arg(long, value_name = "GIB")]
    mem_cap: Option<u64>,
    /// A knob for the steps of the flow, `NAME=VALUE` (a TOML value), after the knobs of
    /// the harness. For experiments: the result is not recorded (`--record` is refused).
    #[arg(long = "set", value_name = "NAME=VALUE")]
    set: Vec<String>,
    /// The clock period in ps of every variant, instead of the one of the manifest (a
    /// measurement, for example the loose period of a first run). Refused with `--record`;
    /// each row records its period and says it came from here.
    #[arg(long, value_name = "PS")]
    period_ps: Option<u64>,
    /// A placed DEF (for example the placement of another flow) whose block
    /// components give the positions and orientations of the memory macros:
    /// `floorplan.place_macro` fixes them right after the floorplan, the halos follow, and
    /// the cells are placed around them without the mixed-size placement. For
    /// experiments: `--record` is refused.
    #[arg(long, value_name = "FILE")]
    macro_def: Option<std::path::PathBuf>,
    /// The macro placer instead of the one of `bench/corpus/macros.toml`:
    /// `floorplan.place_macros` with this `placer` places and fixes the memory macros right
    /// after the floorplan with the halo and channel of the kit, the halos follow, and the
    /// cells are placed around them; `mixed` selects the mixed-size global placement. For
    /// experiments: `--record` is refused, and so is `--macro-def` with it.
    #[arg(long, value_name = "NAME")]
    macro_placer: Option<String>,
    /// The timing repair steps to run, a comma separated subset of `timing_gp`,
    /// `timing_legal`, `timing_cts` and `timing_hold` (`optimize` with the phase `setup` after the first
    /// repair, after the repair of the legal placement, after the clock tree and the hold
    /// repair), `all` (the default: the four steps) or `none`. For experiments: a selection
    /// other than `all` is refused with `--record`.
    #[arg(long, value_name = "LIST", default_value = "all")]
    timing_steps: String,
    /// Where the buffer trees of the high-fanout nets are built: `synthesis` (the trial
    /// placement of the stage `buffer` in synthesis) or `placed` (synthesis ends with the logical
    /// trees; after the first placement and the pins the flow takes every removable buffer
    /// out, builds the trees of the nets that one stage of the largest buffer cannot carry,
    /// repairs the design rules once, writes `trees.v`, rebuffers every net for timing and
    /// places again; a second rebuffer follows the repair). The default is `placed` for our
    /// flow on sky130, else `synthesis`.
    #[arg(long, value_enum)]
    buffer_order: Option<pnr::BufferOrder>,
    /// After the result file, write a Markdown summary (counts per status, newly ok, no
    /// longer ok) against the previous run to this file.
    #[arg(long, value_name = "FILE")]
    summary: Option<PathBuf>,
    /// Judged runs at chosen targets: each variant once per period in ps (comma separated),
    /// to the measuring point, judged like `--front`, in the folder `front-at-<ps>`. Needs
    /// no minimum period. sky130 only. Refused with `--front`, `--min-search` and
    /// `--period-ps`; never part of a stored front. With `--front-summary` it runs no flow:
    /// it grades the points of these targets from the newest sweep (see `--control`).
    #[arg(
        long,
        value_delimiter = ',',
        value_name = "PS[,PS...]",
        conflicts_with_all = ["front", "min_search", "period_ps"]
    )]
    front_at: Vec<u64>,
    /// With `--front-at`: also keep the checkpoint folders `run-<step>` of these steps (comma
    /// separated, for example `uniquify,remap`) beside the one of the last step, so
    /// `bench timing-correlate --placed` reads the netlists the synthesis decisions saw.
    #[arg(
        long,
        value_delimiter = ',',
        value_name = "STEP[,STEP...]",
        requires = "front_at"
    )]
    keep_steps: Vec<String>,
    /// Stop after this step of the flow (a partial run for a measurement; the checkpoint of
    /// the step stays).
    #[arg(long, hide = true, value_name = "STEP")]
    stop_after: Option<String>,
    /// With `--front-summary` and `--front-at` (or `--change`): the grade to compare with,
    /// a stored grade file or a commit prefix of the stored grades (default: the newest
    /// stored grade of another commit). Prints the points the front gained (outward) and
    /// lost (inward) and the verdict.
    #[arg(long, value_name = "FILE|COMMIT", requires = "front_summary")]
    control: Option<String>,
    /// With `--front-summary`: use a stored grade (a file or a commit prefix) as the change
    /// instead of the newest `--front-at` sweep.
    #[arg(
        long,
        value_name = "FILE|COMMIT",
        requires = "front_summary",
        conflicts_with = "record"
    )]
    change: Option<String>,
    /// `equiv.time_s` of each check, in seconds: the guard against hangs, not a budget.
    /// Without it the check uses the default of the knob. Its CPU time counts against the
    /// budget of its stage too.
    #[arg(long, value_name = "SECONDS", requires = "equiv")]
    equiv_time: Option<u64>,
}

/// The actions of `bench corpus`.
#[derive(Subcommand)]
pub enum Action {
    /// Write the manifest (`bench/corpus/rtl-bench.toml` from `SC_RTL_BENCH`) from the package, or
    /// with `--check` fail if the file differs from what the package gives.
    Manifest {
        #[arg(long)]
        check: bool,
    },
    /// Prints the run folder of the place-and-route sweep of a commit (its commit time and the
    /// target, under the logs folder), the same for every attempt of the nightly on it.
    PnrDir {
        /// The commit.
        #[arg(long)]
        sha: String,
        #[arg(long, default_value = "sky130")]
        kit: kit::Kit,
    },
    /// Writes the result file of a place-and-route sweep that was stopped before its end (the
    /// machine was lost, the emergency stop) from the `sweep-head.json` and `rows.jsonl` of its
    /// run folder: the rows that exist, and the designs that have none in `missing`. Does nothing
    /// when the sweep has its result file already. The nightly fetches the two files from the
    /// bucket first (`bench rows fetch`).
    PnrAssemble {
        /// The run folder of the sweep.
        #[arg(long, value_name = "DIR")]
        run_dir: PathBuf,
        /// Write the result file to `bench/results/` (needs a clean tree and a HEAD reachable
        /// from `origin/main`), else to `target/bench/`.
        #[arg(long)]
        record: bool,
        /// Write the Markdown summary (the file `bot results-pr` takes) to this file.
        #[arg(long, value_name = "FILE")]
        summary: Option<PathBuf>,
    },
    /// Runs the stale ORFS targets of the nightly: for each target of `--targets` (the `orfs`
    /// output of `stale`, comma separated; empty runs nothing) `bench corpus pnr --flow orfs
    /// --record` on the variants of the table `[orfs.<kit>]` of `bench/corpus/nightly.toml`.
    /// A failed target does not stop the others and fails the command at the end. Needs
    /// `nix develop .#ref`.
    OrfsNightly {
        /// The targets to run, comma separated (`orfs-pnr-<kit>`, `orfs-front-<kit>`).
        #[arg(long, value_delimiter = ',', value_name = "TARGET[,TARGET...]")]
        targets: Vec<String>,
        /// Print the commands and run none.
        #[arg(long)]
        dry: bool,
    },
    /// Tells whether the newest result of the place-and-route sweep is out of date: no result,
    /// a dirty one, a commit that is not on `--main`, or a change to the inputs of the sweep
    /// since that commit. With `GITHUB_OUTPUT` set it appends `pnr` and `sha`.
    Stale {
        /// Treat every target as stale.
        #[arg(long)]
        force: bool,
        /// The branch or commit the results are compared with; its commit is the `sha` of the output.
        #[arg(long, value_name = "REF", default_value = "origin/main")]
        main: String,
    },
    /// Takes each `pnr` variant (an SDC and no memory macro) through the synthesis flow of
    /// `synth` (full buffering), then `floorplan.init` (utilisation 0.5, the corpus value),
    /// `place.global`, `place.legalize`, `place.detailed` and `place.check` (`require =
    /// "legal"`), and writes a result file (tracking only). The flow runs once, at
    /// `--threads N`; the row holds cells, HPWL, overflow, wall time, CPU time and peak memory,
    /// and the checkpoint of the last step, the post-synthesis Verilog and its SDC stay
    /// (`netlist.v` and `flow.sdc` in the variant folder of `out/corpus/<sweep>/`) for the
    /// user interface and `--flow orfs --from placement`. Needs `nix develop .#synth`.
    Pnr {
        /// A variant (`design.variant`); repeatable. All of the manifest when none is given.
        #[arg(long = "variant", value_name = "ID")]
        variants: Vec<String>,
        /// The variants of `bench/corpus/nightly.toml` (the full flow of the nightly) instead of
        /// `--variant`; the two do not combine.
        #[arg(long)]
        nightly: bool,
        /// The last stage of the run (`elaborate`, `synth`, `place`, `cts` or `route`: the stages
        /// of `bench/corpus/pnr-budgets.toml`): the flow ends with the last step of the stage and
        /// the row says so. With `--nightly` it replaces the stage of each variant in
        /// `bench/corpus/nightly.toml`. Default: the stage of the list for `--nightly`, else the
        /// whole flow; with `--flow orfs` the later of `cts` and `--from`.
        #[arg(long, value_name = "STAGE", conflicts_with_all = ["front", "min_search", "front_summary", "front_at"])]
        to: Option<String>,
        /// The first stage of the run, `--flow orfs` only: `synth` (default), `placement` (the
        /// netlist and constraint file of the run folder `--from-dir`), `cts` or `routing` (the
        /// databases of that folder, from `--to placement` or later of an earlier run). Needs
        /// `--from-dir` for any stage but `synth`.
        #[arg(long, value_name = "STAGE", conflicts_with_all = ["front", "min_search", "front_summary", "front_at"])]
        from: Option<String>,
        /// The run folder of an earlier run that `--from` starts from (read only, the variant
        /// folders below it); the new run writes to `--run-dir`.
        #[arg(long, value_name = "DIR", requires = "from")]
        from_dir: Option<std::path::PathBuf>,
        /// The ORFS flow also leaves the detailed placement without repair
        /// (`orfs-no-repair.def`), `--flow orfs` only.
        #[arg(long)]
        no_repair: bool,
        /// A shell command that runs in the repository after each finished design is written to
        /// `rows.jsonl` of the run folder (`SC_ROWS_DIR` names the folder); the nightly sends the
        /// rows out of the machine with it. A failing command is a note.
        #[arg(long, value_name = "COMMAND")]
        after_row: Option<String>,
        /// A shell command that runs beside the flow after each design ends (`SC_ROWS_DIR` is
        /// the run folder, `SC_ROWS_DESIGN` the design): the nightly copies the run folder of
        /// the design to the private bucket with it, so a lost machine leaves the logs of the
        /// designs it finished. A failing command is counted and shown at the end.
        #[arg(long, value_name = "COMMAND")]
        after_design: Option<String>,
        /// A shell command for the snapshots of a design that is running, so a machine that is
        /// lost goes on after the last long step of the design: the harness calls it as
        /// `COMMAND put DESIGN FOLDER` beside the flow after a step when enough wall time has
        /// passed since the last snapshot, `COMMAND get DESIGN FOLDER` before a design starts
        /// and `COMMAND drop DESIGN` after its row is stored (the nightly uses
        /// `bench snapshot`). A snapshot is used only for the same commit, target, thread count,
        /// tool, flow file and steps; any other case starts the design from its first step with a
        /// note. Failures are counted and shown at the end. Plain flow only.
        #[arg(long, value_name = "COMMAND", requires = "run_dir")]
        snapshots: Option<String>,
        /// The wall time of the steps of a design since its last snapshot after which the end of
        /// a step takes the next one (`--snapshots`), in s. Default: 900.
        #[arg(long, value_name = "S", requires = "snapshots")]
        snapshot_every: Option<f64>,
        /// Take the rows of `rows.jsonl` that an earlier run of the same commit wrote to
        /// `--run-dir` and run only the designs that have none.
        #[arg(long, requires = "run_dir")]
        resume: bool,
        /// How many variants run at the same time. Designs that run placement or later run alone
        /// and first; the others are admitted by their expected memory within `--mem-cap`.
        #[arg(long, value_name = "N", default_value_t = 1)]
        jobs: usize,
        /// Print the summary but write no result file.
        #[arg(long)]
        dry: bool,
        /// Write the result file to `bench/results/` (needs a clean tree and a HEAD reachable from
        /// `origin/main`). Without it the file goes to `target/bench/`.
        #[arg(long, conflicts_with = "dry")]
        record: bool,
        /// The technology kit, a kit of `bench/reference/synth.toml` (target `sc-pnr-<kit>`).
        #[arg(long, default_value = "sky130")]
        kit: kit::Kit,
        /// `run.threads` of the run of every variant. Default: the physical cores of the host. A `--set run.threads=N` is
        /// refused: use this option.
        #[arg(long, value_name = "N")]
        threads: Option<u32>,
        /// The flow measured: `ours` (target `sc-pnr-<kit>`) or `orfs`, ORFS from the RTL
        /// through its CTS stage (target `orfs-pnr-<kit>`).
        #[arg(long, value_enum, default_value_t = pnr::Flow::Ours)]
        flow: pnr::Flow,
        /// Run each variant once per front target of its periods (the relaxed period, two
        /// periods spaced toward the minimum period, the minimum period and 0.9 times it), each
        /// run to the measuring point and judged there (`front.*` in the outputs of the row).
        /// The variant needs its minimum period (`--min-search`). sky130 only.
        #[arg(long, conflicts_with_all = ["min_search", "front_summary", "period_ps", "front_at"])]
        front: bool,
        #[command(flatten)]
        arm: Box<ArmArgs>,
        /// The all-out point of `--front-at`: repair every timing step to a setup margin of 4.5
        /// percent of the period (`opt.repair_timing.setup_margin`, `pnr::ALL_OUT_PERMILLE`)
        /// while the period and the constraints stay the listed ones, so the flow trades area
        /// for slack at the reference period. Our flow only; the rows go to the target
        /// `sc-allout-sky130` and carry the margin.
        #[arg(long, requires = "front_at")]
        all_out: bool,
        /// Search the smallest period the flow meets: from the relaxed period step down by 0.9
        /// to the first miss, then bisect to 1 %. With `--record` the result goes to
        /// `bench/corpus/rtl-bench-periods.toml` (`sky130_min_ps`, or `orfs_min_ps` with
        /// `--flow orfs`); run `bench corpus manifest` and rebuild before `--front`.
        #[arg(long, conflicts_with_all = ["front_summary", "period_ps"])]
        min_search: bool,
        /// Print per design the points of both flows from their newest `--front` sweeps, the
        /// hypervolume ratio, the area at the ORFS period, the period at the ORFS area and the
        /// minimum periods of both flows; with `--record` store each front below
        /// `bench/results/corpus/front-<kit>/`. Runs no flow.
        #[arg(long)]
        front_summary: bool,
        /// With `--front-summary` and a control: for each target point of the change, the first
        /// step whose results differ between the control run and the change run, with that
        /// step's numbers for both (`metrics.parquet`, then the checkpoint digest). The steps
        /// are read from the run folders of both sweeps, so both ran with `--keep-steps` for
        /// the steps to compare; a step that is not kept is counted and skipped.
        #[arg(long, requires = "front_summary")]
        explain: bool,
        /// Check the post-synthesis netlist (`out/netlist.v` of the step `verilog`, before any
        /// placement) against its RTL with `equiv.netlist`, as the steps `equiv_record` and
        /// `equiv` after `verilog`, with the clock and resets of `bench/corpus/equiv.toml`
        /// (a variant without an entry fails at `setup`). The files `verdict.json`,
        /// `stats.json`, `report.txt` and `points.tsv` of each check stay in `equiv/` of its log
        /// folder, also when the check fails. The flow of ours only; not with the front modes.
        #[arg(long, conflicts_with_all = ["front", "front_at", "min_search", "front_summary"])]
        equiv: bool,
        #[command(flatten)]
        more: Box<PnrMore>,
    },
    /// The byte identity check and the cost record of the flows. Runs the front points of
    /// `ibex.minimal` (8000 ps), `cvfpu.fp32_fma` (20000 ps) and `serial_link.default`
    /// (3500 ps) of the flow of ours at 1 and `--threads` threads, and the help examples, and
    /// writes the digests of every step (checkpoint content without the tool version, events
    /// and metrics without the excluded fields, the Verilog). `--against` compares them with
    /// a stored record and fails on a difference (and on a digest that differs between the
    /// two thread counts); `--out` stores them; `--cost-out` stores the CPU time and the peak
    /// resident set of each run. Needs `nix develop .#ref`. Not part of CI.
    Identity {
        /// The thread count to compare with 1. Default: 8, the count of the stored base.
        #[arg(long, value_name = "N")]
        threads: Option<u32>,
        /// A point (`design.variant`) of the list; repeatable. Default: `ibex.minimal` only.
        #[arg(long = "variant", value_name = "ID")]
        variants: Vec<String>,
        /// Run all three points (for a merge batch) when no `--variant` is given.
        #[arg(long)]
        full: bool,
        /// Write the digests to this file.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Compare the digests with this file; fail on a difference.
        #[arg(long, value_name = "FILE")]
        against: Option<PathBuf>,
        /// Write the cost record (CPU time and peak resident set per run) to this file.
        #[arg(long, value_name = "FILE")]
        cost_out: Option<PathBuf>,
        /// Do not run `help-examples` (it must change nothing).
        #[arg(long)]
        skip_help_examples: bool,
        /// Check the equivalence check instead of the flow: runs the synthesis of each
        /// `--variant` (`ibex.minimal` by default, or `ibex.full`), then `equiv.netlist`,
        /// `equiv.frontend` and the negative control (the netlist with a swapped gate, which must
        /// be `different`), and digests every file they write. `--out` stores the digests (the
        /// files go to `FILE.files/`), `--against` compares them with a record of another build
        /// and names every file, and its first line or byte, that differs. `--threads` may be 1.
        #[arg(long)]
        equiv: bool,
        /// With `--equiv`: the record of another build. The checks of this build run on the
        /// netlist, the register record and the faulty netlist that build wrote (`FILE.files/`),
        /// and must write what it wrote for them.
        #[arg(long, value_name = "FILE", requires = "equiv")]
        cross: Option<PathBuf>,
        /// Keep the compared texts of every run (events and metrics, per step) in this folder,
        /// to read a difference; default a temporary folder.
        #[arg(long, value_name = "DIR")]
        details: Option<PathBuf>,
        /// Also run `ibex.full` (slow): its netlist, checkpoints, events and metrics are compared
        /// too. Not with `--equiv`, which takes `--variant ibex.full`.
        #[arg(long)]
        with_ibex_full: bool,
        /// With `--equiv`: let a tree with changes to tracked files be a side of `--against` or
        /// `--cross` (the record says `.dirty`, so the build cannot be found again).
        #[arg(long, requires = "equiv")]
        allow_dirty: bool,
        /// With `--equiv`: let `--against` or `--cross` be the same commit or the same binary
        /// (a check of the run to run and the thread count, not of two builds).
        #[arg(long, requires = "equiv")]
        allow_same_build: bool,
        /// With `--equiv`: a TOML file of `[[replace]]` rows (`old`, `new`, `reason`); the record
        /// of `--against` or `--cross` is compared again after each `old` is replaced by `new`,
        /// and the uses of each row are printed. Nothing is replaced without the file.
        #[arg(long, value_name = "FILE", requires = "equiv")]
        replace: Option<PathBuf>,
    },
    /// The thread-count check of `pnr`: runs each variant through the same flow at 1 thread and
    /// at `--threads N` and fails unless the cells, the HPWL, the SHA-256 of every step's
    /// checkpoint, the netlist bytes and the failed step (if any) are equal. Writes no result
    /// file. Run it on small variants, not on large ones. Needs `nix develop .#synth`.
    PnrDeterminism {
        /// A variant (`design.variant`); repeatable, at least one.
        #[arg(long = "variant", value_name = "ID", required = true)]
        variants: Vec<String>,
        /// The technology kit, a kit of `bench/reference/synth.toml`.
        #[arg(long, default_value = "sky130")]
        kit: kit::Kit,
        /// The thread count to compare with 1. Default: the physical cores of the host.
        #[arg(long, value_name = "N")]
        threads: Option<u32>,
        /// One CPU time limit for a whole run of the flow, in seconds, instead of the stage
        /// budgets, as for `pnr`.
        #[arg(long, value_name = "SECONDS")]
        cpu_limit: Option<u64>,
        /// The memory cap of one step, in GiB. Default: the memory of the host.
        #[arg(long, value_name = "GIB")]
        mem_cap: Option<u64>,
        /// A knob for the steps of the flow, `NAME=VALUE`, as for `pnr`.
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// The clock period in ps of every variant, as for `pnr`.
        #[arg(long, value_name = "PS")]
        period_ps: Option<u64>,
    },
    /// Checks with `OpenROAD` (`nix develop .#ref`) that the sign-off files of a variant
    /// (`netlist.v` and `design.def` in `--dir`, as a corpus run with `signoff` keeps
    /// them) link: every instance of `link_design` is a component of the DEF, placed at its
    /// location and orientation after `read_def`, and no component is left over. sky130 only.
    /// Writes the script, the log and the instance dump to `--dir`.
    SignoffLink {
        /// The folder with `netlist.v` and `design.def`.
        #[arg(long)]
        dir: PathBuf,
        /// The top module.
        #[arg(long)]
        top: String,
        /// A LEF file read after the cell LEF files, such as the view of a black box;
        /// repeatable.
        #[arg(long)]
        lef: Vec<PathBuf>,
    },
    /// Reports the worst setup slack of each endpoint group of a synthesised variant after
    /// sizing with no wires: the corpus flow up to the placed pins (step `pins`), then
    /// `optimize` with the phases `design_rules`, `rebuffer` and `setup` only (no
    /// restructuring, no timing remap, no area recovery) with `timing.wire = "none"`, then the
    /// slack of every endpoint, grouped by the hierarchy name of its register or port without
    /// the bit index. One worst slack shows the slowest cone only; the groups show a change in
    /// one cone while another one is slower. Prints the first `--top` groups and writes
    /// `groups.tsv` and `groups.json` to `<run-dir>/<variant>/groups/`. A measurement: nothing
    /// is recorded. Needs `nix develop .#synth`.
    Groups {
        /// A variant (`design.variant`); repeatable, at least one.
        #[arg(long = "variant", value_name = "ID", required = true)]
        variants: Vec<String>,
        /// The technology kit, a kit of `bench/reference/synth.toml`.
        #[arg(long, default_value = "sky130")]
        kit: kit::Kit,
        /// `run.threads` of every run. Default: the physical cores of the host.
        #[arg(long, value_name = "N")]
        threads: Option<u32>,
        /// A knob for the steps of the flow and the sizing run, `NAME=VALUE` (a TOML value).
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// The clock period in ps of every variant, instead of the one of the manifest;
        /// repeatable. With several periods each runs in the folder `p<ps>` of the run folder
        /// and the command also prints, for each group, the median over the runs of the period
        /// less its worst slack, with the range: a change is judged by that median, because
        /// the slack of a group moves from one period to the next.
        #[arg(long = "period-ps", value_name = "PS")]
        periods: Vec<u64>,
        /// The CPU time limit of the flow run of a variant, in seconds.
        #[arg(long, value_name = "SECONDS", default_value_t = 14000)]
        cpu_limit: u64,
        /// The number of groups printed, the worst first.
        #[arg(long, value_name = "N", default_value_t = 30)]
        top: usize,
        /// The folder of the run, empty or new: the flow folders and the group files go there.
        #[arg(long, value_name = "DIR")]
        run_dir: std::path::PathBuf,
        /// The `sc` binary of every run, instead of the one the workspace builds.
        #[arg(long, value_name = "FILE")]
        sc: Option<std::path::PathBuf>,
    },
    /// Profiles one variant with Tracy: the steps of `synth` up to `--to`, each with the `siliconcraft`
    /// built with the `tracy` feature (in `target/tracy`) and a `tracy-capture` of the
    /// 0.14.1 tools (`SC_TRACY_TOOLS`, `nix develop .#synth`). Writes `<step>.tracy`, the CSV
    /// exports and the logs to the folder it prints, and prints the top zones by total and by
    /// self time of each step with the CPU time and peak memory of the step. The ABC and slang
    /// workers are other processes: they are in the CPU time and memory, not in the zones.
    Profile {
        /// The variant (`design.variant`).
        #[arg(long = "variant", value_name = "ID")]
        variant: String,
        /// The last step to run: `load`, `read`, `elaborate`, `constraints`, `synthesize`,
        /// `drc_after`, `check`, `clock_report` or `verilog`.
        #[arg(long, value_name = "STEP", default_value = "synthesize")]
        to: String,
        /// The CPU time limit of the run, in seconds.
        #[arg(long, value_name = "SECONDS", default_value_t = 7200)]
        cpu_limit: u64,
        /// Also record every allocation (the Tracy memory profile, `siliconcraft` feature
        /// `tracy-alloc`). Costly; off by default.
        #[arg(long)]
        alloc: bool,
    },
    /// Runs a command as a measured process tree, for the steps of a sweep: writes the measurement as
    /// JSON. Runs in its own process because the child rusage covers every child it reaped. At
    /// the time or CPU limit the command gets SIGTERM and the tree is killed after a grace of
    /// 300 s; at the memory cap it is killed at once.
    #[command(hide = true)]
    Measure {
        /// Stop the tree after this many seconds of wall time.
        #[arg(long)]
        timeout: u64,
        #[arg(long)]
        cap_kib: u64,
        /// Stop the tree when its CPU time reaches this many seconds.
        #[arg(long)]
        cpu_limit: Option<u64>,
        #[arg(long)]
        log: PathBuf,
        #[arg(long)]
        out: PathBuf,
        /// The command and its arguments.
        #[arg(last = true, required = true)]
        argv: Vec<String>,
    },
}

/// The timing repair steps of `--timing-steps`: a comma separated subset of
/// [`pnr::TIMING_STEPS`], `all` (every step, the default) or `none`. A selection other than all
/// the steps is a measurement, refused with `--record`.
fn parse_timing_steps(list: &str, record: bool) -> Result<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    for s in list.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        if s == "none" {
            continue;
        }
        if s == "all" {
            out.extend(pnr::TIMING_STEPS.map(str::to_owned));
            continue;
        }
        anyhow::ensure!(
            pnr::TIMING_STEPS.contains(&s),
            "--timing-steps: `{s}` is not one of {}, `all` or `none`",
            pnr::TIMING_STEPS.join(", ")
        );
        out.push(s.to_owned());
    }
    out.sort_by_key(|s| pnr::TIMING_STEPS.iter().position(|t| t == s));
    out.dedup();
    anyhow::ensure!(
        !record || out.len() == pnr::TIMING_STEPS.len(),
        "--timing-steps other than `all` is a measurement: `--record` is refused"
    );
    Ok(out)
}

/// Runs an action.
#[allow(
    clippy::too_many_lines,
    reason = "one arm per action; the arms only pass their options on"
)]
pub fn run(root: &Path, action: &Action) -> Result<()> {
    if !matches!(action, Action::Manifest { .. }) {
        proctree::ensure_supported()?;
    }
    match action {
        Action::Manifest { check } => rtl_bench::run(root, &set::package()?, *check),
        Action::PnrDir { sha, kit } => pnr::print_run_dir(root, sha, *kit),
        Action::PnrAssemble {
            run_dir,
            record,
            summary,
        } => pnr::assemble(root, run_dir, *record, summary.as_deref()),
        Action::Pnr {
            variants,
            nightly,
            to,
            from,
            from_dir,
            no_repair,
            after_row,
            after_design,
            snapshots,
            snapshot_every,
            resume,
            jobs,
            dry,
            record,
            kit,
            threads,
            flow,
            front,
            arm,
            all_out,
            min_search,
            front_summary,
            explain,
            equiv,
            more,
        } => {
            let PnrMore {
                max_size,
                cpu_limit,
                mem_cap,
                set,
                period_ps,
                macro_def,
                macro_placer,
                timing_steps,
                buffer_order,
                summary,
                keep_steps,
                stop_after,
                control,
                change,
                front_at,
                equiv_time,
            } = &**more;
            let ArmArgs {
                target_set,
                run_dir,
                sc,
            } = &**arm;
            let (variant_ids, stages) =
                nightly::pnr_variants(root, variants, *nightly, to.as_deref())?;
            let options = pnr::Options {
                variants: variant_ids,
                to: stages,
                after_row: after_row.clone(),
                after_design: after_design.clone(),
                snapshots: snapshots
                    .as_deref()
                    .map(|c| pnr::snapshot_hook(c, *snapshot_every)),
                resume: *resume,
                max_cells: rtl_bench::parse_cells(max_size)?,
                max_size: max_size.clone(),
                cpu_limit_s: *cpu_limit,
                mem_cap_mib: mem_cap.map(|g| g * 1024),
                jobs: *jobs,
                dry: *dry,
                record: *record,
                kit: *kit,
                threads: threads.map_or_else(host::physical_cores, |t| t.max(1)),
                compare: false,
                extra_sets: set.clone(),
                stop_after: stop_after.clone(),
                from: from.clone(),
                from_dir: from_dir.as_ref().map(std::path::absolute).transpose()?,
                orfs_no_repair: *no_repair,
                front: if *front {
                    pnr::FrontMode::Front
                } else if *min_search {
                    pnr::FrontMode::MinSearch
                } else if !front_at.is_empty() || !target_set.is_empty() {
                    pnr::FrontMode::FrontAt
                } else {
                    pnr::FrontMode::Off
                },
                front_at: front_at.clone(),
                arm: pnr::Arm {
                    sc: sc.clone(),
                    targets: target_set.clone(),
                },
                margin: if *all_out {
                    pnr::Margin::AllOut
                } else {
                    pnr::Margin::Meet
                },
                flow: *flow,
                keep_steps: checked_keep_steps(keep_steps)?,
                logs: run_dir.as_ref().map(std::path::absolute).transpose()?,
                period_ps: *period_ps,
                macro_def: macro_def
                    .as_ref()
                    .map(|p| {
                        std::fs::canonicalize(p)
                            .map_err(|e| anyhow::anyhow!("--macro-def {}: {e}", p.display()))
                    })
                    .transpose()?,
                macro_placer: macro_placer.clone(),
                timing_steps: parse_timing_steps(timing_steps, *record)?,
                buffer_order: pnr::resolve_order(*buffer_order, *flow, *kit, *front_summary),
                buffer_order_given: buffer_order.is_some(),
                equiv: equiv.then_some(pnr::Equiv {
                    time_s: *equiv_time,
                }),
                summary: summary.clone(),
            };
            pnr::check_buffer_order(&options, *front_summary)?;
            pnr::check_equiv(&options)?;
            if *front_summary {
                pnr::front_summary(
                    root,
                    &options,
                    &pnr::GradeArgs {
                        control: control.clone(),
                        change: change.clone(),
                        explain: *explain,
                    },
                )
            } else {
                pnr::run_flow(root, &options).map(|_| ())
            }
        }
        Action::Identity {
            threads,
            variants,
            full,
            out,
            against,
            cost_out,
            skip_help_examples,
            equiv,
            cross,
            details,
            with_ibex_full,
            allow_dirty,
            allow_same_build,
            replace,
        } => identity::run(
            root,
            &identity::Args {
                threads: threads.unwrap_or(identity::BASE_THREADS),
                variants: variants.clone(),
                full: *full,
                out: out.clone(),
                against: against.clone(),
                cost_out: cost_out.clone(),
                help_examples: !*skip_help_examples,
                equiv: *equiv,
                cross: cross.clone(),
                details: details.clone(),
                with_ibex_full: *with_ibex_full,
                same_build: identity::SameBuild {
                    dirty: *allow_dirty,
                    same: *allow_same_build,
                },
                replace: replace.clone(),
            },
        ),
        Action::PnrDeterminism {
            variants,
            kit,
            threads,
            cpu_limit,
            mem_cap,
            set,
            period_ps,
        } => pnr::run(
            root,
            &pnr::Options {
                variants: variants.clone(),
                max_cells: u64::MAX,
                max_size: "no limit".to_owned(),
                cpu_limit_s: *cpu_limit,
                mem_cap_mib: mem_cap.map(|g| g * 1024),
                jobs: 1,
                dry: true,
                record: false,
                kit: *kit,
                threads: threads.map_or_else(host::physical_cores, |t| t.max(1)),
                compare: true,
                extra_sets: set.clone(),
                stop_after: None,
                from: None,
                orfs_no_repair: false,
                from_dir: None,
                to: std::collections::BTreeMap::new(),
                after_row: None,
                after_design: None,
                snapshots: None,
                resume: false,
                front: pnr::FrontMode::Off,
                front_at: Vec::new(),
                arm: crate::pulp::pnr::Arm::default(),
                margin: pnr::Margin::Meet,
                flow: pnr::Flow::Ours,
                keep_steps: Vec::new(),
                logs: None,
                period_ps: *period_ps,
                macro_def: None,
                macro_placer: None,
                timing_steps: pnr::TIMING_STEPS.map(str::to_owned).to_vec(),
                buffer_order: pnr::BufferOrder::Synthesis,
                buffer_order_given: false,
                equiv: None,
                summary: None,
            },
        )
        .map(|_| ()),
        Action::OrfsNightly { targets, dry } => orfs_nightly::run(root, targets, *dry),
        Action::Stale { force, main } => stale::run(root, main, *force),
        Action::SignoffLink { dir, top, lef } => signoff::run(dir, top, lef).map(|_| ()),
        Action::Groups {
            variants,
            kit,
            threads,
            set,
            periods,
            cpu_limit,
            top,
            run_dir,
            sc,
        } => {
            let run_dir = std::path::absolute(run_dir)?;
            let options = pnr::Options {
                variants: variants.clone(),
                to: std::collections::BTreeMap::new(),
                after_row: None,
                after_design: None,
                snapshots: None,
                resume: false,
                max_cells: rtl_bench::parse_cells("5M")?,
                max_size: "5M".to_owned(),
                cpu_limit_s: Some(*cpu_limit),
                mem_cap_mib: None,
                jobs: 1,
                dry: true,
                record: false,
                kit: *kit,
                threads: threads.map_or_else(host::physical_cores, |t| t.max(1)),
                compare: false,
                extra_sets: set.clone(),
                stop_after: Some(groups::LAST_STEP.to_owned()),
                from: None,
                from_dir: None,
                orfs_no_repair: false,
                front: pnr::FrontMode::Off,
                front_at: Vec::new(),
                arm: pnr::Arm {
                    sc: sc.clone(),
                    targets: Vec::new(),
                },
                margin: pnr::Margin::Meet,
                flow: pnr::Flow::Ours,
                keep_steps: Vec::new(),
                logs: Some(run_dir.clone()),
                period_ps: None,
                macro_def: None,
                macro_placer: None,
                timing_steps: Vec::new(),
                buffer_order: pnr::resolve_order(None, pnr::Flow::Ours, *kit, false),
                buffer_order_given: false,
                equiv: None,
                summary: None,
            };
            groups::run(
                root,
                &options,
                &groups::Args {
                    run_dir,
                    top: *top,
                    periods: periods.clone(),
                },
            )
        }
        Action::Profile {
            variant,
            to,
            cpu_limit,
            alloc,
        } => profile::run(root, variant, to, *cpu_limit, *alloc),
        Action::Measure {
            timeout,
            cap_kib,
            cpu_limit,
            log,
            out,
            argv,
        } => proctree::run(
            argv,
            log,
            out,
            proctree::Limits {
                timeout: std::time::Duration::from_secs(*timeout),
                cpu: cpu_limit.map(std::time::Duration::from_secs),
                cap_kib: *cap_kib,
                grace: proctree::STOP_GRACE,
            },
        ),
    }
}

/// The steps of `--keep-steps`: each must be a step of the `--front-at` flow, so a misspelt name
/// is an error and not a run that silently keeps nothing.
fn checked_keep_steps(steps: &[String]) -> Result<Vec<String>> {
    let known = pnr::front_steps(
        true,
        pnr::MacroFlow::None,
        false,
        &pnr::TIMING_STEPS,
        pnr::BufferOrder::Placed,
        false,
    );
    for s in steps {
        if !known.contains(&s.as_str()) {
            anyhow::bail!(
                "--keep-steps: {s} is not a step of the front flow; the steps are {}",
                known.join(", ")
            );
        }
    }
    Ok(steps.to_vec())
}

#[cfg(test)]
mod keep_steps_tests {
    use super::checked_keep_steps;

    #[test]
    fn synthesis_steps_pass_and_others_are_named() {
        let ok = ["synthesize".to_owned(), "check".to_owned()];
        assert_eq!(checked_keep_steps(&ok).unwrap(), ok.to_vec());
        let err = checked_keep_steps(&["remapp".to_owned()])
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("remapp") && err.contains("synthesize"),
            "{err}"
        );
    }
}
