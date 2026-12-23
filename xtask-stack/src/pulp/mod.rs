//! `cargo xtask bench corpus`: the PULP benchmark suite as a corpus.
//!
//! The package comes from nix (`SC_PULP_BENCH`, `nix/pulp-bench.nix`) in `nix develop .#synth`
//! and `.#ref`. `manifest` writes or checks `bench/corpus/pulp.toml` from it; `elaborate`
//! runs one elaboration target over the variants and writes a result file under
//! `bench/results/corpus/pulp/` with `--record`, else `target/bench/`. Results are tracking only.

pub(crate) mod budget;
pub(crate) mod elaborate;
pub(crate) use elaborate::{load_average, physical_cores};
pub(crate) mod arm_sets;
pub(crate) mod arms;
pub(crate) mod buffering;
pub(crate) mod cpu_limits;
pub(crate) mod die;
pub(crate) mod endpoints;
pub(crate) mod epfl;
pub(crate) mod epfl_best;
pub(crate) mod epfl_gap;
pub(crate) mod explain;
pub(crate) mod filelist;
pub(crate) mod front;
pub(crate) mod grade;
pub(crate) mod identity;
pub(crate) mod kit;
pub(crate) mod macros;
pub(crate) mod manifest;
pub(crate) mod nightly;
pub(crate) mod phases;
pub(crate) mod pnr;
pub(crate) mod proctree;
mod profile;
pub(crate) mod results;
#[cfg(test)]
pub(crate) mod routed_reference;
pub(crate) mod rtl_bench;
pub(crate) mod rtl_macros;
pub(crate) mod scan;
pub(crate) mod sdc_overlay;
pub(crate) mod set;
pub(crate) mod signoff;
pub(crate) mod slang_args;
mod spread;
pub(crate) mod stale;
pub(crate) mod step_output;
pub(crate) mod summary;
pub(crate) mod synth;
pub(crate) mod timing;
pub(crate) mod utilisation;
pub(crate) mod windows;

use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::{Subcommand, ValueEnum};

pub use elaborate::Tool;
pub use set::Corpus;

/// The options of `bench corpus pnr` that make an arm of the search measurement.
#[derive(clap::Args)]
pub struct ArmArgs {
    /// With `--front-at`: also run each variant at the targets of these sets, one period per
    /// variant from its `sky130_period_ps`: `period` (the period itself) and `tight` (0.9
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
    /// start time under `out/corpus/`); its `rows.jsonl` is an arm of `bench corpus
    /// pnr-arms`.
    #[arg(long, value_name = "DIR")]
    run_dir: Option<std::path::PathBuf>,
    /// The `sc` binary of the run, for every step, instead of the one the workspace builds.
    /// With `--search-from`, the binary of the arm.
    #[arg(long, value_name = "FILE")]
    sc: Option<std::path::PathBuf>,
    /// Freeze the search of the timing optimisation: run each point of `--front-at` up to the
    /// input of its first setup repair step, copy that step's run folder (the checkpoint) to
    /// `DIR/<variant>/front-at-<ps>/` and stop. Run it once per base build; no judge runs.
    /// A measurement: `--record` is refused.
    #[arg(long, value_name = "DIR")]
    freeze_search: Option<std::path::PathBuf>,
    /// Run each point of `--front-at` from the checkpoint that `--freeze-search` wrote in
    /// `DIR`, through the first setup repair step to the measuring point, and judge it. The
    /// arms differ in `--sc` or in `--set` only. A measurement: `--record` is refused.
    #[arg(long, value_name = "DIR", conflicts_with = "freeze_search")]
    search_from: Option<std::path::PathBuf>,
}

/// The actions of `bench corpus`.
#[derive(Subcommand)]
pub enum Action {
    /// Write the manifest of a corpus (`bench/corpus/pulp.toml` from `SC_PULP_BENCH`,
    /// `bench/corpus/rtl-bench.toml` from `SC_RTL_BENCH`, `bench/corpus/epfl.toml` from `SC_EPFL`) from its package, or with `--check`
    /// fail if the file differs from what the package gives.
    Manifest {
        #[arg(long)]
        check: bool,
        /// The corpus.
        #[arg(long, value_enum, default_value_t = Corpus::Pulp)]
        corpus: Corpus,
        /// Every corpus, one after the other (instead of `--corpus`).
        #[arg(long, conflicts_with = "corpus")]
        all_corpora: bool,
    },
    /// Elaborate the variants of the manifest and write a result file (tracking only). `siliconcraft`
    /// runs `read` and `elaborate` with the pinned slang worker (`nix develop
    /// .#synth`); `yosys` runs the package's own `make elaborate` with `SC_YOSYS` (`nix develop
    /// .#ref`) in a writable copy of the package under `out/corpus/`.
    Elaborate {
        /// The corpus.
        #[arg(long, value_enum, default_value_t = Corpus::Pulp)]
        corpus: Corpus,
        /// The tool that elaborates.
        #[arg(long, value_enum, default_value_t = Tool::Sc)]
        tool: Tool,
        /// A variant (`design.variant`); repeatable. All of the manifest when none is given.
        #[arg(long = "variant", value_name = "ID")]
        variants: Vec<String>,
        /// Skip variants whose cell count estimate is above this (`20k`, `5M`).
        #[arg(long, value_name = "CELLS", default_value = "5M")]
        max_size: String,
        /// The time limit of one variant, in seconds. A variant that reaches it is killed and
        /// recorded as `timeout`.
        #[arg(long, value_name = "SECONDS", default_value_t = 1800)]
        timeout: u64,
        /// The memory cap of one variant, in GiB: the sum of the resident sets of the process
        /// and its children, read every 100 ms. A variant above it is killed and recorded as
        /// `memory_cap`.
        #[arg(long, value_name = "GIB", default_value_t = 24)]
        mem_cap: u64,
        /// Print the summary but write no result file.
        #[arg(long)]
        dry: bool,
        /// Write the result file to `bench/results/` (needs a clean tree and a HEAD reachable from
        /// `origin/main`). Without it the file goes to `target/bench/`.
        #[arg(long, conflicts_with = "dry")]
        record: bool,
        /// After the result file, write a Markdown summary (counts per status, newly ok, no
        /// longer ok) against the newest recorded result of the target to this file.
        #[arg(long, value_name = "PATH", conflicts_with = "dry")]
        summary: Option<PathBuf>,
        /// With `--tool sc`: read the variants without the Slang options (every knob of them
        /// at its default). The rows then say `slang_args_applied = false`. It is the baseline
        /// that shows what the options change.
        #[arg(long)]
        no_slang_options: bool,
    },
    /// Take the variants through our synthesis flow with the sky130 HD library (`lib.load`,
    /// `read`, `elaborate`, `lower`, `dce`, `logic_opt`, `clock_gating`, `map`,
    /// `ties`, `synth.check`, `io.write_verilog`), one `siliconcraft run` per step, and
    /// write a result file (tracking only). Needs `nix develop .#synth`.
    Synth {
        /// The corpus. With `rtl-bench` the libraries and macro views come from its manifest as
        /// for `elaborate`, a variant reads the constraint files the package lists for it, the
        /// Tcl scripts first, with the Tcl variables of its kit (the row names the files), and
        /// one without files reads an empty constraint file (the row says so). The timing steps
        /// and `--equiv` do not apply.
        #[arg(long, value_enum, default_value_t = Corpus::Pulp)]
        corpus: Corpus,
        /// A variant (`design.variant`); repeatable. All of the manifest when none is given.
        #[arg(long = "variant", value_name = "ID")]
        variants: Vec<String>,
        /// Skip variants whose cell count estimate is above this (`20k`, `5M`).
        #[arg(long, value_name = "CELLS", default_value = "5M")]
        max_size: String,
        /// The CPU time limit of one variant (the sum over its steps and their processes), in
        /// seconds. The step that reaches it is killed and recorded as `timeout`. The wall
        /// time limit is 4 times this. Given, it applies to every selected variant. Without it a variant has the limit of its `[[cpu_limit]]`
        /// row of the overlay for the kit, else 2200 s,
        /// which is above the 1800 s of earlier sweeps because the buffer step of the larger
        /// variants costs about 1300 CPU s.
        #[arg(long, value_name = "SECONDS")]
        cpu_limit: Option<u64>,
        /// The memory cap of one step, in GiB (the sum of the resident sets of the tree).
        /// Default: the memory of the host divided by `--jobs`. The command refuses a value
        /// with `--jobs` times it above the memory of the host.
        #[arg(long, value_name = "GIB")]
        mem_cap: Option<u64>,
        /// How many variants run at the same time. The time limit counts wall time, so on a
        /// loaded host fewer jobs give fewer timeouts.
        #[arg(long, value_name = "N", default_value_t = 1)]
        jobs: usize,
        /// Print the summary but write no result file.
        #[arg(long)]
        dry: bool,
        /// Write the result file to `bench/results/` (needs a clean tree and a HEAD reachable from
        /// `origin/main`). Without it the file goes to `target/bench/`.
        #[arg(long, conflicts_with = "dry")]
        record: bool,
        /// After the result file, write a Markdown summary (counts per status, newly ok, no
        /// longer ok) against the newest recorded result of the target to this file.
        #[arg(long, value_name = "PATH", conflicts_with = "dry")]
        summary: Option<PathBuf>,
        /// Check each netlist against its RTL with `equiv.netlist` as a last step `equiv`,
        /// with the clock and resets of `bench/corpus/pulp-equiv.toml` (a variant without an
        /// entry fails at `setup`). The result goes to the target `sc-synth-equiv-sky130`, and
        /// the verdict, statistics and report of each check stay in its log folder.
        #[arg(long)]
        equiv: bool,
        /// `equiv.time_s` of each check, in seconds: the guard against hangs, not a budget.
        /// Without it the check uses the default of the knob. Its CPU time counts against
        /// `--cpu-limit` too.
        #[arg(long, value_name = "SECONDS")]
        equiv_time: Option<u64>,
        /// `equiv.engine` of each check: `induct`, `ric3`, `both` or `cones` (which makes no
        /// certificate). The default is `induct`, so rIC3 runs in no corpus sign-off path.
        #[arg(long, value_name = "ENGINE", default_value = "induct")]
        equiv_engine: String,
        /// The technology kit: `sky130` (`sky130_fd_sc_hd`, target `sc-synth-sky130`) or `asap7`
        /// (asap7sc7p5t RVT TT, `SC_ASAP7`, target `sc-synth-asap7`).
        #[arg(long, value_enum, default_value = "sky130")]
        kit: kit::Kit,
        /// What the flow does between the technology map and the check: `full` (default)
        /// runs the stage `buffer` with a design-rule count before and after, `logical` runs
        /// the stage `logical_trees` (the trees of the nets that one stage of the largest
        /// buffer cannot carry, no trial placement), `off` neither (the baseline of the cost of
        /// the buffering). The stage `uniquify` runs in every mode.
        #[arg(long, value_enum, default_value_t = synth::DEFAULT_BUFFERING)]
        buffering: synth::Buffering,
        /// `run.threads` of every `siliconcraft run` of the flow. Default: the physical cores of the host
        /// (the distinct core ids of `/sys/devices/system/cpu`; the logical count when the
        /// topology cannot be read). The sweep file records it. A `--set run.threads=N` is
        /// refused: use this option.
        #[arg(long, value_name = "N")]
        threads: Option<u32>,
        /// A knob for the steps of the flow, `NAME=VALUE` (a TOML value), after the knobs of
        /// the harness. For experiments: the result is not recorded (`--record` is refused).
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// The clock period in ps of every variant, instead of the one of the manifest (a
        /// measurement, for example the loose period of a first run). Refused with `--record`;
        /// each row records its period and says it came from here.
        #[arg(long, value_name = "PS")]
        period_ps: Option<u64>,
        /// Keep the sign-off files of each variant in `signoff/` of its folder: the trial
        /// placement the stage `buffer` ends on as DEF (`def_out`), the netlist and the constraint
        /// file the flow read. Needs `--buffering full`; refused with `--record`, because the file
        /// is written inside the measured buffer step.
        #[arg(long)]
        signoff: bool,
        /// Sample this many logic nodes of the Bit IR after the stage `logic_opt` (and of the
        /// netlist read back after the stage `map`, when the flow runs that far, see `--to`), and
        /// find the exact XAG optimum of every kept cut of 4 to 6 leaves: the distribution of
        /// the gap per design. A measurement: refused with `--record`.
        #[arg(long, value_name = "N", conflicts_with = "record")]
        windows: Option<usize>,
        /// The seed of the draw of `--windows`.
        #[arg(long, value_name = "SEED", default_value_t = 1, requires = "windows")]
        window_seed: u64,
        /// The conflict budget of one SAT call of `--windows` (one gate count of one window
        /// class); a call that uses it leaves the class open.
        #[arg(long, value_name = "N", default_value_t = 20000, requires = "windows")]
        window_conflicts: u64,
        /// EPFL corpus only, a research table: per circuit, the AIG before and after
        /// the stage `logic_opt`, each command of its scripts, and published ABC scripts run on its
        /// input, each with the LUT-6 count of our cover or of ABC's mapper
        /// (`pulp/epfl_gap.rs`). Printed after each circuit; nothing is recorded.
        #[arg(long)]
        abc_scripts: bool,
        /// EPFL corpus only, a research table: per circuit, the best published LUT-6 netlist
        /// (`SC_EPFL_BEST`, `best_results/size`) read by `sc-blif`, checked against the
        /// circuit, its structure (LUTs, levels, cone sizes, sharing) next to our LUT-6 size
        /// cover, and our flow run on that netlist, with and without the stage `logic_opt`
        /// (`pulp/epfl_best.rs`). Printed after each circuit; nothing is recorded.
        #[arg(long)]
        best: bool,
    },
    /// Prints, per design, the spread of the figures of runs that differ in one setting (for
    /// example `--set run.seed=1..4`): the wirelength after each placement step, the setup
    /// slack of our timer after legalisation, detailed placement and `repair_legal`, and the
    /// judged slack, power and area, each as the smallest and largest value, their difference
    /// (also in percent of the mean) and the sample standard deviation. The runs are folders
    /// with a `rows.jsonl`, such files, or recorded result files.
    Spread {
        /// The runs, one folder or file each.
        #[arg(value_name = "RUN", required = true)]
        runs: Vec<PathBuf>,
    },
    /// Names the targets whose newest result is out of date: no result, a dirty one, a commit
    /// that is not on `--main`, or a change to the inputs of the sweeps since that commit.
    /// Prints one line per target. With `GITHUB_OUTPUT` set it appends `run`, `elaborate`,
    /// `synth`, `pnr` and `sha`.
    Stale {
        /// Treat every target as stale.
        #[arg(long)]
        force: bool,
        /// The branch the results are compared with.
        #[arg(long, value_name = "REF", default_value = "origin/main")]
        main: String,
    },
    /// Takes each `pnr` variant (an SDC and no memory macro) through the synthesis flow of
    /// `synth` (full buffering), then `floorplan.init` (utilisation 0.5, the corpus value),
    /// `place.global`, `place.legalize`, `place.detailed` and `place.check` (`require =
    /// "legal"`), and writes a result file (tracking only). The flow runs once, at
    /// `--threads N`; the row holds cells, HPWL, overflow, wall time, CPU time and peak memory,
    /// and the checkpoint of the last step, the post-synthesis Verilog and its SDC stay
    /// (`netlist.v` and `flow.sdc` in the variant folder of `out/corpus/pulp/<sweep>/`) for the
    /// user interface and `bench ref-pnr --variant`. Needs `nix develop .#synth`.
    Pnr {
        /// The corpus. With `rtl-bench` a variant that has a row in
        /// `bench/corpus/rtl-bench-floorplan.toml` is taken through the synthesis steps and then
        /// through the floorplan of a chip (the pad ring from the rule file of the row, the
        /// macros, the power grid with the core ring, the I/O and grid checks and the DEF); the
        /// flow ends there. `--kit sky130` only.
        #[arg(long, value_enum, default_value_t = Corpus::Pulp)]
        corpus: Corpus,
        /// A variant (`design.variant`); repeatable. All of the manifest when none is given.
        #[arg(long = "variant", value_name = "ID")]
        variants: Vec<String>,
        /// The variants of `bench/corpus/nightly.toml` (the full flow of the nightly) instead of
        /// `--variant`; the two do not combine.
        #[arg(long)]
        nightly: bool,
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
        /// Default: the memory of the host divided by `--jobs`.
        #[arg(long, value_name = "GIB")]
        mem_cap: Option<u64>,
        /// How many variants run at the same time.
        #[arg(long, value_name = "N", default_value_t = 1)]
        jobs: usize,
        /// Print the summary but write no result file.
        #[arg(long)]
        dry: bool,
        /// Write the result file to `bench/results/` (needs a clean tree and a HEAD reachable from
        /// `origin/main`). Without it the file goes to `target/bench/`.
        #[arg(long, conflicts_with = "dry")]
        record: bool,
        /// The technology kit: `sky130` (target `sc-pnr-sky130`) or `asap7` (target
        /// `sc-pnr-asap7`).
        #[arg(long, value_enum, default_value = "sky130")]
        kit: kit::Kit,
        /// `run.threads` of the run of every variant. Default: the physical cores of the host. A `--set run.threads=N` is
        /// refused: use this option.
        #[arg(long, value_name = "N")]
        threads: Option<u32>,
        /// A knob for the steps of the flow, `NAME=VALUE` (a TOML value), after the knobs of
        /// the harness. For experiments: the result is not recorded (`--record` is refused).
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// The clock period in ps of every variant, instead of the one of the manifest (a
        /// measurement, for example the loose period of a first run). Refused with `--record`;
        /// each row records its period and says it came from here.
        #[arg(long, value_name = "PS")]
        period_ps: Option<u64>,
        /// A placed DEF (for example the macro placement of `bench ref-pnr`) whose block
        /// components give the positions and orientations of the memory macros:
        /// `floorplan.place_macro` fixes them right after the floorplan, the halos follow, and
        /// the cells are placed around them without the mixed-size placement. For
        /// experiments: `--record` is refused.
        #[arg(long, value_name = "FILE")]
        macro_def: Option<std::path::PathBuf>,
        /// The macro placer instead of the one of `bench/corpus/pulp-macros.toml`:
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
        /// flow on the PULP corpus on sky130, else `synthesis`.
        #[arg(long, value_enum)]
        buffer_order: Option<pnr::BufferOrder>,
        /// After the result file, write a Markdown summary (counts per status, newly ok, no
        /// longer ok) against the previous run to this file.
        #[arg(long, value_name = "FILE")]
        summary: Option<PathBuf>,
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
        #[command(flatten)]
        arm: Box<ArmArgs>,
        /// The all-out point of `--front-at`: repair every timing step to a setup margin of 4.5
        /// percent of the period (`opt.repair_timing.setup_margin`, `pnr::ALL_OUT_PERMILLE`)
        /// while the period and the constraints stay the listed ones, so the flow trades area
        /// for slack at the reference period. Our flow only; the rows go to the target
        /// `sc-allout-sky130` and carry the margin.
        #[arg(long, requires = "front_at")]
        all_out: bool,
        /// With `--front-at`: also keep the checkpoint folders `run-<step>` of these steps (comma
        /// separated, for example `uniquify,remap`) beside the one of the last step, so
        /// `bench timing-correlate --predict` reads the netlists the synthesis decisions saw.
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
        /// Search the smallest period the flow meets: from the relaxed period step down by 0.9
        /// to the first miss, then bisect to 1 %. With `--record` the result goes to
        /// `bench/corpus/pulp-periods.toml` (`sky130_min_ps`, or `orfs_min_ps` with
        /// `--flow orfs`); run `bench corpus manifest` and rebuild before `--front`.
        #[arg(long, conflicts_with_all = ["front_summary", "period_ps"])]
        min_search: bool,
        /// Print per design the points of both flows from their newest `--front` sweeps, the
        /// hypervolume ratio, the area at the ORFS period, the period at the ORFS area and the
        /// minimum periods of both flows; with `--record` store each front below
        /// `bench/results/corpus/pulp/front-<kit>/`. Runs no flow.
        #[arg(long)]
        front_summary: bool,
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
        /// With `--front-summary` and a control: for each target point of the change, the first
        /// step whose results differ between the control run and the change run, with that
        /// step's numbers for both (`metrics.parquet`, then the checkpoint digest). The steps
        /// are read from the run folders of both sweeps, so both ran with `--keep-steps` for
        /// the steps to compare; a step that is not kept is counted and skipped.
        #[arg(long, requires = "front_summary")]
        explain: bool,
        /// Replay the RTL trace of `ibex.minimal` (sky130 only) on our netlist, in the same run:
        /// at the end of the flow, per program (`loop_mem`, `muldiv`), a `power.replay` and a
        /// `power.report` on the routed design (`replay_route_<program>`, `power_route_<program>`,
        /// after the vectorless `power` step, which stays as it is) and on the design after the
        /// clock tree (`replay_cts_<program>`, `power_cts_<program>`, from the checkpoint of
        /// `timing_cts`). A flop of our netlist that the trace does not pair fails its replay
        /// step; the summary has the power per stage, program, group and part. A failed step
        /// ends the run and keeps the results before it; the kept checkpoints are that of the
        /// last step and `power`. A measurement: `--record` is refused. Needs the traces of
        /// `bench timing-correlate --design ibex.minimal --rtl-trace`.
        #[arg(long, conflicts_with = "front_summary")]
        rtl_trace: bool,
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
        /// Keep the compared texts of every run (events and metrics, per step) in this folder,
        /// to read a difference; default a temporary folder.
        #[arg(long, value_name = "DIR")]
        details: Option<PathBuf>,
    },
    /// Compares two arms of a measurement of the timing optimisation: the run folders (`--run-dir`
    /// of `bench corpus pnr --front-at`, usually `--search-from` runs of two binaries or `--set`
    /// lists) of a base and a candidate, and optionally of a null arm (the base again). Prints
    /// per design and target the judged worst slack (clipped at 0, as a share of the period),
    /// TNS, violators, power, area, slew, capacitance and fanout violations, CPU and wall
    /// time, the band of each design from the null arm (floors 2 ps and 0.2 %) and the verdict.
    /// The exit status is non-zero when the candidate is rejected.
    PnrArms {
        /// The run folder of the base arm.
        #[arg(long, value_name = "DIR")]
        base: std::path::PathBuf,
        /// The run folder of the candidate arm.
        #[arg(long, value_name = "DIR")]
        candidate: std::path::PathBuf,
        /// The run folder of the null arm, which sets the bands.
        #[arg(long, value_name = "DIR")]
        null: Option<std::path::PathBuf>,
    },
    /// The thread-count check of `pnr`: runs each variant through the same flow at 1 thread and
    /// at `--threads N` and fails unless the cells, the HPWL, the SHA-256 of every step's
    /// checkpoint, the netlist bytes and the failed step (if any) are equal. Writes no result
    /// file. Run it on small variants, not on large ones. Needs `nix develop .#synth`.
    PnrDeterminism {
        /// A variant (`design.variant`); repeatable, at least one.
        #[arg(long = "variant", value_name = "ID", required = true)]
        variants: Vec<String>,
        /// The technology kit: `sky130` or `asap7`.
        #[arg(long, value_enum, default_value = "sky130")]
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
    /// (`netlist.v` and `design.def` in `--dir`, as `synth --signoff` keeps them) link: every
    /// instance of `link_design` is a component of the DEF, placed at its location and
    /// orientation after `read_def`, and no component is left over. sky130 only. Writes the
    /// script, the log and the instance dump to `--dir`.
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
        /// The last step to run: `load`, `read`, `elaborate`, `lower`, `sweep`, `opt`, `constraints`,
        /// `map`, `ties`, `uniquify`, `drc_before`, `buffer`, `drc_after`, `check` or `verilog`.
        #[arg(long, value_name = "STEP", default_value = "opt")]
        to: String,
        /// The CPU time limit of the run, in seconds.
        #[arg(long, value_name = "SECONDS", default_value_t = 7200)]
        cpu_limit: u64,
        /// Also record every allocation (the Tracy memory profile, `sc-cli` feature
        /// `tracy-alloc`). Costly; off by default.
        #[arg(long)]
        alloc: bool,
    },
    /// Runs a command as a measured process tree, for `elaborate`: writes the measurement as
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
    /// One variant through our frontend, for `elaborate`: writes its outcome as JSON.
    #[command(hide = true)]
    ElaborateOne {
        #[arg(long, value_enum, default_value_t = Corpus::Pulp)]
        corpus: Corpus,
        #[arg(long)]
        variant: String,
        #[arg(long)]
        out: PathBuf,
        /// Read the variant without the Slang options.
        #[arg(long)]
        no_slang_options: bool,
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

/// The package directory.
pub(crate) fn package() -> Result<PathBuf> {
    Corpus::Pulp.package()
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
        Action::Manifest {
            check,
            corpus,
            all_corpora,
        } => {
            let all = [*corpus];
            for c in if *all_corpora {
                &Corpus::ALL[..]
            } else {
                &all[..]
            } {
                match c {
                    Corpus::Pulp => manifest::run(root, &c.package()?, *check)?,
                    Corpus::RtlBench => rtl_bench::run(root, &c.package()?, *check)?,
                    Corpus::Epfl => epfl::run(root, &c.package()?, *check)?,
                }
            }
            Ok(())
        }
        Action::Elaborate {
            corpus,
            tool,
            variants,
            max_size,
            timeout,
            mem_cap,
            dry,
            record,
            summary,
            no_slang_options,
        } => elaborate::run(
            root,
            &elaborate::Options {
                corpus: *corpus,
                tool: *tool,
                variants: variants.clone(),
                max_cells: manifest::parse_cells(max_size)?,
                max_size: max_size.clone(),
                timeout_s: *timeout,
                mem_cap_mib: mem_cap * 1024,
                dry: *dry,
                record: *record,
                summary: summary.clone(),
                with_slang_args: !*no_slang_options,
            },
        ),
        Action::Synth {
            corpus,
            variants,
            max_size,
            cpu_limit,
            mem_cap,
            jobs,
            dry,
            record,
            summary,
            equiv,
            equiv_time,
            equiv_engine,
            kit,
            buffering,
            threads,
            set,
            period_ps,
            signoff,
            windows,
            window_seed,
            window_conflicts,
            abc_scripts,
            best,
        } => synth::run(
            root,
            &synth::Options {
                corpus: *corpus,
                variants: variants.clone(),
                max_cells: manifest::parse_cells(max_size)?,
                max_size: max_size.clone(),
                cpu_limit_s: *cpu_limit,
                mem_cap_mib: mem_cap.map(|g| g * 1024),
                jobs: *jobs,
                dry: *dry,
                record: *record,
                summary: summary.clone(),
                to: None,
                profile: None,
                equiv: if *equiv {
                    Some(synth::EquivRun {
                        time_s: *equiv_time,
                        engine: equiv_engine.clone(),
                        table: synth::equiv_table(&std::fs::read_to_string(
                            root.join(synth::EQUIV_TABLE),
                        )?)?,
                    })
                } else {
                    None
                },
                kit: *kit,
                buffering: *buffering,
                threads: threads.map_or_else(elaborate::physical_cores, |t| t.max(1)),
                extra_sets: set.clone(),
                period_ps: *period_ps,
                signoff: *signoff,
                keep_netlist: false,
                windows: windows.map(|count| windows::WindowsRun {
                    count,
                    seed: *window_seed,
                    conflicts: *window_conflicts,
                }),
                abc_scripts: *abc_scripts,
                best: *best,
            },
        )
        .map(|_| ()),
        Action::Pnr {
            corpus,
            variants,
            nightly,
            max_size,
            cpu_limit,
            mem_cap,
            jobs,
            dry,
            record,
            kit,
            threads,
            set,
            period_ps,
            macro_def,
            macro_placer,
            summary,
            timing_steps,
            buffer_order,
            flow,
            front,
            front_at,
            arm,
            all_out,
            keep_steps,
            stop_after,
            min_search,
            front_summary,
            control,
            change,
            explain,
            rtl_trace,
        } => {
            let ArmArgs {
                target_set,
                run_dir,
                sc,
                freeze_search,
                search_from,
            } = &**arm;
            let mut options = pnr::Options {
                corpus: *corpus,
                variants: nightly::pnr_variants(root, variants, *nightly)?,
                max_cells: manifest::parse_cells(max_size)?,
                max_size: max_size.clone(),
                cpu_limit_s: *cpu_limit,
                mem_cap_mib: mem_cap.map(|g| g * 1024),
                jobs: *jobs,
                dry: *dry,
                record: *record,
                kit: *kit,
                threads: threads.map_or_else(elaborate::physical_cores, |t| t.max(1)),
                compare: false,
                extra_sets: set.clone(),
                stop_after: stop_after.clone(),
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
                    freeze: freeze_search
                        .as_ref()
                        .map(std::path::absolute)
                        .transpose()?,
                    from: search_from.as_ref().map(std::path::absolute).transpose()?,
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
                buffer_order: pnr::resolve_order(
                    *buffer_order,
                    *corpus,
                    *flow,
                    *kit,
                    *front_summary,
                ),
                rtl_trace: rtl_trace.then(Vec::new),
                summary: summary.clone(),
            };
            pnr::check_buffer_order(&options, *front_summary)?;
            pnr::check_rtl_trace(&options)?;
            pnr::load_rtl_traces(&mut options, root)?;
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
            details,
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
                details: details.clone(),
            },
        ),
        Action::PnrArms {
            base,
            candidate,
            null,
        } => {
            if arms::run(base, candidate, null.as_deref())? {
                Ok(())
            } else {
                anyhow::bail!("the candidate is rejected")
            }
        }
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
                corpus: Corpus::Pulp,
                variants: variants.clone(),
                max_cells: u64::MAX,
                max_size: "no limit".to_owned(),
                cpu_limit_s: *cpu_limit,
                mem_cap_mib: mem_cap.map(|g| g * 1024),
                jobs: 1,
                dry: true,
                record: false,
                kit: *kit,
                threads: threads.map_or_else(elaborate::physical_cores, |t| t.max(1)),
                compare: true,
                extra_sets: set.clone(),
                stop_after: None,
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
                rtl_trace: None,
                summary: None,
            },
        )
        .map(|_| ()),
        Action::Stale { force, main } => stale::run(root, main, *force),
        Action::Spread { runs } => spread::run(runs),
        Action::SignoffLink { dir, top, lef } => signoff::run(dir, top, lef).map(|_| ()),
        Action::Profile {
            variant,
            to,
            cpu_limit,
            alloc,
        } => profile::run(root, variant, to, *cpu_limit, *alloc),
        Action::ElaborateOne {
            corpus,
            variant,
            out,
            no_slang_options,
        } => elaborate::one(root, *corpus, variant, out, !*no_slang_options),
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

/// The name of the tool as `--tool` takes it.
impl std::fmt::Display for Tool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let v = self.to_possible_value();
        f.write_str(v.as_ref().map_or("?", |v| v.get_name()))
    }
}

#[cfg(all(test, not(target_os = "linux")))]
mod platform_tests {
    use super::*;

    #[test]
    fn elaborate_refuses_before_reading_inputs_or_starting_tools() {
        let action = Action::Elaborate {
            corpus: Corpus::Pulp,
            tool: Tool::Sc,
            variants: Vec::new(),
            max_size: "5M".to_owned(),
            timeout: 1,
            mem_cap: 1,
            dry: false,
            record: false,
            summary: None,
            no_slang_options: false,
        };
        let err = run(Path::new("/nonexistent"), &action).unwrap_err();
        assert_eq!(err.to_string(), "process tree measurement requires Linux");
    }
}

/// The steps of `--keep-steps`: each must be a step of the `--front-at` flow, so a misspelt name
/// is an error and not a run that silently keeps nothing.
fn checked_keep_steps(steps: &[String]) -> Result<Vec<String>> {
    let known = pnr::front_steps(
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
        let ok = ["uniquify".to_owned(), "remap".to_owned()];
        assert_eq!(checked_keep_steps(&ok).unwrap(), ok.to_vec());
        let err = checked_keep_steps(&["remapp".to_owned()])
            .unwrap_err()
            .to_string();
        assert!(err.contains("remapp") && err.contains("uniquify"), "{err}");
    }
}
