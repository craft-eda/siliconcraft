//! `bench corpus synth`: the synthesis flow of our platform over the PULP variants.
//!
//! The flow: `lib.load` (sky130 HD), `read`, `elaborate`, `io.read_sdc` (the SDC of the variant,
//! read before the stage `lower` so that the pins it names are kept, and which the stage `map`
//! requires), `lower`, `dce`, `logic_opt`, `clock_gating`, the stage `map` (for area), the stage `uniquify`,
//! the stage `ties`, the design-rule steps of buffering (`BACK_STEPS`), `synth.check` and
//! `io.write_verilog`. Each step is one
//! `siliconcraft run --from S --to S` that resumes from the run of the step before, and runs under
//! the hidden `bench corpus measure`, so every step has its wall time, CPU time and peak memory,
//! and the time limit of the variant (shared by its steps) and the memory cap kill the whole
//! tree. The first step that fails ends the variant. Results are tracking only.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::buffering::{self, BufferingRow};
use super::elaborate::{git, load_average, machine, read, select_in, sha256_hex};
use super::endpoints;
use super::filelist;
use super::kit::{BufferingKit, Kit};
use super::manifest::{MANIFEST, Manifest, Variant, generate};
use super::phases::{self, PhaseRow};
use super::proctree::{Killed, Measured};
use super::results::{DIRTY_ARGS, Machine, Skipped, Status, output_dir_of, utc_stamp, write_new};
use super::rtl_bench;
use super::set::Corpus;
use super::slang_args;
use super::step_output::{checkpoint_bytes, step_output};
use super::summary;
use super::timing::{self, TimingOutcome, TimingRow};
use crate::synth_area::{LibCells, Totals, design_totals, flow_text_with, liberty_files_cells};

/// The version of the row layout of a synthesis sweep.
pub(crate) const SCHEMA_VERSION: u32 = 1;

/// The clock and the resets of the netlist check of each variant, by hand from the top module
/// and the constraint file of the variant.
pub(crate) const EQUIV_TABLE: &str = "bench/corpus/pulp-equiv.toml";

/// The steps that make the blocks of a variant (`design.block`, one per entry of
/// `Variant::blocks`), right after `elaborate`.
pub(crate) const BLOCK_STEPS: [&str; super::manifest::MAX_BLOCKS] =
    ["block0", "block1", "block2", "block3"];

/// The flow text of the block steps of `v`: one `design.block` per block, in order.
///
/// # Errors
/// More than `MAX_BLOCKS` blocks, an empty or doubled name.
pub(crate) fn block_text(v: &Variant) -> Result<String> {
    let mut text = String::new();
    for (step, module) in v.block_steps()?.into_iter().zip(&v.blocks) {
        text += &crate::corpus::step_text(
            step,
            "design.block",
            &serde_json::json!({ "module": module }),
        )?;
        text.push('\n');
    }
    Ok(text)
}

/// The steps of a run of `v` from the list `all`: the block steps of `v` after `elaborate`.
pub(crate) fn with_block_steps(all: &[&'static str], v: &Variant) -> Result<Vec<&'static str>> {
    let mut out = all.to_vec();
    let blocks = v.block_steps()?;
    if !blocks.is_empty() {
        let at = out
            .iter()
            .position(|s| *s == "elaborate")
            .map_or(0, |i| i + 1);
        out.splice(at..at, blocks);
    }
    Ok(out)
}

/// The step of the netlist check, after the steps of `STEPS`.
pub(crate) const EQUIV_STEP: &str = "equiv";

/// The step that times a variant whose constraint files the package lists (`timing.summary`:
/// slack, worst and total, of each clock). It follows the last step of the flow.
pub(crate) const TIMING_STEP: &str = "timing_summary";

/// The files of the run of the netlist check that are kept in the log folder.
const EQUIV_KEPT: [&str; 7] = [
    "verdict.json",
    "stats.json",
    "report.txt",
    "rounds.jsonl",
    "drops.tsv",
    "register-unmatched.txt",
    "points.tsv",
];

/// The step that writes the sign-off record (`io.write_equiv_record`) of a flow with `--equiv`,
/// after the netlist and before [`EQUIV_STEP`]. The flow of the corpus is flat only.
pub(crate) const EQUIV_RECORD_STEP: &str = "equiv_record";

/// The record file of [`EQUIV_RECORD_STEP`], next to the netlist.
const EQUIV_RECORD_FILE: &str = "out/equiv-record";

/// One variant of [`EQUIV_TABLE`]: the knobs `equiv.clock` and `equiv.resets`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EquivEntry {
    pub id: String,
    pub clock: Vec<String>,
    #[serde(default)]
    pub resets: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EquivTable {
    variant: Vec<EquivEntry>,
}

/// Reads [`EQUIV_TABLE`]; a variant listed twice is an error.
pub(crate) fn equiv_table(text: &str) -> Result<BTreeMap<String, EquivEntry>> {
    let t: EquivTable = toml::from_str(text).with_context(|| format!("bad {EQUIV_TABLE}"))?;
    let mut out = BTreeMap::new();
    for e in t.variant {
        if out.insert(e.id.clone(), e.clone()).is_some() {
            bail!("{EQUIV_TABLE}: variant {} is listed twice", e.id);
        }
    }
    Ok(out)
}

/// The netlist check of a sweep (`--equiv`).
pub(crate) struct EquivRun {
    /// `equiv.time_s` of each check, or `None` for the default of the knob.
    pub time_s: Option<u64>,
    /// `equiv.engine`.
    pub engine: String,
    /// The table of [`EQUIV_TABLE`].
    pub table: BTreeMap<String, EquivEntry>,
}

/// The verdict of the netlist check of a variant, from its `verdict.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EquivRow {
    pub status: String,
    pub outputs: u64,
    pub proved: u64,
    pub different: u64,
    pub vacuous: u64,
    pub undecided: u64,
    pub refusals: u64,
    pub internal_errors: u64,
}

/// Reads the status and the counts of a `verdict.json`.
pub(crate) fn equiv_row(text: &str) -> Result<EquivRow> {
    let v: serde_json::Value = serde_json::from_str(text).context("verdict.json")?;
    let c = &v["counts"];
    let n = |k: &str| {
        c[k].as_u64()
            .with_context(|| format!("verdict.json: no count {k}"))
    };
    Ok(EquivRow {
        status: v["status"]
            .as_str()
            .context("verdict.json: no status")?
            .to_owned(),
        outputs: n("outputs")?,
        proved: n("proved")?,
        different: n("different")?,
        vacuous: n("vacuous")?,
        undecided: n("undecided")?,
        refusals: n("refusals")?,
        internal_errors: n("internal_errors")?,
    })
}

/// What the flow does between the technology map and the check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(crate) enum Buffering {
    /// The stage `uniquify`, `timing.drc`, the stage `buffer` and `timing.drc` again.
    Full,
    /// The logical mode: the stage `uniquify`, the timing remap and the pass `logical_trees`, the
    /// buffer trees of the nets that one stage of the largest buffer cannot carry, before any
    /// placement. No trial placement and no design-rule step.
    Logical,
    /// The mode of the stored rows that ran a second map for delay after the stage `uniquify`:
    /// read from a record, never run.
    #[value(skip)]
    #[allow(
        dead_code,
        reason = "the mode of stored rows: the tests of the recorded files read it, no command runs it"
    )]
    DelayMap,
    /// Neither: the flow without buffering, the baseline of the cost.
    Off,
}

/// The buffering mode of the corpus flows when no `--buffering` is given.
pub(crate) const DEFAULT_BUFFERING: Buffering = Buffering::Full;

/// The step knobs of `drc_before` and `drc_after`: the delays and slews from the Liberty
/// tables, no wires (the view of the `no_wire` columns). Step knobs, never a `--set`: a `--set`
/// replaces the knob in every step, step knobs included.
pub(crate) const DRC_KNOBS: &str =
    "knobs = { \"timing.delay_calc\" = \"correlate\", \"timing.wire\" = \"none\" }\n";

/// The modes that run a step.
const ALL: &[Buffering] = &[Buffering::Off, Buffering::Full, Buffering::Logical];
const FULL_ONLY: &[Buffering] = &[Buffering::Full];
const BUFFERED: &[Buffering] = &[Buffering::Full, Buffering::Logical];
const LOGICAL_ONLY: &[Buffering] = &[Buffering::Logical];

/// The step that builds the logical buffer trees, of the mode `Logical`.
pub(crate) const TREES_LOGICAL: &str = "trees_logical";

/// The steps after the front steps (`load`, `read`, `elaborate`): path, command, and the modes
/// that run it. `drc_before` and `drc_after` count the violations of the design rules without
/// wires (`timing.wire = none`) and with the Liberty tables (`timing.delay_calc = correlate`,
/// [`DRC_KNOBS`]); the count on the trial placement is in the output of the stage `buffer`.
/// `trees_logical` builds the trees of the mode `Logical` with the same timer knobs.
const BACK_STEPS: [(&str, &str, &[Buffering]); 16] = [
    ("constraints", "io.read_sdc", ALL),
    ("lower", "synthesize:lower", ALL),
    ("sweep", "synthesize:dce", ALL),
    ("opt", "synthesize:logic_opt", ALL),
    ("clock_gate", "synthesize:clock_gating", ALL),
    ("datapath", "synthesize:datapath", ALL),
    ("map", "synthesize:map", ALL),
    ("uniquify", "synthesize:uniquify", ALL),
    ("remap", "synthesize:remap", BUFFERED),
    ("ties", "synthesize:ties", ALL),
    (TREES_LOGICAL, "synthesize:logical_trees", LOGICAL_ONLY),
    ("drc_before", "timing.drc", FULL_ONLY),
    ("buffer", "synthesize:buffer", FULL_ONLY),
    ("drc_after", "timing.drc", FULL_ONLY),
    ("check", "synth.check", ALL),
    ("verilog", "io.write_verilog", ALL),
];

/// The synthesis steps of the flow in `mode` as `(path, command)`, in order. `bench corpus pnr`
/// takes its synthesis steps from here.
#[cfg(test)]
pub(crate) fn back_steps_of(mode: Buffering) -> Vec<(&'static str, &'static str)> {
    back_steps_scan(mode, false)
}

/// The steps of the flow in `mode` with the steps of the scan variant when `scan` ([`super::scan`]).
pub(crate) fn back_steps_scan(mode: Buffering, scan: bool) -> Vec<(&'static str, &'static str)> {
    let steps: Vec<(&'static str, &'static str)> = BACK_STEPS
        .iter()
        .filter(|(_, _, modes)| runs_in(mode, modes))
        .map(|(p, c, _)| (*p, *c))
        .collect();
    if scan {
        super::scan::in_synth(steps)
    } else {
        steps
    }
}

/// Every step the flow can have, in order: the full buffering flow. A run takes the steps of
/// [`steps_of`].
pub(crate) const STEPS: [&str; 19] = [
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
    TREES_LOGICAL,
    "drc_before",
    "buffer",
    "drc_after",
    "check",
    "verilog",
];

/// The steps of the flow with buffering off.
#[cfg(test)]
const LEGACY_STEPS: [&str; 14] = [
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
    "ties",
    "check",
    "verilog",
];

/// The steps whose printed output is also kept as `<step>.output.json`, which the buffering
/// columns read. Every step prints its output (`siliconcraft run --print-output`) for the row's `outputs`.
const OUTPUT_STEPS: [&str; 6] = [
    "datapath",
    "remap",
    TREES_LOGICAL,
    "drc_before",
    "buffer",
    "drc_after",
];

/// True when the flow in `mode` runs a step that the modes `modes` run. `DelayMap` runs none:
/// it is the mode of stored rows.
fn runs_in(mode: Buffering, modes: &[Buffering]) -> bool {
    mode != Buffering::DelayMap && modes.contains(&mode)
}

/// The CPU time limit of a variant that has no `[[cpu_limit]]` row and no `--cpu-limit`, in s.
pub(crate) const DEFAULT_CPU_LIMIT_S: u64 = 2200;

/// The CPU time limit of one variant: `--cpu-limit` (an override for every variant), else the
/// `[[cpu_limit]]` row of the variant for the kit, else the default.
pub(crate) fn resolve_cpu_limit(flag: Option<u64>, data: Option<u64>) -> u64 {
    flag.or(data).unwrap_or(DEFAULT_CPU_LIMIT_S)
}

/// The wall time limit of a variant as a multiple of its CPU time limit: a backstop for a
/// variant that waits and does not compute.
pub(crate) const WALL_FACTOR: u64 = 4;

/// The memory cap of a step in MiB: `explicit`, or the memory of the host divided by `jobs`.
/// An explicit cap with `jobs` times it above the memory of the host is refused.
pub(crate) fn resolve_mem_cap(total_mib: u64, jobs: usize, explicit: Option<u64>) -> Result<u64> {
    let jobs = u64::try_from(jobs.max(1)).unwrap_or(1);
    match explicit {
        None => Ok(total_mib / jobs),
        Some(cap) if cap.saturating_mul(jobs) <= total_mib => Ok(cap),
        Some(cap) => bail!(
            "--jobs {jobs} times --mem-cap {} GiB is above the {} GiB of the host; lower one",
            cap / 1024,
            total_mib / 1024
        ),
    }
}

/// The options of a sweep.
#[allow(
    clippy::struct_excessive_bools,
    reason = "the switches of one command line"
)]
pub(crate) struct Options {
    /// The corpus of the variants.
    pub corpus: Corpus,
    pub variants: Vec<String>,
    pub max_cells: u64,
    pub max_size: String,
    /// The CPU time limit of every selected variant, from `--cpu-limit`; the wall time limit is
    /// `WALL_FACTOR` times it. `None`: each variant has its own `[[cpu_limit]]` row for the kit
    /// of the run, else `DEFAULT_CPU_LIMIT_S`.
    pub cpu_limit_s: Option<u64>,
    /// The memory cap of a step; `None`: the memory of the host divided by `jobs`.
    pub mem_cap_mib: Option<u64>,
    /// How many variants run at the same time.
    pub jobs: usize,
    pub dry: bool,
    /// Write to `bench/results/` instead of `target/bench/`.
    pub record: bool,
    /// Write a Markdown summary against the previous run to this file.
    pub summary: Option<PathBuf>,
    /// Stop after this step (a path of `STEPS`); the netlist is then not read.
    pub to: Option<String>,
    /// Capture a Tracy trace of each step (`bench corpus profile`).
    pub profile: Option<Profile>,
    /// Check each netlist against its RTL (`equiv.netlist`) as a last step.
    pub equiv: Option<EquivRun>,
    /// The technology kit.
    pub kit: Kit,
    /// `run.threads` of every `siliconcraft run` of the flow.
    pub threads: u32,
    /// What the flow does about the design rules and the high-fanout nets.
    pub buffering: Buffering,
    /// Knobs for the steps (`--set NAME=VALUE`); a run with them is not recorded.
    pub extra_sets: Vec<String>,
    /// The clock period in ps of every variant (`--period-ps`), instead of the one of the
    /// manifest: a measurement, refused with `--record`.
    pub period_ps: Option<u64>,
    /// Keep the sign-off files of each variant (`SIGNOFF_DIR`): the trial placement of
    /// The stage `buffer` as DEF, the netlist and the constraint file the flow read.
    pub signoff: bool,
    /// Keep the written netlist and the constraint file in `signoff/` without the trial
    /// placement (`bench synth-compare` in a mode with no the stage `buffer`). Not with `signoff`.
    pub keep_netlist: bool,
    /// Sample windows of the logic and find their exact optimum (`--windows`).
    pub windows: Option<super::windows::WindowsRun>,
    /// Print the research table of `pulp/epfl_gap.rs` per EPFL circuit.
    pub abc_scripts: bool,
    /// Print the research table of `pulp/epfl_best.rs` per EPFL circuit: the best published
    /// LUT-6 netlist against our cover, and our flow run on that netlist.
    pub best: bool,
}

impl Options {
    /// The steps of a variant in order.
    pub(crate) fn steps(&self) -> Vec<&'static str> {
        let scan = super::scan::on(&self.extra_sets);
        let mut v = steps_scan(self.buffering, scan);
        if scan {
            v.extend(super::scan::SHIFT.map(|(p, _)| p));
        }
        if self.equiv.is_some() {
            v.push(EQUIV_RECORD_STEP);
            v.push(EQUIV_STEP);
        }
        v
    }

    /// The target of the result file.
    pub(crate) fn target(&self) -> &'static str {
        if self.equiv.is_some() {
            self.kit.equiv_target()
        } else {
            self.kit.target()
        }
    }
}

/// The mode of a recorded row: `full`, `delay-map` (`uniquify` in older files), anything else
/// (and a row with no field) is `off`.
#[cfg(test)]
fn recorded_mode(mode: Option<&str>) -> Buffering {
    match mode {
        Some("full") => Buffering::Full,
        Some("delay-map" | "uniquify") => Buffering::DelayMap,
        _ => Buffering::Off,
    }
}

/// The steps of the flow in `mode`, with the steps of the scan variant when `scan`: the shift
/// report steps are not in them (a flow adds them at its end).
pub(crate) fn steps_scan(mode: Buffering, scan: bool) -> Vec<&'static str> {
    if !scan {
        return steps_of(mode);
    }
    ["load", "read", "elaborate"]
        .into_iter()
        .chain(back_steps_scan(mode, true).into_iter().map(|(p, _)| p))
        .collect()
}

/// The steps of the flow in `mode`.
pub(crate) fn steps_of(mode: Buffering) -> Vec<&'static str> {
    let back: Vec<&str> = BACK_STEPS
        .iter()
        .filter(|(_, _, modes)| runs_in(mode, modes))
        .map(|(p, _, _)| *p)
        .collect();
    STEPS
        .iter()
        .copied()
        .filter(|s| ["load", "read", "elaborate"].contains(s) || back.contains(s))
        .collect()
}

/// A Tracy capture of each step.
pub(crate) struct Profile {
    /// The folder of `bin/tracy-capture` (`SC_TRACY_TOOLS`).
    pub tools: PathBuf,
    /// The `siliconcraft` built with the `tracy` feature.
    pub sc: PathBuf,
}

/// The memory limit of a capture, in percent of the physical memory (`tracy-capture -m`).
const CAPTURE_MEMORY_PERCENT: u32 = 10;

/// Seconds `siliconcraft` waits for the capture to connect before its first span (`SC_TRACY_WAIT`).
const CONNECT_WAIT_S: u64 = 10;

/// A free TCP port on the loopback interface.
fn free_port() -> Result<u16> {
    let l = std::net::TcpListener::bind(("127.0.0.1", 0)).context("no free port")?;
    Ok(l.local_addr()?.port())
}

/// A running `tracy-capture` and the port it listens to.
struct Capture {
    child: std::process::Child,
    port: u16,
    log: PathBuf,
}

/// Starts `tracy-capture` on a port of its own, writing `trace`. The client of the step gets the
/// same port (`envs`) and connects to this capture only; the capture ends when the client does.
fn start_capture(p: &Profile, trace: &Path, log: &Path) -> Result<Capture> {
    let port = free_port()?;
    let out = std::fs::File::create(log)?;
    let child = Command::new(p.tools.join("bin/tracy-capture"))
        .args(["-f", "-a", "127.0.0.1", "-p"])
        .arg(port.to_string())
        .arg("-m")
        .arg(CAPTURE_MEMORY_PERCENT.to_string())
        .arg("-o")
        .arg(trace)
        .stdout(out.try_clone()?)
        .stderr(out)
        .spawn()
        .context("cannot start tracy-capture")?;
    Ok(Capture {
        child,
        port,
        log: log.to_path_buf(),
    })
}

/// The environment of the client of a step that a capture on `port` serves.
fn client_env(port: u16) -> Vec<(String, String)> {
    vec![
        ("TRACY_PORT".to_owned(), port.to_string()),
        ("TRACY_ONLY_LOCALHOST".to_owned(), "1".to_owned()),
        // Loopback only would listen on `::1`, and the capture connects to `127.0.0.1`.
        ("TRACY_ONLY_IPV4".to_owned(), "1".to_owned()),
        ("SC_TRACY_WAIT".to_owned(), CONNECT_WAIT_S.to_string()),
    ]
}

/// Whether the capture printed that a client connected (`Timer resolution` follows the
/// connection).
fn connected(log: &str) -> bool {
    log.contains("Timer resolution")
}

/// Ends a capture after its step. A capture that connected is given `secs` to save the trace;
/// one that never connected is stopped after a few seconds. Only our own child is stopped.
/// Returns whether a trace was recorded.
fn finish_capture(mut c: Capture, secs: u64) -> bool {
    let log = || std::fs::read_to_string(&c.log).unwrap_or_default();
    let secs = if connected(&log()) { secs } else { 3 };
    for _ in 0..secs * 10 {
        if matches!(c.child.try_wait(), Ok(Some(_))) {
            return connected(&log());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let seen = connected(&log());
    let _ = c.child.kill();
    let _ = c.child.wait();
    seen
}

/// One step of one variant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StepRow {
    pub step: String,
    pub status: Status,
    pub wall_s: f64,
    pub cpu_s: f64,
    /// `ru_maxrss` of the tree of the step: the largest resident set of any single process.
    pub max_rss_mib: u64,
    /// The largest sum of the resident sets of the tree in one 100 ms sample.
    pub sampled_peak_mib: u64,
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    /// The first error line of the step's output, when it did not end well.
    pub first_error: Option<String>,
    /// The load average before the step, when the harness read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub loadavg: Option<String>,
    /// The phases of the step, from `phases.json` of its run directory; empty when it wrote none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phases: Vec<PhaseRow>,
    /// The size in bytes of the checkpoint the step wrote in its run directory, read right
    /// after the step; absent when it wrote none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_bytes: Option<u64>,
}

/// One variant through the flow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Row {
    /// `pulp/<design.variant>`.
    pub design_id: String,
    pub cells_estimate: u64,
    /// `ok`, or the status of the first step of the flow (and of the netlist check) that did
    /// not end well. The timing steps have their own outcome in `timing.steps`; files before
    /// that may name a timing step as `failed_step`.
    pub status: Status,
    /// The first step of the flow that did not end well.
    pub failed_step: Option<String>,
    /// Its first error: the diagnostic code and message.
    pub first_error: Option<String>,
    /// The diagnostic code of that error.
    pub error_code: Option<String>,
    /// Cells, flops, latches, clock gates and area of the written netlist, with every module
    /// instance counted. Only when the netlist was written.
    pub cells: Option<u64>,
    pub flops: Option<u64>,
    pub latches: Option<u64>,
    pub clock_gates: Option<u64>,
    pub area_um2: Option<f64>,
    pub steps: Vec<StepRow>,
    /// The `--print-output` JSON of every flow step that finished and printed one, by step
    /// (arrays above 64 entries become their length; `step_output`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub outputs: BTreeMap<String, serde_json::Value>,
    /// The sums over the steps, and the largest peaks of any step.
    pub wall_s: f64,
    pub cpu_s: f64,
    pub max_rss_mib: u64,
    pub sampled_peak_mib: u64,
    pub loadavg_start: String,
    pub loadavg_end: String,
    /// The folder of the logs, relative to the workspace root (under the ignored `out/`).
    pub log_dir: String,
    /// The verdict of the netlist check, when the sweep ran it and it wrote one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equiv: Option<EquivRow>,
    /// The timing columns and the outcome of the timing steps (`pulp/timing.rs`). Absent: not
    /// measured.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timing: Option<TimingRow>,
    /// The design-rule counts, the buffers and the cost of the copies (`pulp/buffering.rs`).
    /// Absent: buffering was not in the flow (`--buffering off`, or a file from before it).
    #[serde(default, alias = "stage_c", skip_serializing_if = "Option::is_none")]
    pub buffering: Option<BufferingRow>,
    /// The clock period in ps the run used (the constraint file of the flow and the run at the
    /// design period) and where it comes from. Absent: the variant has no period, or the file
    /// is from before the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clock_period_ps: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub period_source: Option<String>,
    /// The constraint files of the package that the flow read, in the order it read them,
    /// relative to the package root (rtl-bench only; empty: the flow read one empty file).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub constraint_files: Vec<String>,
    /// The CPU time limit of this variant in s (the wall time limit is `WALL_FACTOR` times it).
    /// Absent: a file from before the field, which had one limit for the sweep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpu_limit_s: Option<u64>,
}

impl Row {
    /// The failure class of the first timing step that did not end well,
    /// `timing/<step>/<code or status>` with the step without its `timing_` prefix (`setup` for the copy of the constraint file).
    pub(crate) fn timing_failure_class(&self) -> Option<String> {
        let (step, out) = self.timing.as_ref()?.first_failure()?;
        let step = step.strip_prefix("timing_").unwrap_or("setup");
        let code = out.error_code.as_deref().unwrap_or(out.status.as_str());
        Some(format!("timing/{step}/{code}"))
    }
}

/// One sweep of the synthesis flow over the corpus.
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
    /// The worker manifest.
    pub tool_version: String,
    /// The library: the Liberty file and the `dont_use` list.
    pub library: String,
    pub dont_use: Vec<String>,
    /// The CPU time limit of one variant (the sum over its steps), the wall time limit
    /// (a backstop) and the memory cap of a step.
    pub cpu_limit_s: u64,
    pub wall_limit_s: u64,
    pub mem_cap_mib: u64,
    /// `run.threads` of every `siliconcraft run` of the sweep; 0 in a file written before the harness
    /// recorded it.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub threads: u32,
    pub machine: Machine,
    pub rows: Vec<Row>,
    pub skipped: Vec<Skipped>,
    /// The issue of each failure class (`failure_classes`). The harness fills it from the newest
    /// earlier file of the target for the classes that file names (`carry_issues`); a new class
    /// is written by hand after the sweep.
    #[serde(default)]
    pub issues: BTreeMap<String, u64>,
}

impl Sweep {
    /// The failure classes of the rows: `<step>/<code or status>` of the failed step, and the
    /// timing failure class ([`Row::timing_failure_class`]).
    pub(crate) fn failure_classes(&self) -> std::collections::BTreeSet<String> {
        let mut classes = std::collections::BTreeSet::new();
        for r in &self.rows {
            if let Some(step) = &r.failed_step {
                let code = r.error_code.as_deref().unwrap_or(r.status.as_str());
                classes.insert(format!("{step}/{code}"));
            }
            classes.extend(r.timing_failure_class());
        }
        classes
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

    /// The JSON text, with a final newline.
    pub(crate) fn text(&self) -> Result<String> {
        if self.schema_version != SCHEMA_VERSION {
            bail!(
                "synth sweep schema version {} is not {SCHEMA_VERSION}",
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
                "synth sweep schema version {} is not {SCHEMA_VERSION}",
                s.schema_version
            );
        }
        Ok(s)
    }

    /// Writes `<dir>/<target>/<sweep id>.json`; an existing file is an error.
    pub(crate) fn write(&self, dir: &Path) -> Result<PathBuf> {
        write_new(dir, &self.target_id, &self.id, &self.text()?)
    }

    /// One line per variant, then the count per status and per failed step and code.
    pub(crate) fn summary(&self) -> String {
        let mut s = String::new();
        let _ = writeln!(
            s,
            "variant\tstatus\tfailed_step\tcells\tflops\tarea_um2\twall_s\tcpu_s\tmax_rss_mib\tfirst_error"
        );
        let num = |v: Option<u64>| v.map_or("-".to_owned(), |v| v.to_string());
        for r in &self.rows {
            let _ = writeln!(
                s,
                "{}\t{}\t{}\t{}\t{}\t{}\t{:.1}\t{:.1}\t{}\t{}",
                r.design_id,
                r.status.as_str(),
                r.failed_step.as_deref().unwrap_or("-"),
                num(r.cells),
                num(r.flops),
                r.area_um2.map_or("-".to_owned(), |a| format!("{a:.0}")),
                r.wall_s,
                r.cpu_s,
                r.max_rss_mib,
                r.first_error.as_deref().unwrap_or("-")
            );
        }
        for k in &self.skipped {
            let _ = writeln!(s, "{}\tskipped\t{}", k.design_id, k.reason);
        }
        let mut status: BTreeMap<&str, u64> = BTreeMap::new();
        let mut failed: BTreeMap<String, u64> = BTreeMap::new();
        for r in &self.rows {
            *status.entry(r.status.as_str()).or_default() += 1;
            if let Some(step) = &r.failed_step {
                let code = r.error_code.as_deref().unwrap_or(r.status.as_str());
                *failed.entry(format!("{step}/{code}")).or_default() += 1;
            }
        }
        let mut timing: BTreeMap<String, u64> = BTreeMap::new();
        for class in self.rows.iter().filter_map(Row::timing_failure_class) {
            *timing.entry(class).or_default() += 1;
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
        let _ = writeln!(
            s,
            "timing failure class (variants): {}",
            list(timing.iter().map(|(k, v)| format!("{k} {v}")).collect())
        );
        s
    }
}

/// The diagnostic code in a word of letters and digits, if it has the shape of one: three or
/// four capital letters and four digits.
fn code_of(word: &str) -> Option<&str> {
    let letters = word.bytes().take_while(u8::is_ascii_uppercase).count();
    let digits = &word[letters..];
    ((3..=4).contains(&letters) && digits.len() == 4 && digits.bytes().all(|b| b.is_ascii_digit()))
        .then_some(word)
}

/// The first error of the output of `siliconcraft run`: the first line that names a diagnostic code
/// and the word `error`, else the last non-empty line. Returns the line and the code.
pub(crate) fn first_error_of(log: &str) -> (Option<String>, Option<String>) {
    for l in log.lines() {
        let t = l.trim();
        if !t.to_ascii_lowercase().contains("error") {
            continue;
        }
        if let Some(code) = t
            .split(|c: char| !c.is_ascii_alphanumeric())
            .find_map(code_of)
        {
            return (Some(short(t)), Some(code.to_owned()));
        }
    }
    let last = log.lines().rev().find(|l| !l.trim().is_empty());
    (last.map(|l| short(l.trim())), None)
}

/// The longest message kept as `first_error`.
const MESSAGE_CHARS: usize = 400;

fn short(s: &str) -> String {
    match s.char_indices().nth(MESSAGE_CHARS) {
        Some((i, _)) => format!("{}...", &s[..i]),
        None => s.to_owned(),
    }
}

/// The status of a measured step.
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

/// The folder of a variant that holds its sign-off files (`--signoff`): `design.def` (the trial
/// placement the stage `buffer` ends on), `netlist.v` (the netlist of the flow) and `design.sdc` (the
/// constraint file the flow read). `clean` keeps it.
pub(crate) const SIGNOFF_DIR: &str = "signoff";

/// What the step `equiv` checks.
struct EquivStep<'a> {
    /// The top module.
    top: &'a str,
    /// The Liberty files of the kit and of the views of the memory macros.
    libertys: Vec<PathBuf>,
    /// The `black_boxes` that `elaborate` took.
    black_boxes: Option<&'a serde_json::Value>,
}

/// What the step `constraints` (`io.read_sdc`) reads.
pub(crate) struct Constraints {
    /// The files, in the order they are read.
    pub(crate) files: Vec<PathBuf>,
    /// The Tcl variables set before the first file, in order.
    pub(crate) variables: Vec<(String, String)>,
    /// The commands left out: the file as the package lists it, the line and the reason.
    pub(crate) skips: Vec<(String, u32, String)>,
    /// The declarations that objects cannot exist in the netlist: pattern and reason.
    pub(crate) unresolved: Vec<(String, String)>,
    /// The flow ends with the step [`TIMING_STEP`]: the files are the constraints of the
    /// package, not a placeholder.
    pub(crate) timed: bool,
}

impl Constraints {
    /// One file and no variable.
    pub(crate) fn one(file: &Path) -> Constraints {
        Constraints {
            files: vec![file.to_path_buf()],
            variables: Vec::new(),
            skips: Vec::new(),
            unresolved: Vec::new(),
            timed: false,
        }
    }

    /// The parameters of `io.read_sdc`.
    pub(crate) fn params(&self) -> serde_json::Value {
        let files: Vec<String> = self
            .files
            .iter()
            .map(|f| f.to_string_lossy().into_owned())
            .collect();
        let mut params = serde_json::json!({ "files": files });
        if !self.skips.is_empty() {
            params["skips"] = self
                .skips
                .iter()
                .map(|(file, line, reason)| {
                    serde_json::json!({"file": file, "line": line, "reason": reason})
                })
                .collect();
        }
        if !self.unresolved.is_empty() {
            params["unresolved"] = self
                .unresolved
                .iter()
                .map(|(pattern, reason)| serde_json::json!({"pattern": pattern, "reason": reason}))
                .collect();
        }
        if !self.variables.is_empty() {
            params["variables"] = self
                .variables
                .iter()
                .map(|(name, value)| serde_json::json!({"name": name, "value": value}))
                .collect();
        }
        params
    }
}

/// [`back_steps_with`] for one constraint file.
#[cfg(test)]
fn back_steps(
    sdc: &Path,
    equiv: Option<EquivStep<'_>>,
    mode: Buffering,
    signoff: bool,
) -> Result<String> {
    back_steps_with(&Constraints::one(sdc), equiv, mode, signoff, None, None)
}

/// The `[[step]]` texts after the front steps; `cons` are the constraint files of the variant
/// (the stage `map` requires the fact `constraints`). With `signoff`, the stage `buffer` writes its trial
/// placement to `SIGNOFF_DIR/design.def`. With `scan` (the file of the shift mode) the steps of
/// the scan variant are in the list.
fn back_steps_with(
    cons: &Constraints,
    equiv: Option<EquivStep<'_>>,
    mode: Buffering,
    signoff: bool,
    scan: Option<&Path>,
    enable: Option<&super::scan::ScanPorts>,
) -> Result<String> {
    let mut text = String::new();
    let mut list = back_steps_scan(mode, scan.is_some());
    if scan.is_some() {
        list.extend(super::scan::SHIFT);
    }
    let shift_file = scan.map(Path::to_path_buf).unwrap_or_default();
    for (path, command) in list {
        let params = if let Some(p) = super::scan::params(path, &shift_file, enable) {
            p
        } else if let Some(p) = scan.and(super::scan::stage_params(command)) {
            p
        } else if command == "io.write_verilog" {
            serde_json::json!({"out": "out/netlist.v", "hierarchy": "stored"})
        } else if command == "synthesize:uniquify" && mode == Buffering::Logical {
            // The logical trees have no unit mode: the stage makes the copies for them.
            serde_json::json!({"buffering": "logical"})
        } else if command == "synthesize:uniquify" && signoff {
            // The stage `buffer` writes the trial placement of the flat design, which needs a
            // module for each instance; the stage runs in a window of its own and is told.
            serde_json::json!({"copy_blocks": true})
        } else if command == "synthesize:logical_trees" {
            // The stage runs in the logical buffering mode only.
            serde_json::json!({"buffering": "logical"})
        } else if command == "synthesize:buffer" && signoff {
            serde_json::json!({"def_out": format!("{SIGNOFF_DIR}/design.def")})
        } else if command == "io.read_sdc" {
            cons.params()
        } else {
            serde_json::json!({})
        };
        text += &crate::corpus::step_text(path, command, &params)?;
        if path == super::scan::TIMING_SHIFT {
            text += DRC_KNOBS;
        }
        if command == "timing.drc" || command == "synthesize:logical_trees" {
            // Every design-rule column reads the Liberty tables, as the stage `buffer` does: estimate
            // mode clamps the slew of a driver above the range of its fit.
            text += DRC_KNOBS;
        }
        text.push('\n');
    }
    if cons.timed {
        text += &crate::corpus::step_text(TIMING_STEP, "timing.summary", &serde_json::json!({}))?;
        text += DRC_KNOBS;
        text.push('\n');
    }
    if let Some(e) = equiv {
        let liberty: Vec<String> = e
            .libertys
            .iter()
            .map(|l| l.to_string_lossy().into_owned())
            .collect();
        text += &crate::corpus::step_text(
            EQUIV_RECORD_STEP,
            "io.write_equiv_record",
            &serde_json::json!({ "out": EQUIV_RECORD_FILE }),
        )?;
        text.push('\n');
        let mut params = serde_json::json!({
            "top": e.top,
            "netlist": "out/netlist.v",
            "record": EQUIV_RECORD_FILE,
            "liberty": liberty,
            "out_dir": "out/equiv",
        });
        if let Some(b) = e.black_boxes {
            params["black_boxes"] = b.clone();
        }
        text += &crate::corpus::step_text(EQUIV_STEP, "equiv.netlist", &params)?;
        text.push('\n');
    }
    Ok(text)
}

/// Converts frontend knob pairs into `--set NAME=VALUE` arguments.
pub(crate) fn knob_sets(knobs: &[(String, sc_api::knob::KnobValue)]) -> Result<Vec<String>> {
    let mut out = Vec::with_capacity(knobs.len() * 2);
    for (name, value) in knobs {
        out.push("--set".to_owned());
        out.push(format!("{name}={}", serde_json::to_string(value)?));
    }
    Ok(out)
}

/// Returns the `--set` entry (`NAME=VALUE`) for the PULP frontend compatibility mode.
#[cfg(test)]
pub(super) fn pulp_compat_set() -> String {
    let compat = slang_args::translate(&[])
        .expect("default PULP slang args must translate")
        .knobs
        .into_iter()
        .find(|(name, _)| name == "frontend.compat")
        .expect("PULP package args must set frontend.compat");
    knob_sets(&[compat])
        .expect("compat knob must format")
        .pop()
        .expect("knob_sets produces two strings per knob")
}

/// The `--set` arguments of a variant: its frontend knobs and the `dont_use` list.
fn set_args_with(
    id: &str,
    frontend_knobs: &[(String, sc_api::knob::KnobValue)],
    dont_use: &[String],
    equiv: Option<&EquivRun>,
    table: &BTreeMap<String, EquivEntry>,
    buffering: Option<&BufferingKit>,
) -> Result<Vec<String>> {
    let mut out = knob_sets(frontend_knobs)?;
    out.push("--set".to_owned());
    out.push(format!(
        "synth.dont_use={}",
        serde_json::to_string(dont_use)?
    ));
    // The benchmarks run the self-checks of our own work (`run.self_check`, off in production).
    out.push("--set".to_owned());
    out.push("run.self_check=true".to_owned());
    if let Some(k) = buffering {
        out.extend(k.sets()?);
    }
    // The clock and the resets of the variant go to every run that has them, so the knob
    // `synth.seq_constprop` finds them; the check of a sweep (`--equiv`) needs them.
    let entry = table.get(id);
    if equiv.is_some() && entry.is_none() {
        bail!("{EQUIV_TABLE} has no clock and resets for {id}");
    }
    if let Some(entry) = entry {
        for set in equiv_sets(entry)? {
            out.push("--set".to_owned());
            out.push(set);
        }
    }
    if let Some(e) = equiv {
        for (name, value) in [("equiv.engine", serde_json::to_string(&e.engine)?)]
            .into_iter()
            .chain(e.time_s.map(|t| ("equiv.time_s", t.to_string())))
        {
            out.push("--set".to_owned());
            out.push(format!("{name}={value}"));
        }
    }
    Ok(out)
}

#[cfg(test)]
fn set_args(
    v: &Variant,
    dont_use: &[String],
    equiv: Option<&EquivRun>,
    table: &BTreeMap<String, EquivEntry>,
    buffering: Option<&BufferingKit>,
) -> Result<Vec<String>> {
    let applied = slang_args::translate(&v.slang_args)?;
    set_args_with(&v.id, &applied.knobs, dont_use, equiv, table, buffering)
}

/// The knobs `equiv.clock` and `equiv.resets` of a table entry as `NAME=VALUE` (the form of
/// `--set`), which `synth.seq_constprop` and the check read.
pub(crate) fn equiv_sets(entry: &EquivEntry) -> Result<Vec<String>> {
    // `--set` reads a TOML value: the table is an inline table (`{ "a" = "low" }`), whose keys
    // and strings are written as JSON strings, which TOML reads the same.
    Ok(vec![
        format!("equiv.clock={}", serde_json::to_string(&entry.clock)?),
        format!("equiv.resets={}", toml_inline_table(&entry.resets)?),
    ])
}

/// A map of strings as a TOML inline table, the form `--set` reads.
pub(crate) fn toml_inline_table(m: &BTreeMap<String, String>) -> Result<String> {
    let mut parts = Vec::with_capacity(m.len());
    for (k, v) in m {
        parts.push(format!(
            "{} = {}",
            serde_json::to_string(k)?,
            serde_json::to_string(v)?
        ));
    }
    Ok(format!("{{ {} }}", parts.join(", ")))
}

/// The command of one step: `siliconcraft run flow.toml --from S --to S`, resuming from the run
/// of the step before.
fn step_argv(sc: &Path, steps: &[&str], i: usize, sets: &[String]) -> Vec<String> {
    let mut a = vec![
        sc.to_string_lossy().into_owned(),
        "run".into(),
        "flow.toml".into(),
        "--color".into(),
        "never".into(),
        "--run-dir".into(),
        format!("run-{}", steps[i]),
        "--from".into(),
        steps[i].into(),
        "--to".into(),
        steps[i].into(),
    ];
    if i > 0 {
        a.push("--input-run".into());
        a.push(format!("run-{}", steps[i - 1]));
    }
    a.extend(sets.iter().cloned());
    a
}

/// Runs `argv` in `work` under `bench corpus measure`.
fn measure(
    exe: &Path,
    work: &Path,
    limits: (u64, u64),
    cap_kib: u64,
    tag: &str,
    argv: &[String],
    envs: &[(String, String)],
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
        .envs(envs.iter().map(|(k, v)| (k, v)))
        .current_dir(work)
        .status()
        .context("cannot start `bench corpus measure`")?;
    let m: Measured = read(&out)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .with_context(|| format!("`bench corpus measure` gave no measurement ({st})"))?;
    Ok((m, std::fs::read_to_string(&log).unwrap_or_default()))
}

/// Everything a variant needs from the sweep.
#[derive(Clone, Copy)]
struct Env<'a> {
    root: &'a Path,
    exe: &'a Path,
    sc: &'a Path,
    /// The compiled libraries of the kit, in load order.
    sclibs: &'a [PathBuf],
    /// The Liberty files of the libraries, for the netlist check and `OpenSTA`.
    libertys: &'a [PathBuf],
    pkg: &'a Path,
    logs: &'a Path,
    dont_use: &'a [String],
    /// The buffering knobs that depend on the kit.
    buffering_kit: &'a BufferingKit,
    areas: &'a LibCells,
    o: &'a Options,
    /// The `[[cpu_limit]]` row of each variant for the kit, by variant id.
    data_limits: &'a BTreeMap<String, u64>,
    /// The CPU time limit of the variant that runs; `run_variant` sets it from `--cpu-limit`,
    /// the row of the variant in `data_limits` or the default.
    cpu_limit_s: u64,
    mem_cap_mib: u64,
    /// The `OpenSTA` binary (`SC_OPENSTA`); `None`: its columns are not measured.
    opensta: Option<&'a Path>,
    /// A package folder that holds the sources of the EPFL circuits in place of `pkg` (the
    /// published netlists written as Verilog, `--best`); the manifest is still checked
    /// against `pkg`.
    job_pkg: Option<&'a Path>,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the signature serde's skip_serializing_if requires"
)]
fn is_zero(n: &u32) -> bool {
    *n == 0
}

fn round1(x: f64) -> f64 {
    (x * 10.0).round() / 10.0
}

/// What ended a variant early: step, status, first error, code.
type Failure = (String, Status, Option<String>, Option<String>);

/// A step that did not run or did not end well.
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

/// The first error of a step that did not end well and its diagnostic code.
fn step_error(
    env: &Env,
    status: Status,
    got: &Measured,
    log: &str,
) -> (Option<String>, Option<String>) {
    let wall_limit = env.cpu_limit_s * WALL_FACTOR;
    match (status, got.killed) {
        (Status::Ok, _) => (None, None),
        (Status::Timeout, Some(Killed::CpuLimit)) => {
            (Some(format!("CPU limit of {} s", env.cpu_limit_s)), None)
        }
        (Status::Timeout, _) => (Some(format!("wall limit of {wall_limit} s")), None),
        (Status::MemoryCap, _) => (Some(format!("memory cap of {} MiB", env.mem_cap_mib)), None),
        (Status::Crash, _) if got.signal.is_some() => (
            Some(format!("ended by signal {}", got.signal.unwrap_or(0))),
            None,
        ),
        _ => first_error_of(log),
    }
}

/// Keeps the printed output of a step that the row reads as `<step>.output.json`.
fn keep_output(work: &Path, step: &str, status: Status, log: &str) {
    if OUTPUT_STEPS.contains(&step)
        && status == Status::Ok
        && let Ok(json) = timing::first_json(log)
    {
        let _ = std::fs::write(
            work.join(format!("{step}.output.json")),
            super::step_output::unwrap_stage(json),
        );
    }
}

/// Runs the steps of `v` in `work` until one fails; the rows and the failure. A step whose
/// limit is spent before it starts is recorded as `timeout` and not started.
#[allow(clippy::too_many_lines, reason = "one list of steps")]
fn run_steps(
    env: &Env,
    v: &Variant,
    work: &Path,
    sets: &[String],
) -> (
    Vec<StepRow>,
    Option<Failure>,
    BTreeMap<String, serde_json::Value>,
) {
    let mut outputs = BTreeMap::new();
    let cap_kib = env.mem_cap_mib * 1024;
    let wall_limit = env.cpu_limit_s * WALL_FACTOR;
    let mut steps: Vec<StepRow> = Vec::new();
    let (mut cpu_spent, mut wall_spent) = (0.0_f64, 0.0_f64);
    let mut all = match with_block_steps(&env.o.steps(), v) {
        Ok(a) => a,
        Err(e) => {
            let (row, fail) = failed_step("setup", Status::Error, format!("{e:#}"));
            steps.push(row);
            return (steps, Some(fail), outputs);
        }
    };
    if env.o.corpus == Corpus::RtlBench
        && rtl_bench_constraints(env, &v.id).ok().flatten().is_some()
    {
        // After the last step of the flow, and before the check of the netlist.
        let at = all
            .iter()
            .position(|s| *s == EQUIV_STEP)
            .unwrap_or(all.len());
        all.insert(at, TIMING_STEP);
    }
    for (i, step) in all.iter().enumerate() {
        let Some(cpu_left) = seconds_left(env.cpu_limit_s, cpu_spent) else {
            let why = format!("CPU limit of {} s spent before the step", env.cpu_limit_s);
            let (row, fail) = failed_step(step, Status::Timeout, why);
            steps.push(row);
            return (steps, Some(fail), outputs);
        };
        let Some(wall_left) = seconds_left(wall_limit, wall_spent) else {
            let why = format!("wall limit of {wall_limit} s spent before the step");
            let (row, fail) = failed_step(step, Status::Timeout, why);
            steps.push(row);
            return (steps, Some(fail), outputs);
        };
        let mut step_sets = sets.to_vec();
        if *step == super::scan::SHIFT_SDC
            && let Err(e) = super::scan::write_shift_sdc(
                &work.join(super::scan::SHIFT_SDC_FILE),
                &outputs,
                &env.o.extra_sets,
            )
        {
            let (row, fail) = failed_step(step, Status::Error, format!("{e:#}"));
            steps.push(row);
            return (steps, Some(fail), outputs);
        }
        if *step == EQUIV_STEP && super::scan::on(&env.o.extra_sets) {
            let scan_sets = outputs
                .get(super::scan::INSERT_STEP)
                .context("no printed output of `dft_insert`")
                .and_then(super::scan::equiv_sets);
            match scan_sets {
                Ok(l) => {
                    for x in l {
                        step_sets.extend(["--set".to_owned(), x]);
                    }
                }
                Err(e) => {
                    let (row, fail) = failed_step(step, Status::Error, format!("{e:#}"));
                    steps.push(row);
                    return (steps, Some(fail), outputs);
                }
            }
        }
        let mut argv = step_argv(env.sc, &all, i, &step_sets);
        argv.push("--print-output".into());
        let capture = env.o.profile.as_ref().and_then(|p| {
            start_capture(
                p,
                &work.join(format!("{step}.tracy")),
                &work.join(format!("{step}.capture.log")),
            )
            .map_err(|e| println!("{}: {e:#}", v.id))
            .ok()
        });
        let envs = capture
            .as_ref()
            .map_or_else(Vec::new, |c| client_env(c.port));
        let measured = measure(
            env.exe,
            work,
            (wall_left, cpu_left),
            cap_kib,
            step,
            &argv,
            &envs,
        );
        if let Some(c) = capture
            && !finish_capture(c, 600)
        {
            println!("{}: {step}: the capture saw no client; no trace", v.id);
        }
        let (got, log) = match measured {
            Ok(r) => r,
            Err(e) => {
                let (row, fail) = failed_step(step, Status::Error, format!("{e:#}"));
                steps.push(row);
                return (steps, Some(fail), outputs);
            }
        };
        cpu_spent += got.cpu_s;
        wall_spent += got.wall_s;
        let status = step_status(&got, &log);
        keep_output(work, step, status, &log);
        if let Some(o) = step_output(status, &log) {
            outputs.insert((*step).to_owned(), o);
        }
        let (first_error, code) = step_error(env, status, &got, &log);
        steps.push(StepRow {
            step: (*step).to_owned(),
            status,
            wall_s: round1(got.wall_s),
            cpu_s: round1(got.cpu_s),
            max_rss_mib: got.max_rss_kib / 1024,
            sampled_peak_mib: got.sampled_peak_kib / 1024,
            exit_code: got.exit_code,
            signal: got.signal,
            first_error: first_error.clone(),
            loadavg: None,
            phases: phases::read(&work.join(format!("run-{step}"))),
            output_bytes: checkpoint_bytes(&work.join(format!("run-{step}")), step),
        });
        println!(
            "{}: {step} {} {:.1} s wall {:.1} s CPU {} MiB {}",
            v.id,
            status.as_str(),
            got.wall_s,
            got.cpu_s,
            got.max_rss_kib / 1024,
            first_error.as_deref().unwrap_or("")
        );
        if status != Status::Ok {
            return (
                steps,
                Some(((*step).to_owned(), status, first_error, code)),
                outputs,
            );
        }
        if stop_step(env.o).as_deref() == Some(*step) {
            break;
        }
    }
    (steps, None, outputs)
}

/// One timing step of a variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimingJob {
    /// Our timer in a delay mode at the harness period, from the netlist.
    Mode(&'static str),
    /// Our timer in a delay mode at the period of the variant, resumed after the netlist.
    Design(&'static str),
    /// `OpenSTA`: both periods and our worst setup endpoint.
    Opensta,
    /// Our timer on the worst setup endpoint of `OpenSTA`, resumed after the flat view.
    Cross,
}

impl TimingJob {
    fn step(self) -> String {
        match self {
            Self::Mode(m) => format!("timing_{m}"),
            Self::Design(m) => format!("timing_{m}_design"),
            Self::Opensta => "timing_opensta".to_owned(),
            Self::Cross => "timing_cross".to_owned(),
        }
    }
}

/// The delay mode of our timer that the cross columns use.
const CROSS_MODE: &str = "correlate";

/// Reads the files of one finished timing step into `result`. `design_period_ns` is the period
/// of the variant, when it has one.
fn read_timing(
    work: &Path,
    job: TimingJob,
    log: &str,
    unit_ns: f64,
    design_period_ns: Option<f64>,
    result: &mut TimingRow,
) -> Result<()> {
    let read = |dir: &str, f: &str| {
        std::fs::read_to_string(work.join(dir).join(f)).with_context(|| format!("{dir}/{f}"))
    };
    match job {
        TimingJob::Opensta => {
            let m = timing::parse_sta(log, unit_ns)?;
            result.opensta = Some(m);
            result.opensta_warnings = timing::sta_warnings(log);
            // The optional parts follow: a failure of one is the error of the step, and the
            // columns that were read stay.
            let mut first_error: Option<anyhow::Error> = None;
            if let Some(ours) = result.correlate.as_ref()
                && let Some(end) = ours.setup_worst.endpoint.as_deref()
            {
                let c = timing::parse_sta_cross(log, unit_ns, end, ours.setup_worst.path_delay_ns);
                let cross = result.cross.get_or_insert(timing::Cross {
                    agreement_threshold_relative: timing::AGREEMENT_THRESHOLD,
                    ours_worst_endpoint_in_opensta: None,
                    opensta_worst_endpoint_in_ours: None,
                });
                match c {
                    Ok(c) => cross.ours_worst_endpoint_in_opensta = Some(c),
                    Err(e) => first_error = Some(e),
                }
            }
            if let Some(p) = design_period_ns {
                match timing::parse_sta_design(log, unit_ns, p) {
                    Ok(d) => {
                        if let Some(m) = result.opensta.as_mut() {
                            m.at_design_period = Some(d);
                        }
                    }
                    Err(e) => first_error = first_error.or(Some(e)),
                }
            }
            if let Some(e) = first_error {
                return Err(e);
            }
        }
        TimingJob::Mode(kind) => {
            let dir = format!("timing-{kind}");
            let m = timing::parse_mode(&read(&dir, "summary.txt")?, &read(&dir, "paths.json")?)?;
            result.correlate = Some(m);
        }
        TimingJob::Design(kind) => {
            let p = design_period_ns.context("the variant has no period")?;
            let d = timing::parse_design_period(
                &read(&format!("timing-{kind}-design"), "summary.txt")?,
                p,
            )?;
            result
                .correlate
                .as_mut()
                .context("the timer has no setup column to put the design period in")?
                .at_design_period = Some(d);
        }
        TimingJob::Cross => {
            let opensta = result
                .opensta
                .as_ref()
                .context("no OpenSTA path to time in our timer")?;
            let end = opensta
                .setup_worst
                .endpoint
                .clone()
                .context("OpenSTA gave no endpoint")?;
            let c = timing::cross_in_ours(log, &end, opensta.setup_worst.path_delay_ns)?;
            result
                .cross
                .get_or_insert(timing::Cross {
                    agreement_threshold_relative: timing::AGREEMENT_THRESHOLD,
                    ours_worst_endpoint_in_opensta: None,
                    opensta_worst_endpoint_in_ours: None,
                })
                .opensta_worst_endpoint_in_ours = Some(c);
        }
    }
    Ok(())
}

/// Our setup slack of each endpoint at the period of the variant, from `endpoint_slacks.tsv`
/// of the report of the correlate run. The file is read line by line.
fn read_ours_endpoints(work: &Path) -> Result<BTreeMap<String, f64>> {
    let f = work.join("timing-correlate-design/endpoint_slacks.tsv");
    let file = std::fs::File::open(&f).with_context(|| f.display().to_string())?;
    endpoints::parse_ours(std::io::BufReader::new(file)).with_context(|| f.display().to_string())
}

/// Compares our slacks with the endpoint table of the `OpenSTA` output and writes the table of
/// every endpoint to the log folder.
fn compare_endpoints(
    work: &Path,
    ours: &BTreeMap<String, f64>,
    sta_log: &str,
    unit_ns: f64,
) -> Result<endpoints::EndpointCompare> {
    let block = timing::endpoint_block(sta_log)?;
    let sta = endpoints::parse_opensta(block, unit_ns);
    let (c, all) = endpoints::compare(ours, &sta, endpoints::TOLERANCE_NS);
    let file = work.join(endpoints::FILE);
    std::fs::write(&file, endpoints::table(&all)).with_context(|| file.display().to_string())?;
    Ok(c)
}

/// The `OpenSTA` binary when `SC_OPENSTA` is set; the run says once when it is not.
fn opensta_binary() -> Result<Option<PathBuf>> {
    if std::env::var_os("SC_OPENSTA").is_none() {
        println!(
            "SC_OPENSTA is not set (`nix develop .#ref`): the OpenSTA timing columns are not measured"
        );
        return Ok(None);
    }
    crate::reference::binary("OpenSTA", "SC_OPENSTA", "bin/sta").map(Some)
}

/// The `siliconcraft run` command line of one of our timer's timing steps.
fn sc_timing_argv(
    sc: &Path,
    mode: &str,
    flow: &str,
    run: &str,
    resume: Option<(&str, &str)>,
) -> Vec<String> {
    let mut a = vec![
        sc.to_string_lossy().into_owned(),
        "run".into(),
        flow.into(),
        "--color".into(),
        "never".into(),
        "--run-dir".into(),
        run.into(),
        "--set".into(),
        format!("timing.delay_calc={mode}"),
        "--set".into(),
        "timing.wire=none".into(),
    ];
    if let Some((from, input)) = resume {
        a.extend([
            "--from".into(),
            from.into(),
            "--input-run".into(),
            input.into(),
        ]);
    }
    a
}

/// Runs the timing steps on the written netlist of `work`: our timer in both delay modes at the
/// harness period and at the period of the variant, `OpenSTA` (both periods and our worst setup
/// endpoint), and our timer on the worst setup endpoint of `OpenSTA`. Each is a measured step; a
/// failure is a failed step and the column stays absent. The outcome of each step (status,
/// first error, code) is in `TimingRow::steps`; it is not a failure of the row.
///
/// The steps after the first of a mode resume from its checkpoints (`--input-run`): the
/// netlist is read once per mode, whatever the number of periods and endpoints.
#[allow(
    clippy::too_many_lines,
    reason = "one measured step per timer, each with its own failure handling"
)]
fn run_timing(
    env: &Env,
    v: &Variant,
    libs: &FlowLibs,
    work: &Path,
    spent: (f64, f64),
    period_ps: Option<u64>,
) -> (Vec<StepRow>, TimingRow) {
    let mut rows: Vec<StepRow> = Vec::new();
    let mut codes: BTreeMap<String, String> = BTreeMap::new();
    let fail = |rows: &mut Vec<StepRow>, step: &str, status: Status, why: String| {
        rows.push(failed_step(step, status, why).0);
    };
    let mut result = TimingRow {
        clock_period_ns: timing::CLOCK_PERIOD,
        constraints: env.buffering_kit.reference.as_ref().map_or_else(
            || timing::CONSTRAINTS_KEPT_DRIVERS.to_owned(),
            timing::constraints,
        ),
        ..TimingRow::default()
    };
    // The period of the variant in ps, whatever the kit (`Variant::period_ps`).
    let design_period_ns =
        period_ps.map(|ps| f64::from(u32::try_from(ps).unwrap_or(u32::MAX)) / 1000.0);
    let units = env.buffering_kit.sdc_units(env.o.kit);
    // The package file with the overlay of the corpus, or its failure as a failed timing step.
    let timed = variant_sdc(env, v, work)
        .and_then(|sdc| std::fs::read_to_string(sdc).map_err(anyhow::Error::from))
        .and_then(|t| {
            std::fs::write(
                work.join("timing.sdc"),
                timing::timed_text(&t, timing::CLOCK_PERIOD, &units)?,
            )?;
            if let Some(ps) = period_ps {
                std::fs::write(
                    work.join("timing-design.sdc"),
                    timing::timed_design_text(&t, ps, &units)?,
                )?;
            }
            Ok(())
        });
    if let Err(e) = timed {
        fail(&mut rows, "timing", Status::Error, format!("{e:#}"));
        result.steps = outcomes(&rows, &codes);
        return (rows, result);
    }
    let netlist = work.join("out/netlist.v");
    let sdc = work.join("timing.sdc");
    let design_sdc = work.join("timing-design.sdc");
    let cap_kib = env.mem_cap_mib * 1024;
    let (mut cpu_spent, mut wall_spent) = spent;
    let wall_limit = env.cpu_limit_s * WALL_FACTOR;
    let mut jobs: Vec<TimingJob> = Vec::new();
    jobs.push(TimingJob::Mode(CROSS_MODE));
    if design_period_ns.is_some() {
        jobs.push(TimingJob::Design(CROSS_MODE));
    }
    if env.opensta.is_some() {
        jobs.push(TimingJob::Opensta);
        jobs.push(TimingJob::Cross);
    }
    // Our setup slacks by endpoint at the design period, for the comparison with `OpenSTA`.
    let mut ours_endpoints: Option<BTreeMap<String, f64>> = None;
    for job in jobs {
        let name = job.step();
        // The command line, from what the earlier steps found.
        let argv: Result<Vec<String>> = (|| match job {
            TimingJob::Mode(mode) => {
                let flow =
                    timing::flow_text(&libs.sclibs, &netlist, &sdc, &format!("timing-{mode}"))?;
                std::fs::write(work.join(format!("timing-{mode}.toml")), flow)?;
                Ok(sc_timing_argv(
                    env.sc,
                    mode,
                    &format!("timing-{mode}.toml"),
                    &format!("run-timing-{mode}"),
                    None,
                ))
            }
            TimingJob::Design(mode) => {
                // Our side of the per-endpoint comparison: the report at the design period
                // is the summary and, for the correlate mode, `endpoint_slacks.tsv`
                // (`read_ours_endpoints`); no path is walked.
                let flow = timing::flow_text_design(
                    &libs.sclibs,
                    &netlist,
                    &design_sdc,
                    &format!("timing-{mode}-design"),
                    mode == CROSS_MODE,
                )?;
                std::fs::write(work.join(format!("timing-{mode}-design.toml")), flow)?;
                let a = sc_timing_argv(
                    env.sc,
                    mode,
                    &format!("timing-{mode}-design.toml"),
                    &format!("run-timing-{mode}-design"),
                    Some(("constraints", &format!("run-timing-{mode}"))),
                );
                Ok(a)
            }
            TimingJob::Opensta => {
                let sta = env.opensta.context("no OpenSTA")?;
                let ours = result
                    .correlate
                    .as_ref()
                    .and_then(|m| m.setup_worst.endpoint.as_deref());
                let script = work.join("timing.tcl");
                std::fs::write(
                    &script,
                    timing::sta_script(
                        &libs.libertys,
                        &netlist,
                        &v.top,
                        &sdc,
                        ours,
                        design_period_ns.map(|_| design_sdc.as_path()),
                    ),
                )?;
                Ok(vec![
                    sta.to_string_lossy().into_owned(),
                    "-no_init".into(),
                    "-no_splash".into(),
                    "-exit".into(),
                    script.to_string_lossy().into_owned(),
                ])
            }
            TimingJob::Cross => {
                let end = result
                    .opensta
                    .as_ref()
                    .and_then(|m| m.setup_worst.endpoint.as_deref())
                    .context("OpenSTA found no setup endpoint, or did not run")?;
                let flow = timing::cross_flow_text(&libs.sclibs, &netlist, &sdc, end)?;
                std::fs::write(work.join("timing-cross.toml"), flow)?;
                let mut a = sc_timing_argv(
                    env.sc,
                    CROSS_MODE,
                    "timing-cross.toml",
                    "run-timing-cross",
                    Some((timing::CROSS_STEP, &format!("run-timing-{CROSS_MODE}"))),
                );
                a.push("--print-output".into());
                Ok(a)
            }
        })();
        let argv = match argv {
            Ok(a) => a,
            Err(e) => {
                fail(&mut rows, &name, Status::Error, format!("{e:#}"));
                continue;
            }
        };
        let (Some(cpu_left), Some(wall_left)) = (
            seconds_left(env.cpu_limit_s, cpu_spent),
            seconds_left(wall_limit, wall_spent),
        ) else {
            fail(
                &mut rows,
                &name,
                Status::Timeout,
                "limit spent before the step".into(),
            );
            continue;
        };
        let (got, log) = match measure(
            env.exe,
            work,
            (wall_left, cpu_left),
            cap_kib,
            &name,
            &argv,
            &[],
        ) {
            Ok(r) => r,
            Err(e) => {
                fail(&mut rows, &name, Status::Error, format!("{e:#}"));
                continue;
            }
        };
        cpu_spent += got.cpu_s;
        wall_spent += got.wall_s;
        let mut status = step_status(&got, &log);
        let (mut why, code) = if status == Status::Ok {
            (None, None)
        } else {
            let (line, code) = first_error_of(&log);
            let limit = match (status, got.killed) {
                (Status::Timeout, Some(Killed::CpuLimit)) => {
                    Some(format!("CPU limit of {} s", env.cpu_limit_s))
                }
                (Status::Timeout, _) => Some(format!("wall limit of {wall_limit} s")),
                (Status::MemoryCap, _) => Some(format!("memory cap of {} MiB", env.mem_cap_mib)),
                _ => None,
            };
            (limit.or(line), code)
        };
        if let Some(c) = code {
            codes.insert(name.clone(), c);
        }
        if status == Status::Ok {
            let parsed = read_timing(
                work,
                job,
                &log,
                units.time_ns,
                design_period_ns,
                &mut result,
            )
            .and_then(|()| match job {
                TimingJob::Design(m) if m == CROSS_MODE => {
                    ours_endpoints = Some(read_ours_endpoints(work)?);
                    Ok(())
                }
                TimingJob::Opensta => {
                    if let (Some(ours), true) =
                        (ours_endpoints.as_ref(), design_period_ns.is_some())
                    {
                        result.endpoint_compare =
                            Some(compare_endpoints(work, ours, &log, units.time_ns)?);
                    }
                    Ok(())
                }
                _ => Ok(()),
            });
            if let Err(e) = parsed {
                status = Status::Error;
                why = Some(format!("{e:#}"));
            }
        }
        println!(
            "{}: {name} {} {:.1} s wall {:.1} s CPU {} MiB {}",
            v.id,
            status.as_str(),
            got.wall_s,
            got.cpu_s,
            got.max_rss_kib / 1024,
            why.as_deref().unwrap_or("")
        );
        rows.push(StepRow {
            step: name.clone(),
            status,
            wall_s: round1(got.wall_s),
            cpu_s: round1(got.cpu_s),
            max_rss_mib: got.max_rss_kib / 1024,
            sampled_peak_mib: got.sampled_peak_kib / 1024,
            exit_code: got.exit_code,
            signal: got.signal,
            first_error: why.clone(),
            loadavg: None,
            phases: Vec::new(),
            output_bytes: None,
        });
    }
    result.steps = outcomes(&rows, &codes);
    (rows, result)
}

/// The outcome of each timing step row, with the code read from its log.
fn outcomes(rows: &[StepRow], codes: &BTreeMap<String, String>) -> BTreeMap<String, TimingOutcome> {
    rows.iter()
        .map(|r| {
            (
                r.step.clone(),
                TimingOutcome {
                    status: r.status,
                    first_error: r.first_error.clone(),
                    error_code: codes.get(&r.step).cloned(),
                },
            )
        })
        .collect()
}

/// The `--set` argument that gives every `siliconcraft run` of the flow its thread count.
fn thread_set(threads: u32) -> [String; 2] {
    ["--set".to_owned(), format!("run.threads={threads}")]
}

/// The text of `sets.txt`: one argument per line, and every line ends with a newline, the last
/// one too. A shell `read` loop drops a last line that has none, and a driver that appends to
/// the file would join its first argument to that line.
pub(crate) fn sets_text(sets: &[String]) -> String {
    let mut text = String::new();
    for a in sets {
        text.push_str(a);
        text.push('\n');
    }
    text
}

/// The `--set` arguments with one pair per knob: a knob given twice keeps its last value, in the
/// place of its last pair, so `sets.txt` shows the effective settings and a driver that reads
/// the file and appends to it cannot be overridden by an earlier value (issue 1209).
pub(crate) fn last_wins(sets: Vec<String>) -> Vec<String> {
    let name = |v: &str| {
        v.split_once('=')
            .map_or(v.to_owned(), |(n, _)| n.to_owned())
    };
    let mut out: Vec<String> = Vec::with_capacity(sets.len());
    let mut it = sets.into_iter();
    while let Some(flag) = it.next() {
        let Some(value) = it.next() else {
            out.push(flag);
            break;
        };
        let n = name(&value);
        let mut i = 0;
        while i + 1 < out.len() {
            if out[i] == "--set" && name(&out[i + 1]) == n {
                out.drain(i..i + 2);
            } else {
                i += 2;
            }
        }
        out.push(flag);
        out.push(value);
    }
    out
}

/// The job and the constraint file of a PULP variant: the file list with the replaced sources,
/// and the SDC of the package, rewritten for the kit and the period when they need it.
fn pulp_job_and_sdc(
    env: &Env,
    v: &Variant,
    sdc_period_ps: Option<u64>,
    work: &Path,
) -> Result<(crate::corpus::Job, PathBuf)> {
    let dir = v.package_dir(env.pkg)?;
    let mut list = filelist::parse(&read(&dir.join("filelist.f"))?, &dir)?;
    // A source the corpus reads from a copy (`bench/corpus/pulp-replace.toml`) is under the root
    // `CORPUS`.
    let corpus = env.root.join(filelist::CORPUS_DIR);
    let replaced = filelist::replace_sources(
        &mut list,
        &filelist::replacements()?,
        env.pkg,
        &corpus,
        &v.id,
    )?;
    let mut job = filelist::job(env.pkg, &list, &v.top)?;
    job.knobs = slang_args::translate(&v.slang_args)?.knobs;
    if replaced {
        job.roots.push(format!("CORPUS={}", corpus.display()));
    }
    let sdc = dir.join("asap7/default.sdc");
    if !sdc.is_file() {
        bail!("no {}", sdc.display());
    }
    // The design-rule steps build the timer, which refuses the driving cell of a kit that does
    // not have it (`TIM0205`). A kit with a reference cell reads the constraint file with the
    // driving cell and the load of that cell and the other values in the units of the kit, as
    // the timing steps do, in every buffering mode, so the baselines read the same constraints.
    let sdc = if env.buffering_kit.reference.is_some()
        || sdc_period_ps.is_some()
        || super::sdc_overlay::has(&v.id, env.o.kit)?
    {
        let copy = work.join("buffering.sdc");
        let units = env.buffering_kit.sdc_units(env.o.kit);
        std::fs::write(
            &copy,
            timing::kit_sdc(
                &super::sdc_overlay::package_sdc(&sdc, &v.id, env.o.kit)?,
                &units,
                sdc_period_ps,
            )?,
        )?;
        copy
    } else {
        sdc
    };
    Ok((job, sdc))
}

/// The constraint files of a variant of the rtl-bench package and the Tcl variables its files
/// read, for the kit of the run. None when the package lists no file for the variant.
fn rtl_bench_constraints(env: &Env, id: &str) -> Result<Option<(Constraints, Vec<String>)>> {
    let mv = rtl_bench::variant_of(env.root, id)?;
    if mv.sdc.is_empty() {
        return Ok(None);
    }
    let pkg = Corpus::RtlBench.package()?;
    let files = mv.sdc_files(&pkg);
    let names = files
        .iter()
        .map(|f| {
            f.strip_prefix(&pkg)
                .unwrap_or(f)
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    let cons = Constraints {
        files,
        variables: mv.sdc_variables_for(env.o.kit.technology()),
        skips: mv
            .sdc_skips
            .iter()
            .map(|s| (s.file.clone(), s.line, s.reason.clone()))
            .collect(),
        unresolved: mv.sdc_unresolved_for(env.o.kit.technology()),
        timed: true,
    };
    Ok(Some((cons, names)))
}

/// The clock period in ps of the variant for the kit of the run, its source and the variant, when
/// the package lists no constraint file for it and `bench/corpus/rtl-bench-periods.toml` has a
/// period. None otherwise: the clocks of the package files, or no clock.
fn rtl_bench_period(env: &Env, id: &str) -> Result<Option<(u64, String, rtl_bench::Variant)>> {
    let mv = rtl_bench::variant_of(env.root, id)?;
    if !mv.sdc.is_empty() {
        return Ok(None);
    }
    Ok(mv
        .period_for(env.o.kit.technology())
        .map(|(ps, source)| (ps, source.to_owned()))
        .map(|(ps, source)| (ps, source, mv)))
}

/// The inputs of a variant of the rtl-bench corpus, the way `elaborate` reads them: the job from
/// the manifest, one library and one black box for each macro view, and the constraint files of
/// the package when it lists some for the variant (an empty one when it lists none).
fn rtl_bench_inputs(
    env: &Env,
    v: &Variant,
    work: &Path,
) -> Result<(crate::corpus::Job, Constraints, FlowLibs)> {
    let runner = crate::corpus::Runner::new()?;
    let (job, macros) = super::elaborate::rtl_bench_job(env.root, &v.id, true, &runner, env.o.kit)?;
    let sdc = work.join("buffering.sdc");
    std::fs::write(&sdc, EMPTY_SDC)?;
    let cons = match rtl_bench_constraints(env, &v.id)? {
        Some((cons, _)) => cons,
        None => match rtl_bench_period(env, &v.id)? {
            // The package lists no constraint file: the clocks get the period of the periods file.
            Some((ps, _, mv)) => {
                std::fs::write(&sdc, mv.period_sdc(ps)?)?;
                Constraints {
                    timed: true,
                    ..Constraints::one(&sdc)
                }
            }
            None => Constraints::one(&sdc),
        },
    };
    let mut libs = FlowLibs {
        sclibs: env.sclibs.to_vec(),
        libertys: env.libertys.to_vec(),
        black_boxes: None,
    };
    // The Liberty view of a macro sits next to its compiled library.
    libs.libertys
        .extend(macros.sclibs.iter().map(|p| p.with_extension("lib")));
    libs.sclibs.extend(macros.sclibs);
    if !macros.black_boxes.is_empty() {
        libs.black_boxes = Some(serde_json::Value::Array(macros.black_boxes));
    }
    Ok((job, cons, libs))
}

/// The constraint file of a variant that the package lists no constraint file for.
const EMPTY_SDC: &str = "# no constraints: the corpus has no clock period for this variant yet\n";

/// The variant of the rtl-bench manifest in the shape the sweep reads. The fields that only the
/// PULP package has are empty: its size is unknown (0) and it has no period.
pub(crate) fn pulp_shaped(v: &rtl_bench::Variant) -> Variant {
    Variant {
        id: v.id.clone(),
        base: None,
        design: v.name.clone(),
        description: v.description.clone(),
        top: v.top.clone(),
        size: "none".to_owned(),
        cells: 0,
        period: "TBD".to_owned(),
        asap7_period_ps: None,
        sky130_period_ps: None,
        sky130_period_source: None,
        sky130_min_ps: None,
        sky130_min_source: None,
        orfs_min_ps: None,
        orfs_min_source: None,
        pnr_relaxed_ps: None,
        pnr_relaxed_source: None,
        technologies: Vec::new(),
        slang_args: Vec::new(),
        macros: Vec::new(),
        targets: Vec::new(),
        blocks: v.blocks.clone(),
    }
}

/// The folder of the variant with its flow file, and the `--set` arguments.
///
/// `sdc_period_ps` is the clock period the copy of the constraint file takes, when it differs
/// from the file of the package (`Period::in_sdc`).
fn prepare(
    env: &Env,
    v: &Variant,
    sdc_period_ps: Option<u64>,
) -> Result<(PathBuf, Vec<String>, FlowLibs)> {
    let stage = (env.o.buffering != Buffering::Off).then_some(env.buffering_kit);
    let table = match &env.o.equiv {
        Some(e) => e.table.clone(),
        // A root without the table (a test folder) has no variant with a clock.
        None => match env.root.join(EQUIV_TABLE) {
            t if t.is_file() => equiv_table(&read(&t)?)?,
            _ => BTreeMap::new(),
        },
    };
    let scan = super::scan::on(&env.o.extra_sets);
    let scan_ports = if scan {
        super::scan::ports_of(env.root, &v.id)?
    } else {
        None
    };
    let (dont_use, lifted) = super::scan::dont_use(env.dont_use, scan);
    let work = env.logs.join(&v.id);
    std::fs::create_dir_all(work.join("out"))?;
    let (job, cons, libs) = match env.o.corpus {
        Corpus::Pulp => {
            let (job, sdc) = pulp_job_and_sdc(env, v, sdc_period_ps, &work)?;
            (job, Constraints::one(&sdc), flow_libs(env, &v.id, &work)?)
        }
        Corpus::RtlBench => rtl_bench_inputs(env, v, &work)?,
        Corpus::Epfl => {
            let sdc = work.join("buffering.sdc");
            std::fs::write(&sdc, EMPTY_SDC)?;
            let ev = super::epfl::variant_of(env.root, env.pkg, &v.id)?;
            (
                super::epfl::job(env.job_pkg.unwrap_or(env.pkg), &ev),
                Constraints::one(&sdc),
                flow_libs(env, &v.id, &work)?,
            )
        }
    };
    let mut sets = set_args_with(
        &v.id,
        &job.knobs,
        &dont_use,
        env.o.equiv.as_ref(),
        &table,
        stage,
    )?;
    sets.extend(thread_set(env.o.threads));
    sets.extend(super::scan::flow_sets(scan_ports.as_ref()));
    for x in env
        .o
        .extra_sets
        .iter()
        .filter(|x| !super::scan::is_switch(x))
    {
        sets.extend(["--set".to_owned(), x.clone()]);
    }
    let sets = last_wins(sets);
    if env.o.signoff || env.o.keep_netlist {
        std::fs::create_dir_all(work.join(SIGNOFF_DIR))?;
    }
    let equiv = env.o.equiv.as_ref().map(|_| EquivStep {
        top: v.top.as_str(),
        libertys: libs.libertys.clone(),
        black_boxes: libs.black_boxes.as_ref(),
    });
    let shift_sdc = work.join(super::scan::SHIFT_SDC_FILE);
    let enable = scan_ports;
    let back = back_steps_with(
        &cons,
        equiv,
        env.o.buffering,
        env.o.signoff,
        scan.then_some(shift_sdc.as_path()),
        enable.as_ref(),
    )?;
    let flow = flow_text_with(
        &job,
        &libs.sclibs,
        &(super::scan::note(scan, lifted) + &block_text(v)? + &back),
        libs.black_boxes.as_ref(),
    )?;
    std::fs::write(work.join("flow.toml"), flow)?;
    std::fs::write(work.join("sets.txt"), sets_text(&sets))?;
    Ok((work, sets, libs))
}

/// The libraries every step that reads the netlist of a variant gets: the kit and, when the flow
/// takes the views of the memory macros, one library per view.
struct FlowLibs {
    /// The compiled libraries, in load order.
    sclibs: Vec<PathBuf>,
    /// The Liberty files of the libraries.
    libertys: Vec<PathBuf>,
    /// The `black_boxes` of `elaborate`; none without views.
    black_boxes: Option<serde_json::Value>,
}

/// The libraries of variant `id`, generating its views into `work/views` when the flow takes
/// them (`takes_views`). The synthesis flow, the equivalence check and every timing step get
/// their libraries from here, so a netlist with view instances reads in all of them.
fn flow_libs(env: &Env, id: &str, work: &Path) -> Result<FlowLibs> {
    let data = super::macros::MacroData::builtin()?;
    let mut libs = FlowLibs {
        sclibs: env.sclibs.to_vec(),
        libertys: env.libertys.to_vec(),
        black_boxes: None,
    };
    if takes_views(env.o.buffering, &data, id) {
        let views = data.views(id, env.o.kit, env.sc, &work.join("views"))?;
        for s in &views.summaries {
            println!("{id}: {s}");
        }
        libs.sclibs.extend(views.sclibs);
        libs.libertys
            .extend(views.files.values().map(|f| f.1.clone()));
        libs.black_boxes = Some(views.black_boxes);
    }
    Ok(libs)
}

/// Whether a flow in `mode` takes the views of the memory macros of variant `id`: buffering in
/// full on a variant that has views (`bench/corpus/pulp-macros.toml`), so that `elaborate`
/// makes each black box an instance of its view and the stage `buffer` and its trial placement go
/// around the memories. The other modes keep the flow of their baselines.
fn takes_views(mode: Buffering, data: &super::macros::MacroData, id: &str) -> bool {
    mode == Buffering::Full && data.has_views(id)
}

/// The netlist totals of a finished flow.
fn netlist_totals(env: &Env, work: &Path) -> Result<(Totals, (u64, u64))> {
    let text =
        std::fs::read_to_string(work.join("out/netlist.v")).context("the flow wrote no netlist")?;
    Ok((
        design_totals(&text, env.areas)?,
        buffering::netlist_shape(&text),
    ))
}

/// The buffering columns of a finished flow from the outputs and logs of its steps.
fn buffering_row(
    mode: Buffering,
    work: &Path,
    area_um2: f64,
    shape: (u64, u64),
) -> Result<Option<BufferingRow>> {
    let name = match mode {
        Buffering::Off => "off",
        Buffering::DelayMap => "delay-map",
        Buffering::Full => "full",
        Buffering::Logical => "logical",
    };
    // Only the steps that the mode runs are read, so a file left in the folder is no column.
    let get = |f: &str| std::fs::read_to_string(work.join(f)).ok();
    let parts = if mode == Buffering::Full {
        let p = buffering::Parts {
            drc_before: get("drc_before.output.json"),
            buffer: get("buffer.output.json"),
            buffer_log: get("buffer.log"),
            drc_after: get("drc_after.output.json"),
        };
        if p.buffer.is_none() || p.drc_before.is_none() || p.drc_after.is_none() {
            bail!("the flow kept no output of `drc_before`, `buffer` or `drc_after`");
        }
        p
    } else {
        buffering::Parts::default()
    };
    buffering::assemble(name, &parts, Some(area_um2), Some(shape)).map(Some)
}

/// Copies the files of [`EQUIV_KEPT`] that the check wrote in `from` to `to`; it runs whether
/// the step ended, failed or stopped on a budget, and a file the check did not write is left out.
fn keep_equiv_files(from: &Path, to: &Path) {
    let _ = std::fs::create_dir_all(to);
    for f in EQUIV_KEPT {
        let _ = std::fs::copy(from.join(f), to.join(f));
    }
}

/// The verdict and the files of the netlist check stay with the logs ([`EQUIV_KEPT`]).
fn read_equiv(env: &Env, work: &Path) -> Option<EquivRow> {
    env.o.equiv.as_ref()?;
    let to = work.join("equiv");
    keep_equiv_files(&work.join("out/equiv/equiv"), &to);
    std::fs::read_to_string(to.join("verdict.json"))
        .ok()
        .and_then(|t| equiv_row(&t).ok())
}

/// Copies the netlist of the flow and the constraint file it read (`buffering.sdc` when the kit
/// has a reference cell or the variant an overlay, else the file of the package) next to the trial placement in
/// `SIGNOFF_DIR`, before `clean` deletes `out/`. A file the flow did not write is left out and
/// named on the output.
fn keep_signoff(env: &Env, v: &Variant, work: &Path) {
    let dir = work.join(SIGNOFF_DIR);
    let copy = work.join("buffering.sdc");
    let sdc = if copy.is_file() {
        copy
    } else {
        match variant_sdc(env, v, work) {
            Ok(p) => p,
            Err(e) => {
                println!("{}: no constraint file to keep: {e:#}", v.id);
                return;
            }
        }
    };
    for (from, to) in [
        (work.join("out/netlist.v"), "netlist.v"),
        (sdc, "design.sdc"),
    ] {
        if let Err(e) = std::fs::copy(&from, dir.join(to)) {
            println!("{}: no {SIGNOFF_DIR}/{to}: {e}", v.id);
        }
    }
    if env.o.signoff && !dir.join("design.def").is_file() {
        println!("{}: no {SIGNOFF_DIR}/design.def", v.id);
    }
}

/// The checkpoints and the netlist are large; the logs and `SIGNOFF_DIR` stay.
fn clean(work: &Path) {
    for entry in std::fs::read_dir(work).into_iter().flatten().flatten() {
        if entry.file_name().to_string_lossy().starts_with("run-") && entry.path().is_dir() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    let _ = std::fs::remove_dir_all(work.join("out"));
}

/// The step after which a variant stops: `--to`, or `opt` (the stage `logic_opt`) for the EPFL
/// corpus, whose circuits have no clock and no constraints.
fn stop_step(o: &Options) -> Option<String> {
    match (&o.to, o.corpus) {
        (Some(t), _) => Some(t.clone()),
        (None, Corpus::Epfl) => Some("opt".to_owned()),
        // The windows read the checkpoints of `opt` and `map`: nothing after is needed.
        (None, _) if o.windows.is_some() => Some("map".to_owned()),
        (None, _) => None,
    }
}

/// The research table of `--best` for one EPFL circuit: the published netlist, its check and
/// structure, and the synthesis flow run on it as Verilog (its own run folder below `work`,
/// removed after the table is made).
fn best_table(env: &Env, work: &Path, v: &Variant) -> Result<String> {
    let verilog = {
        let path = super::epfl_best::best_file(&v.id)?;
        let bytes = std::fs::read(&path)?;
        let (blif, _) = sc_blif::read(&bytes, &path.display().to_string())
            .map_err(|ds| anyhow::anyhow!("{}: {}", ds[0].code().as_str(), ds[0].message))?;
        super::epfl_best::to_verilog(&blif.model, &v.top)?
    };
    let pkg = work.join("best-pkg");
    let file = pkg.join(&v.design).join(format!("{}.v", v.id));
    std::fs::create_dir_all(file.parent().context("a folder")?)?;
    std::fs::write(&file, verilog)?;
    let logs = work.join("best-run");
    std::fs::create_dir_all(&logs)?;
    let env2 = Env {
        job_pkg: Some(&pkg),
        logs: &logs,
        ..*env
    };
    let ran: Result<PathBuf, String> = match prepare(&env2, v, None) {
        Err(e) => Err(format!("{e:#}")),
        Ok((w2, sets, _)) => {
            let (_, failed, _) = run_steps(&env2, v, &w2, &sets);
            match failed {
                Some((step, status, _, why)) => Err(format!(
                    "step {step} ended {status:?}: {}",
                    why.unwrap_or_default()
                )),
                None => Ok(w2),
            }
        }
    };
    let text = super::epfl_best::report(&super::epfl_best::Inputs {
        id: &v.id,
        top: &v.top,
        work,
        flow: ran.as_deref().map_err(String::clone),
    });
    if let Ok(w2) = &ran {
        clean(w2);
    }
    text
}

/// The output `aig` of an EPFL row: the two-input ANDs and the levels of the AIG of the Bit IR in
/// the checkpoint of the stage `logic_opt` (an XOR counted as three ANDs, as `bench aig-stats`
/// counts). The circuits are one module, so per module and inlined agree.
fn aig_output(env: &Env, work: &Path, top: &str) -> Result<(serde_json::Value, serde_json::Value)> {
    use sc_bit::{BIT, BitIr};
    let run = work.join("run-opt");
    let cp = std::fs::read_dir(run.join("checkpoints"))
        .with_context(|| format!("no checkpoint of the step opt under {}", run.display()))?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "sckpt"))
        .with_context(|| format!("no checkpoint file of the step opt under {}", run.display()))?;
    let scratch = tempfile::tempdir()?;
    let db = crate::footprint::open_db(&cp, scratch.path())?;
    let snap = db.snapshot();
    let ir = snap
        .design
        .ext::<BitIr>(&BIT)
        .context("the checkpoint of the step opt has no Bit IR")?;
    let stats = crate::aig_stats::analyse(ir, top, None, scratch.path(), 1)?;
    let _ = env;
    let lut6 = lut6_output(ir, top)?;
    Ok((
        serde_json::json!({
            "ands": stats.per_module.plain.ands,
            "levels": stats.per_module.plain.levels,
        }),
        lut6,
    ))
}

/// The output `lut6` of an EPFL row: the LUT-6 cover of the Bit IR after the stage `logic_opt` in
/// both modes (`size`: least tables; `depth`: least levels over the kept cuts, then least
/// tables), each with the seconds it took, and checked against the Bit IR by simulation. A
/// table that differs from its cone is an error of the row.
fn lut6_output(ir: &sc_bit::BitIr, top: &str) -> Result<serde_json::Value> {
    use sc_synth::map::lut::{LutMode, LutOpts, lut_check, lut_cover};
    let m = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == top)
        .with_context(|| format!("no module `{top}` in the Bit IR"))?;
    let mut out = serde_json::Map::new();
    for (name, mode) in [("size", LutMode::Size), ("depth", LutMode::Depth)] {
        #[allow(
            clippy::disallowed_methods,
            reason = "a measured wall time of the bench"
        )]
        let t = std::time::Instant::now();
        let cover = lut_cover(ir, m, mode, &LutOpts::default())
            .map_err(|e| anyhow::anyhow!("lut6 {name}: {}", e.message))?;
        let secs = t.elapsed().as_secs_f64();
        lut_check(ir, m, &cover, 16, 0x5C_E9F1).map_err(|e| anyhow::anyhow!("lut6 {name}: {e}"))?;
        out.insert(
            name.to_owned(),
            serde_json::json!({
                "luts": cover.luts.len(),
                "levels": cover.levels,
                "seconds": secs,
            }),
        );
    }
    Ok(serde_json::Value::Object(out))
}

/// The constraint file of the variant in the package; with an overlay of the corpus
/// (`pulp-sdc.toml`) the copy of the package file with the overlay in `work`.
fn variant_sdc(env: &Env, v: &Variant, work: &Path) -> Result<PathBuf> {
    let id = v.base.as_deref().unwrap_or(&v.id);
    let (family, name) = id.split_once('.').unwrap_or((id, ""));
    let file = env
        .pkg
        .join(family)
        .join("variants")
        .join(name)
        .join("asap7/default.sdc");
    if !super::sdc_overlay::has(&v.id, env.o.kit)? {
        return Ok(file);
    }
    let copy = work.join("package.sdc");
    std::fs::write(
        &copy,
        super::sdc_overlay::package_sdc(&file, &v.id, env.o.kit)?,
    )?;
    Ok(copy)
}

/// Runs one variant through the steps and makes its row. A harness error (the file list, the
/// constraint file, the process measurement, the netlist) is a failed row of the step it hit,
/// never an error of the sweep.
#[allow(
    clippy::too_many_lines,
    reason = "the setup, the steps, the timing and the row in one place"
)]
fn run_variant(env: &Env, v: &Variant) -> Row {
    let env = &Env {
        cpu_limit_s: resolve_cpu_limit(env.o.cpu_limit_s, env.data_limits.get(&v.id).copied()),
        ..*env
    };
    println!(
        "{}: run ({} cells, CPU limit {} s, wall limit {} s)",
        v.id,
        v.size,
        env.cpu_limit_s,
        env.cpu_limit_s * WALL_FACTOR
    );
    let load_start = load_average();
    let work = env.logs.join(&v.id);
    // An rtl-bench variant without a constraint file in the package takes the period of the periods
    // file; without one its flow reads an empty constraint file.
    let period = match env.o.corpus {
        Corpus::Pulp => v.period_ps(env.o.kit, env.o.period_ps),
        Corpus::RtlBench => rtl_bench_period(env, &v.id).map(|p| {
            p.map(|(ps, source, _)| super::manifest::Period {
                ps,
                source,
                in_sdc: false,
            })
        }),
        Corpus::Epfl => Ok(None),
    };
    let prepared = match &period {
        Ok(p) => prepare(env, v, p.as_ref().filter(|p| p.in_sdc).map(|p| p.ps)),
        Err(e) => Err(anyhow::anyhow!("{e:#}")),
    };
    let period = period.ok().flatten();
    let (steps, failed, totals, timing, stage, outputs) = match prepared {
        Err(e) => {
            let (row, fail) = failed_step("setup", Status::Error, format!("{e:#}"));
            (vec![row], Some(fail), None, None, None, BTreeMap::new())
        }
        Ok((_, sets, libs)) => {
            let (mut steps, mut failed, mut outputs) = run_steps(env, v, &work, &sets);
            if env.o.corpus == Corpus::Epfl && failed.is_none() {
                match aig_output(env, &work, &v.top) {
                    Ok((o, lut6)) => {
                        outputs.insert("aig".to_owned(), o);
                        outputs.insert("lut6".to_owned(), lut6);
                        if env.o.abc_scripts {
                            match super::epfl_gap::table(&work, &v.id, &v.top, 3000) {
                                Ok(t) => print!("{t}"),
                                Err(e) => println!("{}: abc scripts: {e:#}", v.id),
                            }
                        }
                        if env.o.best {
                            match best_table(env, &work, v) {
                                Ok(t) => print!("{t}"),
                                Err(e) => println!("{}: best netlist: {e:#}", v.id),
                            }
                        }
                    }
                    Err(e) => {
                        let (row, fail) = failed_step("aig", Status::Error, format!("{e:#}"));
                        steps.push(row);
                        failed = Some(fail);
                    }
                }
            }
            if let (Some(w), None) = (&env.o.windows, &failed) {
                match super::windows::outputs(&work, &v.top, w) {
                    Ok(o) => {
                        outputs.insert("windows".to_owned(), o);
                    }
                    Err(e) => {
                        let (row, fail) = failed_step("windows", Status::Error, format!("{e:#}"));
                        steps.push(row);
                        failed = Some(fail);
                    }
                }
            }
            // The netlist exists when the flow got past its last synthesis step, also when the
            // netlist check after it failed.
            let written = stop_step(env.o).is_none()
                && steps
                    .iter()
                    .any(|s| s.step == "verilog" && s.status == Status::Ok);
            if written {
                let totals = match netlist_totals(env, &work) {
                    Ok(t) => Some(t),
                    Err(e) => {
                        let (row, fail) = failed_step("netlist", Status::Error, format!("{e:#}"));
                        steps.push(row);
                        failed = failed.or(Some(fail));
                        None
                    }
                };
                let (totals, shape) = totals.unzip();
                let stage = match (&totals, shape, &failed) {
                    (Some(t), Some(shape), None) => {
                        match buffering_row(env.o.buffering, &work, t.area, shape) {
                            Ok(r) => r,
                            Err(e) => {
                                let (row, fail) =
                                    failed_step("buffering", Status::Error, format!("{e:#}"));
                                steps.push(row);
                                failed = Some(fail);
                                None
                            }
                        }
                    }
                    _ => None,
                };
                let mut timing = None;
                // Timed only when the flow itself ended well. A timing failure is recorded in
                // `timing.steps` and does not change the status of the row.
                if totals.is_some() && failed.is_none() && env.o.corpus == Corpus::Pulp {
                    let spent = (
                        steps.iter().map(|s| s.cpu_s).sum(),
                        steps.iter().map(|s| s.wall_s).sum(),
                    );
                    let (rows, t) =
                        run_timing(env, v, &libs, &work, spent, period.as_ref().map(|p| p.ps));
                    steps.extend(rows);
                    timing = Some(t);
                }
                (steps, failed, totals, timing, stage, outputs)
            } else {
                (steps, failed, None, None, None, outputs)
            }
        }
    };
    let constraint_files = match env.o.corpus {
        Corpus::Pulp | Corpus::Epfl => Vec::new(),
        Corpus::RtlBench => rtl_bench_constraints(env, &v.id)
            .ok()
            .flatten()
            .map(|c| c.1)
            .unwrap_or_default(),
    };
    let mut outputs = outputs;
    if let Some(o) = timing.as_ref().and_then(TimingRow::correlate_output) {
        outputs.insert("timing_correlate".to_owned(), o);
    }
    let equiv = read_equiv(env, &work);
    if env.o.signoff || env.o.keep_netlist {
        keep_signoff(env, v, &work);
    }
    clean(&work);
    let sum: Option<&Totals> = totals.as_ref();
    // The totals are those of the synthesis flow: the timing steps are not part of them, so the
    // changed list does not move when a run has `SC_OPENSTA` and the next one has not.
    let flow = steps.iter().filter(|s| !s.step.starts_with("timing"));
    let (status, failed_step, first_error, error_code) = match failed {
        Some((step, status, error, code)) => (status, Some(step), error, code),
        None => (Status::Ok, None, None, None),
    };
    Row {
        design_id: env.o.corpus.design_id(&v.id),
        cells_estimate: v.cells,
        status,
        failed_step,
        first_error,
        error_code,
        cells: sum.map(|x| x.cells),
        flops: sum.map(|x| x.flops),
        latches: sum.map(|x| x.latches),
        clock_gates: sum.map(|x| x.clock_gates),
        area_um2: sum.map(|x| (x.area * 100.0).round() / 100.0),
        wall_s: round1(flow.clone().map(|s| s.wall_s).sum()),
        cpu_s: round1(flow.clone().map(|s| s.cpu_s).sum()),
        max_rss_mib: flow.clone().map(|s| s.max_rss_mib).max().unwrap_or(0),
        sampled_peak_mib: flow.map(|s| s.sampled_peak_mib).max().unwrap_or(0),
        steps,
        outputs,
        loadavg_start: load_start,
        loadavg_end: load_average(),
        log_dir: work
            .strip_prefix(env.root)
            .unwrap_or(&work)
            .to_string_lossy()
            .into_owned(),
        equiv,
        timing,
        buffering: stage,
        clock_period_ps: period.as_ref().map(|p| p.ps),
        period_source: match (period, env.o.corpus) {
            (Some(p), _) => Some(p.source),
            (None, Corpus::RtlBench) if !constraint_files.is_empty() => {
                Some("the clocks of the constraint files of the package".to_owned())
            }
            (None, Corpus::RtlBench) => {
                Some("none: the flow read an empty constraint file".to_owned())
            }
            (None, Corpus::Pulp) => None,
            (None, Corpus::Epfl) => Some(
                "none: the suite has no clock; the rows stop after the stage `logic_opt`"
                    .to_owned(),
            ),
        },
        constraint_files,
        cpu_limit_s: Some(env.cpu_limit_s),
    }
}

/// Runs `f(0)` to `f(count - 1)`, `jobs` at a time, and calls `done` with each result as it
/// finishes; the results are in index order.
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

/// The commit and whether the tree has changes, from `git` run with the given arguments.
fn source_state(git: impl Fn(&[&str]) -> String) -> (String, bool) {
    let dirty = !git(&DIRTY_ARGS).is_empty();
    (git(&["rev-parse", "HEAD"]), dirty)
}

/// Runs the sweep and returns the folder of its logs.
#[allow(
    clippy::disallowed_methods,
    reason = "the sweep id is the UTC start time"
)]
#[allow(
    clippy::too_many_lines,
    reason = "the sweep set-up and the result file in one place"
)]
pub(crate) fn run(root: &Path, o: &Options) -> Result<PathBuf> {
    // Checked before the sweep, which takes long.
    if o.extra_sets.iter().any(|x| x.starts_with("run.threads=")) {
        bail!("--set run.threads is refused: the thread count is the option --threads");
    }
    if o.record && !o.extra_sets.is_empty() {
        bail!("--record does not take --set: a recorded run uses the default knobs");
    }
    if o.record && o.period_ps.is_some() {
        bail!("--record does not take --period-ps: a recorded run uses the period of the manifest");
    }
    if o.signoff && (o.record || o.buffering != Buffering::Full) {
        bail!(
            "--signoff needs --buffering full and no --record: the stage `buffer` writes the trial \
             placement to `signoff/design.def`, and the other modes have none"
        );
    }
    if o.record && o.buffering != Buffering::Full {
        bail!(
            "--record needs --buffering full: the other modes are measurements of the cost of buffering"
        );
    }
    if o.corpus != Corpus::Pulp && super::scan::on(&o.extra_sets) {
        bail!("--set corpus.scan=true is for the PULP corpus only");
    }
    if o.corpus != Corpus::Pulp && (o.equiv.is_some() || o.signoff) {
        bail!("--equiv and --signoff need the clock and the constraints of the PULP corpus");
    }
    if o.corpus == Corpus::Epfl && (o.record || o.to.is_some() || o.period_ps.is_some()) {
        bail!(
            "--record, --to and --period-ps are not for the EPFL corpus: its rows stop after \
             the stage `logic_opt`, have no clock, and are not recorded yet"
        );
    }
    if (o.best || o.abc_scripts) && o.corpus != Corpus::Epfl {
        bail!("--best and --abc-scripts are research tables of the EPFL corpus");
    }
    let pkg = o.corpus.package()?;
    let manifest = o.corpus.manifest();
    let text = read(&root.join(&manifest))?;
    let (pulp, rtl, epfl);
    let mut epfl_reference = None;
    // The `[[cpu_limit]]` row of each selected variant for the kit.
    let mut data_limits: BTreeMap<String, u64> = BTreeMap::new();
    let (variants, skipped): (Vec<Variant>, Vec<Skipped>) = match o.corpus {
        Corpus::Pulp => {
            pulp = Manifest::parse(&text)?;
            if generate(&pkg)? != pulp {
                bail!(
                    "{MANIFEST} differs from the package; run `cargo xtask bench corpus manifest`"
                );
            }
            let (run, skipped) = select_in(
                &pulp.variant,
                o.corpus,
                &o.variants,
                o.max_cells,
                &o.max_size,
            )?;
            let known = pulp.variant.iter().map(|v| v.id.as_str()).collect();
            let limits = super::cpu_limits::pulp(&known)?;
            data_limits = run
                .iter()
                .filter_map(|v| {
                    let l = super::cpu_limits::limit_for(limits.get(&v.id)?, o.kit.technology())?;
                    Some((v.id.clone(), l))
                })
                .collect();
            (run.into_iter().cloned().collect(), skipped)
        }
        Corpus::RtlBench => {
            rtl = rtl_bench::Manifest::parse(&text)?;
            if rtl_bench::generate(&pkg)? != rtl {
                bail!(
                    "{manifest} differs from the package; run `cargo xtask bench corpus manifest --corpus rtl-bench`"
                );
            }
            let (run, skipped) = select_in(
                &rtl.variant,
                o.corpus,
                &o.variants,
                o.max_cells,
                &o.max_size,
            )?;
            data_limits = run
                .iter()
                .filter_map(|v| Some((v.id.clone(), v.cpu_limit_for(o.kit.technology())?)))
                .collect();
            (run.into_iter().map(pulp_shaped).collect(), skipped)
        }
        Corpus::Epfl => {
            epfl = super::epfl::load(root, &pkg)?;
            epfl_reference = Some(super::epfl::Reference::load(root, &epfl)?);
            let (run, skipped) = select_in(
                &epfl.variant,
                o.corpus,
                &o.variants,
                o.max_cells,
                &o.max_size,
            )?;
            (
                run.into_iter().map(super::epfl::pulp_shaped).collect(),
                skipped,
            )
        }
    };
    let out_dir = output_dir_of(root, o.corpus, o.dry, o.record)?;
    for s in &skipped {
        println!("skip {}: {}", s.design_id, s.reason);
    }
    let workers = std::env::var("SC_WORKERS")
        .context("SC_WORKERS is not set; run inside `nix develop .#synth`")?;
    // Read before `siliconcraft` is built: a commit made during the sweep is not the one that was built.
    let (commit, dirty) = source_state(|args| git(root, args));
    let plain_sc = crate::ref_designs::sc_binary(root)?;
    let kit = super::kit::prepare(root, o.kit, &plain_sc)?;
    let sc = o.profile.as_ref().map_or(plain_sc, |p| p.sc.clone());
    let areas = liberty_files_cells(&kit.libertys)?;
    let dont_use = kit.synth_dont_use.clone();
    let (version, corpus_commit) = match o.corpus {
        Corpus::Epfl => (super::epfl::REPO.to_owned(), super::epfl::COMMIT.to_owned()),
        _ => (
            read(&pkg.join("VERSION"))?.trim().to_owned(),
            read(&pkg.join("SOURCE_COMMIT"))?.trim().to_owned(),
        ),
    };
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let sweep_id = format!("{}-{}", utc_stamp(secs), o.target());
    let logs = root.join(o.corpus.logs_dir()).join(&sweep_id);
    std::fs::create_dir_all(&logs)?;
    let opensta = opensta_binary()?;
    let exe = std::env::current_exe().context("the xtask binary")?;
    let machine = machine();
    let mem_cap_mib = resolve_mem_cap(machine.mem_total_mib, o.jobs, o.mem_cap_mib)?;
    // The limit of the sweep file is the largest of the variants; each row names its own.
    let cpu_limit_s = variants
        .iter()
        .map(|v| resolve_cpu_limit(o.cpu_limit_s, data_limits.get(&v.id).copied()))
        .max()
        .unwrap_or_else(|| resolve_cpu_limit(o.cpu_limit_s, None));
    let env = Env {
        data_limits: &data_limits,
        cpu_limit_s,
        mem_cap_mib,
        root,
        exe: &exe,
        sc: &sc,
        sclibs: &kit.sclibs,
        libertys: &kit.libertys,
        pkg: &pkg,
        logs: &logs,
        dont_use: &dont_use,
        buffering_kit: &kit.buffering,
        areas: &areas,
        o,
        opensta: opensta.as_deref(),
        job_pkg: None,
    };
    // Each finished row is also appended to `rows.jsonl`, so a sweep that dies keeps them.
    let partial = logs.join("rows.jsonl");
    let rows = run_parallel(
        variants.len(),
        o.jobs,
        |i| run_variant(&env, &variants[i]),
        |row| {
            use std::io::Write as _;
            if let (Ok(line), Ok(mut f)) = (
                serde_json::to_string(row),
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&partial),
            ) {
                let _ = writeln!(f, "{line}");
            }
        },
    );
    let mut sweep = Sweep {
        schema_version: SCHEMA_VERSION,
        id: sweep_id,
        target_id: o.target().to_owned(),
        corpus_version: version,
        corpus_commit,
        corpus_path: pkg.to_string_lossy().into_owned(),
        siliconcraft_commit: commit,
        siliconcraft_dirty: dirty,
        flake_lock_sha256: sha256_hex(&std::fs::read(root.join("flake.lock")).unwrap_or_default()),
        tool_version: format!("workers {workers}"),
        library: kit.library.clone(),
        dont_use,
        cpu_limit_s,
        wall_limit_s: cpu_limit_s * WALL_FACTOR,
        mem_cap_mib,
        threads: o.threads,
        machine,
        rows,
        skipped,
        issues: BTreeMap::new(),
    };
    print!("\n{}", sweep.summary());
    if o.windows.is_some() {
        let rows: Vec<_> = sweep
            .rows
            .iter()
            .filter_map(|r| Some((r.design_id.clone(), r.outputs.get("windows")?.clone())))
            .collect();
        print!("\n{}", super::windows::report(&rows));
    }
    if let Some(reference) = &epfl_reference {
        let ours: Vec<_> = sweep
            .rows
            .iter()
            .map(|r| {
                let id = r
                    .design_id
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                (id, super::epfl::ours_of(&r.outputs))
            })
            .collect();
        print!("\n{}", super::epfl::report(reference, &ours));
        let luts: Vec<_> = sweep
            .rows
            .iter()
            .map(|r| {
                let id = r
                    .design_id
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                (id, super::epfl::lut6_of(&r.outputs))
            })
            .collect();
        print!("\n{}", super::epfl::gap_report(reference, &luts));
    }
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
                o.corpus,
                &sweep.target_id,
                &path,
                &sweep
                    .rows
                    .iter()
                    .map(|r| (r.design_id.clone(), r.status.as_str().to_owned()))
                    .collect::<Vec<_>>(),
                |t| {
                    Ok(Sweep::parse(t)?
                        .rows
                        .iter()
                        .map(|r| (r.design_id.clone(), r.status.as_str().to_owned()))
                        .collect())
                },
            )?;
        }
    }
    Ok(logs)
}

#[cfg(test)]
mod tests {
    use super::timing::ModeTiming;
    use super::*;

    /// Every argument of `sets.txt` is a line that ends with a newline, so a reader that takes
    /// whole lines only (a shell `read` loop) gets the last argument too.
    #[test]
    fn every_line_of_the_sets_file_ends_with_a_newline() {
        let sets = ["--set".to_owned(), "a.b=1".to_owned()];
        assert_eq!(sets_text(&sets), "--set\na.b=1\n");
        assert_eq!(sets_text(&[]), "");
    }

    /// No `[[cpu_limit]]` rows.
    static NO_LIMITS: BTreeMap<String, u64> = BTreeMap::new();

    /// The CPU limit that each row of a sweep of two variants (`big.v` has a row of 6000 s,
    /// `none.v` has none) names, with `--cpu-limit` as given. Both variants fail at setup (no
    /// package), which still gives a row.
    fn limits_of_a_sweep(flag: Option<u64>) -> Vec<(String, Option<u64>)> {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = tmp.path().join("pkg");
        let logs = tmp.path().join("logs");
        let o = Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: flag,
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Off,
            threads: 8,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let areas = BTreeMap::new();
        let data = BTreeMap::from([("big.v".to_owned(), 6000)]);
        let env = Env {
            cpu_limit_s: 1,
            data_limits: &data,
            root: tmp.path(),
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[],
            libertys: &[],
            pkg: &pkg,
            logs: &logs,
            dont_use: &[],
            buffering_kit: &BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: crate::place_eval::WireRc::default(),
                tap: None,
                reference: None,
                place_density: 0.6,
            },
            areas: &areas,
            o: &o,
            mem_cap_mib: 1024,
            opensta: None,
            job_pkg: None,
        };
        ["big.v", "none.v"]
            .map(|id| {
                (
                    id.to_owned(),
                    run_variant(&env, &broken_variant(id)).cpu_limit_s,
                )
            })
            .to_vec()
    }

    #[test]
    fn each_variant_of_a_sweep_has_its_own_cpu_limit() {
        assert_eq!(
            limits_of_a_sweep(None),
            [
                ("big.v".to_owned(), Some(6000)),
                ("none.v".to_owned(), Some(DEFAULT_CPU_LIMIT_S))
            ]
        );
    }

    #[test]
    fn the_cpu_limit_flag_overrides_every_row() {
        assert_eq!(
            limits_of_a_sweep(Some(50)),
            [
                ("big.v".to_owned(), Some(50)),
                ("none.v".to_owned(), Some(50))
            ]
        );
    }

    #[test]
    fn the_flag_beats_the_data_which_beats_the_default() {
        assert_eq!(resolve_cpu_limit(Some(10), Some(3000)), 10);
        assert_eq!(resolve_cpu_limit(None, Some(3000)), 3000);
        assert_eq!(resolve_cpu_limit(None, None), DEFAULT_CPU_LIMIT_S);
    }
    use crate::synth_area::flow_text;

    /// A recorded row with the mode `uniquify` is a `delay-map` row; no field is `off`.
    #[test]
    fn a_recorded_mode_uniquify_reads_as_delay_map() {
        assert_eq!(recorded_mode(Some("uniquify")), Buffering::DelayMap);
        assert_eq!(recorded_mode(Some("delay-map")), Buffering::DelayMap);
        assert_eq!(recorded_mode(Some("full")), Buffering::Full);
        assert_eq!(recorded_mode(None), Buffering::Off);
    }

    /// Only buffering in full takes the views, and only on a variant that has them.
    #[test]
    fn buffering_full_takes_the_views_of_a_variant_with_memories() {
        let data = crate::pulp::macros::MacroData::builtin().unwrap();
        assert!(takes_views(Buffering::Full, &data, "cva6.default"));
        assert!(takes_views(
            Buffering::Full,
            &data,
            "snitch_cluster.minimal"
        ));
        assert!(!takes_views(Buffering::Full, &data, "cvfpu.full"));
        assert!(!takes_views(Buffering::Off, &data, "cva6.default"));
        assert!(!takes_views(Buffering::DelayMap, &data, "cva6.default"));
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

    fn row(id: &str, failed: Option<(&str, Status, &str)>) -> Row {
        let ok = failed.is_none();
        Row {
            design_id: format!("pulp/{id}"),
            cells_estimate: 20_000,
            status: failed.map_or(Status::Ok, |f| f.1),
            failed_step: failed.map(|f| f.0.to_owned()),
            first_error: failed.map(|f| format!("{} message", f.2)),
            error_code: failed.map(|f| f.2.to_owned()),
            cells: ok.then_some(1000),
            flops: ok.then_some(100),
            latches: ok.then_some(0),
            clock_gates: ok.then_some(0),
            area_um2: ok.then_some(5000.5),
            steps: vec![step("load", Status::Ok)],
            outputs: BTreeMap::new(),
            wall_s: 3.0,
            cpu_s: 2.5,
            max_rss_mib: 100,
            sampled_peak_mib: 120,
            loadavg_start: "1.00 2.00 3.00".into(),
            loadavg_end: "1.10 2.00 3.00".into(),
            log_dir: "out/corpus/pulp/x/a.x".into(),
            equiv: None,
            timing: None,
            buffering: None,
            clock_period_ps: None,
            period_source: None,
            constraint_files: Vec::new(),
            cpu_limit_s: None,
        }
    }

    #[test]
    fn the_row_keeps_the_output_of_a_step_and_omits_an_empty_map() {
        let mut r = row("ibex.minimal", None);
        assert!(!serde_json::to_string(&r).unwrap().contains("\"outputs\""));
        r.outputs.insert(
            "buffer".into(),
            step_output(Status::Ok, "{\n\"buffers\": 3\n}\n").unwrap(),
        );
        let back: Row = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap();
        assert_eq!(back.outputs["buffer"]["buffers"], 3);
        assert_eq!(back, r);
    }

    #[test]
    fn source_state_reads_the_commit_and_the_dirty_flag() {
        let fake = |dirty: &'static str| {
            move |args: &[&str]| match args {
                a if a == DIRTY_ARGS => dirty.to_owned(),
                ["rev-parse", "HEAD"] => "abc123".to_owned(),
                _ => panic!("unexpected git call {args:?}"),
            }
        };
        assert_eq!(source_state(fake("")), ("abc123".to_owned(), false));
        assert_eq!(source_state(fake(" M a.rs")), ("abc123".to_owned(), true));
    }

    fn sweep() -> Sweep {
        Sweep {
            schema_version: SCHEMA_VERSION,
            id: "20261030T120000Z-sc-synth-sky130".into(),
            target_id: Kit::Sky130.target().into(),
            corpus_version: "v0.1.0".into(),
            corpus_commit: "03d3".into(),
            corpus_path: "/nix/store/x".into(),
            siliconcraft_commit: "abc".into(),
            siliconcraft_dirty: false,
            flake_lock_sha256: "f".into(),
            tool_version: "workers w".into(),
            library: "sky130".into(),
            dont_use: vec!["x".into()],
            cpu_limit_s: 1800,
            wall_limit_s: 7200,
            mem_cap_mib: 24_576,
            threads: 8,
            machine: Machine {
                host_id: "0123456789abcdef".into(),
                cpu_model: "cpu".into(),
                cores: 16,
                mem_total_mib: 1024,
                kernel: "6.12".into(),
            },
            rows: vec![
                row("a.x", None),
                row("b.y", Some(("map", Status::Error, "MAP0001"))),
                row("c.z", Some(("map", Status::Timeout, "MAP0001"))),
            ],
            skipped: vec![Skipped {
                design_id: "pulp/d.w".into(),
                reason: "100M cells is above --max-size 5M".into(),
            }],
            issues: BTreeMap::from([("map/MAP0001".to_owned(), 7)]),
        }
    }

    #[test]
    fn a_recorded_sweep_carries_the_issues_of_its_flow_and_timing_classes() {
        let tmp = tempfile::tempdir().unwrap();
        let mut old = sweep();
        old.id = "20261101T000000Z-t".into();
        old.target_id = "t".into();
        old.issues = BTreeMap::from([
            ("map/MAP0001".to_owned(), 7),
            ("timing/correlate/TIM0001".to_owned(), 5),
            ("opt/timeout".to_owned(), 9),
        ]);
        write_new(tmp.path(), "t", &old.id, &old.text().unwrap()).unwrap();
        let mut new = sweep();
        new.id = "20261102T000000Z-t".into();
        new.target_id = "t".into();
        new.rows[0].timing = Some(TimingRow {
            steps: BTreeMap::from([(
                "timing_correlate".to_owned(),
                timing::TimingOutcome {
                    status: Status::Error,
                    first_error: None,
                    error_code: Some("TIM0001".into()),
                },
            )]),
            ..TimingRow::default()
        });
        new.issues = BTreeMap::new();
        assert_eq!(
            new.failure_classes(),
            std::collections::BTreeSet::from([
                "map/MAP0001".to_owned(),
                "timing/correlate/TIM0001".to_owned()
            ])
        );
        new.carry_issues(tmp.path());
        assert_eq!(
            new.issues,
            BTreeMap::from([
                ("map/MAP0001".to_owned(), 7),
                ("timing/correlate/TIM0001".to_owned(), 5)
            ])
        );
    }

    #[test]
    fn the_thread_count_reaches_the_runs_and_the_host_default_is_physical() {
        assert_eq!(thread_set(6), ["--set", "run.threads=6"]);
        let physical = super::super::elaborate::physical_cores();
        let logical = super::super::elaborate::machine().cores;
        assert!(
            physical >= 1 && u64::from(physical) <= logical,
            "{physical} of {logical}"
        );
    }

    #[test]
    fn the_file_round_trips_and_refuses_another_version() {
        let s = sweep();
        let text = s.text().unwrap();
        assert_eq!(Sweep::parse(&text).unwrap(), s);
        assert!(text.contains("\"failed_step\": \"map\""), "{text}");
        assert!(text.contains("\"map/MAP0001\": 7"), "{text}");
        assert!(text.contains("\"threads\": 8"), "{text}");
        let older = text.replacen("  \"threads\": 8,\n", "", 1);
        assert_ne!(older, text);
        assert_eq!(Sweep::parse(&older).unwrap().threads, 0);
        let old = text.replacen("\"schema_version\": 1", "\"schema_version\": 2", 1);
        assert_eq!(
            Sweep::parse(&old).unwrap_err().to_string(),
            "synth sweep schema version 2 is not 1"
        );
        let bad = text.replacen("\"cpu_s\"", "\"cpu\"", 1);
        assert!(Sweep::parse(&bad).is_err());
    }

    #[test]
    fn a_result_file_is_never_rewritten() {
        let tmp = tempfile::tempdir().unwrap();
        let p = sweep().write(tmp.path()).unwrap();
        assert_eq!(
            p,
            tmp.path()
                .join("sc-synth-sky130/20261030T120000Z-sc-synth-sky130.json")
        );
        let e = sweep().write(tmp.path()).unwrap_err();
        assert!(e.to_string().contains("results are never rewritten"), "{e}");
    }

    #[test]
    fn the_summary_counts_the_failed_step_and_code() {
        let s = sweep().summary();
        assert!(
            s.contains("pulp/a.x\tok\t-\t1000\t100\t5000\t3.0\t2.5\t100\t-\n"),
            "{s}"
        );
        assert!(
            s.contains("pulp/b.y\terror\tmap\t-\t-\t-\t3.0\t2.5\t100\tMAP0001 message\n"),
            "{s}"
        );
        assert!(s.contains("status: error 1, ok 1, timeout 1\n"), "{s}");
        assert!(
            s.contains("failed step/code (variants): map/MAP0001 2\n"),
            "{s}"
        );
        assert!(s.contains("pulp/d.w\tskipped\t"), "{s}");
    }

    #[test]
    fn the_first_error_is_the_first_line_with_a_code_and_the_word_error() {
        let log = "run: starting\nwarning MAP0002: only a warning\n\
                   error[MAP0101]: cell has no match\n   at x\nerror MAP0102: later\n";
        let (line, code) = first_error_of(log);
        assert_eq!(code.as_deref(), Some("MAP0101"));
        assert_eq!(line.as_deref(), Some("error[MAP0101]: cell has no match"));
        // The step line and the failed-step line carry no code.
        assert_eq!(first_error_of("step map: failed\n").1, None);
        // No coded error: the last non-empty line, without a code.
        let (line, code) = first_error_of("a\nthread panicked at x\n\n");
        assert_eq!(
            (line.as_deref(), code),
            (Some("thread panicked at x"), None)
        );
        assert_eq!(code_of("RTL0202"), Some("RTL0202"));
        assert_eq!(code_of("WRD0104"), Some("WRD0104"));
        assert_eq!(code_of("AB0001"), None);
        assert_eq!(code_of("RTL02021"), None);
    }

    #[test]
    fn the_status_of_a_step_follows_the_measurement() {
        let m = |killed, signal, exit_code| Measured {
            killed,
            exit_code,
            signal,
            wall_s: 1.0,
            cpu_s: 1.0,
            max_rss_kib: 1,
            sampled_peak_kib: 1,
            leftover: 0,
            stop_s: None,
        };
        assert_eq!(step_status(&m(None, None, Some(0)), ""), Status::Ok);
        assert_eq!(step_status(&m(None, None, Some(1)), ""), Status::Error);
        assert_eq!(
            step_status(&m(None, None, Some(1)), "error WRK0001: died"),
            Status::WorkerError
        );
        assert_eq!(step_status(&m(None, Some(11), None), ""), Status::Crash);
        assert_eq!(
            step_status(&m(Some(Killed::Timeout), Some(9), None), ""),
            Status::Timeout
        );
        assert_eq!(
            step_status(&m(Some(Killed::MemoryCap), Some(9), None), ""),
            Status::MemoryCap
        );
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the recorded files of every flow generation in one test"
    )]
    #[test]
    fn the_recorded_sweeps_parse_and_name_their_failure_classes() {
        let base = crate::xtask_dir().join("../bench/results/corpus/pulp");
        let mut files = Vec::new();
        for kit in [Kit::Sky130, Kit::Asap7] {
            for t in [kit.target(), kit.equiv_target()] {
                if let Ok(d) = std::fs::read_dir(base.join(t)) {
                    files.extend(d.flatten());
                }
            }
        }
        let mut n = 0;
        for e in files {
            let text = std::fs::read_to_string(e.path()).unwrap();
            let s = Sweep::parse(&text).unwrap();
            assert_eq!(format!("{}.json", s.id), e.file_name().to_string_lossy());
            if text.contains("critical_path_ns") {
                // A file from before `setup_worst` is read and never rewritten: its timer
                // columns come out in the new form, which reads back to the same sweep.
                let again = Sweep::parse(&s.text().unwrap()).unwrap();
                assert_eq!(again.text().unwrap(), s.text().unwrap());
                let t = s.rows.iter().find_map(|r| r.timing.as_ref()).unwrap();
                let m = t.correlate.as_ref().or(t.opensta.as_ref()).unwrap();
                assert!(m.setup_worst.slack_ns.is_none() && m.setup_endpoints > 0);
            } else {
                // A file that calls the field `stage_c` is read as `buffering`.
                let old = text.replace("\"stage_c\":", "\"buffering\":");
                assert_eq!(s.text().unwrap(), old, "{}", e.path().display());
            }
            let used = s.failure_classes();
            for class in &used {
                assert!(
                    s.issues.contains_key(class),
                    "{} has no issue for {class}",
                    e.path().display()
                );
            }
            for r in &s.rows {
                if let Some(step) = &r.failed_step {
                    if step.starts_with("timing_") {
                        // A file from before the timing steps had their own outcome: the
                        // timing steps run after the flow, so a failed one need not be the
                        // last step.
                        assert!(r.steps.iter().any(|x| x.step == *step), "{}", r.design_id);
                    } else {
                        assert_eq!(r.steps.last().map(|x| x.step.as_str()), Some(step.as_str()));
                    }
                } else {
                    // A step that the flow no longer has is left out, as the reader of the
                    // files leaves it out.
                    let steps: Vec<&str> = r
                        .steps
                        .iter()
                        .map(|x| x.step.as_str())
                        .filter(|s| crate::pulp::pnr::stage_of(s).is_some())
                        .collect();
                    // A file from before the buffering steps has the steps without it, and a file from before
                    // the stage `dce` joined the flow has no `sweep`.
                    let mode = recorded_mode(r.buffering.as_ref().map(|c| c.mode.as_str()));
                    let mut expected = steps_of(mode);
                    // A file from before the remap step has no `remap`, and a file from before
                    // the stage `clock_gating` has no `clock_gate`.
                    for step in ["sweep", "remap", "clock_gate", "datapath", "uniquify"] {
                        if !steps.contains(&step) {
                            expected.retain(|x| *x != step);
                        }
                    }
                    // A file from before the stage `lower` did the inlining has the steps `inline`
                    // and `sweep_flat` after `sweep`.
                    for step in ["inline", "sweep_flat"] {
                        if steps.contains(&step) {
                            let at = expected.iter().position(|x| *x == "opt").unwrap();
                            expected.insert(at, step);
                        }
                    }
                    // A file from before the constraints were read ahead of `lower`: they come
                    // after the clock gating, before the datapath.
                    let at = |k: &str| steps.iter().position(|s| *s == k);
                    if at("constraints") > at("lower") {
                        expected.retain(|x| *x != "constraints");
                        let before = ["datapath", "map"]
                            .into_iter()
                            .find_map(|k| expected.iter().position(|x| *x == k))
                            .unwrap();
                        expected.insert(before, "constraints");
                    }
                    // A file that ran the second map, for delay (the flow no longer has the
                    // step, the record keeps it).
                    if steps.contains(&"map_delay") {
                        let at = expected.iter().position(|x| *x == "map").unwrap();
                        expected.insert(at + 1, "map_delay");
                    }
                    // A file from before the stage `expand` has the step `uniquify` at another
                    // place (after the map, the second map or `ties`): it stays where the file
                    // has it, after the step before it.
                    if let Some(u) = steps.iter().position(|s| *s == "uniquify")
                        && u > 0
                        && let Some(prev) = expected.iter().position(|x| *x == steps[u - 1])
                    {
                        expected.retain(|x| *x != "uniquify");
                        let prev = expected
                            .iter()
                            .position(|x| *x == steps[u - 1])
                            .unwrap_or(prev);
                        expected.insert(prev + 1, "uniquify");
                    }
                    if s.target_id.starts_with("sc-synth-equiv-") {
                        // A file from before the record has no `equiv_record` step.
                        if steps.contains(&EQUIV_RECORD_STEP) {
                            expected.push(EQUIV_RECORD_STEP);
                        }
                        expected.push(EQUIV_STEP);
                    }
                    // Sweeps since the timing columns time the netlist after the flow:
                    // both delay modes, and OpenSTA when it was available.
                    // The steps after the flow are exactly those with an outcome.
                    let flow = expected.len();
                    if r.timing.as_ref().is_some_and(|t| t.steps.is_empty()) {
                        // A file from before the outcomes: both delay modes, OpenSTA when
                        // it was available.
                        expected.extend(["timing_estimate", "timing_correlate"]);
                        if steps.last() == Some(&"timing_opensta") {
                            expected.push("timing_opensta");
                        }
                    } else if let Some(t) = &r.timing {
                        assert!(steps.len() >= flow, "{}", r.design_id);
                        let mut after: Vec<&str> = steps[flow..].to_vec();
                        after.sort_unstable();
                        let keys: Vec<&str> = t.steps.keys().map(String::as_str).collect();
                        assert_eq!(after, keys, "{}", r.design_id);
                        expected.extend(&steps[flow..]);
                    }
                    assert_eq!(steps, expected, "{}", r.design_id);
                    assert!(r.cells.is_some() && r.area_um2.is_some(), "{}", r.design_id);
                }
            }
            for key in s.issues.keys() {
                assert!(
                    used.contains(key) || KNOWN_ISSUE_KEYS.contains(&key.as_str()),
                    "the issue key {key} is used by no row and is not a known note"
                );
            }
            n += 1;
        }
        assert!(n >= 1);
    }

    /// Keys of `issues` that are not a failure class of a row: findings of the flow on a
    /// step that passed.
    const KNOWN_ISSUE_KEYS: [&str; 1] = ["constraints/foreign-driving-cell"];

    #[test]
    fn the_issue_check_rejects_a_stale_key() {
        // The same rule as above on a made-up map: a key that no row has fails.
        let used = std::collections::BTreeSet::from(["opt/timeout".to_owned()]);
        let ok = |k: &str| used.contains(k) || KNOWN_ISSUE_KEYS.contains(&k);
        assert!(ok("opt/timeout") && ok("constraints/foreign-driving-cell"));
        assert!(!ok("map/SYN0405"));
    }

    #[test]
    fn the_blocks_of_a_variant_are_design_block_steps_after_elaborate() {
        let mut v = broken_variant("a.blocks");
        v.blocks = vec!["tile".into(), "core".into()];
        let text = block_text(&v).unwrap();
        let lines: Vec<&str> = text
            .lines()
            .filter(|l| *l == "command = \"design.block\"")
            .collect();
        assert_eq!(lines.len(), 2, "{text}");
        assert!(
            text.contains("path = \"block0\"") && text.contains("module = \"tile\""),
            "{text}"
        );
        assert!(
            text.contains("path = \"block1\"") && text.contains("module = \"core\""),
            "{text}"
        );
        let all = with_block_steps(&steps_of(Buffering::Full), &v).unwrap();
        let at = all.iter().position(|s| *s == "elaborate").unwrap();
        assert_eq!(all[at + 1..at + 3], ["block0", "block1"]);
        assert_eq!(all.len(), steps_of(Buffering::Full).len() + 2);
        // No blocks, no steps and no text.
        let none = broken_variant("a.none");
        assert_eq!(block_text(&none).unwrap(), "");
        assert_eq!(
            with_block_steps(&steps_of(Buffering::Full), &none).unwrap(),
            steps_of(Buffering::Full)
        );
        // A doubled, an empty and too many names are refused.
        for bad in [
            vec!["t".to_owned(), "t".to_owned()],
            vec![String::new()],
            (0..5).map(|i| format!("m{i}")).collect(),
        ] {
            let mut v = broken_variant("a.bad");
            v.blocks = bad;
            assert!(block_text(&v).is_err());
            assert!(with_block_steps(&[], &v).is_err());
        }
    }

    fn broken_variant(id: &str) -> Variant {
        Variant {
            id: id.into(),
            base: None,
            design: "D".into(),
            description: "d".into(),
            top: "t".into(),
            size: "20k".into(),
            cells: 20_000,
            period: "1.0 ns".into(),
            asap7_period_ps: None,
            sky130_period_ps: Some(8000),
            sky130_period_source: Some("v0: test".into()),
            sky130_min_ps: None,
            sky130_min_source: None,
            orfs_min_ps: None,
            orfs_min_source: None,
            pnr_relaxed_ps: None,
            pnr_relaxed_source: None,
            technologies: vec![],
            slang_args: vec![],
            macros: vec![],
            targets: vec!["elaborate".into()],
            blocks: vec![],
        }
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one fixture with three broken variants"
    )]
    fn a_harness_error_is_a_failed_row_and_the_other_rows_survive() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = tmp.path().join("pkg");
        // a.nofilelist: no file list. b.nosdc: a file list, no constraint file.
        // c.nosc: everything, but the tools do not exist.
        for (fam, name, sdc) in [("b", "nosdc", false), ("c", "nosc", true)] {
            let dir = pkg.join(fam).join("variants").join(name);
            std::fs::create_dir_all(dir.join("asap7")).unwrap();
            std::fs::write(dir.join("filelist.f"), "a.sv\n").unwrap();
            std::fs::write(dir.join("a.sv"), "module t; endmodule\n").unwrap();
            if sdc {
                std::fs::write(dir.join("asap7/default.sdc"), "set clk_period 1000\n").unwrap();
            }
        }
        let logs = tmp.path().join("logs");
        let o = Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            mem_cap_mib: Some(1024),
            jobs: 2,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Off,
            threads: 8,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let areas = BTreeMap::new();
        let env = Env {
            cpu_limit_s: 10,
            data_limits: &NO_LIMITS,
            root: tmp.path(),
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[PathBuf::from("/nonexistent/lib.sclib")],
            libertys: &[PathBuf::from("/nonexistent/lib.lib")],
            pkg: &pkg,
            logs: &logs,
            dont_use: &[],
            buffering_kit: &BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: crate::place_eval::WireRc::default(),
                tap: None,
                reference: None,
                place_density: 0.6,
            },
            areas: &areas,
            o: &o,
            mem_cap_mib: 1024,
            opensta: None,
            job_pkg: None,
        };
        let vs = [
            broken_variant("a.nofilelist"),
            broken_variant("b.nosdc"),
            broken_variant("c.nosc"),
        ];
        let seen = std::sync::Mutex::new(Vec::new());
        let rows = run_parallel(
            vs.len(),
            2,
            |i| run_variant(&env, &vs[i]),
            |r| seen.lock().unwrap().push(r.design_id.clone()),
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(seen.lock().unwrap().len(), 3);
        let got: Vec<(&str, Option<&str>)> = rows
            .iter()
            .map(|r| (r.design_id.as_str(), r.failed_step.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("pulp/a.nofilelist", Some("setup")),
                ("pulp/b.nosdc", Some("setup")),
                ("pulp/c.nosc", Some("load")),
            ]
        );
        assert!(rows.iter().all(|r| r.status == Status::Error));
        assert!(
            rows[0]
                .first_error
                .as_deref()
                .unwrap()
                .contains("filelist.f")
        );
        assert!(
            rows[1]
                .first_error
                .as_deref()
                .unwrap()
                .contains("asap7/default.sdc")
        );
        assert!(
            rows[2].first_error.as_deref().unwrap().contains("measure"),
            "{:?}",
            rows[2].first_error
        );
        assert_eq!(rows[2].steps.len(), 1);
    }

    #[test]
    fn a_sky130_variant_without_a_period_is_a_failed_setup_with_the_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = tmp.path().join("pkg");
        let dir = pkg.join("a/variants/nop");
        std::fs::create_dir_all(dir.join("asap7")).unwrap();
        std::fs::write(dir.join("filelist.f"), "a.sv\n").unwrap();
        std::fs::write(dir.join("asap7/default.sdc"), "set clk_period 1000\n").unwrap();
        let mk = |period_ps| Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Off,
            threads: 1,
            extra_sets: Vec::new(),
            period_ps,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let (o, o2) = (mk(None), mk(Some(9000)));
        let areas = BTreeMap::new();
        let logs = tmp.path().join("logs");
        let kit = BufferingKit {
            buffers: vec![],
            site: String::new(),
            io_layers: crate::pulp::kit::IoLayers::default(),
            wire: crate::place_eval::WireRc::default(),
            tap: None,
            reference: None,
            place_density: 0.6,
        };
        let mke = |o| Env {
            cpu_limit_s: 10,
            data_limits: &NO_LIMITS,
            root: tmp.path(),
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[],
            libertys: &[],
            pkg: &pkg,
            logs: &logs,
            dont_use: &[],
            buffering_kit: &kit,
            areas: &areas,
            o,
            mem_cap_mib: 1024,
            opensta: None,
            job_pkg: None,
        };
        let mut v = broken_variant("a.nop");
        v.sky130_period_ps = None;
        v.sky130_period_source = None;
        let row = run_variant(&mke(&o), &v);
        assert_eq!(row.status, Status::Error);
        assert_eq!(row.failed_step.as_deref(), Some("setup"));
        let e = row.first_error.unwrap();
        assert!(e.contains("a.nop has no sky130_period_ps"), "{e}");
        assert_eq!(row.clock_period_ps, None);
        // The override is a measurement: the flow goes on to the next failure (no `siliconcraft`), and
        // the row records the period and that it came from the option.
        let row = run_variant(&mke(&o2), &v);
        assert_eq!(row.clock_period_ps, Some(9000));
        assert!(row.period_source.unwrap().contains("--period-ps 9000"));
    }

    #[test]
    #[allow(clippy::too_many_lines, reason = "one literal Env and Options")]
    fn a_failed_timing_step_does_not_fail_the_row() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let pkg = tmp.path().join("pkg");
        let dir = pkg.join("c/variants/ok");
        std::fs::create_dir_all(dir.join("asap7")).unwrap();
        std::fs::write(dir.join("filelist.f"), "a.sv\n").unwrap();
        std::fs::write(dir.join("a.sv"), "module t; endmodule\n").unwrap();
        std::fs::write(
            dir.join("asap7/default.sdc"),
            "set clk_period 5\ncreate_clock -name c -period $clk_period p\n",
        )
        .unwrap();
        // A stand-in for `bench corpus measure`: every step ends well and the flow writes a
        // netlist, but the first timing step is killed at the memory cap after an error.
        let exe = tmp.path().join("measure.sh");
        let script = r#"#!/bin/sh
while [ "$1" != "--log" ]; do shift; done
log="$2"; out="$4"
killed=null; code=0
: > "$log"
case "$log" in
*timing_correlate.log) echo 'error: SYN0042 stub failure' > "$log"; killed='"memory_cap"'; code=null;;
*verilog.log) mkdir -p out; printf 'module t (a);\nendmodule\n' > out/netlist.v;;
esac
echo "{\"killed\":$killed,\"exit_code\":$code,\"signal\":null,\"wall_s\":1.0,\"cpu_s\":1.0,\"max_rss_kib\":2048,\"sampled_peak_kib\":2048,\"leftover\":0}" > "$out"
"#;
        std::fs::write(&exe, script).unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let logs = tmp.path().join("logs");
        let o = Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(1000),
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Asap7,
            buffering: Buffering::Off,
            threads: 8,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let areas = BTreeMap::new();
        let env = Env {
            cpu_limit_s: 1000,
            data_limits: &NO_LIMITS,
            root: tmp.path(),
            exe: &exe,
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[PathBuf::from("/nonexistent/lib.sclib")],
            libertys: &[PathBuf::from("/nonexistent/lib.lib")],
            pkg: &pkg,
            logs: &logs,
            dont_use: &[],
            buffering_kit: &BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: crate::place_eval::WireRc::default(),
                tap: None,
                reference: None,
                place_density: 0.6,
            },
            areas: &areas,
            o: &o,
            mem_cap_mib: 1024,
            opensta: None,
            job_pkg: None,
        };
        let r = run_variant(&env, &broken_variant("c.ok"));
        assert_eq!(
            (r.status, r.failed_step.as_deref()),
            (Status::Ok, None),
            "{r:?}"
        );
        assert!(r.first_error.is_none() && r.error_code.is_none());
        assert!(r.cells.is_some());
        let t = r.timing.as_ref().unwrap();
        let (step, out) = t.first_failure().unwrap();
        assert_eq!(step, "timing_correlate");
        assert_eq!(out.status, Status::MemoryCap);
        assert_eq!(out.error_code.as_deref(), Some("SYN0042"));
        assert!(out.first_error.as_deref().unwrap().contains("memory cap"));
        // The columns of the failed step are absent; the steps still ran in order.
        assert!(t.correlate.is_none());
        let names: Vec<&str> = r.steps.iter().map(|x| x.step.as_str()).collect();
        assert_eq!(&names[names.len() - 1..], ["timing_correlate"]);
        // The outcome round trips.
        let text = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<Row>(&text).unwrap(), r);
        assert!(text.contains("\"error_code\":\"SYN0042\""), "{text}");
    }

    #[test]
    fn a_spent_budget_is_a_timeout_without_starting_the_step() {
        assert_eq!(seconds_left(100, 0.0), Some(100));
        assert_eq!(seconds_left(100, 99.2), Some(1));
        assert_eq!(seconds_left(100, 100.0), None);
        assert_eq!(seconds_left(100, 250.0), None);
        let (row, fail) = failed_step("opt", Status::Timeout, "CPU limit of 100 s spent".into());
        assert_eq!(
            (row.status, row.wall_s, row.cpu_s),
            (Status::Timeout, 0.0, 0.0)
        );
        assert_eq!(fail.0, "opt");
        assert_eq!(fail.2.as_deref(), Some("CPU limit of 100 s spent"));
    }

    #[test]
    fn jobs_times_the_cap_must_fit_the_host() {
        // 64 GiB host: the default is the share of each job.
        assert_eq!(resolve_mem_cap(65_536, 4, None).unwrap(), 16_384);
        assert_eq!(resolve_mem_cap(65_536, 1, None).unwrap(), 65_536);
        assert_eq!(resolve_mem_cap(65_536, 4, Some(16_384)).unwrap(), 16_384);
        let e = resolve_mem_cap(65_536, 4, Some(24_576)).unwrap_err();
        assert_eq!(
            e.to_string(),
            "--jobs 4 times --mem-cap 24 GiB is above the 64 GiB of the host; lower one"
        );
    }

    #[test]
    fn variants_run_in_parallel_and_come_back_in_order() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let (now, peak) = (AtomicUsize::new(0), AtomicUsize::new(0));
        let out = run_parallel(
            8,
            3,
            |i| {
                let n = now.fetch_add(1, Ordering::SeqCst) + 1;
                peak.fetch_max(n, Ordering::SeqCst);
                std::thread::sleep(std::time::Duration::from_millis(40 - 4 * i as u64));
                now.fetch_sub(1, Ordering::SeqCst);
                i * 10
            },
            |_| {},
        );
        assert_eq!(out, [0, 10, 20, 30, 40, 50, 60, 70]);
        let peak = peak.load(Ordering::SeqCst);
        assert!((2..=3).contains(&peak), "peak {peak}");
        assert_eq!(run_parallel(0, 4, |i| i, |_| {}), Vec::<usize>::new());
    }

    #[test]
    fn a_recorded_run_takes_no_extra_knobs() {
        let tmp = tempfile::tempdir().unwrap();
        let o = Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: false,
            record: true,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Full,
            threads: 8,
            extra_sets: vec!["opt.buffer.punch=false".into()],
            period_ps: None,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let err = run(tmp.path(), &o).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("--record does not take --set"), "{text}");
    }

    #[test]
    fn signoff_is_refused_with_the_logical_buffering() {
        // The stage `buffer` writes `signoff/design.def`; the logical mode has no such step.
        let tmp = tempfile::tempdir().unwrap();
        let o = Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(1),
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Logical,
            threads: 1,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: true,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let text = format!("{:#}", run(tmp.path(), &o).unwrap_err());
        assert!(text.contains("--signoff needs --buffering full"), "{text}");
        assert!(text.contains("design.def"), "{text}");
    }

    #[test]
    fn the_rtl_bench_corpus_refuses_the_pulp_only_options() {
        let tmp = tempfile::tempdir().unwrap();
        let o = Options {
            corpus: Corpus::RtlBench,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(1),
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Full,
            threads: 1,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: true,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let text = format!("{:#}", run(tmp.path(), &o).unwrap_err());
        assert!(
            text.contains(
                "--equiv and --signoff need the clock and the constraints of the PULP corpus"
            ),
            "{text}"
        );
    }

    #[test]
    fn an_rtl_bench_variant_is_a_variant_without_size_or_period() {
        let m = rtl_bench::Manifest::parse(
            &std::fs::read_to_string(crate::xtask_dir().join("../bench/corpus/rtl-bench.toml"))
                .unwrap(),
        )
        .unwrap();
        let v = m
            .variant
            .iter()
            .find(|v| v.id == "opentitan.earlgrey")
            .unwrap();
        let p = pulp_shaped(v);
        assert_eq!(
            (p.id.as_str(), p.top.as_str()),
            ("opentitan.earlgrey", "chip_earlgrey_asic")
        );
        assert_eq!(
            (p.cells, p.sky130_period_ps, p.slang_args.len()),
            (0, None, 0)
        );
        assert!(
            EMPTY_SDC.starts_with('#'),
            "an empty constraint file has only a comment"
        );
    }

    #[test]
    fn the_constraints_step_reads_the_files_in_order_with_the_variables() {
        let cons = Constraints {
            files: vec![PathBuf::from("/s.tcl"), PathBuf::from("/c.sdc")],
            variables: vec![
                ("A".to_owned(), "1".to_owned()),
                ("B".to_owned(), String::new()),
            ],
            skips: vec![("d/c.sdc".to_owned(), 7, "why".to_owned())],
            unresolved: vec![("u/*/SR".to_owned(), "inside the pad".to_owned())],
            timed: true,
        };
        assert_eq!(
            cons.params(),
            serde_json::json!({
                "files": ["/s.tcl", "/c.sdc"],
                "variables": [{"name": "A", "value": "1"}, {"name": "B", "value": ""}],
                "skips": [{"file": "d/c.sdc", "line": 7, "reason": "why"}],
                "unresolved": [{"pattern": "u/*/SR", "reason": "inside the pad"}],
            })
        );
        let text = back_steps_with(&cons, None, Buffering::Off, false, None, None).unwrap();
        assert!(text.contains("files = [\"/s.tcl\", \"/c.sdc\"]"), "{text}");
        // A timed flow ends with the summary of the timer, before the netlist check.
        assert!(text.contains("path = \"timing_summary\""), "{text}");
        assert!(text.contains("command = \"timing.summary\""), "{text}");
        assert!(text.contains("name = \"A\""), "{text}");
        // One file and no variable is what the other flows write.
        assert_eq!(
            Constraints::one(Path::new("/c.sdc")).params(),
            serde_json::json!({"files": ["/c.sdc"]})
        );
        let plain = back_steps(Path::new("/c.sdc"), None, Buffering::Off, false).unwrap();
        assert!(!plain.contains("variables"), "{plain}");
    }

    #[test]
    fn record_with_a_period_override_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let o = Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(1),
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: true,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Full,
            threads: 1,
            extra_sets: Vec::new(),
            period_ps: Some(9000),
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let text = format!("{:#}", run(tmp.path(), &o).unwrap_err());
        assert!(
            text.contains("--record does not take --period-ps"),
            "{text}"
        );
    }

    #[test]
    fn a_thread_knob_in_set_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let o = Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Full,
            threads: 8,
            extra_sets: vec!["run.threads=2".into()],
            period_ps: None,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let text = format!("{:#}", run(tmp.path(), &o).unwrap_err());
        assert!(text.contains("--set run.threads is refused"), "{text}");
    }

    #[test]
    fn a_later_set_of_a_knob_wins_over_the_flow_own() {
        let own = set_args(
            &broken_variant("x.y"),
            &["a".to_owned()],
            None,
            &BTreeMap::new(),
            None,
        )
        .unwrap();
        assert!(
            own.contains(&"synth.dont_use=[\"a\"]".to_owned()),
            "{own:?}"
        );
        let mut sets = own;
        sets.extend(thread_set(4));
        sets.extend(["--set".to_owned(), "synth.dont_use=[\"b\"]".to_owned()]);
        sets.extend(["--set".to_owned(), "synth.map.cut_size=4".to_owned()]);
        let got = last_wins(sets);
        let dont: Vec<&String> = got
            .iter()
            .filter(|s| s.starts_with("synth.dont_use="))
            .collect();
        assert_eq!(dont, ["synth.dont_use=[\"b\"]"], "{got:?}");
        assert_eq!(got.last().unwrap(), "synth.map.cut_size=4");
        assert!(got.contains(&"run.threads=4".to_owned()));
        // Pairs stay pairs.
        assert!(got.chunks(2).all(|c| c[0] == "--set"), "{got:?}");
    }

    #[test]
    fn the_flow_removes_the_unread_registers_between_lower_and_opt() {
        for mode in [Buffering::Off, Buffering::Full] {
            let v = steps_of(mode);
            let at = |k: &str| v.iter().position(|s| *s == k).unwrap();
            assert_eq!(at("lower"), at("constraints") + 1, "{mode:?}");
            assert_eq!(at("sweep"), at("lower") + 1, "{mode:?}");
            assert_eq!(at("opt"), at("sweep") + 1, "{mode:?}");
            assert_eq!(at("clock_gate"), at("opt") + 1, "{mode:?}");
            assert_eq!(at("datapath"), at("clock_gate") + 1, "{mode:?}");
            assert_eq!(at("map"), at("datapath") + 1, "{mode:?}");
            let text = back_steps(Path::new("/c.sdc"), None, mode, false).unwrap();
            let sweep = text.find("from = \"dce\"").expect("the step is written");
            assert!(text.find("from = \"lower\"").unwrap() < sweep, "{mode:?}");
            assert!(
                sweep < text.find("from = \"logic_opt\"").unwrap(),
                "{mode:?}"
            );
        }
    }

    #[test]
    fn the_buffering_modes_run_their_steps() {
        let all: Vec<&str> = STEPS.into_iter().filter(|s| *s != TREES_LOGICAL).collect();
        assert_eq!(steps_of(Buffering::Full), all);
        // Off is the flow without buffering.
        assert_eq!(steps_of(Buffering::Off), LEGACY_STEPS);
        let at = |v: &[&str], k: &str| v.iter().position(|s| *s == k).unwrap();
        let f = steps_of(Buffering::Full);
        assert_eq!(
            &f[at(&f, "map")..=at(&f, "check")],
            [
                "map",
                "uniquify",
                "remap",
                "ties",
                "drc_before",
                "buffer",
                "drc_after",
                "check"
            ]
        );
    }

    #[test]
    fn the_back_steps_have_one_map_and_no_delay_map() {
        let o = Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Full,
            threads: 1,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        // The default flow has exactly one `map` stage, for area.
        let v = o.steps();
        let maps = |v: &[&str]| {
            v.iter()
                .filter(|s| {
                    BACK_STEPS
                        .iter()
                        .any(|(p, c, _)| p == *s && *c == "synthesize:map")
                })
                .count()
        };
        assert_eq!(maps(&v), 1, "{v:?}");
        assert!(!v.contains(&"map_delay"), "{v:?}");
        // The mode `delay-map` of the stored rows is no mode of the command line.
        assert!(<Buffering as clap::ValueEnum>::from_str("delay-map", true).is_err());
        assert!(!STEPS.contains(&"map_delay"));
        assert!(!BACK_STEPS.iter().any(|(p, _, _)| *p == "map_delay"));
        let at = |k: &str| v.iter().position(|s| *s == k).unwrap();
        assert_eq!(
            &v[at("map")..=at("check")],
            [
                "map",
                "uniquify",
                "remap",
                "ties",
                "drc_before",
                "buffer",
                "drc_after",
                "check"
            ]
        );
        let text = back_steps(Path::new("/c.sdc"), None, Buffering::Full, false).unwrap();
        assert!(!text.contains("map.objective"), "{text}");
        assert_eq!(text.matches("from = \"map\"").count(), 1, "{text}");
        assert!(text.contains("from = \"buffer\""), "{text}");
        assert!(text.contains("command = \"synth.check\""), "{text}");
        for stage in ["uniquify", "ties"] {
            assert!(text.contains(&format!("from = \"{stage}\"")), "{stage}");
        }
    }

    #[test]
    fn the_stage_uniquify_gets_the_logical_mode_and_the_signoff_copies() {
        assert!(!OUTPUT_STEPS.contains(&"uniquify"));
        let text = |m| back_steps(Path::new("/c.sdc"), None, m, false).unwrap();
        let step = |t: &str| {
            let at = t.find("from = \"uniquify\"").unwrap();
            t[at.saturating_sub(120)..at + 60].to_owned()
        };
        // The logical trees have no unit mode, so the stage is told and makes the copies.
        assert!(step(&text(Buffering::Logical)).contains("buffering = \"logical\""));
        assert!(!step(&text(Buffering::Full)).contains("buffering"));
        assert!(!step(&text(Buffering::Full)).contains("copy_blocks"));
        // The signoff run writes the trial placement in a later window: the stage is told.
        let signoff = back_steps(Path::new("/c.sdc"), None, Buffering::Full, true).unwrap();
        assert!(
            step(&signoff).contains("copy_blocks = true"),
            "{}",
            step(&signoff)
        );
    }

    #[test]
    fn buffering_commands_and_knobs_are_in_the_flow_text() {
        let job = crate::corpus::Job {
            sources: vec![PathBuf::from("/a.sv")],
            headers: vec![],
            include_dirs: vec![],
            defines: vec![],
            roots: vec![],
            unit: "single".into(),
            top: vec!["t".into()],
            parameters: vec![],
            knobs: vec![],
            library: None,
            vhdl_library: None,
        };
        let text = |m| {
            flow_text(
                &job,
                &[PathBuf::from("/l.sclib")],
                &back_steps(Path::new("/c.sdc"), None, m, false).unwrap(),
            )
            .unwrap()
        };
        let full = text(Buffering::Full);
        assert!(full.contains("from = \"buffer\""), "{full}");
        assert!(full.contains("command = \"timing.drc\""), "{full}");
        assert!(full.contains("from = \"uniquify\""));
        assert_eq!(full.matches("command = \"timing.drc\"").count(), 2);
        // Both design-rule steps read the Liberty tables, and only they.
        assert_eq!(full.matches(DRC_KNOBS.trim()).count(), 2);
        let parsed: toml::Value = toml::from_str(&full).unwrap();
        for s in parsed["step"].as_array().unwrap() {
            let drc = s["command"].as_str() == Some("timing.drc");
            assert_eq!(
                s.get("knobs")
                    .and_then(|k| k.get("timing.delay_calc"))
                    .and_then(toml::Value::as_str),
                drc.then_some("correlate"),
                "{s}"
            );
            assert_eq!(
                s.get("knobs")
                    .and_then(|k| k.get("timing.wire"))
                    .and_then(toml::Value::as_str),
                drc.then_some("none"),
                "{s}"
            );
        }
        // `--signoff`: the stage `buffer` writes the trial placement into the sign-off folder.
        assert!(!full.contains("def_out"), "{full}");
        let signoff = flow_text(
            &job,
            &[PathBuf::from("/l.sclib")],
            &back_steps(Path::new("/c.sdc"), None, Buffering::Full, true).unwrap(),
        )
        .unwrap();
        assert!(
            signoff.contains(
                "command = \"synthesize\"\nparams = { def_out = \"signoff/design.def\", from = \"buffer\", to = \"buffer\" }"
            ),
            "{signoff}"
        );
        assert!(text(Buffering::Off).contains("from = \"uniquify\""));
        // The steps that the row reads print their output.
        assert_eq!(OUTPUT_STEPS[..2], ["datapath", "remap"]);
        assert_eq!(
            OUTPUT_STEPS[2..6],
            [TREES_LOGICAL, "drc_before", "buffer", "drc_after"]
        );
        let kit = BufferingKit {
            buffers: vec!["b1".into(), "b2".into()],
            site: "s".into(),
            io_layers: crate::pulp::kit::IoLayers {
                horizontal: vec!["h".into()],
                vertical: vec!["v".into()],
            },
            wire: crate::place_eval::WireRc::default(),
            tap: None,
            reference: None,
            place_density: 0.6,
        };
        let sets = set_args(
            &broken_variant("a.b"),
            &[],
            None,
            &BTreeMap::new(),
            Some(&kit),
        )
        .unwrap();
        for k in [
            r#"opt.buffers=["b1","b2"]"#,
            r#"synth.wire.site=["s"]"#,
            r#"synth.wire.io_layers_horizontal=["h"]"#,
            r#"synth.wire.io_layers_vertical=["v"]"#,
            "place.global.target_density=0.6",
        ] {
            assert!(sets.contains(&k.to_owned()), "{k}: {sets:?}");
        }
        // No wire model for the whole flow: a `--set` would replace the knob of every step.
        assert!(
            !sets.iter().any(|s| s.starts_with("timing.wire")),
            "{sets:?}"
        );
        let none = set_args(&broken_variant("a.b"), &[], None, &BTreeMap::new(), None).unwrap();
        assert!(none.iter().all(|a| !a.starts_with("opt.")), "{none:?}");
    }

    #[test]
    fn a_run_without_the_check_still_carries_the_clock_and_resets() {
        let table = equiv_table(TABLE).unwrap();
        let sets = set_args(&broken_variant("a.b"), &[], None, &table, None).unwrap();
        assert!(
            sets.iter()
                .any(|s| s == "equiv.clock=[\"clk_i\",\"posedge\"]"),
            "{sets:?}"
        );
        assert!(
            sets.iter()
                .any(|s| s == "equiv.resets={ \"rst_ni\" = \"low\" }"),
            "{sets:?}"
        );
        // The check's own knobs stay with `--equiv`.
        assert!(!sets.iter().any(|s| s.contains("equiv.engine")), "{sets:?}");
        // A variant the table lacks gets nothing and is no error without the check.
        let none = set_args(&broken_variant("x.y"), &[], None, &table, None).unwrap();
        assert!(none.iter().all(|s| !s.starts_with("equiv.")), "{none:?}");
    }

    #[test]
    fn the_buffering_row_is_read_from_the_kept_outputs() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let drc = |t: u64| {
            format!(
                r#"{{"transition":{{"checked":1,"violations":{t}}},"capacitance":{{"checked":1,"violations":0}},"fanout":{{"checked":0,"violations":0}}}}"#
            )
        };
        std::fs::write(dir.join("drc_before.output.json"), drc(4)).unwrap();
        std::fs::write(dir.join("drc_after.output.json"), drc(0)).unwrap();
        std::fs::write(dir.join("buffer.log"), "warning OPT0024: x\n").unwrap();
        // The output of `buffer` is missing: a full flow without it is an error.
        let err = buffering_row(Buffering::Full, dir, 100.0, (10, 2)).unwrap_err();
        assert!(format!("{err:#}").contains("kept no output"), "{err:#}");
        std::fs::write(
            dir.join("buffer.output.json"),
            r#"{"nets_selected":2,"nets_buffered":2,"buffers":5,"buffer_area_um2":2.0,"max_levels":1,"drc_before":null,"drc_after":null}"#,
        )
        .unwrap();
        let full = buffering_row(Buffering::Full, dir, 100.0, (10, 2))
            .unwrap()
            .unwrap();
        assert_eq!(full.mode, "full");
        assert_eq!(full.drc_before.no_wire.unwrap().transition, 4);
        assert_eq!(full.drc_after.no_wire.unwrap().transition, 0);
        assert_eq!(full.buffer_area_percent, Some(2.0));
        assert_eq!(full.codes["OPT0024"], 1);
        assert_eq!(
            (full.netlist_bytes, full.netlist_modules),
            (Some(10), Some(2))
        );
        // The copies only: files left in the folder give no buffer column.
        let uniq = buffering_row(Buffering::DelayMap, dir, 100.0, (10, 2))
            .unwrap()
            .unwrap();
        assert_eq!(uniq.mode, "delay-map");
        assert!(
            uniq.buffers.is_none() && uniq.codes.is_empty() && uniq.drc_before.no_wire.is_none()
        );
        assert_eq!(uniq.netlist_bytes, Some(10));
        // No buffering: only the size of the netlist, the baseline of the cost of the copies.
        let base = buffering_row(Buffering::Off, dir, 100.0, (10, 2))
            .unwrap()
            .unwrap();
        assert_eq!((base.mode.as_str(), base.netlist_modules), ("off", Some(2)));
        assert!(base.buffers.is_none() && base.drc_after.trial.is_none());
        // A missing `drc_after` is an error, not a missing column.
        std::fs::remove_file(dir.join("drc_after.output.json")).unwrap();
        let err = buffering_row(Buffering::Full, dir, 100.0, (10, 2)).unwrap_err();
        assert!(format!("{err:#}").contains("drc_after"), "{err:#}");
    }

    #[test]
    fn steps_resume_from_the_step_before() {
        let sc = Path::new("/bin/siliconcraft");
        let first = step_argv(sc, &STEPS, 0, &[]);
        assert!(!first.contains(&"--input-run".to_owned()));
        let third = step_argv(sc, &STEPS, 3, &["--set".into(), "a=1".into()]);
        let at = |k: &str| third.iter().position(|a| a == k).unwrap();
        assert_eq!(third[at("--from") + 1], "constraints");
        assert_eq!(third[at("--to") + 1], "constraints");
        assert_eq!(third[at("--input-run") + 1], "run-elaborate");
        assert_eq!(third[at("--run-dir") + 1], "run-constraints");
        assert_eq!(third.last().map(String::as_str), Some("a=1"));
    }

    #[test]
    fn the_flow_has_every_step_once_in_order() {
        let job = crate::corpus::Job {
            sources: vec![PathBuf::from("/a.sv")],
            headers: vec![],
            include_dirs: vec![],
            defines: vec![],
            roots: vec![],
            unit: "single".into(),
            top: vec!["t".into()],
            parameters: vec![],
            knobs: vec![],
            library: None,
            vhdl_library: None,
        };
        let text = flow_text(
            &job,
            &[PathBuf::from("/l.sclib")],
            &back_steps(Path::new("/c.sdc"), None, Buffering::Full, false).unwrap(),
        )
        .unwrap();
        let paths: Vec<&str> = text
            .lines()
            .filter_map(|l| l.strip_prefix("path = \""))
            .map(|l| l.trim_end_matches('"'))
            .collect();
        // The full mode has every step but the logical trees.
        let full: Vec<&str> = STEPS.into_iter().filter(|s| *s != TREES_LOGICAL).collect();
        assert_eq!(paths, full);
        assert!(text.contains("command = \"io.write_verilog\""), "{text}");
        assert!(text.contains("files = [\"/c.sdc\"]"), "{text}");
        let black_boxes = serde_json::json!([{"module": "m", "cell": "v"}]);
        let with = back_steps(
            Path::new("/c.sdc"),
            Some(EquivStep {
                top: "t",
                libertys: vec![PathBuf::from("/hd.lib"), PathBuf::from("/view.lib")],
                black_boxes: Some(&black_boxes),
            }),
            Buffering::Full,
            false,
        )
        .unwrap();
        let text = flow_text(&job, &[PathBuf::from("/l.sclib")], &with).unwrap();
        let last = text
            .lines()
            .filter_map(|l| l.strip_prefix("path = \""))
            .next_back()
            .map(|l| l.trim_end_matches('"'));
        assert_eq!(last, Some(EQUIV_STEP));
        assert!(text.contains("command = \"equiv.netlist\""), "{text}");
        assert!(text.contains("\"/hd.lib\""), "{text}");
        assert!(text.contains("\"/view.lib\""), "{text}");
        assert!(text.contains("cell = \"v\""), "{text}");
        assert!(text.contains("out/netlist.v"), "{text}");
        // The record comes after the netlist and before the check, which gets its path.
        let paths: Vec<&str> = text
            .lines()
            .filter_map(|l| l.strip_prefix("path = \""))
            .map(|l| l.trim_end_matches('"'))
            .collect();
        let tail = &paths[paths.len() - 3..];
        assert_eq!(tail, ["verilog", EQUIV_RECORD_STEP, EQUIV_STEP]);
        assert!(
            text.contains("command = \"io.write_equiv_record\""),
            "{text}"
        );
        assert!(text.contains("out = \"out/equiv-record\""), "{text}");
        assert!(text.contains("record = \"out/equiv-record\""), "{text}");
        // Without the check the flow has neither the step nor the parameter.
        let plain = back_steps(Path::new("/c.sdc"), None, Buffering::Full, false).unwrap();
        assert!(!plain.contains("equiv_record"), "{plain}");
        assert!(!plain.contains("io.write_equiv_record"), "{plain}");
        assert!(!plain.contains("record ="), "{plain}");
    }

    #[test]
    fn the_steps_of_a_sweep_have_the_record_only_with_equiv() {
        let mut o = Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: None,
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Full,
            threads: 1,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        assert!(!o.steps().contains(&EQUIV_RECORD_STEP));
        o.equiv = Some(EquivRun {
            time_s: None,
            engine: "induct".into(),
            table: BTreeMap::new(),
        });
        let steps = o.steps();
        let n = steps.len();
        assert_eq!(steps[n - 3..], ["verilog", EQUIV_RECORD_STEP, EQUIV_STEP]);
    }

    #[test]
    fn the_equiv_folder_keeps_every_file_even_of_a_stopped_check() {
        assert_eq!(
            EQUIV_KEPT,
            [
                "verdict.json",
                "stats.json",
                "report.txt",
                "rounds.jsonl",
                "drops.tsv",
                "register-unmatched.txt",
                "points.tsv",
            ]
        );
        let dir = std::env::temp_dir().join(format!("sc-equiv-kept-{}", std::process::id()));
        let (from, to) = (dir.join("from"), dir.join("to"));
        std::fs::create_dir_all(&from).unwrap();
        // A check that stopped on a budget wrote no verdict; the others are kept.
        for f in EQUIV_KEPT.iter().filter(|f| **f != "verdict.json") {
            std::fs::write(from.join(f), f).unwrap();
        }
        keep_equiv_files(&from, &to);
        for f in EQUIV_KEPT.iter().filter(|f| **f != "verdict.json") {
            assert_eq!(std::fs::read_to_string(to.join(f)).unwrap(), *f);
        }
        assert!(!to.join("verdict.json").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    const TABLE: &str = "[[variant]]\nid = \"a.b\"\nclock = [\"clk_i\", \"posedge\"]\n\
        resets = { rst_ni = \"low\" }\n";

    #[test]
    fn the_equiv_table_parses_and_refuses_a_duplicate() {
        let t = equiv_table(TABLE).unwrap();
        assert_eq!(t["a.b"].clock, ["clk_i", "posedge"]);
        assert_eq!(t["a.b"].resets["rst_ni"], "low");
        let e = equiv_table(&format!("{TABLE}{TABLE}")).unwrap_err();
        assert!(e.to_string().contains("listed twice"), "{e}");
        let root = crate::xtask_dir().join("..");
        let real = equiv_table(&std::fs::read_to_string(root.join(EQUIV_TABLE)).unwrap()).unwrap();
        assert_eq!(real["cvfpu.fp32_fma"].clock, ["none"]);
    }

    #[test]
    fn the_equiv_knobs_come_from_the_table() {
        let run = EquivRun {
            time_s: Some(60),
            engine: "both".into(),
            table: equiv_table(TABLE).unwrap(),
        };
        let sets = set_args(&broken_variant("a.b"), &[], Some(&run), &run.table, None).unwrap();
        for want in [
            "equiv.clock=[\"clk_i\",\"posedge\"]",
            "equiv.resets={ \"rst_ni\" = \"low\" }",
            "equiv.time_s=60",
            "equiv.engine=\"both\"",
        ] {
            assert!(sets.iter().any(|s| s == want), "{want} in {sets:?}");
        }
        // `siliconcraft` reads the value of `--set` as TOML (`resolve::parse_set`): the resets are a table.
        let resets = sets
            .iter()
            .find_map(|s| s.strip_prefix("equiv.resets="))
            .unwrap();
        let v: toml::Table = toml::from_str(&format!("v = {resets}")).unwrap();
        assert_eq!(v["v"]["rst_ni"].as_str(), Some("low"), "{resets}");
        // Without a time the sweep passes no `equiv.time_s`: the default of the knob applies.
        let no_time = EquivRun {
            time_s: None,
            ..run
        };
        let sets = set_args(
            &broken_variant("a.b"),
            &[],
            Some(&no_time),
            &no_time.table,
            None,
        )
        .unwrap();
        assert!(!sets.iter().any(|s| s.contains("equiv.time_s")), "{sets:?}");
        assert!(
            sets.iter().any(|s| s == "equiv.engine=\"both\""),
            "{sets:?}"
        );
        let e = set_args(
            &broken_variant("x.y"),
            &[],
            Some(&no_time),
            &no_time.table,
            None,
        )
        .unwrap_err();
        assert!(e.to_string().contains("x.y"), "{e}");
    }

    #[test]
    fn the_verdict_counts_are_read() {
        let r = equiv_row(
            r#"{"bits":[],"counts":{"different":1,"internal_errors":0,"outputs":5,"proved":3,"refusals":0,"undecided":1,"vacuous":0},"status":"different"}"#,
        )
        .unwrap();
        assert_eq!(
            (
                r.status.as_str(),
                r.outputs,
                r.proved,
                r.different,
                r.undecided
            ),
            ("different", 5, 3, 1, 1)
        );
        assert!(equiv_row(r#"{"status":"x"}"#).is_err());
    }

    fn mode() -> ModeTiming {
        ModeTiming {
            setup_worst: timing::PathTiming {
                path_delay_ns: 1.5,
                slack_ns: Some(9.0),
                startpoint: Some("a".into()),
                endpoint: Some("b".into()),
            },
            setup_endpoints: 3,
            async_worst: None,
            at_design_period: None,
        }
    }

    #[test]
    fn the_correlate_timing_is_an_output_in_ps() {
        let mut t = TimingRow {
            clock_period_ns: 2.5,
            constraints: "c".into(),
            ..TimingRow::default()
        };
        // Not measured, or no period: no output.
        assert_eq!(t.correlate_output(), None);
        t.correlate = Some(mode());
        assert_eq!(t.correlate_output(), None);
        t.correlate.as_mut().unwrap().at_design_period = Some(timing::DesignPeriod {
            period_ns: 2.5,
            tns_ns: -1.25,
            wns_ns: -0.5,
            violating_endpoints: 7,
        });
        assert_eq!(
            t.correlate_output(),
            Some(serde_json::json!({
                "period_ps": 2500.0, "setup_wns_ps": -500.0,
                "setup_tns_ps": -1250.0, "violating": 7
            }))
        );
        // A met period has zero slack sums, written as 0.
        t.correlate.as_mut().unwrap().at_design_period = Some(timing::DesignPeriod {
            period_ns: 2.5,
            tns_ns: -0.0,
            wns_ns: 0.25,
            violating_endpoints: 0,
        });
        let o = t.correlate_output().unwrap();
        assert!(o["setup_tns_ps"].as_f64().unwrap().is_sign_positive());
        assert_eq!(o["setup_wns_ps"], 250.0);
    }

    #[test]
    fn the_timing_columns_are_optional_in_a_row() {
        // Without the field: no key written, and an old file without it reads.
        let mut r = row("a.x", None);
        let plain = serde_json::to_string(&r).unwrap();
        assert!(!plain.contains("timing"), "{plain}");
        assert_eq!(serde_json::from_str::<Row>(&plain).unwrap().timing, None);
        // With the field: it round trips, and a timer that was not measured has no key.
        r.timing = Some(TimingRow {
            clock_period_ns: 1e6,
            constraints: "c".into(),
            correlate: Some(mode()),
            ..TimingRow::default()
        });
        let text = serde_json::to_string(&r).unwrap();
        assert!(
            text.contains("\"correlate\"") && !text.contains("opensta"),
            "{text}"
        );
        assert_eq!(serde_json::from_str::<Row>(&text).unwrap(), r);
    }

    /// A file with the `estimate` column and the outcomes of its steps still reads: they are
    /// kept as data and no step writes them.
    #[test]
    fn a_file_with_the_estimate_column_and_its_steps_still_reads() {
        let old = serde_json::json!({
            "clock_period_ns": 1e6,
            "constraints": "c",
            "estimate": serde_json::to_value(mode()).unwrap(),
            "correlate": serde_json::to_value(mode()).unwrap(),
            "steps": {
                "timing_estimate": {"status": "ok"},
                "timing_correlate": {"status": "ok"},
            },
        });
        let t: TimingRow = serde_json::from_value(old).unwrap();
        assert!(t.estimate.is_some() && t.correlate.is_some());
        assert_eq!(t.steps.len(), 2);
        assert!(t.first_failure().is_none());
        // A row written now has no estimate column.
        let now = serde_json::to_string(&TimingRow {
            correlate: Some(mode()),
            ..TimingRow::default()
        })
        .unwrap();
        assert!(!now.contains("estimate"), "{now}");
    }

    #[test]
    fn a_finished_timing_step_fills_its_column_and_a_missing_file_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("timing-correlate");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("summary.txt"),
            "Endpoints: 9\nTimed: setup 7, hold 5\n",
        )
        .unwrap();
        let mut t = TimingRow::default();
        assert!(
            read_timing(
                tmp.path(),
                TimingJob::Mode("correlate"),
                "",
                1.0,
                None,
                &mut t
            )
            .is_err()
        );
        std::fs::write(
            dir.join("paths.json"),
            r#"{"setup":[{"endpoint":"e","arrival":2000.0,"points":[{"name":"s"}]}],"hold":[]}"#,
        )
        .unwrap();
        read_timing(
            tmp.path(),
            TimingJob::Mode("correlate"),
            "",
            1.0,
            None,
            &mut t,
        )
        .unwrap();
        let m = t.correlate.unwrap();
        assert_eq!((m.setup_worst.path_delay_ns, m.setup_endpoints), (2.0, 7));
        assert!(t.opensta.is_none());
    }

    /// Every timing flow reads the view libraries, as the synthesis flow does.
    fn assert_flows_read_the_view(work: &Path) {
        for f in ["timing-correlate.toml", "timing-correlate-design.toml"] {
            let text = std::fs::read_to_string(work.join(f)).unwrap();
            assert!(text.contains("/v/view.sclib"), "{f}: {text}");
        }
    }

    #[test]
    fn a_failed_timer_is_a_failed_step_and_without_opensta_its_columns_are_absent() {
        let tmp = tempfile::tempdir().unwrap();
        let work = tmp.path().join("w");
        std::fs::create_dir_all(work.join("out")).unwrap();
        let sdc = tmp.path().join("a/variants/x/asap7/default.sdc");
        std::fs::create_dir_all(sdc.parent().unwrap()).unwrap();
        std::fs::write(
            &sdc,
            "set clk_period 5\ncreate_clock -name c -period $clk_period p\n",
        )
        .unwrap();
        let o = Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Off,
            threads: 8,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let areas = BTreeMap::new();
        let env = Env {
            cpu_limit_s: 10,
            data_limits: &NO_LIMITS,
            root: tmp.path(),
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[PathBuf::from("/nonexistent/lib.sclib")],
            libertys: &[PathBuf::from("/nonexistent/lib.lib")],
            pkg: tmp.path(),
            logs: tmp.path(),
            dont_use: &[],
            buffering_kit: &BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: crate::place_eval::WireRc::default(),
                tap: None,
                reference: None,
                place_density: 0.6,
            },
            areas: &areas,
            o: &o,
            mem_cap_mib: 1024,
            opensta: None,
            job_pkg: None,
        };
        // The libraries of the flow, with the view of a memory macro.
        let libs = FlowLibs {
            sclibs: vec![
                PathBuf::from("/nonexistent/lib.sclib"),
                PathBuf::from("/v/view.sclib"),
            ],
            libertys: vec![
                PathBuf::from("/nonexistent/lib.lib"),
                PathBuf::from("/v/view.lib"),
            ],
            black_boxes: None,
        };
        let (rows, t) = run_timing(&env, &broken_variant("a.x"), &libs, &work, (0.0, 0.0), None);
        let steps: Vec<&str> = rows.iter().map(|r| r.step.as_str()).collect();
        assert_eq!(steps, ["timing_correlate"]);
        assert!(rows.iter().all(|r| r.status == Status::Error));
        assert_eq!(t.first_failure().unwrap().0, "timing_correlate");
        assert_eq!(t.steps.len(), 1);
        assert!(t.correlate.is_none() && t.opensta.is_none());
        let written = std::fs::read_to_string(work.join("timing.sdc")).unwrap();
        assert!(written.contains("set clk_period 10000\n"), "{written}");
        // No period: no run at the design period.
        assert!(!work.join("timing-design.sdc").exists());
        // The period of the row, in ns on sky130, is the one of the design run, whatever the
        // file of the package says.
        let (rows, _) = run_timing(
            &env,
            &broken_variant("a.x"),
            &libs,
            &work,
            (0.0, 0.0),
            Some(8000),
        );
        let design = std::fs::read_to_string(work.join("timing-design.sdc")).unwrap();
        assert!(design.contains("set clk_period 8\n"), "{design}");
        assert_flows_read_the_view(&work);
        assert!(rows.iter().any(|r| r.step == "timing_correlate_design"));
    }

    /// Runs `f` on a package with `serial_link.default` (a file list and a constraint file
    /// without the clock `clk_slow`) and the environment of a flow on `kit`, in `tmp`.
    fn with_serial_link<R>(tmp: &Path, kit: Kit, f: impl FnOnce(&Env, &Variant, &Path) -> R) -> R {
        let dir = tmp.join("serial_link/variants/default");
        std::fs::create_dir_all(dir.join("asap7")).unwrap();
        std::fs::write(dir.join("filelist.f"), "a.sv\n").unwrap();
        std::fs::write(dir.join("a.sv"), "module t; endmodule\n").unwrap();
        std::fs::write(
            dir.join("asap7/default.sdc"),
            "set clk_period 500\ncreate_clock -name clk_sl -period $clk_period [get_ports clk_sl_i]\n",
        )
        .unwrap();
        let work = tmp.join("w");
        std::fs::create_dir_all(work.join("out")).unwrap();
        let o = Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit,
            buffering: Buffering::Off,
            threads: 8,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let areas = BTreeMap::new();
        let env = Env {
            cpu_limit_s: 10,
            data_limits: &NO_LIMITS,
            root: tmp,
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[PathBuf::from("/nonexistent/lib.sclib")],
            libertys: &[PathBuf::from("/nonexistent/lib.lib")],
            pkg: tmp,
            logs: tmp,
            dont_use: &[],
            buffering_kit: &BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: crate::place_eval::WireRc::default(),
                tap: None,
                reference: None,
                place_density: 0.6,
            },
            areas: &areas,
            o: &o,
            mem_cap_mib: 1024,
            opensta: None,
            job_pkg: None,
        };
        f(&env, &broken_variant("serial_link.default"), &work)
    }

    fn assert_clk_slow(text: &str, kit: Kit) {
        if kit == Kit::Asap7 {
            assert!(!text.contains("clk_slow"), "{kit:?}: {text}");
            return;
        }
        assert!(
            text.contains("create_generated_clock -name clk_slow"),
            "{kit:?}: {text}"
        );
        assert!(
            text.contains("[get_nets -hierarchical *clk_slow]"),
            "{kit:?}: {text}"
        );
    }

    #[test]
    fn the_flow_constraint_copy_of_the_synthesis_has_the_overlay_of_its_kit() {
        for kit in [Kit::Sky130, Kit::Asap7] {
            let tmp = tempfile::tempdir().unwrap();
            let text = with_serial_link(tmp.path(), kit, |env, v, work| {
                let (_, sdc) = pulp_job_and_sdc(env, v, None, work).unwrap();
                std::fs::read_to_string(sdc).unwrap()
            });
            assert_clk_slow(&text, kit);
        }
    }

    #[test]
    fn the_timing_steps_read_the_overlay_of_their_kit() {
        for kit in [Kit::Sky130, Kit::Asap7] {
            let tmp = tempfile::tempdir().unwrap();
            let (text, design) = with_serial_link(tmp.path(), kit, |env, v, work| {
                let libs = FlowLibs {
                    sclibs: vec![PathBuf::from("/nonexistent/lib.sclib")],
                    libertys: vec![PathBuf::from("/nonexistent/lib.lib")],
                    black_boxes: None,
                };
                let _ = run_timing(env, v, &libs, work, (0.0, 0.0), Some(8000));
                (
                    std::fs::read_to_string(work.join("timing.sdc")).unwrap(),
                    std::fs::read_to_string(work.join("timing-design.sdc")).unwrap(),
                )
            });
            assert_clk_slow(&text, kit);
            assert_clk_slow(&design, kit);
        }
    }

    #[test]
    fn a_failed_overlay_is_a_failed_timing_step() {
        let tmp = tempfile::tempdir().unwrap();
        let (rows, t) = with_serial_link(tmp.path(), Kit::Sky130, |env, v, work| {
            // No constraint file in the package: the read fails like any other.
            std::fs::remove_file(
                env.pkg
                    .join("serial_link/variants/default/asap7/default.sdc"),
            )
            .unwrap();
            let libs = FlowLibs {
                sclibs: vec![],
                libertys: vec![],
                black_boxes: None,
            };
            run_timing(env, v, &libs, work, (0.0, 0.0), None)
        });
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].step, "timing");
        assert_eq!(rows[0].status, Status::Error);
        assert_eq!(t.first_failure().unwrap().0, "timing");
    }

    #[test]
    fn every_recorded_pnr_failure_names_its_issue() {
        let base = crate::xtask_dir().join("../bench/results/corpus/pulp");
        let mut n = 0;
        for kit in [Kit::Sky130, Kit::Asap7] {
            let Ok(dir) = std::fs::read_dir(base.join(crate::pulp::pnr::target(kit))) else {
                continue;
            };
            for e in dir.flatten() {
                let s = crate::pulp::pnr::Sweep::parse(&std::fs::read_to_string(e.path()).unwrap())
                    .unwrap();
                for class in s.failure_classes() {
                    assert!(
                        s.issues.contains_key(&class),
                        "{} has no issue for {class}",
                        e.path().display()
                    );
                    n += 1;
                }
            }
        }
        assert!(n > 0, "no recorded pnr failure was checked");
    }

    #[test]
    fn the_remap_step_follows_expand_and_precedes_ties() {
        let at = |k: &str| BACK_STEPS.iter().position(|(p, _, _)| *p == k).unwrap();
        assert_eq!(at("remap"), at("uniquify") + 1);
        assert_eq!(at("ties"), at("remap") + 1);
        assert_eq!(BACK_STEPS[at("remap")].1, "synthesize:remap");
        assert!(BACK_STEPS[at("remap")].2.contains(&Buffering::Full));
        let at = |k: &str| STEPS.iter().position(|p| *p == k).unwrap();
        assert_eq!(at("remap"), at("uniquify") + 1);
        // The flow without buffering has no remap, the full flow has it.
        assert!(!steps_of(Buffering::Off).contains(&"remap"));
        assert!(steps_of(Buffering::Full).contains(&"remap"));
    }

    #[test]
    fn the_remap_output_is_kept() {
        assert!(OUTPUT_STEPS.contains(&"remap"));
        let text = include_str!("../../../bench/metrics.toml");
        for key in [
            "remap.start.wns_ps",
            "remap.end.wns_ps",
            "remap.kept_rounds",
            "remap.undone_rounds",
            "remap.end.two_output_cells",
            "remap.area_remap.area_delta_um2",
            "remap.table_rebuilds",
            "remap.timer_rebuilds.*",
        ] {
            assert!(text.contains(&format!("key = \"{key}\"")), "{key}");
        }
        // The cost of the step is registered under its own name.
        let reg = crate::bench_metrics::Registry::parse(text).unwrap();
        assert!(reg.lookup("cost.remap.wall_s").is_some());
    }

    #[test]
    fn the_logical_mode_builds_trees_after_the_ties_and_has_no_trial_placement() {
        let v = steps_of(Buffering::Logical);
        let at = |k: &str| v.iter().position(|s| *s == k).unwrap();
        assert_eq!(at(TREES_LOGICAL), at("ties") + 1, "{v:?}");
        assert_eq!(at("check"), at(TREES_LOGICAL) + 1, "{v:?}");
        // The design-rule steps and the trial placement of the stage `buffer` are the full mode's.
        for gone in ["drc_before", "buffer", "drc_after"] {
            assert!(!v.contains(&gone), "{gone} in {v:?}");
        }
        assert!(v.contains(&"uniquify") && v.contains(&"remap"), "{v:?}");
        let steps = back_steps_of(Buffering::Logical);
        assert!(
            steps.iter().all(|(_, c)| *c != "synthesize:buffer"),
            "{steps:?}"
        );
        assert!(steps.contains(&(TREES_LOGICAL, "synthesize:logical_trees")));
        // The other modes have no logical step.
        for m in [Buffering::Full, Buffering::Off] {
            assert!(!steps_of(m).contains(&TREES_LOGICAL), "{m:?}");
        }
        // The step text: the stage rule and the timer knobs of the design-rule steps.
        let text = back_steps(Path::new("/c.sdc"), None, Buffering::Logical, false).unwrap();
        let at_step = text
            .find("from = \"logical_trees\"")
            .expect("the step is written");
        let block = text[at_step..].split("\n\n").next().unwrap();
        assert!(block.contains(DRC_KNOBS.trim_end()), "{block}");
        assert!(text.contains("buffering = \"logical\""), "{text}");
        assert!(!text.contains("\"opt.buffer\""), "{text}");
    }

    #[test]
    fn back_steps_of_is_the_step_list_of_each_mode() {
        for m in [Buffering::Off, Buffering::Full, Buffering::Logical] {
            let paths: Vec<&str> = back_steps_of(m).into_iter().map(|(p, _)| p).collect();
            let want: Vec<&str> = steps_of(m)
                .into_iter()
                .filter(|s| !["load", "read", "elaborate"].contains(s))
                .collect();
            assert_eq!(paths, want, "{m:?}");
        }
    }

    #[test]
    fn the_scan_variant_adds_its_steps_to_the_synthesis_flow() {
        let mut o = Options {
            corpus: Corpus::Pulp,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(1),
            mem_cap_mib: None,
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Full,
            threads: 1,
            extra_sets: vec!["corpus.scan=true".to_owned()],
            period_ps: None,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let steps = o.steps();
        let at = |n: &str| steps.iter().position(|s| *s == n).unwrap();
        assert_eq!(at("dft_check"), at("uniquify") + 1);
        assert_eq!(at("dft_insert"), at("uniquify") + 2);
        assert_eq!(at("dft_check_after"), at("uniquify") + 3);
        assert_eq!(at("dft_check_netlist"), at("verilog") + 1);
        assert_eq!(at("dft_stil"), at("verilog") + 2);
        assert_eq!(at("dft_report"), at("verilog") + 3);
        assert_eq!(
            &steps[at("verilog") + 4..],
            ["shift_sdc", "shift_scenarios", "timing_shift"]
        );
        // The text has the shift file and the commands; without the knob none of them.
        let cons = Constraints::one(Path::new("/w/s.sdc"));
        let on = back_steps_with(
            &cons,
            None,
            Buffering::Full,
            false,
            Some(Path::new("/w/shift.sdc")),
            Some(&crate::pulp::scan::ScanPorts {
                scan_enable: Some("test_en_i".to_owned()),
                ..crate::pulp::scan::ScanPorts::default()
            }),
        )
        .unwrap();
        for c in ["dft.check", "synthesize", "io.write_stil", "dft.report"] {
            assert!(on.contains(&format!("command = \"{c}\"")), "{c}");
        }
        assert!(on.contains("files = [\"/w/shift.sdc\"]"), "{on}");
        assert!(on.contains("scan_enable = \"test_en_i\""), "{on}");
        let off = back_steps_with(&cons, None, Buffering::Full, false, None, None).unwrap();
        assert!(!off.contains("dft."), "{off}");
        assert!(!off.contains("shift"), "{off}");
        // Without the knob the step list is the one of the flow.
        o.extra_sets.clear();
        assert_eq!(o.steps(), steps_of(o.buffering));
    }

    #[test]
    fn rtl_bench_prepare_keeps_default_compat_and_takes_its_slang_knobs() {
        for var in ["SC_RTL_BENCH", "SC_WORKERS", "SC_ORFS"] {
            if std::env::var_os(var).is_none() {
                eprintln!("skipped: {var} is not set (nix develop .#synth)");
                return;
            }
        }
        let pkg = std::env::var("SC_RTL_BENCH").unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let manifest_src = crate::xtask_dir().join("../bench/corpus/rtl-bench.toml");
        let manifest_dst = root.join("bench/corpus/rtl-bench.toml");
        std::fs::create_dir_all(manifest_dst.parent().unwrap()).unwrap();
        std::fs::copy(&manifest_src, &manifest_dst).unwrap();
        let m =
            rtl_bench::Manifest::parse(&std::fs::read_to_string(&manifest_dst).unwrap()).unwrap();
        let rv = m.variant.iter().find(|v| v.id == "occamy.q2c2").unwrap();
        let v = pulp_shaped(rv);
        let logs = root.join("logs");
        let o = Options {
            corpus: Corpus::RtlBench,
            variants: vec![v.id.clone()],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            mem_cap_mib: Some(1024),
            jobs: 1,
            dry: true,
            record: false,
            summary: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::Sky130,
            buffering: Buffering::Off,
            threads: 8,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
            keep_netlist: false,
            windows: None,
            abc_scripts: false,
            best: false,
        };
        let areas = BTreeMap::new();
        let env = Env {
            cpu_limit_s: 10,
            data_limits: &NO_LIMITS,
            root,
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[PathBuf::from("/nonexistent/lib.sclib")],
            libertys: &[PathBuf::from("/nonexistent/lib.lib")],
            pkg: Path::new(&pkg),
            logs: &logs,
            dont_use: &[],
            buffering_kit: &BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: crate::place_eval::WireRc::default(),
                tap: None,
                reference: None,
                place_density: 0.6,
            },
            areas: &areas,
            o: &o,
            mem_cap_mib: 1024,
            opensta: None,
            job_pkg: None,
        };
        let (_, sets, _) = prepare(&env, &v, None).unwrap();
        assert!(
            !sets.iter().any(|s| s.starts_with("frontend.compat=")),
            "rtl-bench variant must not force the PULP compatibility mode: {sets:?}"
        );
        assert!(
            sets.contains(&"frontend.allow_use_before_declare=true".to_owned()),
            "occamy.q2c2 must carry its own --allow-use-before-declare knob: {sets:?}"
        );
    }

    #[test]
    fn set_args_with_preserves_each_corpus_frontend_knobs() {
        let m = rtl_bench::Manifest::parse(
            &std::fs::read_to_string(crate::xtask_dir().join("../bench/corpus/rtl-bench.toml"))
                .unwrap(),
        )
        .unwrap();
        let occamy = m.variant.iter().find(|v| v.id == "occamy.q2c2").unwrap();
        let knobs = rtl_bench::knobs(&occamy.slang_flags).unwrap();
        let occamy_sets =
            set_args_with(&occamy.id, &knobs, &[], None, &BTreeMap::new(), None).unwrap();
        assert!(
            !occamy_sets
                .iter()
                .any(|s| s.starts_with("frontend.compat=")),
            "occamy.q2c2 must not receive frontend.compat: {occamy_sets:?}"
        );
        assert!(
            occamy_sets.contains(&"frontend.allow_use_before_declare=true".to_owned()),
            "occamy.q2c2 must carry allow_use_before_declare: {occamy_sets:?}"
        );
        // Empty frontend knobs (e.g. EPFL or rtl-bench without flags) add no slang knobs.
        let empty_sets = set_args_with("adder", &[], &[], None, &BTreeMap::new(), None).unwrap();
        assert!(
            empty_sets.iter().all(|s| !s.starts_with("frontend.")),
            "empty knobs must not add frontend.*: {empty_sets:?}"
        );
        // VHDL knobs pass through verbatim.
        let vhdl_knobs = [(
            "frontend.vhdl_std".to_owned(),
            sc_api::knob::KnobValue::Str("vhdl-2008".to_owned()),
        )];
        let vhdl_sets = set_args_with(
            "microwatt.core",
            &vhdl_knobs,
            &[],
            None,
            &BTreeMap::new(),
            None,
        )
        .unwrap();
        assert!(
            vhdl_sets.contains(&"frontend.vhdl_std=\"vhdl-2008\"".to_owned()),
            "{vhdl_sets:?}"
        );
        assert!(!vhdl_sets.iter().any(|s| s.starts_with("frontend.compat=")));
        // PULP still gets its compatibility mode from prepare via pulp_job_and_sdc.
        let tmp = tempfile::tempdir().unwrap();
        let pulp_sets = with_serial_link(tmp.path(), Kit::Sky130, |env, v, _| {
            prepare(env, v, None).unwrap().1
        });
        let compat_set = pulp_compat_set();
        assert!(
            pulp_sets.contains(&compat_set),
            "PULP must keep its compatibility mode: {pulp_sets:?}"
        );
    }
}
