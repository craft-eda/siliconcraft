//! `cargo xtask bench ispd2005`: check the ISPD 2005 inputs and the pinned reference table,
//! and optionally load every benchmark through `io.read_bookshelf`.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::Subcommand;
use sc_api::knob::Knobs as _;
use sc_app::Registry;
use sc_cmd_base::BuildId;
use sc_db::Db;
use sc_kernel::Ctx;
use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
use serde::Deserialize;
use serde_json::json;

/// The ISPD 2005 benchmarks.
const NAMES: [&str; 8] = [
    "adaptec1", "adaptec2", "adaptec3", "adaptec4", "bigblue1", "bigblue2", "bigblue3", "bigblue4",
];

/// The pinned reference table, relative to the workspace root.
const REFERENCE: &str = "bench/reference/ispd2005.toml";

/// The parasitics `bench timing-correlate` correlates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum ParasiticsKind {
    /// The Steiner trees of the timer against `OpenROAD`'s estimate.
    Estimated,
    /// The networks of `route.extract` against the `OpenRCX` SPEF of the routed reference run.
    Extracted,
}

#[derive(Subcommand)]
pub enum Suite {
    /// Check the ISPD 2005 benchmarks and the reference table. Finds the benchmarks in
    /// `SC_ISPD2005`, or builds them with nix.
    Ispd2005 {
        /// Also load every benchmark with `io.read_bookshelf` and print counts and time.
        #[arg(long)]
        load: bool,
        /// Only this benchmark, for example `bigblue4`. Gives the peak memory of that one load.
        #[arg(long)]
        only: Option<String>,
        /// Run the contest script `hpwl.pl` on the benchmark's own `.pl` and on the result of
        /// `io.read_bookshelf` then `io.write_bookshelf`, and check that both numbers are
        /// equal. Prints the number and its ratio to the reference table. Needs
        /// `SC_ISPD2005_SCRIPTS` (run inside `nix develop .#bench`).
        #[arg(long, value_name = "BENCHMARK", conflicts_with_all = ["load", "only"])]
        contest_check: Option<String>,
        /// Run the placement flow `bench/flows/ispd2005.toml` with the release `siliconcraft` binary on these
        /// benchmarks (all when none is named), then `hpwl.pl` and `legal2.pl` on the written
        /// `.pl`. Prints the HPWL (the script and ours), its ratio to the reference table, the
        /// legality, the global placement iterations, overflow, backtracks and work units, and
        /// the wall time and peak memory of every step. Ends with the gate: every placement legal
        /// by `legal2.pl`, the geometric mean of the ratios to the reference table at most 1.05
        /// and each ratio at most 1.10; a miss is a non-zero exit. Needs `SC_ISPD2005_SCRIPTS`.
        #[arg(long, value_name = "BENCHMARK", num_args = 0.., conflicts_with_all = ["load", "only", "contest_check", "place_determinism", "place_sweep"])]
        place: Option<Vec<String>>,
        /// Run the determinism gate on this benchmark: the placement flow at 1 and 16 threads and
        /// resumed from each step that stores a checkpoint, with equal checkpoint hashes per step
        /// and the same written `.pl`. Builds the release `siliconcraft`.
        #[arg(long, value_name = "BENCHMARK", conflicts_with_all = ["load", "only", "contest_check", "place", "place_sweep"])]
        place_determinism: Option<String>,
        /// Measure the `place.dp` defaults: the flow up to legalisation on these benchmarks (all
        /// when none is named), then detailed placement once per setting, one knob changed at a
        /// time. A name with `=` is a combined setting, a comma separated list of `place.dp`
        /// `knob=value`; with any, only the default and those settings run. Prints HPWL, wall time
        /// and the load average of each.
        #[arg(long, value_name = "BENCHMARK", num_args = 0.., conflicts_with_all = ["load", "only", "contest_check", "place", "place_determinism"])]
        place_sweep: Option<Vec<String>>,
    },
    /// Route the ISPD 2008 global routing benchmarks with the engine of `route.global`, write
    /// the routes in the contest format, run the contest evaluator `eval2008.pl` and compare
    /// total overflow and wirelength with `bench/reference/ispd2008.toml`. The gate: total
    /// overflow 0 on every design the reference routes without overflow, and on those the
    /// wirelength within +5 % geometric mean and +10 % each. Needs `SC_ISPD2008` and
    /// `SC_ISPD2008_EVAL` (run inside `nix develop .#bench`). Not part of CI.
    Ispd2008 {
        /// Only this benchmark; repeatable or comma separated (all 16 when none is named).
        #[arg(long = "only", value_name = "BENCHMARK", value_delimiter = ',')]
        only: Vec<String>,
        /// The most rip-up and reroute iterations (the `route.global.iterations` default when
        /// not given).
        #[arg(long, value_name = "N")]
        iterations: Option<i64>,
        /// Do not run the evaluator: read, route and write only.
        #[arg(long)]
        no_eval: bool,
        /// Keep the route files in this folder.
        #[arg(long, value_name = "DIR")]
        keep: Option<std::path::PathBuf>,
        /// Only read the benchmarks and print their size.
        #[arg(long, conflicts_with_all = ["no_eval", "keep", "iterations", "from_stage", "to_stage", "quick", "engine", "curve"])]
        read_only: bool,
        /// The fast set of designs (adaptec2, adaptec4, newblue1, newblue2) when no `--only` is
        /// given.
        #[arg(long)]
        quick: bool,
        /// Start at this stage (initial, main or refine) from the state saved at the end of the
        /// stage before it in `--state-dir`.
        #[arg(long, value_name = "STAGE", default_value = "initial", value_parser = parse_stage)]
        from_stage: crate::ispd08::stage::Stage,
        /// Stop after this stage (initial, main or refine). The contest script and the gate run
        /// only after `refine`.
        #[arg(long, value_name = "STAGE", default_value = "refine", value_parser = parse_stage)]
        to_stage: crate::ispd08::stage::Stage,
        /// The engine of `route.global`: `maze` or `nthu` (the knob default when not given). The
        /// `nthu` engine has no stage rows beyond `initial` and one row for the whole run.
        #[arg(long, value_name = "ENGINE", value_parser = ["maze", "nthu"])]
        engine: Option<String>,
        /// Print the overflow after each iteration of the engine.
        #[arg(long)]
        curve: bool,
        /// Where the saved state, the stage rows (`<design>.stages.tsv`) and the iteration rows
        /// (`<design>.<stage>.iters.tsv`) go.
        #[arg(long, value_name = "DIR", default_value = "target/bench/ispd2008")]
        state_dir: std::path::PathBuf,
    },
    /// Route designs of the ISPD 2024 global routing contest with the engine of `route.global`,
    /// write the routes in the contest format and run the contest evaluator: open nets and the
    /// wire, via, overflow and total cost per design. A design with open nets is a non-zero
    /// exit. Needs `SC_ISPD2024` (the folder of the `.cap` and `.net` files) and
    /// `SC_ISPD2024_EVAL` (the evaluator binary). Not part of CI.
    Ispd2024 {
        /// A design: a file name of `SC_ISPD2024` without `.cap`; repeatable or comma separated.
        #[arg(
            long = "only",
            value_name = "DESIGN",
            value_delimiter = ',',
            required = true
        )]
        only: Vec<String>,
        /// The most rip-up and reroute iterations (the `route.global.iterations` default when
        /// not given).
        #[arg(long, value_name = "N")]
        iterations: Option<i64>,
        /// Do not run the evaluator: read, route and write only.
        #[arg(long)]
        no_eval: bool,
        /// Keep the route files in this folder.
        #[arg(long, value_name = "DIR")]
        keep: Option<std::path::PathBuf>,
        /// The engine of `route.global`: `maze`, `nthu` or `instantgr` (the knob default when
        /// not given). `instantgr` needs a GPU and a build with `SC_NVCC`.
        #[arg(long, value_name = "ENGINE", value_parser = ["maze", "nthu", "instantgr"])]
        engine: Option<String>,
        /// The schedule of the pattern stage, `route.estimate.schedule`: `two-pass` or `live`
        /// (the knob default when not given).
        #[arg(long, value_name = "SCHEDULE", value_parser = ["two-pass", "live"])]
        schedule: Option<String>,
        /// Stop after the pattern stage: no rip-up and reroute.
        #[arg(long, conflicts_with_all = ["iterations", "engine"])]
        estimate_only: bool,
        /// The trees of the nets: `timing` is the router's choice (FLUTE up to
        /// `timing.pd_degree` pins, Prim-Dijkstra above), `min-length` is FLUTE at every
        /// degree.
        #[arg(long, value_name = "TREES", value_parser = ["timing", "min-length"], default_value = "timing")]
        trees: String,
    },
    /// Smoke test of the external timing references: `OpenSTA` and `OpenROAD` read the sky130
    /// Liberty file, time one buffer and must agree on the slack. Needs `SC_OPENSTA` and
    /// `SC_OPENROAD` (run inside `nix develop .#ref`).
    RefTools,
    /// Runs the reference synthesis script (`bench/reference/synth.ys`) with Yosys on a small
    /// sky130 design twice and reports cell count and area. The netlists must be identical.
    /// Needs `SC_YOSYS` (run inside `nix develop .#ref`). With `--design` it instead synthesises
    /// the pinned gate-level designs (`ibex-small`, `cdc-fifo-gray`) into `out/designs/<name>/`,
    /// checks sequential equivalence and reports the timing of `OpenSTA` and of `siliconcraft`.
    RefSynth {
        /// A pinned design of `bench/reference/synth.toml`; repeatable.
        #[arg(long = "design", value_name = "NAME")]
        designs: Vec<String>,
        /// The time limit of the sequential equivalence check of one pinned design, in seconds.
        /// A check that does not finish is reported, not an error.
        #[arg(long, value_name = "SECONDS", default_value_t = 900)]
        sec_timeout: u64,
    },
    /// The sign-off equivalence check: sequential equivalence from reset of a gate netlist
    /// against the RTL of a pinned design, decided by rIC3 (design page
    /// `design/frontend-and-synthesis/equivalence`). Exits non-zero unless every output bit is
    /// proved; a time limit, a refusal and an output without a result fail it. Prints the
    /// counts and, for each output that is not proved, the reason. Needs `nix develop .#ref`.
    Sec {
        /// A pinned design of `bench/reference/synth.toml`.
        #[arg(long, value_name = "NAME", required_unless_present = "model_check")]
        design: Option<String>,
        /// The netlist; `out/designs/<name>/netlist.v` (from `ref-synth --design`) by default.
        #[arg(long, value_name = "FILE", requires = "design")]
        netlist: Option<std::path::PathBuf>,
        /// The time limit of the whole check in seconds; `[sec] timeout_s` of
        /// `bench/reference/synth.toml` by default.
        #[arg(long, value_name = "SECONDS", requires = "design")]
        timeout: Option<u64>,
        /// Check the netlist with its first `xor2_1` swapped for an `or2_1` (the negative
        /// control). The command then exits non-zero because the netlist is not equivalent;
        /// the output shows the outputs that differ.
        #[arg(long, requires = "design")]
        negative_control: bool,
        /// Check the hand-written clock gate model instead: against the PDK functional model
        /// in simulation, and the flow form of the cell against the exact latch with rIC3.
        /// Controls (mutants of the model) must be found. Needs `SC_IVERILOG` and
        /// `SC_SKY130_MODELS`.
        #[arg(long, conflicts_with_all = ["design", "netlist", "timeout", "negative_control"])]
        model_check: bool,
    },
    /// Our synthesis flow on the pinned designs (`bench/flows/synth-area.toml`): lowering, logic
    /// optimisation, mapping, ties and the check against the frozen Word IR, our netlist, the
    /// timing report in both delay modes and a legal placement, run twice (the netlists must be
    /// byte-identical). The netlist is then checked against the RTL by the sign-off (`bench sec`,
    /// rIC3). Prints area, cells, flops and timing counts, and exits non-zero unless every
    /// output of every design is proved. Area is reported, not gated. Needs `nix develop .#synth`
    /// with `SC_YOSYS` and `SC_RIC3`.
    SynthArea {
        /// A pinned design of `bench/designs.toml`; repeatable.
        #[arg(long = "design", value_name = "NAME")]
        designs: Vec<String>,
    },
    /// Upload the run folders of the sweeps (`out/corpus/<sweep>/`, `--target` selects
    /// by target) to the private bucket `siliconcraft-ci` of Cloudflare R2 under
    /// `nightly/<stamp>/`, with an `index.tsv` of path, bytes, SHA-256 and original
    /// bytes. A `.log` or `.json` file goes compressed with zstd as `<name>.zst`. Needs
    /// `rclone` (`nix develop .#nightly`) and `R2_ACCOUNT_ID`, `R2_ACCESS_KEY_ID` and
    /// `R2_SECRET_ACCESS_KEY`; `--dry-run` needs neither.
    Upload(crate::bench_upload::Options),
    /// Copy the head and the rows (`sweep-head.json`, `rows.jsonl`) of the run folder of a
    /// running nightly sweep to the private bucket (`up`, after each design) or from it (`down`,
    /// before the sweep, so a new machine takes the rows of a lost one) under
    /// `nightly/rows/<sha>/`. Needs `rclone` (`nix develop .#nightly`) and the variables of
    /// `upload`.
    Rows(crate::bench_upload::RowsOptions),
    /// Write a small object to each bucket, read it back, compare and delete it, with the
    /// credentials of the environment (`R2_*`); the nightly runs it before the sweep. Without the
    /// credentials `--optional` prints a notice, otherwise it fails. Needs `rclone`.
    Probe(crate::bench_upload::ProbeOptions),
    /// The snapshot of a design that is running, in the private bucket under
    /// `nightly/snapshots/<sha>/<design>/`: `put` stores the files of a folder (each compressed
    /// with zstd, the manifest with the SHA-256 of every file last, the older snapshot deleted
    /// after it), `get` fills an empty folder with the newest snapshot that comes back whole (none
    /// is no error), `drop` deletes them. `bench corpus pnr --snapshots` calls it. Needs `rclone`
    /// and the variables of `upload`, or `--store-dir`.
    Snapshot(crate::bench_snapshot::Options),
    /// Result files outside the repository: `push` puts files in the store and writes their
    /// entries, `fetch` puts the objects of the entries in the cache (page
    /// `design/platform/scheduled-benchmarks`).
    Results {
        #[command(subcommand)]
        cmd: crate::result_store::command::Cmd,
    },
    /// Writes a SPEF of a hand-built RC network with `sc_spef`, has `OpenSTA` read it and
    /// requires every capacitance, resistor and connection to come back equal. Needs
    /// `SC_OPENSTA` (run inside `nix develop .#ref`).
    SpefRoundtrip,
    /// `OpenROAD` places and routes a small generated sky130 netlist; `siliconcraft` reads the routed
    /// DEF, writes it, reads it back and requires equal content, a fixed point and the same
    /// `NETS` section as `OpenROAD` wrote. Needs `SC_OPENROAD` (run inside `nix develop .#ref`).
    DefRoundtrip {
        /// Also replace the committed fixture `bench/reference/routed-def/routed.def`.
        #[arg(long)]
        update_fixture: bool,
    },
    /// The reference placement: OpenROAD-flow-scripts (`SC_ORFS`) with `OpenROAD`
    /// (`SC_OPENROAD`) from a netlist and SDC through floorplan, global placement,
    /// `repair_design` and detailed placement, one measured `make` per stage. Prints the tool
    /// versions, every setting with its source, a row per stage and the wirelength of the two
    /// placed DEFs (with and without `repair_design`). Needs `nix develop .#ref`.
    RefPnr {
        /// A pinned design of `bench/designs.toml` (sky130 only); its netlist comes from
        /// `bench ref-synth --design NAME`.
        #[arg(long, value_name = "NAME", conflicts_with_all = ["netlist", "sdc", "top", "kit", "variant", "run_dir"])]
        design: Option<String>,
        /// A corpus variant (`ibex.minimal`) of `bench corpus pnr --variant ID --kit KIT`: the
        /// netlist and SDC that run kept and the top of the manifest, with the floorplan
        /// constants of that command. Use `--kit` for the kit that run used.
        #[arg(long, value_name = "ID", conflicts_with_all = ["netlist", "sdc", "top"])]
        variant: Option<String>,
        /// The variant folder of that run (`out/corpus/<sweep>/<variant>`); the newest run
        /// of the kit when omitted.
        #[arg(long, value_name = "DIR", requires = "variant")]
        run_dir: Option<PathBuf>,
        /// The netlist; required with `--sdc` and `--top` unless `--design` is given.
        #[arg(long, value_name = "FILE", required_unless_present_any = ["design", "variant"], requires_all = ["sdc", "top"])]
        netlist: Option<PathBuf>,
        /// The SDC of the netlist.
        #[arg(long, value_name = "FILE", requires = "netlist")]
        sdc: Option<PathBuf>,
        /// The top module of the netlist.
        #[arg(long, value_name = "NAME", requires = "netlist")]
        top: Option<String>,
        /// The technology kit of an explicit netlist; every pinned design is sky130.
        #[arg(long, value_enum, default_value = "sky130")]
        kit: crate::ref_pnr::Kit,
        /// Fraction of the core area the cells fill (`CORE_UTILIZATION`), 0 to 1. Default
        /// 0.5, printed as such when not given (no silent default).
        #[arg(long, value_name = "FRACTION")]
        utilisation: Option<f64>,
        /// Wall time limit of each stage, in seconds. Default 1800.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Memory cap of each stage, in GiB. Default 8.
        #[arg(long, value_name = "GIB")]
        mem_cap_gib: Option<u64>,
        /// Threads of every `OpenROAD` process (`NUM_CORES`). Default: the physical cores of
        /// the host.
        #[arg(long, value_name = "N")]
        threads: Option<u32>,
        /// Continue through clock tree synthesis, global and detailed routing, then write
        /// `routed.def`, `netlist.v`, `flow.sdc` and the `OpenRCX` `routed-openrcx.spef` (also
        /// compressed) to `out/ref-pnr/<design>/route/`.
        #[arg(long)]
        route: bool,
    },
    /// Score placed DEFs with `siliconcraft`: wirelength, setup timing and design rule violations with
    /// ideal clocks and the placement wire estimate of the timer, cells, buffers and area, and
    /// the time and peak memory of the scoring. Writes one result row per placement.
    /// `--check-openroad` makes `OpenROAD` score the same DEFs and fails beyond the tolerance
    /// of a number (needs `nix develop .#ref`).
    PlaceEval {
        /// A placed DEF, `NAME=FILE` or `FILE` (named by its file stem); repeatable.
        #[arg(long = "def", value_name = "[NAME=]FILE", required = true)]
        defs: Vec<String>,
        /// The SDC of the placements.
        #[arg(long, value_name = "FILE")]
        sdc: PathBuf,
        /// The technology kit of the placements.
        #[arg(long, value_enum)]
        kit: crate::pulp::kit::Kit,
        /// Score the same DEFs with `OpenROAD` and compare.
        #[arg(long)]
        check_openroad: bool,
        /// The result file. Default: `target/bench/place-eval/<UTC time>-place-eval-<kit>.json`.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// `run.threads` of `siliconcraft`. Default: the physical cores of the host.
        #[arg(long, value_name = "N")]
        threads: Option<u32>,
        /// Wall time limit of each scoring run, in seconds. Default 1800.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Memory cap of each scoring run, in GiB. Default 8.
        #[arg(long, value_name = "GIB")]
        mem_cap_gib: Option<u64>,
        /// The folder of the generated memory macro views of the placements (`views/` of a
        /// `bench corpus pnr` variant folder): every `<name>.sclib` with its `<name>.lef` and
        /// `<name>.lib`, read by both tools next to the kit.
        #[arg(long, value_name = "DIR")]
        macros: Option<PathBuf>,
        /// Score the routability of each placement at LEVEL: 1 reads the maps of `place.rudy`,
        /// `place.congestion`, `route.estimate` and `route.global` (use per layer, ACE, `GCell`s
        /// per use band on 117 um and 3 x 3 `GCell` windows, wire per pin, the share outside the
        /// clean envelope); 2 adds one iteration 0 of `route.detailed` (violations per `GCell` by
        /// class and layer, anatomy, predicted residual); 3 runs `--iterations` of the repair
        /// and reports the real residual per band. Each level contains the one before.
        #[arg(long, value_name = "LEVEL", value_parser = clap::value_parser!(u8).range(1..=3))]
        route: Option<u8>,
        /// A box of the hot region, `X0,Y0,X1,Y1` in DBU; repeatable (the union). The score
        /// reports it next to the rest. With `--route` only.
        #[arg(long = "region", value_name = "X0,Y0,X1,Y1", requires = "route")]
        regions: Vec<String>,
        /// The iterations of the repair of level 3.
        #[arg(long, value_name = "N", default_value_t = 5, requires = "route")]
        iterations: u32,
        /// The log of the `place.global` that made a placement, `NAME=FILE`; its `PLC0412` says
        /// whether the routability passes ran. Repeatable. With `--route` only.
        #[arg(long = "place-log", value_name = "NAME=FILE", requires = "route")]
        place_logs: Vec<String>,
    },
    /// Our global router (`route.global`) against `OpenROAD`'s `global_route` on the same placed
    /// DEFs: overflow, wirelength between `GCell` centres and in `OpenROAD`'s reported form, vias,
    /// per-net length rank correlation, the congestion map, run time and peak memory, each side
    /// also measured reading its inputs only. Writes one row per placement (needs
    /// `nix develop .#ref` unless `--ours-only`).
    RouteEval {
        /// A placed DEF, `NAME=FILE` or `FILE` (named by its file stem); repeatable.
        #[arg(long = "def", value_name = "[NAME=]FILE", required = true)]
        defs: Vec<String>,
        /// The SDC of the placements (read by `OpenROAD`).
        #[arg(long, value_name = "FILE")]
        sdc: PathBuf,
        /// The technology kit of the placements.
        #[arg(long, value_enum)]
        kit: crate::pulp::kit::Kit,
        /// The result file. Default: `target/bench/route-eval/<UTC time>-route-eval-<kit>.json`.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// `run.threads` of `siliconcraft`. Default: the physical cores of the host.
        #[arg(long, value_name = "N")]
        threads: Option<u32>,
        /// Wall time limit of each run, in seconds. Default 1800.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Memory cap of each run, in GiB. Default 16.
        #[arg(long, value_name = "GIB")]
        mem_cap_gib: Option<u64>,
        /// A knob for `siliconcraft`, `NAME=VALUE`; repeatable.
        #[arg(long, value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// Run our router only.
        #[arg(long)]
        ours_only: bool,
        /// The highest routing layer of both routers, instead of the kit's (fewer layers make
        /// a congested case of the same placement).
        #[arg(long, value_name = "LAYER")]
        max_layer: Option<String>,
        /// `OpenROAD`'s capacity adjustment of every routing layer (0 to 1) instead of the
        /// platform's.
        #[arg(long, value_name = "F")]
        layer_adjustment: Option<f64>,
        /// A folder of generated macro views (`<name>.sclib`, `.lef` and `.lib`), for placements
        /// with memory macros.
        #[arg(long, value_name = "DIR")]
        macros: Option<PathBuf>,
        /// `OpenROAD`'s `-congestion_iterations`, for a placement it cannot clear within its
        /// default in the time limit.
        #[arg(long, value_name = "N")]
        openroad_iterations: Option<u32>,
    },
    /// Our `route.detailed` against the first iteration of `OpenROAD`'s `detailed_route` on the
    /// same placed DEF, back to back, both counted by `OpenROAD`'s checker, with the time, peak
    /// memory and load of each side. Needs `nix develop .#ref` unless `--ours-only`.
    RouteDetailed {
        /// A placed DEF, `NAME=FILE` or `FILE` (named by its file stem); repeatable.
        #[arg(long = "def", value_name = "[NAME=]FILE", required = true)]
        defs: Vec<String>,
        /// The technology kit of the placements.
        #[arg(long, value_enum)]
        kit: crate::pulp::kit::Kit,
        /// `run.threads` of `siliconcraft` and the thread count of `OpenROAD`.
        #[arg(long, value_name = "N")]
        threads: u32,
        /// Further thread counts of `siliconcraft`, whose DEF must be the same; repeatable.
        #[arg(long = "thread-count", value_name = "N")]
        thread_counts: Vec<u32>,
        /// A knob for `siliconcraft`, `NAME=VALUE`; repeatable.
        #[arg(long, value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// Run our router only.
        #[arg(long)]
        ours_only: bool,
        /// Run the reference's detailed routing to its end, not only its first iteration.
        #[arg(long)]
        reference_full: bool,
        /// Skip the reference's routing; its checker still reads our DEF.
        #[arg(long)]
        no_reference_route: bool,
        /// Skip our router; only the reference routes, and its DEF is checked by the shared
        /// comparison. Our router is deterministic, so this gives a reference row for a DEF
        /// whose result of ours is known. Excludes `--no-reference-route`, `--ours-only`,
        /// `--our-guides`, `--thread-count` and `--set`.
        #[arg(long)]
        no_our_route: bool,
        /// The reference routes on the guides of our `route.global` (`read_guides`) instead of
        /// its own `global_route`, so both detailed routers see the same guides.
        #[arg(long)]
        our_guides: bool,
        /// The wall time in seconds that one run of our router may take before it is stopped.
        #[arg(long, value_name = "SECONDS", default_value_t = 7200)]
        timeout_s: u64,
        /// The folder of the files. Default: `out/route-detailed/<UTC time>`.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
    },
    /// Stages (a driver cell, its input ramp and an RC load: one capacitor, a pi or a net of a
    /// SPEF file) in ngspice with the PDK transistor models, against our wire model and
    /// `OpenSTA`. Needs `nix develop .#ref`.
    Spice {
        /// The stage list. Default: `bench/reference/spice/stages.toml`.
        #[arg(long, value_name = "FILE")]
        stages: Option<PathBuf>,
        /// Only the stages whose name contains this text.
        #[arg(long, value_name = "TEXT")]
        only: Option<String>,
        /// The folder of the decks and `rows.json`. Default: `target/bench/spice`.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Leave out `OpenSTA`.
        #[arg(long)]
        no_opensta: bool,
    },
    /// The stages of a design in ngspice against the driver model of the timer: the stages of
    /// the paths of a case (`design.spef`, `paths.json`), a seeded stratified sample, the RC
    /// network of each net, the transistor netlists of the kit, and for each stage the driver
    /// delay and slew, the wire delay and the sink slew of SPICE against ours. Mode `self` feeds
    /// the timer tables characterised from the same netlist (sky130, whose cell netlists have no
    /// layout parasitics); mode `lib` the Liberty tables. `--check-cells` runs cells on
    /// capacitors only. Needs `nix develop .#ref`.
    TimingSpice {
        /// The case folder with `design.spef` and `paths.json`.
        #[arg(long, value_name = "DIR")]
        case: Option<PathBuf>,
        /// The kit.
        #[arg(long, value_enum)]
        pdk: crate::spice::pdk::Kind,
        /// A compiled library (`.sclib`) of the kit; repeat for several. Without one the
        /// libraries are built with `--sc` into `out/designs/`.
        #[arg(long = "sclib", value_name = "FILE")]
        sclibs: Vec<PathBuf>,
        /// The `siliconcraft` binary that builds the libraries when no `--sclib` is given. Default:
        /// `target/release/siliconcraft`.
        #[arg(long, value_name = "FILE")]
        sc: Option<PathBuf>,
        /// The sample size.
        #[arg(long, default_value_t = 2000)]
        n: usize,
        /// The seed of the sample.
        #[arg(long, default_value_t = 1)]
        seed: u64,
        /// How the timer side gets its tables: `self` (default) the tables characterised from
        /// the same netlist on capacitors, so a difference between a kit's netlists and its
        /// Liberty tables does not reach the comparison; `lib` the Liberty tables.
        #[arg(long, value_enum, default_value = "self")]
        mode: crate::spice::run::Mode,
        /// The number of ngspice processes at once.
        #[arg(long, default_value_t = 4)]
        jobs: usize,
        /// The folder of decks and results. Default: `.scratch/timing/spice/<case>-<pdk>`.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// The folder of the characterisation cache. Default: `.scratch/timing/spice/char/<pdk>`.
        #[arg(long, value_name = "DIR")]
        char_dir: Option<PathBuf>,
        /// Cells to run on capacitors only: with `--mode lib` SPICE against the Liberty tables
        /// (the fidelity of the kit's netlists, reported with percent and ps per point, no gate);
        /// with `--mode self` the characterised tables at their grid points (fails above 0.5
        /// percent) and between them.
        #[arg(long, value_name = "CELL", value_delimiter = ',')]
        check_cells: Vec<String>,
        /// Also run each stage on one capacitor of the total load and report the ratios.
        #[arg(long)]
        ratio: bool,
        /// The number of the worst setup paths whose arcs are all in the sample.
        #[arg(long, default_value_t = 20)]
        worst_paths: usize,
        /// Run only the stages with this name (as in `rows.json`; repeat for several), each once
        /// with weight 1, in place of the sample. Only their arcs are characterised.
        #[arg(long, value_name = "STAGE")]
        only: Vec<String>,
        /// Save per stage run the waveform of the driver pin and of every sink, the RC tree, the
        /// thresholds and both sides' numbers to `<out>/waves/<tag>/`.
        #[arg(long)]
        save_waves: bool,
        /// Put the stages saved in `<DIR>/waves/` through the sink rule of the timer on the
        /// waveform of SPICE (one pole at the Elmore delay, two poles of the moments, D2M) and
        /// print the ratios to SPICE; runs no simulation.
        #[arg(long, value_name = "DIR")]
        replay: Option<PathBuf>,
        /// Score the stages of the finished run in `<DIR>/rows.json` with the timer of this
        /// build: SPICE from the rows, the tables of `--mode self` from the characterisation
        /// cache, no simulation (needs `--case`, `--sclib` and the `.#ref` shell for the cache
        /// key). Prints the stored model and this build side by side per class.
        #[arg(long, value_name = "DIR", requires = "case")]
        rescore: Option<PathBuf>,
        /// The driver model of the timer side: `waveform` (the current waveform of the arc and
        /// its shape at the sinks, the default) or `ceff` (the tables).
        #[arg(long, value_enum, default_value_t = crate::spice::run::NetModel::Waveform)]
        net_model: crate::spice::run::NetModel,
        /// Multiply every resistor of the nets of the case by this factor before the stages
        /// are classed and drawn, so the sample has more stages with strong shielding (longer
        /// nets on the same drivers). With `--rescore`: the factor of the stored run.
        #[arg(long, value_name = "FACTOR", default_value_t = 1.0)]
        scale_r: f64,
        /// Also time each stage with `OpenSTA` (`SC_OPENSTA`) on the same network and input
        /// slew, with the Liberty files of the kit, for the shielding table of `--ratio`. With
        /// `--rescore`: the stages of the stored run, with no simulation.
        #[arg(long)]
        opensta: bool,
        /// With `--rescore`: do not floor the sink slew of the waveform model at the driver
        /// slew (`wire::sink::sink_shaped`), to compare the floor against SPICE. A measurement
        /// switch of the harness, not a knob of the timer.
        #[arg(long, requires = "rescore")]
        no_sink_floor: bool,
        /// Write the case folder `--case` from this placed DEF (our SPEF and the path dump of
        /// the timer; needs `--sdc` and `--sclib`) and stop.
        #[arg(long, value_name = "FILE", requires_all = ["case", "sdc"])]
        prepare_def: Option<PathBuf>,
        /// The constraints of `--prepare-def`.
        #[arg(long, value_name = "FILE")]
        sdc: Option<PathBuf>,
        /// Time with propagated clocks in `--prepare-def`.
        #[arg(long)]
        propagated: bool,
    },
    /// Our synthesis against the Yosys and ABC reference script (`bench/reference/synth.ys`) on
    /// the designs of issue 1205 (`ibex.minimal`, `cv32e40p.default`, `cvfpu.full`, `ibex.full`,
    /// `snitch_cluster.minimal`) on sky130 at the same clock period: Liberty area, cell count, wall
    /// time and the critical path delay of both netlists from one timer (`OpenSTA`, no wires, one
    /// constraint text with the driving cell and the load of the reference script), the ratios
    /// ours over reference, and the verdict of the equivalence check of our netlist. With
    /// `--reference orfs` the reference is the synthesis stage (`1_synth`) of the pinned
    /// OpenROAD-flow-scripts, with its own ABC script and constraints, judged the same way. Needs
    /// `nix develop .#ref`.
    SynthCompare {
        /// A corpus variant of `bench/reference/synth.toml`; repeatable. Default: the five
        /// designs of the issue.
        #[arg(long = "design", value_name = "ID")]
        designs: Vec<String>,
        /// `run.threads` of our flow. Default: the physical cores of the host.
        #[arg(long, value_name = "N")]
        threads: Option<u32>,
        /// Do not check our netlists against the RTL (the verdict column is then empty).
        #[arg(long)]
        no_equiv: bool,
        /// `equiv.time_s` of each check, in seconds: the guard against hangs, not a budget.
        #[arg(long, value_name = "SECONDS")]
        equiv_time: Option<u64>,
        /// CPU limit of one run of our flow, in seconds.
        #[arg(long, value_name = "SECONDS", default_value_t = 20_000)]
        cpu_limit: u64,
        /// Write the record to `bench/results/synth-compare/` (a tree without changes and a HEAD
        /// reachable from `origin/main`); else to `target/bench/synth-compare/`.
        #[arg(long)]
        record: bool,
        /// Period sweep: run both flows at the design period times each factor of the comma
        /// separated list (one of them 1, for example `0.6,0.7,0.8,0.9,1,1.2`), the same target
        /// for ours (the corpus period override) and the reference (`abc -D`). Per design it
        /// records the area and the achieved period (the critical path delay of the one timer)
        /// of every run, the two Pareto curves, the area ratio at the design period (which side
        /// meets it) and the ratio of the shortest achieved periods. No default list.
        #[arg(long, value_name = "FACTORS")]
        sweep: Option<String>,
        /// A knob of our flow, `NAME=VALUE`; repeatable, a later one wins over the flow's own.
        /// A run with any is not recorded (`--record` refuses it).
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// Run the reference (the Yosys and ABC script or the ORFS synthesis) again and rewrite
        /// its cache entry (`out/synth-compare-cache/`); else a reference with an unchanged key
        /// is reused.
        #[arg(long)]
        fresh: bool,
        /// The synthesis that ours is compared with: `yosys` (the script
        /// `bench/reference/synth.ys`) or `orfs` (the synthesis stage of the pinned
        /// OpenROAD-flow-scripts, `1_synth`, judged by the same timer, constraint text and
        /// period) or `abc-speed` (the Yosys script with `abc -script` of the `abc_speed.script`
        /// of the pinned flow scripts, `-D <period>` added to `&nf`, `upsize` and `dnsize`).
        /// The default is `yosys`.
        #[arg(long, value_enum, default_value = "yosys")]
        reference: crate::synth_compare::RefKind,
        /// Wall time limit of the ORFS synthesis stage in seconds (`--reference orfs`); the
        /// default is the 7200 s of the stage runs of `bench corpus pnr --flow orfs`.
        #[arg(long, value_name = "SECONDS", default_value_t = 7200)]
        orfs_timeout: u64,
        /// The buffering mode of our flow: `full` (design-rule trees on a trial placement) or
        /// `logical` (the logical trees of the nets that one stage of the largest buffer
        /// cannot carry, before placement). The default is the one of the corpus flow.
        #[arg(long, value_enum, default_value_t = crate::pulp::synth::DEFAULT_BUFFERING)]
        buffering: crate::pulp::synth::Buffering,
    },
    /// Our rule checker (`sc-drc`) against `OpenROAD`'s checker on the same routed DEF, both
    /// reading the same LEF files: matched, ours-only and theirs-only violations per rule
    /// kind, the time of both and our parallel efficiency with adaptive and uniform windows.
    /// `--inject N` first adds `N` shapes to the DEF (seeded). Needs `nix develop .#ref`
    /// unless `--ours-only`.
    DrcCompare {
        /// The routed DEF.
        #[arg(long, value_name = "FILE")]
        def: PathBuf,
        /// The technology kit; its LEF files unless given.
        #[arg(long, value_enum)]
        kit: crate::drc_compare::Kit,
        /// The technology LEF instead of the kit's.
        #[arg(long, value_name = "FILE")]
        tech_lef: Option<PathBuf>,
        /// A cell LEF instead of the kit's; repeatable.
        #[arg(long = "cell-lef", value_name = "FILE")]
        cell_lefs: Vec<PathBuf>,
        /// Shapes to add to the DEF before checking. Default 0.
        #[arg(long, value_name = "N", default_value_t = 0)]
        inject: u32,
        /// The seed of the added shapes. Default 1.
        #[arg(long, value_name = "S", default_value_t = 1)]
        seed: u64,
        /// Threads of both checkers. Default 8.
        #[arg(long, value_name = "N", default_value_t = 8)]
        threads: u32,
        /// The folder of the files. Default: `target/bench/drc-compare/<DEF stem>`.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Run our checker only.
        #[arg(long)]
        ours_only: bool,
        /// Wall time limit of each run of the reference, in seconds. Default 1800.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Memory cap of each run of the reference, in GiB. Default 16.
        #[arg(long, value_name = "GIB")]
        mem_cap_gib: Option<u64>,
        /// The scope of our checker; `routed` is the reference checker's. Default `routed`.
        #[arg(long, value_enum, default_value = "routed")]
        scope: crate::drc_compare::ScopeArg,
        /// Add one wire this many DBU beyond the die (a design with a large empty region).
        #[arg(long, value_name = "DBU")]
        far: Option<i64>,
        /// A supply net to check with `check_power_grid` of the reference first, with
        /// `-floorplanning -dont_require_terminals`; a failure stops the run. Repeatable.
        #[arg(long = "power-grid", value_name = "NET")]
        power_grid: Vec<String>,
    },
    /// Our antenna check (`route.antenna_check`) against `OpenROAD`'s `check_antennas -verbose`
    /// on the same routed DEF and LEF files: ours at one thread and at `--threads` (the files
    /// must be identical), the entries matched by net, layer, gate and ratio kind, per layer and
    /// kind the matched, ours-only and theirs-only entries and violations, the worst difference
    /// of the ratios, the time, the parallel efficiency and the peak memory. `--report` reads a
    /// report of the reference that was written earlier. Needs `nix develop .#ref` unless
    /// `--ours-only` or `--report`.
    AntennaCompare {
        /// The routed DEF.
        #[arg(long, value_name = "FILE")]
        def: PathBuf,
        /// The technology kit; its LEF files unless given.
        #[arg(long, value_enum)]
        kit: crate::drc_compare::Kit,
        /// The technology LEF instead of the kit's.
        #[arg(long, value_name = "FILE")]
        tech_lef: Option<PathBuf>,
        /// A cell LEF instead of the kit's; repeatable.
        #[arg(long = "cell-lef", value_name = "FILE")]
        cell_lefs: Vec<PathBuf>,
        /// Threads of our checker. Default 8.
        #[arg(long, value_name = "N", default_value_t = 8)]
        threads: u32,
        /// The folder of the files. Default: `target/bench/antenna-compare/<DEF stem>`.
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// A report of `check_antennas -verbose -report_file` to compare with instead of
        /// running the reference.
        #[arg(long, value_name = "FILE")]
        report: Option<PathBuf>,
        /// Run our checker only.
        #[arg(long)]
        ours_only: bool,
        /// Wall time limit of the reference run, in seconds. Default 1800.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Memory cap of the reference run, in GiB. Default 16.
        #[arg(long, value_name = "GIB")]
        mem_cap_gib: Option<u64>,
    },
    /// `OpenROAD` routes a small generated ASAP7 netlist and replaces the committed fixture
    /// `bench/reference/routed-def/asap7-routed.def`. Needs `nix develop .#ref`.
    DrcAsap7Fixture,
    /// `OpenROAD` routes a small generated IHP sg13g2 netlist and writes the routed DEF to
    /// `target/bench/drc-compare/ihp-fixture/routed.def`. Needs `nix develop .#ref`.
    DrcIhpFixture {
        /// Flops of the generated netlist (default 48).
        #[arg(long, default_value_t = 48)]
        flops: usize,
    },
    /// Our clock tree against the reference tool's on the same pre-CTS placed DEFs: `siliconcraft` runs
    /// `cts.check` and `cts.build`, `OpenROAD` runs its clock tree synthesis with the same
    /// buffers (sky130) or the buffers it infers (ASAP7, as the pinned flow scripts); `OpenSTA` inside `OpenROAD` times both trees in propagated mode (latency, global
    /// and pair skew, worst slacks), `siliconcraft` adopts both (buffers, area, clock wire), both check
    /// the placement, and each run is measured (wall, CPU, peak memory). Writes one row per
    /// placement (needs `nix develop .#ref`).
    CtsCompare {
        /// A pre-CTS placed DEF, `NAME=FILE` or `FILE`; repeatable.
        #[arg(long = "def", value_name = "[NAME=]FILE", required = true)]
        defs: Vec<String>,
        /// The SDC of the placements.
        #[arg(long, value_name = "FILE")]
        sdc: PathBuf,
        /// The technology kit (with `cts_cells`).
        #[arg(long, value_enum)]
        kit: crate::pulp::kit::Kit,
        /// The result file. Default: `target/bench/cts-compare/<UTC time>-cts-compare-<kit>.json`.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// `run.threads` of `siliconcraft` and the threads of `OpenROAD`. Default: the physical cores.
        #[arg(long, value_name = "N")]
        threads: Option<u32>,
        /// Wall time limit of each run, in seconds. Default 1800.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Memory cap of each run, in GiB. Default 8.
        #[arg(long, value_name = "GIB")]
        mem_cap_gib: Option<u64>,
        /// A knob of our flows (`NAME=VALUE`), after the harness knobs; repeatable.
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// Build and measure our tree only: no reference tree and no external timing.
        #[arg(long)]
        ours_only: bool,
        /// Leave out `cts.refine`: our tree as `cts.build` leaves it.
        #[arg(long)]
        no_refine: bool,
        /// A folder of generated macro views (`<name>.sclib`, `.lef` and `.lib`), for placements
        /// with memory macros.
        #[arg(long, value_name = "DIR")]
        macros: Option<PathBuf>,
    },
    /// The clock tree of a checkpoint (a design placed and legal, before the clock trees), built and
    /// measured in one table: skew, tracking error, latency (smallest, median, largest), buffers
    /// and area, the latency of the latest sink of each clock split by the role of the buffers on
    /// its way (cluster, line, delay, tune, root, gate, port), the trees below clock gates (the
    /// floor of each in the balance across gates: need, achieved, miss; the snap shift to the
    /// legal places; the stem from the gate), the model skew with every floor met, the worst
    /// clock slew, the wall time, CPU time and peak memory of the clock tree steps and the load
    /// average. Runs
    /// `cts.build` and `cts.refine`; with `--repair` also the setup and hold repair.
    CtsAttr {
        /// The checkpoint to start from.
        #[arg(long, value_name = "FILE")]
        checkpoint: PathBuf,
        /// The technology kit (the clock tree data of `bench/reference/synth.toml`).
        #[arg(long, value_enum, default_value = "sky130")]
        kit: crate::pulp::kit::Kit,
        /// `run.threads` of `siliconcraft`. Default: the physical cores.
        #[arg(long, value_name = "N")]
        threads: Option<u32>,
        /// A knob (`NAME=VALUE`) after those of the kit; repeatable.
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// Leave out `cts.refine`: the tree as `cts.build` leaves it.
        #[arg(long)]
        no_refine: bool,
        /// Also run the setup and hold repair after the tree and print their figures.
        #[arg(long)]
        repair: bool,
        /// The result file. Default: `cts-attr.json` in the run folder under `out/cts-attr/`.
        #[arg(long, value_name = "FILE")]
        out: Option<PathBuf>,
        /// Wall time limit of each run, in seconds. Default 3600.
        #[arg(long, value_name = "SECONDS")]
        timeout: Option<u64>,
        /// Memory cap of each run, in GiB. Default 16.
        #[arg(long, value_name = "GIB")]
        mem_cap_gib: Option<u64>,
    },
    /// The timing correlation of the pinned designs (the M1a gate): `siliconcraft` places each design
    /// and writes its SPEF; `OpenSTA` times our Verilog before placement and with our SPEF, and
    /// `OpenROAD` estimates its own parasitics from the placed DEF. Prints the endpoint slack
    /// agreement before placement, Spearman's rho and the median error after placement, and
    /// the per-net wire capacitance and Elmore delay error against `OpenROAD`; fails beyond
    /// the limits of `bench/reference/timing.toml`. Needs the netlists of `ref-synth --design`
    /// and `SC_OPENSTA` and `SC_OPENROAD` (run inside `nix develop .#ref`).
    TimingCorrelate {
        /// A pinned design of `bench/designs.toml`; repeatable. All when none is given.
        #[arg(long = "design", value_name = "NAME")]
        designs: Vec<String>,
        /// A knob for every step of `siliconcraft` (`siliconcraft run --set`); repeatable. With a knob set
        /// the numbers are printed and the limits are not checked.
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// A corner of the sky130 library (`corners` of `library.sky130_hd` in
        /// `bench/reference/synth.toml`, for example `ss` or `ff`); repeatable. With corners
        /// `siliconcraft` declares one scenario per corner and `OpenSTA` reads each corner library; the
        /// setup and hold slacks before placement are checked per corner against the limits
        /// of `bench/reference/timing.toml`.
        #[arg(long = "corner", value_name = "NAME")]
        corners: Vec<String>,
        /// The parasitics to correlate: `estimated` (the Steiner trees of the timer, the
        /// default) or `extracted` (the networks of `route.extract` on the routed reference
        /// run of `ibex.minimal` against its `OpenRCX` SPEF, per net total C and R and
        /// the endpoint slack against `OpenSTA` reading that SPEF; one corner, `tt`).
        #[arg(long, value_enum, default_value = "estimated")]
        parasitics: ParasiticsKind,
        /// Correlate the power instead of the timing: the routed reference run of
        /// `ibex.minimal` (the one of `--parasitics extracted`) with `power.report` of `siliconcraft`
        /// against `report_power` of `OpenSTA`, both with the input defaults of `siliconcraft` and the
        /// test enable of the clock gates at 0; the relative difference of the leakage,
        /// internal and switching power of each group and of the total against the limits of
        /// `bench/reference/timing.toml`. One corner (`tt`).
        #[arg(long)]
        power: bool,
        /// With `--power`: also simulate the netlist with random inputs (`iverilog` and the
        /// functional cell models, zero delay; needs `nix develop .#ref`) and compare the
        /// counted activity of every net with the propagated activity of `siliconcraft` and of
        /// `OpenSTA`, per class of nets, and the power recomputed with the simulated activity
        /// against the propagated one.
        #[arg(long)]
        simulate: bool,
        /// Run the RTL of `ibex.minimal` (the files of its file list) with a small program in
        /// Verilator and write an FST trace (needs `nix develop .#ref`): the testbench and the
        /// self-checking programs are in `bench/reference/ibex-sim`, the trace of each program
        /// in `out/timing/ibex.minimal/rtl-trace/<program>/trace.fst`. A program that does not
        /// pass fails the run. The trace is read with `sc-wave` and paired with the flops and
        /// ports of the routed reference netlist by the register name rule; the classes are in
        /// `mapping.txt` of the folder. The replay of each trace is compared with the exact
        /// simulation of the routed netlist (the exact check), the propagation of `power.report`
        /// with the ports and flop outputs given and with the ports alone is compared with the
        /// replay per net and per group of power, and `OpenSTA` reads the gate-level and the RTL
        /// trace as a VCD (`rtl_error`, `rtl_sta`); the values are checked against `[[replay]]`
        /// of `bench/reference/timing.toml`.
        #[arg(long)]
        rtl_trace: bool,
        /// The stage bench: generated nets (`sc_testdata::stage_nets`, sky130, 288 nets of a
        /// fixed seed) timed by `OpenROAD` (its own parasitic estimate, and our SPEF), the timer
        /// and each caller's stage model (`StageCalc`, the one-stage tree), compared per edge
        /// and term against the limits of `[stages]` in `bench/reference/timing.toml`. Needs
        /// `nix develop .#ref` and takes no `--design`, `--set` or `--corner`.
        #[arg(long)]
        stages: bool,
        /// With `--stages`: also write the summary to `bench/results/timing-stages/` (a tree
        /// without changes and a HEAD reachable from `origin/main`).
        #[arg(long)]
        record: bool,
        /// How well the synthesis-time timing models predict the placed result
        /// (`src/timing/predict.rs`): the netlist of the step `remap` of the graded runs of
        /// `ibex.minimal` (8000 ps), `cvfpu.fp32_fma` (20000 ps) and `serial_link.default` (3500 ps)
        /// timed under each candidate model, against the final netlist of the same run timed
        /// as the flow times it, matched by instance path and through buffers. Starts the runs
        /// (`bench corpus pnr --front-at ... --keep-steps uniquify,remap`) when `--sweep` names
        /// none. `--design` picks designs from those three or from `ROLE_DESIGNS` (`cv32e40p.default`, `spi_host.default`, whose role-net error is the measurement of `datapath.timer_error`); `--record` writes
        /// `bench/results/timing-predict/`. Needs `nix develop .#ref`.
        #[arg(long, conflicts_with_all = ["stages", "power", "simulate", "rtl_trace", "set", "corners", "parasitics"])]
        predict: bool,
        /// The timer of `siliconcraft` against the judge on the final netlist of one `bench corpus pnr
        /// --front-at` run (`src/timing/placed.rs`): `DIR` is its folder
        /// (`<sweep>/<variant>/front-at-<ps>`). The checkpoint of `front_grt` is read by
        /// `timing.report` (`correlate`, Steiner wires, the kit RC of the run) and `OpenROAD`
        /// times `front.def` as the front judge does; prints the worst slack of both, the offset
        /// of every endpoint and of the 20 worst of each side, and the rank correlation near the
        /// critical range. Needs `nix develop .#ref`.
        #[arg(long, value_name = "DIR", conflicts_with_all = ["stages", "power", "simulate", "rtl_trace", "set", "corners", "parasitics", "predict", "designs"])]
        placed: Option<PathBuf>,
        /// With `--placed`: also print the sizing model of `sc-size` (the fitted Liberty lines
        /// with continuous sizes, the Steiner trees of the timer) against the timer and the judge
        /// per stage and per endpoint on the final netlist, and against the timer on the netlist
        /// of `repair` when the run kept it (`--keep-steps uniquify,remap,repair`).
        #[arg(long, requires = "placed")]
        bound: bool,
        /// With `--placed`: print the datapath regions of the final netlist instead of the
        /// judge comparison: per region (the `dp_region` tags of the instances) its cells,
        /// area, the worst and best slack of its result nets and the arrival spread at its
        /// operands, timed on the placed Steiner wires, next to the estimate and the skip
        /// reason of the stage `datapath` (the row of the sweep file). No judge is run.
        #[arg(long, requires = "placed")]
        regions: bool,
        /// With `--predict`: the folder of an earlier `--front-at` sweep (`out/corpus/
        /// <stamp>-sc-frontat-sky130`) whose runs kept `uniquify` and `remap`.
        #[arg(long, requires = "predict", value_name = "DIR")]
        sweep: Option<PathBuf>,
        /// With `--predict`: threads of the timers and of the runs it starts (default: the
        /// physical cores).
        #[arg(long, requires = "predict")]
        threads: Option<usize>,
        /// With `--stages`: print the `[stages]` limits of this run (5 percent above the
        /// measured numbers) instead of checking them.
        #[arg(long, requires = "stages")]
        print_limits: bool,
        /// With `--stages`: the clock-tree column alone, on the checkpoint of a design after
        /// `cts.build` (`NAME=FILE` or `FILE`; repeatable): every stage of the built trees timed
        /// by the stage model of `cts.build` against the timer (propagated clocks, Steiner wires,
        /// the kit RC), per stage from the timer's input slews, and per register chained from
        /// the root. Needs no reference tool.
        #[arg(long = "clock-tree", value_name = "[NAME=]FILE", requires = "stages")]
        clock_tree: Vec<String>,
    },
    /// The buffered-net model of the timer (`timing.buffered`) against the real buffer trees of
    /// The stage `buffer` on corpus designs (sky130): the signed per-sink delay and slew error
    /// binned by length, fanout, driver slew and drive class, the worst, second- and third-worst
    /// sink per net, buffers and area, the jump at the selection switch, the variants side by
    /// side, the ranking of the nets by slack, the selection against the nets that got a tree,
    /// and Alpert's points. The checkpoints come from `bench corpus pnr` (run here). Needs
    /// `nix develop .#synth`; run in a release build. Not part of CI.
    BufferedModel {
        /// A corpus variant; repeatable. `cva6.default` and `snitch_cluster.minimal` when none.
        #[arg(long = "design", value_name = "ID")]
        designs: Vec<String>,
        /// The technology kit.
        #[arg(long, value_enum, default_value = "sky130")]
        kit: crate::pulp::kit::Kit,
        /// A knob for the timers and the stage `buffer` (`NAME=VALUE`); repeatable. With a knob set
        /// the limits are not checked.
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// A measurement point: `trial` (the unbuffered netlist at the stage `buffer`'s trial
        /// placement) or `committed` (after global placement, trees stripped); repeatable.
        /// Both when none is given.
        #[arg(long = "point", value_name = "POINT")]
        points: Vec<String>,
        /// Leave out the reference column with the repair rounds.
        #[arg(long)]
        no_repair: bool,
        /// A folder of an earlier `bench corpus pnr` run (`out/corpus/<sweep>`) that
        /// holds the kept checkpoints; the flow is not run.
        #[arg(long, value_name = "DIR")]
        sweep: Option<PathBuf>,
        /// Threads of the pool.
        #[arg(long, default_value_t = 16)]
        threads: usize,
        /// The folder of the JSON rows (`target/bench/buffered-model/` when omitted).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
    },
    /// Bytes per cell of the Bit IR (as it is, and with every instance copied into one module)
    /// against the place and route database: file size, heap after load and its
    /// peak, serialised bytes and row counts of the checkpoints of `lower`, `opt`, `map`, `ties` and `global` of
    /// `bench corpus pnr` (run here up to global placement). Needs `nix develop .#synth`; run in
    /// a release build. Not part of CI.
    Footprint {
        /// A corpus variant; repeatable. `cva6.default` and `snitch_cluster.minimal` when none.
        #[arg(long = "design", value_name = "ID")]
        designs: Vec<String>,
        /// The technology kit.
        #[arg(long, value_enum, default_value = "sky130")]
        kit: crate::pulp::kit::Kit,
        /// A knob for the flow (`NAME=VALUE`); repeatable.
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// A folder of an earlier `bench corpus pnr` run (`out/corpus/<sweep>`) that
        /// holds the kept checkpoints; the flow is not run.
        #[arg(long, value_name = "DIR")]
        sweep: Option<PathBuf>,
        /// `run.threads` of the flow.
        #[arg(long, default_value_t = 16)]
        threads: usize,
        /// Do not build the flat copy of the Bit IR.
        #[arg(long)]
        no_flat: bool,
        /// The last step of the flow (`lower`, `opt`, `map`, `ties`, `global`); `global` when
        /// omitted.
        #[arg(long, value_name = "STEP")]
        stop: Option<String>,
        /// The folder of the JSON rows (`target/bench/footprint/` when omitted).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
    },
    /// The AIG volume and depth (ANDs and logic levels) of our flow after the stage `lower`,
    /// `dce`, `logic_opt` and at the map input, per module and flat, each
    /// plain and after recipe B (`&fraig -x; &dc2` of `yosys-abc`), against the AIGs of the
    /// reference script `bench/reference/aig.ys`, with the nets and pins of both final netlists.
    /// Needs `nix develop .#ref`; run in a release build. Not part of CI.
    AigStats {
        /// A corpus variant; repeatable. `cv32e40p.default` and `ibex.minimal` when none.
        #[arg(long = "design", value_name = "ID")]
        designs: Vec<String>,
        /// The technology kit.
        #[arg(long, value_enum, default_value = "sky130")]
        kit: crate::pulp::kit::Kit,
        /// `run.threads` of the flow and the workers of the per-module work.
        #[arg(long, default_value_t = 16)]
        threads: usize,
        /// The folder of the JSON rows (`target/bench/aig-stats/` when omitted).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
    },
    /// The isolated bench of the arithmetic catalogue. Adders: every candidate of
    /// `AdderArch::catalogue` built alone per width and arrival profile, checked against the sum,
    /// covered for delay by the region cover of the mapper with the M1 cell line of step 2, with
    /// delay, area, cells, levels, fanout, span and the prefix size and depth against Snir's bound
    /// and the published best known sizes. Multipliers: the AND array with Baugh-Wooley rows,
    /// radix-4 and radix-8 Booth (a bench row only), each with the Dadda tree, per width, signed
    /// and unsigned, checked against the integer product, with the counts of the tree and the row
    /// count against their published values. Needs `SC_SKY130_HD` and the LEF files of `SC_ORFS`
    /// (`nix develop .#synth`); minutes. Not part of CI.
    Arith {
        /// An operand width; repeatable. 8, 16, 24, 32, 53 and 64 when none.
        #[arg(long = "width", value_name = "BITS")]
        widths: Vec<usize>,
        /// The worker threads.
        #[arg(long, default_value_t = 16)]
        threads: usize,
        /// The folder of the JSON rows (`target/bench/arith/` when omitted).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
        /// Run the rows of the counter trees (Dadda, the arrival-driven tree and a Wallace tree
        /// with arrival ordering, an `n` by `n` array each, the tree alone) and write
        /// `trees.json`, in place of the adder rows.
        #[arg(long)]
        trees: bool,
        /// Run the rows of the final adder built from an arrival profile (the output profile of
        /// the counter tree of the `n` by `n` array and others, under a fanout bound and with no
        /// wire tracks) against the regular forms within the same bounds, and write
        /// `profiles.json`, in place of the adder rows.
        #[arg(long)]
        profiles: bool,
    },
    /// Our mapper against the ABC mapper (`&nf`, plain and after `&dch -f`) on the identical cut,
    /// at the map output: the cell classes (by Liberty function) with count, area and pins per
    /// side, and what our inverters read. The cut is the literals that the stage `map` covers, written
    /// as AIGER; ABC reads a Liberty file cut down to our usable cells. Needs `nix develop .#ref`;
    /// run in a release build. Not part of CI.
    FlatMap {
        /// A corpus variant; repeatable (for example `ibex.full`, `cv32e40p.default`).
        #[arg(long = "design", value_name = "ID")]
        designs: Vec<String>,
        /// The technology kit.
        #[arg(long, value_enum, default_value = "sky130")]
        kit: crate::pulp::kit::Kit,
        /// `run.threads` of the flow and the workers of the per-module work.
        #[arg(long, default_value_t = 16)]
        threads: usize,
        /// The folder of the cuts, the ABC netlists and the JSON rows (`target/bench/flat-map/`
        /// when omitted).
        #[arg(long, value_name = "DIR")]
        out: Option<PathBuf>,
    },
    /// The speed of the timer through its Rust API on the largest pinned design and a generated
    /// netlist of a million cells: the full updates, an edit trace through the incremental
    /// update, `Timer::evaluate` and the memory per pin, against the targets and the numbers
    /// pinned in `bench/reference/timing-speed.toml`. Needs the netlist of `bench ref-synth
    /// --design ibex-small` for that design (`nix develop .#ref`); run in a release build.
    Timing {
        /// A design: `ibex-small`, `synth-1m` or `synth-<n>k`; repeatable. The pinned designs
        /// when none is given.
        #[arg(long = "design", value_name = "NAME")]
        designs: Vec<String>,
        /// `gen` generates a trace from `--seed`; otherwise the path of a trace file.
        #[arg(long, default_value = "gen")]
        trace: String,
        /// The seed of a generated trace.
        #[arg(long, default_value_t = crate::timing::bench::SEED)]
        seed: u64,
        /// The steps of a generated trace. The pinned number of the design, or 1000.
        #[arg(long)]
        steps: Option<usize>,
        /// Runs of each measurement; the best counts.
        #[arg(long, default_value_t = 3)]
        repeat: usize,
        /// A knob for the measurement, `NAME=VALUE`; repeatable. The reference is not checked.
        #[arg(long = "set", value_name = "NAME=VALUE")]
        set: Vec<String>,
        /// One measurement per value of a knob, `NAME=V1,V2,...`. The reference is not checked.
        #[arg(long, value_name = "NAME=V1,V2")]
        sweep: Option<String>,
        /// Threads of the pool (the targets are for 16).
        #[arg(long, default_value_t = 16)]
        threads: usize,
        /// Write the generated trace here.
        #[arg(long, value_name = "FILE")]
        write_trace: Option<PathBuf>,
        /// Print the `[[design]]` blocks of the measured numbers, for the reference file.
        #[arg(long)]
        pin: bool,
        /// Measure how far back a reader of the change log asks before a rebuild is cheaper.
        #[arg(long)]
        change_log: bool,
        /// Only `Timer::evaluate`: each resize of the trace is evaluated this many times on
        /// the unchanged timer, for a profiler.
        #[arg(long, value_name = "REPS")]
        evaluate_only: Option<usize>,
    },
    /// The trade-off of `timing.pd_degree` and `timing.pd_alpha` on a placed design: wirelength
    /// and Elmore delay of Prim-Dijkstra trees against FLUTE trees, and the time to build them.
    /// Needs the netlist of `bench ref-synth --design ibex-small` for that design; run in a
    /// release build.
    SteinerPd {
        /// A design: `ibex-small` or `synth-<n>k`; repeatable. `ibex-small` when none is given.
        #[arg(long = "design", value_name = "NAME")]
        designs: Vec<String>,
        /// Runs of each time measurement; the best counts.
        #[arg(long, default_value_t = 5)]
        repeat: usize,
    },
    /// The RTL benchmark corpus (`bench/corpus/rtl-bench.toml`, `SC_RTL_BENCH`):
    /// generate or check the manifest, and run the elaboration targets. Results are tracking
    /// only and go to `target/bench/corpus/`, or with `--record` to `bench/results/corpus/`.
    Corpus {
        #[command(subcommand)]
        action: crate::pulp::Action,
    },
}

/// Where the reference numbers come from.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub citation: String,
    pub doi: String,
    pub table: String,
    pub metric: String,
    pub unit: String,
    /// The number `hpwl.pl` prints divided by the table value.
    pub scale: f64,
}

/// The reference value of one benchmark.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub hpwl: f64,
}

/// The pinned reference table.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reference {
    pub source: Source,
    pub benchmark: BTreeMap<String, Entry>,
}

/// Parses and checks a reference table.
fn parse_reference(text: &str) -> Result<Reference> {
    let r: Reference = toml::from_str(text).context("bad reference table")?;
    let s = &r.source;
    for (key, v) in [
        ("citation", &s.citation),
        ("doi", &s.doi),
        ("table", &s.table),
        ("metric", &s.metric),
        ("unit", &s.unit),
    ] {
        if v.trim().is_empty() {
            bail!("reference table: source.{key} is empty");
        }
    }
    for name in NAMES {
        let e = r
            .benchmark
            .get(name)
            .with_context(|| format!("reference table: benchmark {name} is missing"))?;
        if !(e.hpwl.is_finite() && e.hpwl > 0.0) {
            bail!("reference table: {name} hpwl {} is not positive", e.hpwl);
        }
    }
    if let Some(extra) = r.benchmark.keys().find(|k| !NAMES.contains(&k.as_str())) {
        bail!("reference table: unknown benchmark {extra}");
    }
    if !(s.scale.is_finite() && s.scale > 0.0) {
        bail!("reference table: source.scale {} is not positive", s.scale);
    }
    Ok(r)
}

/// The reference table, or `None` (with a printed note) when the file is missing.
pub(crate) fn load_reference(root: &Path) -> Result<Option<Reference>> {
    let path = root.join(REFERENCE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("note: {REFERENCE} does not exist; no reference HPWL to compare with");
            return Ok(None);
        }
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
    };
    parse_reference(&text)
        .with_context(|| path.display().to_string())
        .map(Some)
}

/// The files of the benchmark `name` in `dir`: the `.aux` and every file it names.
pub(crate) fn benchmark_files(dir: &Path, name: &str) -> Result<Vec<PathBuf>> {
    let bench = dir.join(name);
    let aux = bench.join(format!("{name}.aux"));
    let text =
        std::fs::read_to_string(&aux).with_context(|| format!("cannot read {}", aux.display()))?;
    let (_, names) = text
        .split_once(':')
        .with_context(|| format!("{}: no `:` in the aux file", aux.display()))?;
    let mut files = vec![aux];
    for f in names.split_whitespace() {
        let p = bench.join(f);
        if !p.is_file() {
            bail!("{name}: {} is missing", p.display());
        }
        files.push(p);
    }
    Ok(files)
}

/// The directory with the benchmarks: `SC_ISPD2005`, or the result of a nix build.
pub(crate) fn find_benchmarks(root: &Path) -> Result<PathBuf> {
    if let Some(d) = std::env::var_os("SC_ISPD2005") {
        return Ok(PathBuf::from(d));
    }
    let out = std::process::Command::new("nix")
        .args(["build", ".#ispd2005", "--no-link", "--print-out-paths"])
        .current_dir(root)
        .output()
        .context("cannot run `nix build .#ispd2005`")?;
    if !out.status.success() {
        bail!(
            "`nix build .#ispd2005` failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let path = String::from_utf8_lossy(&out.stdout);
    let line = path.lines().next().context("nix printed no output path")?;
    Ok(PathBuf::from(line.trim()))
}

/// The peak resident set size in KiB from `/proc/self/status`, where available.
fn peak_rss_kib() -> Option<u64> {
    let text = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = text.lines().find(|l| l.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// The counts `io.read_bookshelf` returns.
#[derive(Deserialize)]
struct Counts {
    nodes: u64,
    terminals: u64,
    nets: u64,
    pins: u64,
    rows: u64,
}

/// The file among `files` (the `.aux` and the files it names) with extension `ext`.
pub(crate) fn with_ext<'a>(files: &'a [PathBuf], ext: &str) -> Result<&'a Path> {
    files
        .iter()
        .find(|p| p.extension().is_some_and(|e| e == ext))
        .map(PathBuf::as_path)
        .with_context(|| format!("the aux file names no .{ext} file"))
}

/// A context with the library knobs at their defaults.
fn bench_ctx() -> Ctx {
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs()
        .into_iter()
        .chain(LibSyntheticKnobs::defs())
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx
}

/// Runs `io.read_bookshelf` on the benchmark `name`, with the placement from `pl` instead of the
/// benchmark's own `.pl`. The input paths are the ones the `.aux` file names; `scratch` gets the
/// compiled library.
fn read_benchmark(
    reg: &Registry,
    ctx: &mut Ctx,
    files: &[PathBuf],
    name: &str,
    pl: &Path,
    scratch: &Path,
) -> Result<serde_json::Value> {
    let f = |ext: &str| with_ext(files, ext);
    let params = json!({
        "nodes": f("nodes")?, "nets": f("nets")?, "pl": pl, "scl": f("scl")?,
        "wts": f("wts")?, "sclib": scratch.join(format!("{name}.sclib")),
    });
    reg.command("io.read_bookshelf")
        .context("io.read_bookshelf is not registered")?
        .run_json(ctx, params)
        .map_err(|d| anyhow::anyhow!("{name}: {}", d.message))
}

/// Loads the benchmark `name` through `io.read_bookshelf` and prints its counts and load time.
fn load_one(reg: &Registry, dir: &Path, name: &str) -> Result<()> {
    let files = benchmark_files(dir, name)?;
    let tmp = tempfile::tempdir().context("cannot make a temporary directory")?;
    let mut ctx = bench_ctx();
    #[allow(
        clippy::disallowed_methods,
        reason = "the load time is a printed measurement, not a result"
    )]
    let start = Instant::now();
    let pl = with_ext(&files, "pl")?;
    let out = read_benchmark(reg, &mut ctx, &files, name, pl, tmp.path())?;
    let secs = start.elapsed().as_secs_f64();
    let c: Counts = serde_json::from_value(out)
        .with_context(|| format!("{name}: unexpected io.read_bookshelf output"))?;
    println!(
        "{name}: nodes {} terminals {} nets {} pins {} rows {} load {secs:.2} s",
        c.nodes, c.terminals, c.nets, c.pins, c.rows,
    );
    Ok(())
}

/// The core area of an `.scl` file as `(x_lo, y_lo, x_hi, y_hi)`: the union of its rows.
fn core_area(scl: &str) -> Result<(u64, u64, u64, u64)> {
    let (mut x_lo, mut y_lo, mut x_hi, mut y_hi) = (u64::MAX, u64::MAX, 0, 0);
    let (mut coord, mut height, mut spacing) = (0, 0, 1);
    for line in scl.lines() {
        let t: Vec<&str> = line
            .split(|c: char| c == ':' || c.is_whitespace())
            .filter(|w| !w.is_empty())
            .collect();
        let num = |i: usize| t.get(i).and_then(|w| w.parse::<u64>().ok());
        match t.first().copied() {
            Some("Coordinate") => coord = num(1).context("bad Coordinate")?,
            Some("Height") => height = num(1).context("bad Height")?,
            Some("Sitespacing") => spacing = num(1).context("bad Sitespacing")?,
            Some("SubrowOrigin") => {
                let origin = num(1).context("bad SubrowOrigin")?;
                let sites = num(3).context("bad NumSites")?;
                x_lo = x_lo.min(origin);
                x_hi = x_hi.max(origin + sites * spacing);
                y_lo = y_lo.min(coord);
                y_hi = y_hi.max(coord + height);
            }
            _ => {}
        }
    }
    if x_lo >= x_hi || y_lo >= y_hi {
        bail!("the .scl file has no rows");
    }
    Ok((x_lo, y_lo, x_hi, y_hi))
}

/// The splitmix64 generator (Steele, Lea, Flood, OOPSLA 2014) at `index`.
pub(crate) fn splitmix64(index: u64) -> u64 {
    let mut z = index.wrapping_add(1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A deterministic non-trivial `.pl`: every movable entry of `pl` goes to an integer position
/// inside `area`, taken from `splitmix64` of its index; the other lines are kept.
fn derive_pl(pl: &str, area: (u64, u64, u64, u64)) -> String {
    let (x_lo, y_lo, x_hi, y_hi) = area;
    let mut out = String::new();
    let mut index = 0_u64;
    for line in pl.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        if w.len() < 3 || w[0].starts_with('#') || w[0] == "UCLA" || line.contains("/FIXED") {
            out.push_str(line);
        } else {
            let h = splitmix64(index);
            index += 1;
            let x = x_lo + (h >> 32) % (x_hi - x_lo);
            let y = y_lo + (h & 0xFFFF_FFFF) % (y_hi - y_lo);
            let _ = write!(out, "{} {x} {y} : N", w[0]);
        }
        out.push('\n');
    }
    out
}

/// Reads the benchmark `name` with the placement `pl`, writes it with `io.write_bookshelf` and
/// returns `hpwl.pl` of `pl` and of the written `.pl`.
fn round_trip(reg: &Registry, dir: &Path, name: &str, pl: &Path) -> Result<(f64, f64, f64)> {
    let files = benchmark_files(dir, name)?;
    let tmp = tempfile::tempdir().context("cannot make a temporary directory")?;
    let mut ctx = bench_ctx();
    read_benchmark(reg, &mut ctx, &files, name, pl, tmp.path())?;
    let _ = ctx.env.events.take_sorted();
    reg.command("place.check")
        .context("place.check is not registered")?
        .run_json(&mut ctx, json!({"require": "report"}))
        .map_err(|d| anyhow::anyhow!("{name}: place.check: {}", d.message))?;
    let (_, metrics) = ctx.env.events.take_sorted();
    let ours = metrics
        .iter()
        .find(|m| m.name == "place.hpwl.dbu")
        .map(|m| m.value)
        .context("place.check wrote no place.hpwl.dbu")?;
    let out = tmp.path().join("out");
    std::fs::create_dir(&out).context("cannot make the output folder")?;
    let g = |ext: &str| out.join(format!("{name}.{ext}"));
    reg.command("io.write_bookshelf")
        .context("io.write_bookshelf is not registered")?
        .run_json(
            &mut ctx,
            json!({
                "aux": g("aux"), "nodes": g("nodes"), "nets": g("nets"), "pl": g("pl"),
                "scl": g("scl"),
            }),
        )
        .map_err(|d| anyhow::anyhow!("{name}: io.write_bookshelf: {}", d.message))?;
    let bench = dir.join(name);
    Ok((
        crate::place::contest::hpwl(&bench, pl)?,
        crate::place::contest::hpwl(&bench, &g("pl"))?,
        ours,
    ))
}

/// Runs `hpwl.pl` before and after the `io.read_bookshelf`, `io.write_bookshelf` round trip,
/// on the benchmark's own `.pl` and on a derived non-trivial one (the original places every
/// movable cell at the origin). Fails when a pair differs or when the derived number equals the
/// original one, so the writer keeps the contest convention and the check is not vacuous.
fn contest_check(
    reg: &Registry,
    dir: &Path,
    name: &str,
    reference: Option<&Reference>,
) -> Result<()> {
    let files = benchmark_files(dir, name)?;
    let original_pl = with_ext(&files, "pl")?;
    let area = core_area(&std::fs::read_to_string(with_ext(&files, "scl")?)?)?;
    let derived_text = derive_pl(&std::fs::read_to_string(original_pl)?, area);
    let tmp = tempfile::tempdir().context("cannot make a temporary directory")?;
    let derived_pl = tmp.path().join(format!("{name}.pl"));
    std::fs::write(&derived_pl, derived_text).context("cannot write the derived .pl")?;
    let mut numbers = Vec::new();
    for (label, pl) in [("original", original_pl), ("derived", derived_pl.as_path())] {
        let (before, after, ours) = round_trip(reg, dir, name, pl)?;
        println!(
            "{name}: hpwl.pl on the {label} .pl {before}, after the round trip {after}, ours {ours}"
        );
        if !crate::place::ispd::equal_to_printed(ours, before) {
            bail!("{name}: our HPWL {ours} of the {label} .pl differs from hpwl.pl {before}");
        }
        if before.to_bits() != after.to_bits() {
            bail!("{name}: the round trip of the {label} .pl changed the hpwl.pl number");
        }
        numbers.push(before);
    }
    if numbers[0].to_bits() == numbers[1].to_bits() {
        bail!(
            "{name}: the derived .pl gives the hpwl.pl number of the original; the check is vacuous"
        );
    }
    println!("{name}: the round trip keeps the hpwl.pl number");
    let report = crate::place::contest::legal(&dir.join(name), original_pl)?;
    println!(
        "{name}: legal2.pl on the original .pl, errors by type 0..3: {:?} (legal: {})",
        report.errors_by_type,
        report.is_legal()
    );
    if let (Some(r), Some(e)) = (reference, reference.and_then(|r| r.benchmark.get(name))) {
        println!(
            "{name}: table value {}; hpwl.pl of the original .pl / scale {} = {:.2} (not a placement result)",
            e.hpwl,
            r.source.scale,
            numbers[0] / r.source.scale
        );
    }
    Ok(())
}

/// The benchmarks to run: all of them, or the one named by `only`.
pub(crate) fn selected(only: Option<&str>) -> Result<Vec<&'static str>> {
    match only {
        None => Ok(NAMES.to_vec()),
        Some(n) => match NAMES.iter().find(|k| **k == n) {
            Some(k) => Ok(vec![*k]),
            None => bail!(
                "unknown benchmark `{n}`; expected one of {}",
                NAMES.join(", ")
            ),
        },
    }
}

/// `bench sec`: the sign-off check of a design, or the check of the clock gate model.
fn sec(root: &Path, suite: &Suite) -> Result<()> {
    match suite {
        Suite::Sec {
            model_check: true, ..
        } => crate::ref_designs::model_check(root),
        Suite::Sec {
            design: Some(design),
            netlist,
            timeout,
            negative_control,
            ..
        } => crate::ref_designs::sec_command(
            root,
            design,
            netlist.as_deref(),
            *timeout,
            *negative_control,
        ),
        _ => bail!("`bench sec` needs --design or --model-check"),
    }
}

#[allow(clippy::too_many_lines, reason = "one arm per suite")]
pub fn run(root: &Path, suite: &Suite) -> Result<()> {
    let (load, only, contest) = match suite {
        Suite::Ispd2005 {
            place: Some(names), ..
        } => return crate::place::ispd::run(root, names),
        Suite::Ispd2005 {
            place_determinism: Some(name),
            ..
        } => return crate::place::ispd::determinism(root, name),
        Suite::Ispd2005 {
            place_sweep: Some(names),
            ..
        } => return crate::place::ispd::sweep(root, names),
        Suite::Ispd2005 {
            load,
            only,
            contest_check,
            ..
        } => (load, only, contest_check),
        Suite::Ispd2008 {
            only,
            iterations,
            no_eval,
            keep,
            read_only,
            quick,
            from_stage,
            to_stage,
            state_dir,
            engine,
            curve,
        } => {
            return crate::ispd08::run(
                root,
                &crate::ispd08::Options {
                    only: if *quick && only.is_empty() {
                        crate::ispd08::QUICK
                            .iter()
                            .map(|n| (*n).to_owned())
                            .collect()
                    } else {
                        only.clone()
                    },
                    iterations: *iterations,
                    no_eval: *no_eval,
                    keep: keep.clone(),
                    read_only: *read_only,
                    from_stage: *from_stage,
                    to_stage: *to_stage,
                    state_dir: root.join(state_dir),
                    engine: engine.clone(),
                    curve: *curve,
                },
            );
        }
        Suite::Ispd2024 {
            only,
            iterations,
            no_eval,
            keep,
            engine,
            schedule,
            estimate_only,
            trees,
        } => {
            return crate::ispd24::run(&crate::ispd24::Options {
                only: only.clone(),
                iterations: *iterations,
                no_eval: *no_eval,
                keep: keep.clone(),
                engine: engine.clone(),
                schedule: schedule.clone(),
                estimate_only: *estimate_only,
                min_length_trees: trees == "min-length",
            });
        }
        Suite::RefTools => return crate::reference::run(),
        Suite::RefSynth {
            designs,
            sec_timeout,
        } => return crate::ref_synth::run(root, designs, *sec_timeout),
        Suite::Sec { .. } => return sec(root, suite),
        Suite::SynthArea { designs } => return crate::synth_area::run(root, designs),
        Suite::Upload(o) => return crate::bench_upload::run(root, o),
        Suite::Rows(o) => return crate::bench_upload::rows(o),
        Suite::Probe(o) => return crate::bench_upload::probe(o),
        Suite::Snapshot(o) => return crate::bench_snapshot::run(o),
        Suite::Results { cmd } => return crate::result_store::command::run(root, cmd),
        Suite::SpefRoundtrip => return crate::spef_roundtrip::run(),
        Suite::PlaceEval {
            defs,
            sdc,
            kit,
            check_openroad,
            out,
            threads,
            timeout,
            mem_cap_gib,
            macros,
            route,
            regions,
            iterations,
            place_logs,
        } => {
            let route = match route {
                Some(level) => Some(crate::place_eval::route::run::RouteOptions {
                    level: *level,
                    regions: regions
                        .iter()
                        .map(|r| crate::place_eval::route::run::parse_region(r))
                        .collect::<anyhow::Result<_>>()?,
                    iterations: *iterations,
                    place_logs: place_logs
                        .iter()
                        .map(|l| crate::place_eval::route::run::parse_place_log(l))
                        .collect::<anyhow::Result<_>>()?,
                }),
                None => None,
            };
            return crate::place_eval::run(
                root,
                &crate::place_eval::Options {
                    defs: defs.clone(),
                    sdc: sdc.clone(),
                    kit: *kit,
                    check_openroad: *check_openroad,
                    out: out.clone(),
                    threads: *threads,
                    timeout_s: *timeout,
                    mem_cap_gib: *mem_cap_gib,
                    macros: macros.clone(),
                    route,
                },
            )
            .map(|_| ());
        }
        Suite::RouteEval {
            defs,
            sdc,
            kit,
            out,
            threads,
            timeout,
            mem_cap_gib,
            set,
            ours_only,
            max_layer,
            layer_adjustment,
            macros,
            openroad_iterations,
        } => {
            return crate::route_eval::run(
                root,
                &crate::route_eval::Options {
                    defs: defs.clone(),
                    sdc: sdc.clone(),
                    kit: *kit,
                    out: out.clone(),
                    threads: *threads,
                    timeout_s: *timeout,
                    mem_cap_gib: *mem_cap_gib,
                    sets: set.clone(),
                    ours_only: *ours_only,
                    max_layer: max_layer.clone(),
                    layer_adjustment: *layer_adjustment,
                    macros: macros.clone(),
                    openroad_iterations: *openroad_iterations,
                },
            )
            .map(|_| ());
        }
        Suite::SynthCompare {
            designs,
            threads,
            no_equiv,
            equiv_time,
            cpu_limit,
            record,
            sweep,
            set,
            fresh,
            reference,
            orfs_timeout,
            buffering,
        } => {
            return crate::synth_compare::run(
                root,
                &crate::synth_compare::Options {
                    designs: designs.clone(),
                    threads: threads.map_or_else(crate::pulp::host::physical_cores, |t| t.max(1)),
                    equiv: !*no_equiv,
                    equiv_time: *equiv_time,
                    cpu_limit_s: *cpu_limit,
                    record: *record,
                    sweep: sweep
                        .as_deref()
                        .map(crate::synth_compare::sweep::parse_factors)
                        .transpose()?,
                    sets: set.clone(),
                    fresh: *fresh,
                    reference: *reference,
                    orfs_timeout_s: *orfs_timeout,
                    buffering: *buffering,
                },
            );
        }
        Suite::RouteDetailed {
            defs,
            kit,
            threads,
            thread_counts,
            set,
            ours_only,
            reference_full,
            no_reference_route,
            no_our_route,
            our_guides,
            timeout_s,
            out,
        } => {
            return crate::route_detailed::run(
                root,
                &crate::route_detailed::Options {
                    defs: defs.clone(),
                    kit: *kit,
                    threads: *threads,
                    thread_counts: thread_counts.clone(),
                    sets: set.clone(),
                    ours_only: *ours_only,
                    reference_full: *reference_full,
                    no_reference_route: *no_reference_route,
                    no_our_route: *no_our_route,
                    our_guides: *our_guides,
                    timeout_s: *timeout_s,
                    out: out.clone(),
                },
            );
        }
        Suite::DrcCompare {
            def,
            kit,
            tech_lef,
            cell_lefs,
            inject,
            seed,
            threads,
            out,
            ours_only,
            timeout,
            mem_cap_gib,
            scope,
            far,
            power_grid,
        } => {
            return crate::drc_compare::run(
                root,
                &crate::drc_compare::Options {
                    def: def.clone(),
                    kit: *kit,
                    tech_lef: tech_lef.clone(),
                    cell_lefs: cell_lefs.clone(),
                    inject: *inject,
                    seed: *seed,
                    threads: *threads,
                    out: out.clone(),
                    ours_only: *ours_only,
                    timeout_s: *timeout,
                    mem_cap_gib: *mem_cap_gib,
                    scope: *scope,
                    far: *far,
                    power_grid: power_grid.clone(),
                },
            );
        }
        Suite::AntennaCompare {
            def,
            kit,
            tech_lef,
            cell_lefs,
            threads,
            out,
            report,
            ours_only,
            timeout,
            mem_cap_gib,
        } => {
            return crate::antenna_compare::run(
                root,
                &crate::antenna_compare::Options {
                    def: def.clone(),
                    kit: *kit,
                    tech_lef: tech_lef.clone(),
                    cell_lefs: cell_lefs.clone(),
                    threads: *threads,
                    out: out.clone(),
                    report: report.clone(),
                    ours_only: *ours_only,
                    timeout_s: *timeout,
                    mem_cap_gib: *mem_cap_gib,
                },
            );
        }
        Suite::DrcAsap7Fixture => {
            return crate::drc_compare::route_fixture(root, crate::drc_compare::Kit::Asap7, None);
        }
        Suite::DrcIhpFixture { flops } => {
            return crate::drc_compare::route_fixture(
                root,
                crate::drc_compare::Kit::Ihp,
                Some(*flops),
            );
        }
        Suite::Spice {
            stages,
            only,
            out,
            no_opensta,
        } => {
            return crate::spice::run(
                root,
                &crate::spice::Options {
                    stages: stages
                        .clone()
                        .unwrap_or_else(|| root.join("bench/reference/spice/stages.toml")),
                    only: only.clone(),
                    out: out.clone(),
                    no_opensta: *no_opensta,
                },
            );
        }
        Suite::TimingSpice {
            case,
            pdk,
            sclibs,
            sc,
            n,
            seed,
            mode,
            jobs,
            out,
            char_dir,
            check_cells,
            ratio,
            worst_paths,
            only,
            save_waves,
            replay,
            rescore,
            net_model,
            scale_r,
            opensta,
            no_sink_floor,
            prepare_def,
            sdc,
            propagated,
        } => {
            if let Some(dir) = replay {
                return crate::spice::replay::run(dir);
            }
            let sclibs = crate::spice::run::libs(root, *pdk, sclibs, sc.as_deref())?;
            if let Some(dir) = rescore {
                let opts = crate::spice::run::Options {
                    net_model: *net_model,
                    case: case.clone(),
                    pdk: *pdk,
                    sclibs,
                    n: *n,
                    seed: *seed,
                    mode: *mode,
                    jobs: *jobs,
                    out: out.clone(),
                    char_dir: char_dir.clone(),
                    check_cells: Vec::new(),
                    ratio: false,
                    worst_paths: *worst_paths,
                    only: Vec::new(),
                    save_waves: false,
                    sink_floor: !*no_sink_floor,
                    scale_r: *scale_r,
                    opensta: *opensta,
                };
                return crate::spice::run::rescore(root, &opts, dir);
            }
            if let (Some(def), Some(sdc), Some(case)) = (prepare_def, sdc, case) {
                return crate::spice::run::prepare_case(
                    root,
                    *pdk,
                    def,
                    sdc,
                    &sclibs,
                    case,
                    *propagated,
                );
            }
            return crate::spice::run::run(
                root,
                &crate::spice::run::Options {
                    net_model: *net_model,
                    case: case.clone(),
                    pdk: *pdk,
                    sclibs,
                    n: *n,
                    seed: *seed,
                    mode: *mode,
                    jobs: *jobs,
                    out: out.clone(),
                    char_dir: char_dir.clone(),
                    check_cells: check_cells.clone(),
                    ratio: *ratio,
                    worst_paths: *worst_paths,
                    only: only.clone(),
                    save_waves: *save_waves,
                    sink_floor: true,
                    scale_r: *scale_r,
                    opensta: *opensta,
                },
            );
        }
        Suite::CtsCompare {
            defs,
            sdc,
            kit,
            out,
            threads,
            timeout,
            mem_cap_gib,
            set,
            ours_only,
            no_refine,
            macros,
        } => {
            return crate::cts_compare::run(
                root,
                &crate::cts_compare::Options {
                    defs: defs.clone(),
                    sdc: sdc.clone(),
                    kit: *kit,
                    out: out.clone(),
                    threads: *threads,
                    timeout_s: *timeout,
                    mem_cap_gib: *mem_cap_gib,
                    set: set.clone(),
                    ours_only: *ours_only,
                    refine: !*no_refine,
                    macros: macros.clone(),
                },
            )
            .map(|_| ());
        }
        Suite::CtsAttr {
            checkpoint,
            kit,
            threads,
            set,
            no_refine,
            repair,
            out,
            timeout,
            mem_cap_gib,
        } => {
            return crate::cts_attr::run(
                root,
                &crate::cts_attr::Options {
                    checkpoint: checkpoint.clone(),
                    kit: *kit,
                    threads: *threads,
                    timeout_s: *timeout,
                    mem_cap_gib: *mem_cap_gib,
                    set: set.clone(),
                    no_refine: *no_refine,
                    repair: *repair,
                    out: out.clone(),
                },
            )
            .map(|_| ());
        }
        Suite::DefRoundtrip { update_fixture } => {
            return crate::def_roundtrip::run(root, *update_fixture);
        }
        Suite::RefPnr {
            design,
            variant,
            run_dir,
            netlist,
            sdc,
            top,
            kit,
            utilisation,
            timeout,
            mem_cap_gib,
            threads,
            route,
        } => {
            return crate::ref_pnr::run(
                root,
                &crate::ref_pnr::Options {
                    design: design.clone(),
                    variant: variant.clone(),
                    run_dir: run_dir.clone(),
                    netlist: netlist.clone(),
                    sdc: sdc.clone(),
                    top: top.clone(),
                    kit: *kit,
                    utilisation: *utilisation,
                    timeout_s: *timeout,
                    mem_cap_gib: *mem_cap_gib,
                    threads: *threads,
                    route: *route,
                },
            );
        }
        Suite::Corpus { action } => return crate::pulp::run(root, action),
        Suite::Timing {
            designs,
            trace,
            seed,
            steps,
            repeat,
            set,
            sweep,
            write_trace,
            threads,
            pin,
            change_log,
            evaluate_only,
        } => {
            let o = crate::timing::bench::Opts {
                designs: designs.clone(),
                trace: trace.clone(),
                seed: *seed,
                steps: *steps,
                repeat: *repeat,
                set: set.clone(),
                sweep: sweep.clone(),
                write_trace: write_trace.clone(),
                threads: *threads,
                pin: *pin,
                change_log: *change_log,
                evaluate_only: *evaluate_only,
            };
            return crate::timing::bench::run(root, &o, &crate::ALLOC);
        }
        Suite::SteinerPd { designs, repeat } => {
            return crate::timing::steiner::run(root, designs, *repeat);
        }
        Suite::BufferedModel {
            designs,
            kit,
            set,
            points,
            no_repair,
            sweep,
            threads,
            out,
        } => {
            return crate::buffered::run(
                root,
                &crate::buffered::Opts {
                    designs: designs.clone(),
                    kit: *kit,
                    set: set.clone(),
                    points: points.clone(),
                    no_repair: *no_repair,
                    sweep: sweep.clone(),
                    threads: *threads,
                    out: out.clone(),
                },
            );
        }
        Suite::Footprint {
            designs,
            kit,
            set,
            sweep,
            threads,
            no_flat,
            stop,
            out,
        } => {
            return crate::footprint::run(
                root,
                &crate::footprint::Opts {
                    designs: designs.clone(),
                    kit: *kit,
                    set: set.clone(),
                    sweep: sweep.clone(),
                    threads: *threads,
                    no_flat: *no_flat,
                    stop: stop.clone(),
                    out: out.clone(),
                },
            );
        }
        Suite::Arith {
            widths,
            threads,
            out,
            trees,
            profiles,
        } => {
            return crate::arith_bench::run(
                root,
                &crate::arith_bench::Opts {
                    widths: if widths.is_empty() {
                        crate::arith_bench::WIDTHS.to_vec()
                    } else {
                        widths.clone()
                    },
                    threads: *threads,
                    out: out.clone(),
                    trees: *trees,
                    profiles: *profiles,
                },
            );
        }
        Suite::AigStats {
            designs,
            kit,
            threads,
            out,
        } => {
            return crate::aig_stats::run(
                root,
                &crate::aig_stats::Opts {
                    designs: designs.clone(),
                    kit: *kit,
                    threads: *threads,
                    out: out.clone(),
                },
            );
        }
        Suite::FlatMap {
            designs,
            kit,
            threads,
            out,
        } => {
            return crate::flat_map::run(
                root,
                &crate::flat_map::Opts {
                    designs: designs.clone(),
                    kit: *kit,
                    threads: *threads,
                    out: out.clone(),
                },
            );
        }
        Suite::TimingCorrelate {
            designs,
            set,
            corners,
            parasitics,
            power,
            simulate,
            rtl_trace,
            stages,
            record,
            predict,
            placed,
            bound,
            regions,
            sweep,
            threads,
            print_limits,
            clock_tree,
        } => {
            if let Some(dir) = placed {
                if *regions {
                    return crate::timing::placed_regions(root, dir);
                }
                return crate::timing::placed_run(root, dir, *bound);
            }
            if *predict {
                return crate::timing::predict_run(
                    root,
                    &crate::timing::PredictMode {
                        record: *record,
                        sweep: sweep.clone(),
                        designs: designs.clone(),
                        threads: threads.unwrap_or_else(|| {
                            usize::try_from(crate::pulp::host::physical_cores()).unwrap_or(1)
                        }),
                    },
                );
            }
            if *record && !*stages {
                anyhow::bail!("--record needs --stages or --predict");
            }
            let stages = stages.then(|| crate::timing::stage_bench::Mode {
                record: *record,
                print_limits: *print_limits,
                clock_trees: clock_tree
                    .iter()
                    .map(|a| match a.split_once('=') {
                        Some((n, f)) => (n.to_owned(), PathBuf::from(f)),
                        None => (
                            Path::new(a)
                                .file_stem()
                                .map_or_else(|| a.clone(), |s| s.to_string_lossy().into_owned()),
                            PathBuf::from(a),
                        ),
                    })
                    .collect(),
            });
            if *rtl_trace {
                let other = *power || *simulate || *parasitics != ParasiticsKind::Estimated;
                return crate::timing::run_rtl_trace(root, designs, set, corners, other);
            }
            return crate::timing::run(
                root,
                designs,
                set,
                corners,
                *parasitics,
                *power,
                *simulate,
                stages,
            );
        }
    };
    if let Some(name) = contest {
        let name = selected(Some(name))?[0];
        let dir = find_benchmarks(root)?;
        let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false))
            .map_err(|d| anyhow::anyhow!("registry: {}", d.message))?;
        let reference = load_reference(root)?;
        return contest_check(&reg, &dir, name, reference.as_ref());
    }
    let names = selected(only.as_deref())?;
    let dir = find_benchmarks(root)?;
    let reference = load_reference(root)?;
    let mut failed: Vec<String> = Vec::new();
    for name in names.iter().copied() {
        match benchmark_files(&dir, name) {
            Ok(files) => match reference.as_ref().and_then(|r| r.benchmark.get(name)) {
                Some(e) => println!(
                    "{name}: {} files present, reference HPWL {}",
                    files.len(),
                    e.hpwl
                ),
                None => println!("{name}: {} files present", files.len()),
            },
            Err(e) => {
                println!("{name}: FAILED: {e:#}");
                failed.push(name.to_owned());
            }
        }
    }
    if let Some(r) = &reference {
        println!(
            "reference: {}, {} ({})",
            r.source.citation, r.source.table, r.source.unit
        );
    }
    if *load {
        let reg = Registry::standard(&BuildId::from_parts("0.0.0", None, false))
            .map_err(|d| anyhow::anyhow!("registry: {}", d.message))?;
        for name in names.iter().copied() {
            if let Err(e) = load_one(&reg, &dir, name) {
                println!("{name}: FAILED: {e:#}");
                if !failed.iter().any(|f| f == name) {
                    failed.push(name.to_owned());
                }
            }
        }
        if let Some(kib) = peak_rss_kib() {
            println!("peak resident set size of the loads above: {kib} KiB");
        }
    }
    if !failed.is_empty() {
        bail!(
            "{} benchmark(s) failed: {}",
            failed.len(),
            failed.join(", ")
        );
    }
    Ok(())
}

/// The stage named on the command line of `bench ispd2008`.
fn parse_stage(s: &str) -> Result<crate::ispd08::stage::Stage, String> {
    crate::ispd08::stage::Stage::parse(s).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    use clap::Parser as _;

    /// A standalone parser for `Suite`, so its `clap` option groups (`conflicts_with_all`,
    /// `requires_all`, `required_unless_present`) are tested without the full `Cli`.
    #[derive(clap::Parser)]
    struct RefPnrCli {
        #[command(subcommand)]
        suite: Suite,
    }

    fn parse_ref_pnr(args: &[&str]) -> std::result::Result<(), clap::Error> {
        RefPnrCli::try_parse_from(std::iter::once("bench").chain(args.iter().copied())).map(|_| ())
    }

    /// `place-eval` needs a DEF, the SDC and the kit, and takes several DEFs; a mutation that
    /// drops `required` from `--def` makes the first case parse.
    #[test]
    fn place_eval_needs_a_def_the_sdc_and_the_kit() {
        let e = parse_ref_pnr(&["place-eval", "--sdc", "c.sdc", "--kit", "sky130"]).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::MissingRequiredArgument);
        let e = parse_ref_pnr(&["place-eval", "--def", "a.def", "--kit", "sky130"]).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::MissingRequiredArgument);
        let e = parse_ref_pnr(&["place-eval", "--def", "a.def", "--sdc", "c.sdc"]).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::MissingRequiredArgument);
        assert!(
            parse_ref_pnr(&[
                "place-eval",
                "--def",
                "ours=a.def",
                "--def",
                "b.def",
                "--sdc",
                "c.sdc",
                "--kit",
                "asap7",
                "--check-openroad"
            ])
            .is_ok()
        );
    }

    /// Exactly one of `--design` or the `--netlist`/`--sdc`/`--top` trio is required; proved by
    /// a mutation that drops `required_unless_present` from `netlist`, which would make the
    /// first case (no argument at all) parse.
    #[test]
    fn ref_pnr_needs_design_or_the_netlist_trio() {
        let e = parse_ref_pnr(&["ref-pnr"]).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::MissingRequiredArgument);
        assert!(parse_ref_pnr(&["ref-pnr", "--design", "ibex-small"]).is_ok());
        let e = parse_ref_pnr(&["ref-pnr", "--netlist", "n.v"]).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::MissingRequiredArgument);
        assert!(
            parse_ref_pnr(&[
                "ref-pnr",
                "--netlist",
                "n.v",
                "--sdc",
                "c.sdc",
                "--top",
                "t"
            ])
            .is_ok()
        );
    }

    /// `--design` names a pinned design, always sky130: it conflicts with an explicit netlist
    /// and with `--kit`; proved by a mutation that removes `kit` from `conflicts_with_all`.
    #[test]
    fn ref_pnr_design_conflicts_with_an_explicit_netlist_and_kit() {
        let e = parse_ref_pnr(&[
            "ref-pnr",
            "--design",
            "ibex-small",
            "--netlist",
            "n.v",
            "--sdc",
            "c.sdc",
            "--top",
            "t",
        ])
        .unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::ArgumentConflict);
        let e =
            parse_ref_pnr(&["ref-pnr", "--design", "ibex-small", "--kit", "asap7"]).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    /// `--variant` takes the kit, conflicts with `--design` and an explicit netlist, and
    /// `--run-dir` needs it; each line is a clap error a mutation of the attribute removes.
    #[test]
    fn ref_pnr_route_is_a_flag_that_takes_no_value() {
        assert!(parse_ref_pnr(&["ref-pnr", "--variant", "ibex.minimal", "--route"]).is_ok());
        let e =
            parse_ref_pnr(&["ref-pnr", "--variant", "ibex.minimal", "--route", "yes"]).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::UnknownArgument);
    }

    #[test]
    fn ref_pnr_variant_takes_a_kit_and_refuses_the_other_inputs() {
        assert!(parse_ref_pnr(&["ref-pnr", "--variant", "ibex.minimal", "--kit", "asap7"]).is_ok());
        assert!(parse_ref_pnr(&["ref-pnr", "--variant", "ibex.minimal", "--run-dir", "d"]).is_ok());
        let e =
            parse_ref_pnr(&["ref-pnr", "--variant", "v", "--design", "ibex-small"]).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::ArgumentConflict);
        let e = parse_ref_pnr(&[
            "ref-pnr",
            "--variant",
            "v",
            "--netlist",
            "n.v",
            "--sdc",
            "c.sdc",
            "--top",
            "t",
        ])
        .unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::ArgumentConflict);
        let e = parse_ref_pnr(&["ref-pnr", "--run-dir", "d", "--design", "x"]).unwrap_err();
        assert!(
            matches!(
                e.kind(),
                clap::error::ErrorKind::ArgumentConflict
                    | clap::error::ErrorKind::MissingRequiredArgument
            ),
            "{e}"
        );
    }
    /// The thread-count check is its own command and needs a variant; `pnr` has no option that
    /// skips a pass (the owner's rule: reproducibility is a check, not a benchmark flag).
    #[test]
    fn corpus_pnr_determinism_needs_a_variant_and_pnr_has_no_skip_option() {
        let e = parse_ref_pnr(&["corpus", "pnr-determinism"]).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::MissingRequiredArgument);
        assert!(
            parse_ref_pnr(&[
                "corpus",
                "pnr-determinism",
                "--variant",
                "ibex.minimal",
                "--threads",
                "4"
            ])
            .is_ok()
        );
        assert!(parse_ref_pnr(&["corpus", "pnr", "--variant", "ibex.minimal"]).is_ok());
        let e = parse_ref_pnr(&["corpus", "pnr", "--parallel-only"]).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::UnknownArgument);
    }

    /// `--sdc` and `--top` alone (no `--netlist`) are refused, with the missing argument named.
    #[test]
    fn ref_pnr_sdc_and_top_need_netlist() {
        let e = parse_ref_pnr(&["ref-pnr", "--sdc", "c.sdc", "--top", "t"]).unwrap_err();
        assert_eq!(e.kind(), clap::error::ErrorKind::MissingRequiredArgument);
        assert!(e.to_string().contains("--netlist"), "{e}");
    }

    fn sample() -> String {
        let mut s = String::from(
            "[source]\ncitation = \"c\"\ndoi = \"d\"\ntable = \"t\"\nmetric = \"m\"\nunit = \"u\"\nscale = 1e6\n",
        );
        for n in NAMES {
            let _ = writeln!(s, "[benchmark.{n}]\nhpwl = 1.5");
        }
        s
    }

    #[test]
    fn only_selects_one_benchmark() {
        assert_eq!(selected(None).unwrap().len(), 8);
        assert_eq!(selected(Some("bigblue4")).unwrap(), ["bigblue4"]);
        let e = selected(Some("nope")).unwrap_err().to_string();
        assert!(
            e.contains("unknown benchmark `nope`") && e.contains("adaptec1"),
            "{e}"
        );
    }

    #[test]
    fn reference_table_parses() {
        let r = parse_reference(&sample()).unwrap();
        assert_eq!(r.benchmark.len(), 8);
        assert_eq!(r.source.citation, "c");
    }

    #[test]
    fn reference_rejects_missing_benchmark() {
        let text = sample().replace("[benchmark.bigblue4]\nhpwl = 1.5\n", "");
        let e = parse_reference(&text).unwrap_err().to_string();
        assert!(e.contains("bigblue4"), "{e}");
    }

    #[test]
    fn reference_rejects_bad_values() {
        let msg = |t: &str| parse_reference(t).unwrap_err().to_string();
        let empty = sample().replace("citation = \"c\"", "citation = \"\"");
        assert!(msg(&empty).contains("source.citation is empty"));
        let neg = sample().replacen("hpwl = 1.5", "hpwl = -1.0", 1);
        assert!(msg(&neg).contains("adaptec1 hpwl -1 is not positive"));
        let nan = sample().replacen("hpwl = 1.5", "hpwl = nan", 1);
        assert!(msg(&nan).contains("adaptec1 hpwl NaN is not positive"));
        let bad_scale = sample().replace("scale = 1e6", "scale = 0.0");
        assert!(msg(&bad_scale).contains("source.scale 0 is not positive"));
        let extra = format!("{}[benchmark.other]\nhpwl = 1.0\n", sample());
        assert!(msg(&extra).contains("unknown benchmark other"));
    }

    #[test]
    fn reference_missing_is_noted() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load_reference(dir.path()).unwrap().is_none());
    }

    #[test]
    fn checked_in_table_parses() {
        let root = crate::xtask_dir().parent().unwrap();
        let r = load_reference(root)
            .unwrap()
            .expect("the table is checked in");
        assert_eq!(r.benchmark.len(), 8);
        assert!((r.source.scale - 1e6).abs() < 1e-3);
        assert!((r.benchmark["adaptec1"].hpwl - 73.30).abs() < 1e-9);
        assert!((r.benchmark["bigblue4"].hpwl - 743.75).abs() < 1e-9);
    }

    #[test]
    fn finds_files_from_aux() {
        let tiny = crate::xtask_dir()
            .parent()
            .unwrap()
            .join("crates/sc-io/testdata/bookshelf/tiny");
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("tiny");
        std::fs::create_dir(&sub).unwrap();
        for e in std::fs::read_dir(tiny).unwrap() {
            let p = e.unwrap().path();
            std::fs::copy(&p, sub.join(p.file_name().unwrap())).unwrap();
        }
        let files = benchmark_files(dir.path(), "tiny").unwrap();
        assert_eq!(files.len(), 6);
        std::fs::remove_file(sub.join("tiny.scl")).unwrap();
        let e = benchmark_files(dir.path(), "tiny").unwrap_err().to_string();
        assert!(e.contains("tiny.scl"), "{e}");
    }
}
