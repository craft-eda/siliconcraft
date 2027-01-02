//! The synthesis flow of our platform over the corpus variants, the first part of
//! `bench corpus pnr`.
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
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::buffering::{self, BufferingRow};
use super::endpoints;

use super::host::{load_average, machine, read};
use super::kit::{BufferingKit, Kit};
use super::phases::{self, PhaseRow};
use super::proctree::{Killed, Measured};
use super::results::{Skipped, Status, utc_stamp};
use super::rtl_bench;
use super::rtl_bench::Variant;
use super::select::select_in;

use super::stage_record;
use super::step_output::{checkpoint_bytes, step_output};
use super::timing::{self, TimingOutcome, TimingRow};
use crate::lib_cells::{LibCells, Totals, design_totals, liberty_files_cells};
use crate::sc_tools::flow_text_with;

/// The clock and the resets of the netlist check of each variant, by hand from the top module
/// and the constraint file of the variant.
pub(crate) const EQUIV_TABLE: &str = "bench/corpus/equiv.toml";

/// The steps that make the blocks of a variant (`design.block`, one per entry of
/// `Variant::blocks`), right after `elaborate`.
pub(crate) const BLOCK_STEPS: [&str; super::rtl_bench::MAX_BLOCKS] =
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
const EQUIV_KEPT: [&str; 4] = ["verdict.json", "stats.json", "report.txt", "points.tsv"];

/// The step that writes the sign-off record (`io.write_equiv_record`) of a flow with `--equiv`,
/// after the netlist and before [`EQUIV_STEP`]. The flow of the corpus is flat only.
pub(crate) const EQUIV_RECORD_STEP: &str = "equiv_record";

/// The record file of [`EQUIV_RECORD_STEP`], next to the netlist.
pub(crate) const EQUIV_RECORD_FILE: &str = "out/equiv-record";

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
    /// Neither: the flow without buffering, the baseline of the cost.
    Off,
}

/// The step knobs of `drc_after`: the delays and slews from the Liberty
/// tables, no wires (the view of the `no_wire` columns). Step knobs, never a `--set`: a `--set`
/// replaces the knob in every step, step knobs included.
pub(crate) const DRC_KNOBS: &str =
    "knobs = { \"timing.delay_calc\" = \"correlate\", \"timing.wire\" = \"none\" }\n";

/// The modes that run a step.
const ALL: &[Buffering] = &[Buffering::Off, Buffering::Full, Buffering::Logical];
const FULL_ONLY: &[Buffering] = &[Buffering::Full];

/// The one synthesis step of every flow: the plain command `synthesize`, with no window. What
/// follows the technology map is its parameter `buffering`; the stages are rows of its stage
/// record (`stage_record.rs`), not steps of the flow.
pub(crate) const SYNTHESIZE: &str = super::stage_record::STEP;

/// The steps after the front steps (`load`, `read`, `elaborate`): path, command, and the modes
/// that run it. `drc_after` counts the violations of the design rules without wires
/// (`timing.wire = none`) and with the Liberty tables (`timing.delay_calc = correlate`,
/// [`DRC_KNOBS`]) after the buffering of the mode `Full`; the count on the trial placement is in
/// the output of the stage `buffer`. The stages take the timer knobs as the command has them:
/// `timing.delay_calc` is `correlate` and `timing.wire` is `auto`, which is `none` while no cell
/// is placed, so the stage `logical_trees` sees the view the knobs of `DRC_KNOBS` name.
const BACK_STEPS: [(&str, &str, &[Buffering]); 6] = [
    ("constraints", "io.read_sdc", ALL),
    (SYNTHESIZE, "synthesize", ALL),
    ("drc_after", "timing.drc", FULL_ONLY),
    ("check", "synth.check", ALL),
    ("clock_report", "synth.report_clock_gating", ALL),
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
pub(crate) const STEPS: [&str; 9] = [
    "load",
    "read",
    "elaborate",
    "constraints",
    SYNTHESIZE,
    "drc_after",
    "check",
    "clock_report",
    "verilog",
];

/// The steps of the flow with buffering off.
#[cfg(test)]
const LEGACY_STEPS: [&str; 8] = [
    "load",
    "read",
    "elaborate",
    "constraints",
    SYNTHESIZE,
    "check",
    "clock_report",
    "verilog",
];

/// The rows of the stage record whose printed output is also kept as `<row>.output.json`, which
/// the buffering columns read; and the step `drc_after`. Every step prints its output
/// (`siliconcraft run --print-output`) for the row's `outputs`.
const OUTPUT_STEPS: [&str; 5] = ["datapath", "remap", "trees_logical", "buffer", "drc_after"];

/// True when the flow in `mode` runs a step that the modes `modes` run.
fn runs_in(mode: Buffering, modes: &[Buffering]) -> bool {
    modes.contains(&mode)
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
    pub variants: Vec<String>,
    pub max_cells: u64,
    pub max_size: String,
    /// The CPU time limit of every selected variant, from `--cpu-limit`; the wall time limit is
    /// `WALL_FACTOR` times it. `None`: each variant has its own `[[cpu_limit]]` row for the kit
    /// of the run, else `DEFAULT_CPU_LIMIT_S`.
    pub cpu_limit_s: Option<u64>,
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
            // The further checks of `bench corpus identity --equiv` (none otherwise).
            v.extend(super::identity_equiv::extra_step_names());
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
    /// `<design.variant>`.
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

pub(crate) fn short(s: &str) -> String {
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
pub(crate) struct EquivStep<'a> {
    /// The top module.
    pub(crate) top: &'a str,
    /// The Liberty files of the kit and of the views of the memory macros.
    pub(crate) libertys: Vec<PathBuf>,
    /// The `black_boxes` that `elaborate` took.
    pub(crate) black_boxes: Option<&'a serde_json::Value>,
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
    back_steps_with(
        &Constraints::one(sdc),
        equiv,
        mode,
        signoff,
        None,
        None,
        None,
    )
}

/// The parameters of the one `synthesize` step of the flows, and nothing else: no window. The
/// mode gives `buffering`, always written, so the flow names its tail and never relies on a default,
/// `scan` and `ports` the parameters of the scan variant (on, with the test ports of the
/// variant) and `signoff` the copies of the blocks and the DEF of the trial placement that the
/// stage `buffer` writes.
pub(crate) fn synthesize_params(
    mode: Buffering,
    signoff: bool,
    scan: bool,
    ports: Option<&super::scan::ScanPorts>,
) -> serde_json::Value {
    let mut p = if scan {
        super::scan::synth_params(ports)
    } else {
        serde_json::json!({})
    };
    match mode {
        Buffering::Full => p["buffering"] = serde_json::json!("full"),
        Buffering::Logical => p["buffering"] = serde_json::json!("logical"),
        Buffering::Off => p["buffering"] = serde_json::json!("off"),
    }
    if signoff {
        // The stage `buffer` writes the trial placement of the flat design, which needs a
        // module for each instance.
        p["copy_blocks"] = serde_json::json!(true);
        if mode == Buffering::Full {
            p["def_out"] = serde_json::json!(format!("{SIGNOFF_DIR}/design.def"));
        }
    }
    p
}

/// The knob of the target density of the trial placement that the stage `buffer` of the step
/// `synthesize` runs.
pub(crate) const TRIAL_DENSITY_KNOB: &str = "place.global.target_density";

/// The `knobs = ...` line of the step `synthesize`: the target density of its trial placement,
/// the value of the kit. It is a step knob and not a `--set`, which reaches the steps of every
/// placement of a flow too and overrides their own knobs.
pub(crate) fn synthesize_knobs(density: f64) -> Result<String> {
    let knobs = toml::Value::try_from(BTreeMap::from([(TRIAL_DENSITY_KNOB, density)]))?;
    Ok(format!("knobs = {knobs}\n"))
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
    trial_density: Option<f64>,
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
        } else if path == SYNTHESIZE {
            synthesize_params(mode, signoff, scan.is_some(), enable)
        } else if command == "io.write_verilog" {
            serde_json::json!({"out": "out/netlist.v", "hierarchy": "stored"})
        } else if command == "io.read_sdc" {
            cons.params()
        } else {
            serde_json::json!({})
        };
        text += &crate::corpus::step_text(path, command, &params)?;
        if path == SYNTHESIZE
            && let Some(d) = trial_density
        {
            text += &synthesize_knobs(d)?;
        }
        if path == super::scan::TIMING_SHIFT {
            text += DRC_KNOBS;
        }
        if command == "timing.drc" {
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
        text += &equiv_steps_text(&e)?;
    }
    Ok(text)
}

/// The `[[step]]` texts of the netlist check: the sign-off record of the netlist `out/netlist.v`
/// ([`EQUIV_RECORD_STEP`]) and the check ([`EQUIV_STEP`]).
pub(crate) fn equiv_steps_text(e: &EquivStep<'_>) -> Result<String> {
    let liberty: Vec<String> = e
        .libertys
        .iter()
        .map(|l| l.to_string_lossy().into_owned())
        .collect();
    let mut text = crate::corpus::step_text(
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
    text += &super::identity_equiv::extra_steps_text(e.top, &e.libertys, e.black_boxes)?;
    Ok(text)
}

/// Converts frontend knob pairs into `--set NAME=VALUE` arguments.
pub(crate) fn knob_sets(knobs: &[(String, craft_api::knob::KnobValue)]) -> Result<Vec<String>> {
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
    let compat = rtl_bench::knobs(
        &[
            "--compat=vcs".to_owned(),
            "--allow-use-before-declare".to_owned(),
        ],
        &[],
    )
    .expect("default slang args must translate")
    .into_iter()
    .find(|(name, _)| name == "frontend.compat")
    .expect("the package args must set frontend.compat");
    knob_sets(&[compat])
        .expect("compat knob must format")
        .pop()
        .expect("knob_sets produces two strings per knob")
}

/// The `--set` arguments of a variant: its frontend knobs and the `dont_use` list.
fn set_args_with(
    id: &str,
    frontend_knobs: &[(String, craft_api::knob::KnobValue)],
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
    if let Some(time) = equiv.and_then(|e| e.time_s) {
        out.push("--set".to_owned());
        out.push(format!("equiv.time_s={time}"));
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
    let knobs = rtl_bench::knobs(&v.slang_flags, &v.frontend_flags)?;
    set_args_with(&v.id, &knobs, dont_use, equiv, table, buffering)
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
        .ok_or_else(|| crate::pulp::proctree::no_measurement(&out, st))?;
    Ok((m, std::fs::read_to_string(&log).unwrap_or_default()))
}

/// Everything a variant needs from the sweep.
#[derive(Clone, Copy)]
struct Env<'a> {
    root: &'a Path,
    /// The rtl-bench package (`SC_RTL_BENCH`).
    pkg: &'a Path,
    exe: &'a Path,
    sc: &'a Path,
    /// The compiled libraries of the kit, in load order.
    sclibs: &'a [PathBuf],
    /// The Liberty files of the libraries, for the netlist check and `OpenSTA`.
    libertys: &'a [PathBuf],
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
}

impl Env<'_> {
    /// What [`variant_inputs`] needs of the sweep: the views of the sram generator are taken in
    /// full buffering, so that `elaborate` makes each black box an instance of its view and the
    /// stage `buffer` and its trial placement go around the memories. The other modes keep the
    /// flow of their baselines.
    fn input_env(&self) -> InputEnv<'_> {
        InputEnv {
            root: self.root,
            pkg: self.pkg,
            kit: self.o.kit,
            sc: self.sc,
            sclibs: self.sclibs,
            libertys: self.libertys,
            buffering_kit: self.buffering_kit,
            views: self.o.buffering == Buffering::Full,
        }
    }
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "the signature serde's skip_serializing_if requires"
)]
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
    if step == SYNTHESIZE && status == Status::Ok {
        stage_record::keep_outputs(work, log, &OUTPUT_STEPS);
    } else if OUTPUT_STEPS.contains(&step)
        && status == Status::Ok
        && let Ok(json) = timing::first_json(log)
    {
        let _ = std::fs::write(work.join(format!("{step}.output.json")), json);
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
    if !package_constraints(env, &v.id).is_empty() {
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
        super::identity_equiv::before_step(step, work);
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
        // A check that ends `different` stores no checkpoint, so each check of
        // `bench corpus identity --equiv` is a flow of its own that resumes from the step before it.
        if let Some((flow, pred)) = super::identity_equiv::own_flow(step, work)
            && let Some(at) = argv.iter().position(|a| a == "--input-run")
        {
            argv[at + 1] = format!("run-{pred}");
            if let Some(f) = argv.iter().position(|a| a == "flow.toml") {
                argv[f] = flow;
            }
        }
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
        let output = step_output(status, &log);
        let (first_error, code) = step_error(env, status, &got, &log);
        let row = StepRow {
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
        };
        if *step == SYNTHESIZE {
            let (rows, outs) =
                stage_record::split(&row, output.as_ref(), &work.join(format!("run-{step}")));
            steps.extend(rows);
            outputs.extend(outs);
        } else {
            steps.push(row);
            if let Some(o) = output {
                outputs.insert((*step).to_owned(), o);
            }
        }
        println!(
            "{}: {step} {} {:.1} s wall {:.1} s CPU {} MiB {}",
            v.id,
            status.as_str(),
            got.wall_s,
            got.cpu_s,
            got.max_rss_kib / 1024,
            first_error.as_deref().unwrap_or("")
        );
        super::identity_equiv::step_done(
            step,
            (got.wall_s, got.cpu_s),
            (got.max_rss_kib / 1024, got.sampled_peak_kib / 1024),
            super::identity_equiv::Outcome {
                status: status.as_str().to_owned(),
                code: code.clone(),
                first_error: first_error.clone(),
            },
        );
        // A check of `bench corpus identity --equiv` is judged from its files at the end.
        if status != Status::Ok && !super::identity_equiv::keeps_going(step) {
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
    let units = match env.buffering_kit.sdc_units(env.o.kit) {
        Ok(u) => u,
        Err(e) => {
            fail(&mut rows, "timing", Status::Error, format!("{e:#}"));
            result.steps = outcomes(&rows, &codes);
            return (rows, result);
        }
    };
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

/// Fails when a `--set` of the harness names a knob that a step of the flow text sets to another
/// value. A `--set` overrides the knob of every step, so it would silently replace what the
/// flow says for that step (a hand floorplan gives step knobs of its placements). `sets` are the
/// arguments the harness adds (`--set`, `NAME=VALUE` pairs), not those of the user, who may
/// override a step knob on purpose.
///
/// # Errors
/// The flow text is not TOML, a `--set` has no `NAME=VALUE`, or a step knob has another value.
pub(crate) fn no_set_overrides_a_step_knob(sets: &[String], flow_text: &str) -> Result<()> {
    let flow: toml::Table = toml::from_str(flow_text).context("the flow text is not TOML")?;
    let steps = flow
        .get("step")
        .and_then(toml::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    // Integer and float spell the same number for a knob.
    let number = |v: &toml::Value| {
        let int = || v.as_integer().and_then(|i| i32::try_from(i).ok());
        v.as_float().or_else(|| int().map(f64::from))
    };
    let same = |a: &toml::Value, b: &toml::Value| {
        a == b || matches!((number(a), number(b)), (Some(x), Some(y)) if x.total_cmp(&y).is_eq())
    };
    let mut it = sets.iter();
    while let Some(flag) = it.next() {
        if flag != "--set" {
            continue;
        }
        let Some(kv) = it.next() else { break };
        let (name, value) = kv
            .split_once('=')
            .with_context(|| format!("`--set {kv}` of the harness has no value"))?;
        let given: Option<toml::Value> = toml::from_str::<toml::Table>(&format!("v = {value}"))
            .ok()
            .and_then(|mut t| t.remove("v"));
        for step in steps {
            let Some(own) = step.get("knobs").and_then(|k| k.get(name)) else {
                continue;
            };
            if given.as_ref().is_some_and(|g| same(g, own)) {
                continue;
            }
            let path = step
                .get("path")
                .and_then(toml::Value::as_str)
                .unwrap_or("?");
            bail!(
                "the harness adds `--set {name}={value}`, which would override the knob {name} = {own} of the step `{path}` of the flow: a `--set` reaches every step; give the harness value as a step knob of the steps that read it"
            );
        }
    }
    Ok(())
}

/// What a sweep gives the function that makes the inputs of a variant ([`variant_inputs`]).
pub(crate) struct InputEnv<'a> {
    pub root: &'a Path,
    /// The rtl-bench package (`SC_RTL_BENCH`).
    pub pkg: &'a Path,
    pub kit: Kit,
    pub sc: &'a Path,
    /// The compiled libraries of the kit, in load order.
    pub sclibs: &'a [PathBuf],
    /// The Liberty files of those libraries.
    pub libertys: &'a [PathBuf],
    pub buffering_kit: &'a BufferingKit,
    /// Whether a variant that has views of the sram generator (`bench/corpus/macros.toml`)
    /// takes them: the place and route flow does, the synthesis flow does with full buffering.
    pub views: bool,
}

/// How a flow reads the constraint file of a kit.
pub(crate) struct SdcPolicy {
    /// The lines of `bench/corpus/sdc.toml` are appended to the package file.
    pub overlay: bool,
    /// The flow reads a copy of the file even when no rule changes its text.
    pub copy: bool,
    /// The ports of the wrapper top `cva6_noprobe` are the only ones the file may name.
    pub noprobe: bool,
}

/// The inputs of a variant: its job, constraints and libraries.
pub(crate) struct Inputs {
    pub job: crate::corpus::Job,
    pub cons: Constraints,
    pub libs: FlowLibs,
    /// The views of the sram generator of the variant, when it has some and the flow takes them.
    pub views: Option<super::macros::VariantViews>,
}

/// The constraints of a variant (`rv` is its entry of the manifest), see [`variant_inputs`].
fn constraints_of(
    c: &InputEnv,
    v: &Variant,
    rv: &rtl_bench::Variant,
    period: Option<&super::rtl_bench::Period>,
    policy: &SdcPolicy,
    place: &dyn Fn(&str) -> Result<PathBuf>,
) -> Result<Constraints> {
    let pkg = c.pkg;
    // The period the copy of a kit file takes, when it differs from the file's own.
    let sdc_ps = period.filter(|p| p.in_sdc).map(|p| p.ps);
    Ok(if let Some(file) = rv.kit_sdc(pkg) {
        // The design-rule steps build the timer, which refuses the driving cell of a kit that
        // does not have it (`TIM0205`). A kit with a reference cell reads the constraint file
        // with the driving cell and the load of that cell and the other values in the units of
        // the kit, as the timing steps do, so the baselines read the same constraints.
        let overlay = policy.overlay && super::sdc_overlay::has(&v.id, c.kit)?;
        if policy.copy || overlay || c.buffering_kit.reference.is_some() || sdc_ps.is_some() {
            let package = if policy.overlay {
                super::sdc_overlay::package_sdc(&file, &v.id, c.kit)?
            } else {
                read(&file)?
            };
            // The ports the wrapper top leaves out are not in the constraint file either.
            let package = if policy.noprobe && v.top == super::sdc_overlay::NOPROBE_TOP {
                super::sdc_overlay::without_probe_ports(&package)
            } else {
                package
            };
            let text = timing::kit_sdc(&package, &c.buffering_kit.sdc_units(c.kit)?, sdc_ps)?;
            let path = place(&text)?;
            Constraints::one(&path)
        } else {
            Constraints::one(&file)
        }
    } else if !rv.sdc.is_empty() {
        Constraints {
            files: rv.sdc_files(pkg),
            variables: rv.sdc_variables_for(c.kit.technology()),
            skips: rv
                .sdc_skips
                .iter()
                .map(|s| (s.file.clone(), s.line, s.reason.clone()))
                .collect(),
            unresolved: rv.sdc_unresolved_for(c.kit.technology()),
            timed: true,
        }
    } else if let Some(ps) = period.map(|p| p.ps) {
        // The package lists no constraint file: the clocks get the period of the run.
        // Stays code: the per-clock periods are `clock_ps` of the kit.
        let path = place(&rv.period_sdc(ps, Some(c.kit))?)?;
        Constraints {
            timed: true,
            ..Constraints::one(&path)
        }
    } else {
        bail!(
            "{} has no constraint file and no clock period for {}: the flow has no clock to read",
            v.id,
            c.kit.id()
        )
    })
}

/// The black boxes of the job (the library cells of a kit view and of an adapter) followed by
/// those of the sram views: both bind modules, so neither list replaces the other.
fn with_view_black_boxes(
    job: Option<serde_json::Value>,
    views: &serde_json::Value,
) -> serde_json::Value {
    let mut all = match job {
        Some(serde_json::Value::Array(a)) => a,
        _ => Vec::new(),
    };
    match views {
        serde_json::Value::Array(a) => all.extend(a.iter().cloned()),
        other => all.push(other.clone()),
    }
    serde_json::Value::Array(all)
}

/// The job, the constraints and the libraries of a variant, for the synthesis flow and the place
/// and route flow.
///
/// The job is the one of the package ([`super::rtl_job::rtl_bench_job`]) with the copies of the
/// sources of the overlay in place. The constraints are, by what the package has for the variant:
/// the files it lists, with their variables, skips and unresolved objects, unless the only file is
/// written for one kit (`*.asap7.sdc`): that one is read through [`timing::kit_sdc`] at the period
/// of the kit (`period_ps`, the table period for sky130, or `--period-ps`) with the lines of the
/// overlay of the corpus; a variant with no file gets one `create_clock` per clock at its period;
/// one with neither is an error. `place` writes the text of a file the flow reads as a
/// copy and gives its path.
///
/// The macros are the views of the sram generator when the variant has rows in
/// `bench/corpus/macros.toml` (written to `views_dir`), else the stub views of `bench/corpus/rtl-bench-macros.toml`.
///
/// # Errors
/// A file is missing, a rule cannot be applied, or the views cannot be made.
pub(crate) fn variant_inputs(
    c: &InputEnv,
    v: &Variant,
    period: Option<&super::rtl_bench::Period>,
    policy: &SdcPolicy,
    views_dir: &Path,
    place: &dyn Fn(&str) -> Result<PathBuf>,
) -> Result<Inputs> {
    let rv = rtl_bench::variant_of(c.root, &v.id)?;
    let data = super::macros::MacroData::builtin()?;
    let sram = data.has_views(&v.id);
    // The slang worker is started only for a variant with stub macros, whose ports it reports.
    let (mut job, macros) = super::rtl_job::rtl_bench_job(
        c.root,
        c.pkg,
        &v.id,
        true,
        &crate::corpus::Runner::new,
        c.kit,
        !sram,
    )?;
    // The top of the run: a wrapper that the place and route flow takes (`pnr_top`) is not the top
    // of the manifest.
    job.top = vec![v.top.clone()];
    let cons = constraints_of(c, v, &rv, period, policy, place)?;
    let mut libs = FlowLibs {
        sclibs: c.sclibs.to_vec(),
        libertys: c.libertys.to_vec(),
        black_boxes: None,
    };
    // The Liberty view of a stub macro sits next to its compiled library.
    libs.libertys
        .extend(macros.sclibs.iter().map(|p| p.with_extension("lib")));
    libs.sclibs.extend(macros.sclibs);
    if !macros.black_boxes.is_empty() {
        libs.black_boxes = Some(serde_json::Value::Array(macros.black_boxes));
    }
    let views = if sram && c.views {
        let views = data.views(&v.id, c.kit, c.sc, views_dir)?;
        for s in &views.summaries {
            println!("{}: {s}", v.id);
        }
        libs.sclibs.extend(views.sclibs.iter().cloned());
        libs.libertys
            .extend(views.files.values().map(|f| f.1.clone()));
        libs.black_boxes = Some(with_view_black_boxes(
            libs.black_boxes.take(),
            &views.black_boxes,
        ));
        Some(views)
    } else {
        None
    };
    Ok(Inputs {
        job,
        cons,
        libs,
        views,
    })
}

/// The variants of `all` that have a clock period for `kit` (or one of `--period-ps`), and the
/// others skipped with the reason: a flow never takes a period the corpus does not give.
pub(crate) fn with_period(
    all: Vec<Variant>,
    kit: Kit,
    over: Option<u64>,
) -> (Vec<Variant>, Vec<Skipped>) {
    let mut run = Vec::new();
    let mut skipped = Vec::new();
    for v in all {
        match v.period_ps(kit, over) {
            Ok(Some(_)) => run.push(v),
            Ok(None) => skipped.push(Skipped {
                design_id: v.id.clone(),
                reason: format!(
                    "no clock period for {} in bench/corpus/rtl-bench.toml or the package (measure with --period-ps)",
                    kit.id()
                ),
            }),
            Err(e) => skipped.push(Skipped {
                design_id: v.id.clone(),
                reason: format!("{e:#}"),
            }),
        }
    }
    (run, skipped)
}

/// The folder of the variant with its flow file, and the `--set` arguments.
///
/// `period` is the clock period of the run; the copy of a constraint file written for one kit
/// takes it when it differs from the one of the file (`Period::in_sdc`).
fn prepare(
    env: &Env,
    v: &Variant,
    period: Option<&super::rtl_bench::Period>,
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
    let sdc = work.join("buffering.sdc");
    let Inputs {
        job, cons, libs, ..
    } = variant_inputs(
        &env.input_env(),
        v,
        period,
        &SdcPolicy {
            overlay: true,
            copy: false,
            noprobe: false,
        },
        &work.join("views"),
        &|text| {
            std::fs::write(&sdc, text)?;
            Ok(sdc.clone())
        },
    )?;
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
    // What the harness adds; the `--set` of the user come after it and may override.
    let harness_sets = sets.clone();
    for x in env
        .o
        .extra_sets
        .iter()
        .filter(|x| !super::scan::is_switch(x))
    {
        sets.extend(["--set".to_owned(), x.clone()]);
    }
    let sets = last_wins(sets);
    if env.o.signoff {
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
        stage.map(|k| k.place_density),
    )?;
    let flow = flow_text_with(
        &job,
        &libs.sclibs,
        &(super::scan::note(scan, lifted) + &block_text(v)? + &back),
        libs.black_boxes.as_ref(),
    )?;
    no_set_overrides_a_step_knob(&harness_sets, &flow)?;
    std::fs::write(work.join("flow.toml"), flow)?;
    std::fs::write(work.join("sets.txt"), sets_text(&sets))?;
    Ok((work, sets, libs))
}

/// The libraries every step that reads the netlist of a variant gets: the kit and, when the flow
/// takes the views of the memory macros, one library per view.
pub(crate) struct FlowLibs {
    /// The compiled libraries, in load order.
    pub(crate) sclibs: Vec<PathBuf>,
    /// The Liberty files of the libraries.
    pub(crate) libertys: Vec<PathBuf>,
    /// The `black_boxes` of `elaborate`; none without views.
    pub(crate) black_boxes: Option<serde_json::Value>,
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
        Buffering::Full => "full",
        Buffering::Logical => "logical",
    };
    // Only the steps that the mode runs are read, so a file left in the folder is no column.
    let get = |f: &str| std::fs::read_to_string(work.join(f)).ok();
    let parts = if mode == Buffering::Full {
        let p = buffering::Parts {
            buffer: get("buffer.output.json"),
            buffer_log: get(&format!("{SYNTHESIZE}.log")),
            drc_after: get("drc_after.output.json"),
            ..buffering::Parts::default()
        };
        if p.buffer.is_none() || p.drc_after.is_none() {
            bail!("the flow kept no output of `buffer` or `drc_after`");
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

/// The verdict and the files of the netlist check of the run in `run` stay with the logs in
/// `work/equiv` ([`EQUIV_KEPT`]).
pub(crate) fn kept_equiv(run: &Path, work: &Path) -> Option<EquivRow> {
    let to = work.join("equiv");
    keep_equiv_files(&run.join("out/equiv/equiv"), &to);
    std::fs::read_to_string(to.join("verdict.json"))
        .ok()
        .and_then(|t| equiv_row(&t).ok())
}

fn read_equiv(env: &Env, work: &Path) -> Option<EquivRow> {
    env.o.equiv.as_ref()?;
    kept_equiv(work, work)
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

/// Whether the constraint file of the variant is written for one kit (`*.asap7.sdc`), so that
/// the flow reads it through `timing::kit_sdc` and times the netlist at the period of the kit.
fn kit_sdc_variant(env: &Env, v: &Variant) -> bool {
    rtl_bench::variant_of(env.root, &v.id).is_ok_and(|rv| rv.kit_sdc(env.pkg).is_some())
}

/// The constraint files of the variant that the package lists for no kit, as it lists them (and
/// that the flow reads as they are); none for a variant whose file is written for one kit or
/// that has no file.
fn package_constraints(env: &Env, id: &str) -> Vec<String> {
    match rtl_bench::variant_of(env.root, id) {
        Ok(rv) if rv.kit_sdc(env.pkg).is_none() => rv.sdc.clone(),
        _ => Vec::new(),
    }
}

/// The step after which a variant stops: `--to`.
fn stop_step(o: &Options) -> Option<String> {
    o.to.clone()
}

/// The constraint file of the variant in the package; with an overlay of the corpus
/// (`sdc.toml`) the copy of the package file with the overlay in `work`.
fn variant_sdc(env: &Env, v: &Variant, work: &Path) -> Result<PathBuf> {
    let file = rtl_bench::variant_of(env.root, &v.id)?
        .kit_sdc(env.pkg)
        .with_context(|| format!("{} has no constraint file written for one kit", v.id))?;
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
        v.cells,
        env.cpu_limit_s,
        env.cpu_limit_s * WALL_FACTOR
    );
    let load_start = load_average();
    let work = env.logs.join(&v.id);
    let period = v.period_ps(env.o.kit, env.o.period_ps);
    let prepared = match &period {
        Ok(p) => prepare(env, v, p.as_ref()),
        Err(e) => Err(anyhow::anyhow!("{e:#}")),
    };
    let period = period.ok().flatten();
    let (steps, failed, totals, timing, stage, outputs) = match prepared {
        Err(e) => {
            let (row, fail) = failed_step("setup", Status::Error, format!("{e:#}"));
            (vec![row], Some(fail), None, None, None, BTreeMap::new())
        }
        Ok((_, sets, libs)) => {
            let (mut steps, mut failed, outputs) = run_steps(env, v, &work, &sets);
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
                if totals.is_some() && failed.is_none() && kit_sdc_variant(env, v) {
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
    let constraint_files = package_constraints(env, &v.id);
    let mut outputs = outputs;
    if let Some(o) = timing.as_ref().and_then(TimingRow::correlate_output) {
        outputs.insert("timing_correlate".to_owned(), o);
    }
    let equiv = read_equiv(env, &work);
    if env.o.signoff {
        keep_signoff(env, v, &work);
    }
    super::identity_equiv::capture(&work);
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
        design_id: v.id.clone(),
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
        period_source: period.map(|p| p.source),
        constraint_files,
        cpu_limit_s: Some(env.cpu_limit_s),
    }
}

/// Runs the flow on the variants and returns the folder of its logs.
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
    if o.signoff && o.buffering != Buffering::Full {
        bail!(
            "--signoff needs --buffering full: the stage `buffer` writes the trial \
             placement to `signoff/design.def`, and the other modes have none"
        );
    }
    let pkg = crate::pulp::set::package()?;
    let rtl = rtl_bench::checked_manifest(root, &pkg)?;
    let (run, mut skipped) = select_in(&rtl.variant, &o.variants, o.max_cells, &o.max_size)?;
    // The `[[cpu_limit]]` row of each selected variant for the kit.
    let data_limits: BTreeMap<String, u64> = run
        .iter()
        .filter_map(|v| Some((v.id.clone(), v.cpu_limit_for(o.kit.technology())?)))
        .collect();
    let (variants, more) = with_period(run.into_iter().cloned().collect(), o.kit, o.period_ps);
    skipped.extend(more);
    let (variants, more) = super::select::without_listed_files_options(
        variants,
        &pkg,
        &super::select::ListedFiles {
            period_ps: o.period_ps.is_some(),
            scan: super::scan::on(&o.extra_sets),
            ..super::select::ListedFiles::default()
        },
    );
    skipped.extend(more);
    super::select::refuse_named(&o.variants, &skipped)?;
    for s in &skipped {
        println!("skip {}: {}", s.design_id, s.reason);
    }
    let plain_sc = crate::sc_tools::sc_binary(root)?;
    let kit = super::kit::prepare(root, o.kit, &plain_sc)?;
    let sc = o.profile.as_ref().map_or(plain_sc, |p| p.sc.clone());
    let areas = liberty_files_cells(&kit.libertys)?;
    let dont_use = kit.synth_dont_use.clone();
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let sweep_id = format!("{}-{}", utc_stamp(secs), o.target());
    let logs = root.join(crate::pulp::set::LOGS_DIR).join(&sweep_id);
    std::fs::create_dir_all(&logs)?;
    let opensta = opensta_binary()?;
    let exe = std::env::current_exe().context("the xtask binary")?;
    let machine = machine();
    let mem_cap_mib = resolve_mem_cap(machine.mem_total_mib, 1, None)?;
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
        pkg: &pkg,
        exe: &exe,
        sc: &sc,
        sclibs: &kit.sclibs,
        libertys: &kit.libertys,
        logs: &logs,
        dont_use: &dont_use,
        buffering_kit: &kit.buffering,
        areas: &areas,
        o,
        opensta: opensta.as_deref(),
    };
    let rows: Vec<Row> = variants.iter().map(|v| run_variant(&env, v)).collect();
    for r in &rows {
        println!(
            "{}: {}{}",
            r.design_id,
            r.status.as_str(),
            r.failed_step
                .as_ref()
                .map_or(String::new(), |s| format!(" at {s}"))
        );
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
        let logs = tmp.path().join("logs");
        let o = Options {
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: flag,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::SKY130,
            buffering: Buffering::Off,
            threads: 8,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
        };
        let areas = BTreeMap::new();
        let data = BTreeMap::from([("big.v".to_owned(), 6000)]);
        let pkg = tmp.path().join("pkg");
        let env = Env {
            cpu_limit_s: 1,
            data_limits: &data,
            pkg: &pkg,
            root: tmp.path(),
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[],
            libertys: &[],
            logs: &logs,
            dont_use: &[],
            buffering_kit: &BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: Some(crate::pulp::kit_wire::WireRc::default()),
                tap: None,
                reference: None,
                tie_cells: std::collections::BTreeMap::new(),
                place_density: 0.6,
            },
            areas: &areas,
            o: &o,
            mem_cap_mib: 1024,
            opensta: None,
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
    use crate::sc_tools::flow_text;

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
            design_id: id.to_owned(),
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
            log_dir: "out/corpus/x/a.x".into(),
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
    fn the_thread_count_reaches_the_runs_and_the_host_default_is_physical() {
        assert_eq!(thread_set(6), ["--set", "run.threads=6"]);
        let physical = super::super::host::physical_cores();
        let logical = super::super::host::machine().cores;
        assert!(
            physical >= 1 && u64::from(physical) <= logical,
            "{physical} of {logical}"
        );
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

    /// The variant `id` of the manifest under `root` in the shape of the sweep.
    fn shaped(root: &Path, id: &str) -> Variant {
        rtl_bench::variant_of(root, id).unwrap()
    }

    fn broken_variant(id: &str) -> Variant {
        Variant {
            id: id.into(),
            top: "t".into(),
            cells: 20_000,
            period_ps: [("sky130".to_string(), 8000)].into(),
            period_source: Some("v0: test".into()),
            ..Variant::default()
        }
    }

    #[test]
    #[allow(
        clippy::too_many_lines,
        reason = "one fixture with three broken variants"
    )]
    fn a_harness_error_is_a_failed_row_and_the_other_rows_survive() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = crate::pulp::testpkg::write(tmp.path());
        // x.nomanifest: not in the manifest. ibex.minimal: everything, but the tools do not
        // exist.
        let logs = tmp.path().join("logs");
        let o = Options {
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::SKY130,
            buffering: Buffering::Off,
            threads: 8,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
        };
        let areas = BTreeMap::new();
        let env = Env {
            cpu_limit_s: 10,
            data_limits: &NO_LIMITS,
            pkg: &pkg,
            root: tmp.path(),
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[PathBuf::from("/nonexistent/lib.sclib")],
            libertys: &[PathBuf::from("/nonexistent/lib.lib")],
            logs: &logs,
            dont_use: &[],
            buffering_kit: &BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: Some(crate::pulp::kit_wire::WireRc::default()),
                tap: None,
                reference: None,
                tie_cells: std::collections::BTreeMap::new(),
                place_density: 0.6,
            },
            areas: &areas,
            o: &o,
            mem_cap_mib: 1024,
            opensta: None,
        };
        let vs = [
            broken_variant("x.nomanifest"),
            shaped(tmp.path(), "ibex.minimal"),
        ];
        let rows: Vec<Row> = vs.iter().map(|v| run_variant(&env, v)).collect();
        assert_eq!(rows.len(), 2);
        let got: Vec<(&str, Option<&str>)> = rows
            .iter()
            .map(|r| (r.design_id.as_str(), r.failed_step.as_deref()))
            .collect();
        assert_eq!(
            got,
            [
                ("x.nomanifest", Some("setup")),
                ("ibex.minimal", Some("load")),
            ]
        );
        assert!(rows.iter().all(|r| r.status == Status::Error));
        assert!(
            rows[0]
                .first_error
                .as_deref()
                .unwrap()
                .contains("x.nomanifest is not in bench/corpus/rtl-bench.toml"),
            "{:?}",
            rows[0].first_error
        );
        assert!(
            rows[1].first_error.as_deref().unwrap().contains("measure"),
            "{:?}",
            rows[1].first_error
        );
        assert_eq!(rows[1].steps.len(), 1);
    }

    #[test]
    fn a_sky130_variant_without_a_period_is_a_failed_setup_with_the_reason() {
        let tmp = tempfile::tempdir().unwrap();
        let pkg = crate::pulp::testpkg::write(tmp.path());
        let mk = |period_ps| Options {
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::SKY130,
            buffering: Buffering::Off,
            threads: 1,
            extra_sets: Vec::new(),
            period_ps,
            signoff: false,
        };
        let (o, o2) = (mk(None), mk(Some(9000)));
        let areas = BTreeMap::new();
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
        let mke = |o| Env {
            cpu_limit_s: 10,
            data_limits: &NO_LIMITS,
            pkg: &pkg,
            root: tmp.path(),
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[],
            libertys: &[],
            logs: &logs,
            dont_use: &[],
            buffering_kit: &kit,
            areas: &areas,
            o,
            mem_cap_mib: 1024,
            opensta: None,
        };
        let v = shaped(tmp.path(), "caliptra.core");
        assert_eq!(v.period_of(Kit::SKY130), None);
        let row = run_variant(&mke(&o), &v);
        assert_eq!(row.status, Status::Error);
        assert_eq!(row.failed_step.as_deref(), Some("setup"));
        let e = row.first_error.unwrap();
        assert!(
            e.contains("caliptra.core has no period_ps for kit sky130"),
            "{e}"
        );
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
        let pkg = crate::pulp::testpkg::write(tmp.path());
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
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(1000),
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::ASAP7,
            buffering: Buffering::Off,
            threads: 8,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
        };
        let areas = BTreeMap::new();
        let env = Env {
            cpu_limit_s: 1000,
            data_limits: &NO_LIMITS,
            pkg: &pkg,
            root: tmp.path(),
            exe: &exe,
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[PathBuf::from("/nonexistent/lib.sclib")],
            libertys: &[PathBuf::from("/nonexistent/lib.lib")],
            logs: &logs,
            dont_use: &[],
            buffering_kit: &BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: Some(crate::pulp::kit_wire::WireRc::default()),
                tap: None,
                reference: None,
                tie_cells: std::collections::BTreeMap::new(),
                place_density: 0.6,
            },
            areas: &areas,
            o: &o,
            mem_cap_mib: 1024,
            opensta: None,
        };
        let mut v = shaped(tmp.path(), "ibex.minimal");
        // No period, so no run at the design period.
        v.period_ps.remove("asap7");
        let r = run_variant(&env, &v);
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
    fn signoff_is_refused_with_the_logical_buffering() {
        // The stage `buffer` writes `signoff/design.def`; the logical mode has no such step.
        let tmp = tempfile::tempdir().unwrap();
        let o = Options {
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(1),
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::SKY130,
            buffering: Buffering::Logical,
            threads: 1,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: true,
        };
        let text = format!("{:#}", run(tmp.path(), &o).unwrap_err());
        assert!(text.contains("--signoff needs --buffering full"), "{text}");
        assert!(text.contains("design.def"), "{text}");
    }

    #[test]
    fn an_rtl_bench_variant_is_a_variant_with_its_row_of_the_periods_file() {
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
        let p = v.clone();
        assert_eq!(
            (p.id.as_str(), p.top.as_str()),
            ("opentitan.earlgrey", "chip_earlgrey_asic")
        );
        assert_eq!(
            (p.cells, p.period_of(Kit::SKY130)),
            (1_160_000, Some(10_000))
        );
        assert!(p.pnr);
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
        let text = back_steps_with(&cons, None, Buffering::Off, false, None, None, None).unwrap();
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
    fn a_thread_knob_in_set_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let o = Options {
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::SKY130,
            buffering: Buffering::Full,
            threads: 8,
            extra_sets: vec!["run.threads=2".into()],
            period_ps: None,
            signoff: false,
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

    /// A `--set` of the harness that a step knob of the flow contradicts fails; the same value,
    /// another knob and another step are fine.
    #[test]
    fn a_harness_set_may_not_override_a_step_knob_of_the_flow() {
        let flow = "[[step]]\npath = \"a\"\ncommand = \"x\"\nparams = {}\nknobs = { \"place.global.target_density\" = 0.35, \"m.list\" = [\"q\"] }\n\n[[step]]\npath = \"b\"\ncommand = \"y\"\nparams = {}\n";
        let set = |kv: &str| vec!["--set".to_owned(), kv.to_owned()];
        let e = no_set_overrides_a_step_knob(&set("place.global.target_density=0.6"), flow)
            .unwrap_err()
            .to_string();
        for part in [
            "--set place.global.target_density=0.6",
            "place.global.target_density = 0.35",
            "the step `a`",
        ] {
            assert!(e.contains(part), "{part}: {e}");
        }
        // The same value, as an integer or a list, is no override.
        no_set_overrides_a_step_knob(&set("place.global.target_density=0.35"), flow).unwrap();
        no_set_overrides_a_step_knob(&set("m.list=[\"q\"]"), flow).unwrap();
        assert!(no_set_overrides_a_step_knob(&set("m.list=[\"r\"]"), flow).is_err());
        no_set_overrides_a_step_knob(&set("other.knob=1"), flow).unwrap();
        assert!(no_set_overrides_a_step_knob(&set("noequals"), flow).is_err());
    }

    /// The trial placement of the synthesis reads the kit density as a knob of the step
    /// `synthesize`, and the flow has no other step with it.
    #[test]
    fn the_kit_density_is_a_knob_of_the_synthesize_step() {
        let cons = Constraints::one(Path::new("/c.sdc"));
        let text =
            back_steps_with(&cons, None, Buffering::Full, false, None, None, Some(0.6)).unwrap();
        let flow: toml::Table = toml::from_str(&text).unwrap();
        let with: Vec<(&str, f64)> = flow["step"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| {
                let d = s.get("knobs")?.get(TRIAL_DENSITY_KNOB)?.as_float()?;
                Some((s["path"].as_str().unwrap(), d))
            })
            .collect();
        assert_eq!(with, [(SYNTHESIZE, 0.6)], "{text}");
        let none = back_steps_with(&cons, None, Buffering::Full, false, None, None, None).unwrap();
        assert!(!none.contains(TRIAL_DENSITY_KNOB), "{none}");
    }

    /// The flow drives the tool as a user does: one plain `synthesize` step, no window and no
    /// stage list, and its `buffering` written out for the mode. A flow that lists the stages, or
    /// leaves the tail out, runs another pipeline and gives a result that nothing reports.
    #[test]
    fn the_flow_has_one_plain_synthesize_step_with_its_buffering() {
        for (mode, want) in [
            (Buffering::Off, "off"),
            (Buffering::Full, "full"),
            (Buffering::Logical, "logical"),
        ] {
            let text = back_steps(Path::new("/c.sdc"), None, mode, false).unwrap();
            let parsed: toml::Value = toml::from_str(&text).unwrap();
            let synth: Vec<&toml::Value> = parsed["step"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|s| s["command"].as_str() == Some("synthesize"))
                .collect();
            assert_eq!(synth.len(), 1, "{mode:?}: {text}");
            let params = synth[0]["params"].as_table().unwrap();
            assert_eq!(synth[0]["path"].as_str(), Some(SYNTHESIZE), "{mode:?}");
            assert_eq!(
                params.get("buffering").and_then(toml::Value::as_str),
                Some(want),
                "{mode:?}: the step names its buffering: {text}"
            );
            for window in ["from", "to"] {
                assert!(!params.contains_key(window), "{mode:?}: `{window}`: {text}");
            }
            // The timer knobs are the defaults of the command, on no step but the rule counts.
            assert!(synth[0].get("knobs").is_none(), "{mode:?}: {text}");
            // No stage of the pipeline is a step of its own.
            for stage in super::stage_record::STAGES {
                assert!(
                    !text.contains(&format!("path = \"{}\"", stage.row)),
                    "{mode:?}: {}",
                    stage.row
                );
            }
        }
    }

    #[test]
    fn the_buffering_modes_run_their_steps() {
        assert_eq!(steps_of(Buffering::Full), STEPS);
        // Off is the flow without buffering.
        assert_eq!(steps_of(Buffering::Off), LEGACY_STEPS);
        let at = |v: &[&str], k: &str| v.iter().position(|s| *s == k).unwrap();
        let f = steps_of(Buffering::Full);
        assert_eq!(
            &f[at(&f, "constraints")..=at(&f, "check")],
            ["constraints", SYNTHESIZE, "drc_after", "check"]
        );
        // The logical mode has the one step and no count of the rules around it.
        let l = steps_of(Buffering::Logical);
        assert_eq!(
            &l[at(&l, "constraints")..=at(&l, "check")],
            ["constraints", SYNTHESIZE, "check"]
        );
    }

    #[test]
    fn the_signoff_copies_and_the_trial_placement_are_parameters_of_the_one_step() {
        assert!(!OUTPUT_STEPS.contains(&"uniquify"));
        let p = |m, signoff| synthesize_params(m, signoff, false, None);
        assert_eq!(
            p(Buffering::Logical, false),
            serde_json::json!({"buffering": "logical"})
        );
        assert_eq!(
            p(Buffering::Full, false),
            serde_json::json!({"buffering": "full"})
        );
        // The signoff run writes the trial placement of the flat design: the stage `uniquify`
        // copies the blocks, the stage `buffer` writes the DEF.
        assert_eq!(
            p(Buffering::Full, true),
            serde_json::json!({
                "buffering": "full",
                "copy_blocks": true,
                "def_out": "signoff/design.def",
            })
        );
        // The scan variant adds its parameters to the same step.
        let on = synthesize_params(Buffering::Off, false, true, None);
        assert_eq!(on, serde_json::json!({"scan": true, "buffering": "off"}));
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
        assert!(full.contains("buffering = \"full\""), "{full}");
        assert!(full.contains("command = \"timing.drc\""), "{full}");
        assert!(!full.contains("from = "), "{full}");
        assert_eq!(full.matches("command = \"timing.drc\"").count(), 1);
        // The design-rule step reads the Liberty tables, and only it.
        assert_eq!(full.matches(DRC_KNOBS.trim()).count(), 1);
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
                "command = \"synthesize\"\nparams = { buffering = \"full\", copy_blocks = true, def_out = \"signoff/design.def\" }"
            ),
            "{signoff}"
        );
        assert!(text(Buffering::Off).contains("buffering = \"off\""));
        // The steps that the row reads print their output.
        assert_eq!(OUTPUT_STEPS[..2], ["datapath", "remap"]);
        assert_eq!(OUTPUT_STEPS[2..5], ["trees_logical", "buffer", "drc_after"]);
        let kit = BufferingKit {
            buffers: vec!["b1".into(), "b2".into()],
            site: "s".into(),
            io_layers: crate::pulp::kit::IoLayers {
                horizontal: vec!["h".into()],
                vertical: vec!["v".into()],
            },
            wire: Some(crate::pulp::kit_wire::WireRc::default()),
            tap: None,
            reference: None,
            tie_cells: std::collections::BTreeMap::new(),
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
        ] {
            assert!(sets.contains(&k.to_owned()), "{k}: {sets:?}");
        }
        // The density is a knob of the step `synthesize`, never a `--set`.
        assert!(
            !sets.iter().any(|s| s.contains("target_density")),
            "{sets:?}"
        );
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
        assert!(!sets.iter().any(|s| s.contains("equiv.time_s")), "{sets:?}");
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
        std::fs::write(dir.join("drc_after.output.json"), drc(0)).unwrap();
        std::fs::write(dir.join("synthesize.log"), "warning OPT0024: x\n").unwrap();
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
        assert!(full.drc_before.no_wire.is_none());
        assert_eq!(full.drc_after.no_wire.unwrap().transition, 0);
        assert_eq!(full.buffer_area_percent, Some(2.0));
        assert_eq!(full.codes["OPT0024"], 1);
        assert_eq!(
            (full.netlist_bytes, full.netlist_modules),
            (Some(10), Some(2))
        );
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
        // The full mode has every step.
        let full: Vec<&str> = STEPS.to_vec();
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
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: None,
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::SKY130,
            buffering: Buffering::Full,
            threads: 1,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
        };
        assert!(!o.steps().contains(&EQUIV_RECORD_STEP));
        o.equiv = Some(EquivRun {
            time_s: None,
            table: BTreeMap::new(),
        });
        let steps = o.steps();
        let n = steps.len();
        assert_eq!(steps[n - 3..], ["verilog", EQUIV_RECORD_STEP, EQUIV_STEP]);
    }

    #[test]
    fn the_equiv_folder_keeps_every_file_even_of_a_stopped_check() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("from"), dir.path().join("to"));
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
    }

    /// The folder `equiv/` of a variant keeps what the check wrote, whether it ended with a verdict
    /// or failed, and the row reads the verdict.
    #[test]
    fn the_equiv_folder_and_verdict_are_kept_from_the_run_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let write = |run: &Path, files: &[(&str, &str)]| {
            let d = run.join("out/equiv/equiv");
            std::fs::create_dir_all(&d).unwrap();
            for (f, text) in files {
                std::fs::write(d.join(f), text).unwrap();
            }
        };
        let (ok_run, ok_work) = (tmp.path().join("ok-run"), tmp.path().join("ok-work"));
        write(
            &ok_run,
            &[
                (
                    "verdict.json",
                    r#"{"status":"equivalent","counts":{"outputs":3,"proved":3,"different":0,
                       "vacuous":0,"undecided":0,"refusals":0,"internal_errors":0}}"#,
                ),
                ("stats.json", "{}"),
                ("report.txt", "proved"),
            ],
        );
        let row = kept_equiv(&ok_run, &ok_work).unwrap();
        assert_eq!(
            (row.status.as_str(), row.outputs, row.proved),
            ("equivalent", 3, 3)
        );
        assert_eq!(
            std::fs::read_to_string(ok_work.join("equiv/report.txt")).unwrap(),
            "proved"
        );
        // A check that failed has no verdict: no row, and the files it wrote stay.
        let (bad_run, bad_work) = (tmp.path().join("bad-run"), tmp.path().join("bad-work"));
        write(&bad_run, &[("report.txt", "stopped on the budget")]);
        assert_eq!(kept_equiv(&bad_run, &bad_work), None);
        assert_eq!(
            std::fs::read_to_string(bad_work.join("equiv/report.txt")).unwrap(),
            "stopped on the budget"
        );
        assert!(!bad_work.join("equiv/verdict.json").exists());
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
            table: equiv_table(TABLE).unwrap(),
        };
        let sets = set_args(&broken_variant("a.b"), &[], Some(&run), &run.table, None).unwrap();
        for want in [
            "equiv.clock=[\"clk_i\",\"posedge\"]",
            "equiv.resets={ \"rst_ni\" = \"low\" }",
            "equiv.time_s=60",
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
        let pkg = crate::pulp::testpkg::write(tmp.path());
        let v = shaped(tmp.path(), "ibex.minimal");
        let work = tmp.path().join("w");
        std::fs::create_dir_all(work.join("out")).unwrap();
        let o = Options {
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::SKY130,
            buffering: Buffering::Off,
            threads: 8,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
        };
        let areas = BTreeMap::new();
        let env = Env {
            cpu_limit_s: 10,
            data_limits: &NO_LIMITS,
            pkg: &pkg,
            root: tmp.path(),
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[PathBuf::from("/nonexistent/lib.sclib")],
            libertys: &[PathBuf::from("/nonexistent/lib.lib")],
            logs: tmp.path(),
            dont_use: &[],
            buffering_kit: &BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: Some(crate::pulp::kit_wire::WireRc::default()),
                tap: None,
                reference: None,
                tie_cells: std::collections::BTreeMap::new(),
                place_density: 0.6,
            },
            areas: &areas,
            o: &o,
            mem_cap_mib: 1024,
            opensta: None,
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
        let (rows, t) = run_timing(&env, &v, &libs, &work, (0.0, 0.0), None);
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
        let (rows, _) = run_timing(&env, &v, &libs, &work, (0.0, 0.0), Some(8000));
        let design = std::fs::read_to_string(work.join("timing-design.sdc")).unwrap();
        assert!(design.contains("set clk_period 8\n"), "{design}");
        assert_flows_read_the_view(&work);
        assert!(rows.iter().any(|r| r.step == "timing_correlate_design"));
    }

    /// Runs `f` on `serial_link.default` of the checked-in manifest (its constraint file has no
    /// clock `clk_slow`) and the environment of a flow on `kit`, in `tmp`.
    fn with_serial_link<R>(
        tmp: &tempfile::TempDir,
        kit: Kit,
        f: impl FnOnce(&Env, &Variant, &Path) -> R,
    ) -> R {
        with_serial_link_in(tmp, kit, Buffering::Off, f)
    }

    /// [`with_serial_link`] with the buffering mode of the sweep `buffering`.
    fn with_serial_link_in<R>(
        tmp: &tempfile::TempDir,
        kit: Kit,
        buffering: Buffering,
        f: impl FnOnce(&Env, &Variant, &Path) -> R,
    ) -> R {
        let pkg = crate::pulp::testpkg::write(tmp.path());
        let tmp = tmp.path();
        let work = tmp.join("w");
        std::fs::create_dir_all(work.join("out")).unwrap();
        let o = Options {
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            to: None,
            profile: None,
            equiv: None,
            kit,
            buffering,
            threads: 8,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
        };
        let areas = BTreeMap::new();
        let env = Env {
            cpu_limit_s: 10,
            data_limits: &NO_LIMITS,
            pkg: &pkg,
            root: tmp,
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[PathBuf::from("/nonexistent/lib.sclib")],
            libertys: &[PathBuf::from("/nonexistent/lib.lib")],
            logs: tmp,
            dont_use: &[],
            buffering_kit: &BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: Some(crate::pulp::kit_wire::WireRc::default()),
                tap: None,
                reference: None,
                tie_cells: std::collections::BTreeMap::new(),
                place_density: 0.6,
            },
            areas: &areas,
            o: &o,
            mem_cap_mib: 1024,
            opensta: None,
        };
        f(&env, &shaped(tmp, "serial_link.default"), &work)
    }

    #[test]
    fn buffering_full_takes_the_views_of_a_variant_with_memories() {
        // The variants with views of the sram generator, and the ones with stub macros.
        let data = crate::pulp::macros::MacroData::builtin().unwrap();
        assert!(data.has_views("cva6.default"));
        assert!(data.has_views("snitch_cluster.minimal"));
        assert!(!data.has_views("cvfpu.full"));
        // The sweep takes the views in full buffering only; the other modes keep the flow of
        // their baselines.
        for (buffering, takes) in [
            (Buffering::Full, true),
            (Buffering::Off, false),
            (Buffering::Logical, false),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let got = with_serial_link_in(&tmp, Kit::SKY130, buffering, |env, _, _| {
                env.input_env().views
            });
            assert_eq!(got, takes, "{buffering:?}");
        }
    }

    fn assert_clk_slow(text: &str, kit: Kit) {
        if kit == Kit::ASAP7 {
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
        for kit in [Kit::SKY130, Kit::ASAP7] {
            let tmp = tempfile::tempdir().unwrap();
            let text = with_serial_link(&tmp, kit, |env, v, work| {
                let sdc = work.join("buffering.sdc");
                let inputs = variant_inputs(
                    &env.input_env(),
                    v,
                    None,
                    &SdcPolicy {
                        overlay: true,
                        copy: false,
                        noprobe: false,
                    },
                    &work.join("views"),
                    &|text| {
                        std::fs::write(&sdc, text)?;
                        Ok(sdc.clone())
                    },
                )
                .unwrap();
                std::fs::read_to_string(&inputs.cons.files[0]).unwrap()
            });
            assert_clk_slow(&text, kit);
        }
    }

    #[test]
    fn the_timing_steps_read_the_overlay_of_their_kit() {
        for kit in [Kit::SKY130, Kit::ASAP7] {
            let tmp = tempfile::tempdir().unwrap();
            let (text, design) = with_serial_link(&tmp, kit, |env, v, work| {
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
    fn the_job_has_the_top_of_the_variant_it_is_given() {
        let tmp = tempfile::tempdir().unwrap();
        let tops = with_serial_link(&tmp, Kit::SKY130, |env, v, work| {
            let mut v = v.clone();
            "wrapper_top".clone_into(&mut v.top);
            let sdc = work.join("buffering.sdc");
            variant_inputs(
                &env.input_env(),
                &v,
                None,
                &SdcPolicy {
                    overlay: true,
                    copy: false,
                    noprobe: false,
                },
                &work.join("views"),
                &|text| {
                    std::fs::write(&sdc, text)?;
                    Ok(sdc.clone())
                },
            )
            .unwrap()
            .job
            .top
        });
        assert_eq!(tops, ["wrapper_top"]);
    }

    #[test]
    fn a_failed_overlay_is_a_failed_timing_step() {
        let tmp = tempfile::tempdir().unwrap();
        let (rows, t) = with_serial_link(&tmp, Kit::SKY130, |env, _, work| {
            // A variant that is not in the manifest has no constraint file: the read fails like
            // any other.
            let libs = FlowLibs {
                sclibs: vec![],
                libertys: vec![],
                black_boxes: None,
            };
            run_timing(
                env,
                &broken_variant("x.nomanifest"),
                &libs,
                work,
                (0.0, 0.0),
                None,
            )
        });
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].step, "timing");
        assert_eq!(rows[0].status, Status::Error);
        assert_eq!(t.first_failure().unwrap().0, "timing");
    }

    /// A recorded sweep is written by a machine (the nightly), so a failure it records without an
    /// issue is no error of the repository: the summary of its pull request names it as new. What
    /// is checked is the issue table of each file: every entry names a failure class of that
    /// sweep (no entry is left over) and an issue number above 0.
    #[test]
    fn the_issue_table_of_every_recorded_pnr_sweep_is_sound() {
        let base = crate::xtask_dir().join("../bench/results/corpus");
        let mut n = 0;
        for kit in [Kit::SKY130, Kit::ASAP7] {
            let dir = base.join(crate::pulp::pnr::target(kit));
            let loader = crate::result_store::Loader::new(&crate::workspace_root());
            for run in crate::result_store::list(&dir).unwrap() {
                let s = crate::pulp::pnr::Sweep::parse(&loader.text(&run).unwrap()).unwrap();
                let classes = s.failure_classes();
                for (class, issue) in &s.issues {
                    assert!(
                        classes.contains(class),
                        "{} has an issue for {class}, which no row of it failed with",
                        run.path.display()
                    );
                    assert!(*issue > 0, "{}: issue 0 for {class}", run.path.display());
                    n += 1;
                }
            }
        }
        assert!(n > 0, "no recorded issue was checked");
    }

    #[test]
    fn the_remap_stage_follows_uniquify_and_precedes_ties_in_the_stage_record() {
        let rows: Vec<&str> = super::stage_record::STAGES.iter().map(|s| s.row).collect();
        let at = |k: &str| rows.iter().position(|p| *p == k).unwrap();
        // The stage `scan` is between them, in the runs that have it.
        assert_eq!(at("remap"), at("uniquify") + 2);
        assert_eq!(at("ties"), at("remap") + 1);
        // The remap is a stage of the one step, not a step: the flow without buffering runs the
        // step with `buffering = off`, which the stage leaves out.
        assert!(!steps_of(Buffering::Full).contains(&"remap"));
        assert!(steps_of(Buffering::Full).contains(&SYNTHESIZE));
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
    fn the_logical_mode_is_the_one_step_with_logical_buffering_and_no_trial_placement() {
        let v = steps_of(Buffering::Logical);
        let at = |k: &str| v.iter().position(|s| *s == k).unwrap();
        assert_eq!(at("check"), at(SYNTHESIZE) + 1, "{v:?}");
        // The design-rule step of the full mode is not in it.
        assert!(!v.contains(&"drc_after"), "{v:?}");
        let steps = back_steps_of(Buffering::Logical);
        assert!(steps.contains(&(SYNTHESIZE, "synthesize")), "{steps:?}");
        // The timer knobs of the stage `logical_trees` are the defaults of the command, which
        // are the knobs that the step `trees_logical` had: `correlate` is the default of
        // `timing.delay_calc` and `auto` of `timing.wire` is `none` before any cell is placed.
        let text = back_steps(Path::new("/c.sdc"), None, Buffering::Logical, false).unwrap();
        assert!(text.contains("buffering = \"logical\""), "{text}");
        assert!(!text.contains("knobs"), "{text}");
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
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(1),
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::SKY130,
            buffering: Buffering::Full,
            threads: 1,
            extra_sets: vec!["corpus.scan=true".to_owned()],
            period_ps: None,
            signoff: false,
        };
        let steps = o.steps();
        let at = |n: &str| steps.iter().position(|s| *s == n).unwrap();
        assert_eq!(at("dft_check_after"), at(SYNTHESIZE) + 1);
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
            None,
        )
        .unwrap();
        for c in ["dft.check", "synthesize", "io.write_stil", "dft.report"] {
            assert!(on.contains(&format!("command = \"{c}\"")), "{c}");
        }
        assert!(on.contains("files = [\"/w/shift.sdc\"]"), "{on}");
        assert!(on.contains("scan_enable = \"test_en_i\""), "{on}");
        let off = back_steps_with(&cons, None, Buffering::Full, false, None, None, None).unwrap();
        assert!(!off.contains("dft."), "{off}");
        assert!(!off.contains("shift"), "{off}");
        // Without the knob the step list is the one of the flow.
        o.extra_sets.clear();
        assert_eq!(o.steps(), steps_of(o.buffering));
    }

    #[test]
    fn the_black_boxes_of_the_sram_views_come_after_those_of_the_job_and_do_not_replace_them() {
        let job = serde_json::json!([{"module": "sky130_fd_sc_hd__sdlclkp_1", "cell": "sky130_fd_sc_hd__sdlclkp_1"}]);
        let views =
            serde_json::json!([{"module": "tc_sram_blackbox", "cell": "c910_sram_1024x64"}]);
        let all = with_view_black_boxes(Some(job), &views);
        let modules: Vec<&str> = all
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["module"].as_str().unwrap())
            .collect();
        assert_eq!(modules, ["sky130_fd_sc_hd__sdlclkp_1", "tc_sram_blackbox"]);
        // No black box of the job: the views alone.
        assert_eq!(with_view_black_boxes(None, &views), views);
    }

    #[test]
    fn rtl_bench_prepare_keeps_default_compat_and_takes_its_slang_knobs() {
        for var in ["SC_RTL_BENCH", "SC_WORKERS", "SC_ORFS"] {
            if std::env::var_os(var).is_none() {
                eprintln!("skipped: {var} is not set (nix develop .#synth)");
                return;
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let manifest_src = crate::xtask_dir().join("../bench/corpus/rtl-bench.toml");
        let manifest_dst = root.join("bench/corpus/rtl-bench.toml");
        std::fs::create_dir_all(manifest_dst.parent().unwrap()).unwrap();
        std::fs::copy(&manifest_src, &manifest_dst).unwrap();
        // The adapters of the variant (its clock cells) are read from the corpus folder of the
        // root.
        let adapters = root.join("bench/corpus/adapters/sky130");
        std::fs::create_dir_all(&adapters).unwrap();
        let from = crate::xtask_dir().join("../bench/corpus/adapters/sky130");
        for f in std::fs::read_dir(from).unwrap() {
            let f = f.unwrap().path();
            std::fs::copy(&f, adapters.join(f.file_name().unwrap())).unwrap();
        }
        let m =
            rtl_bench::Manifest::parse(&std::fs::read_to_string(&manifest_dst).unwrap()).unwrap();
        let rv = m.variant.iter().find(|v| v.id == "occamy.q2c2").unwrap();
        let v = rv.clone();
        let logs = root.join("logs");
        let o = Options {
            variants: vec![v.id.clone()],
            max_cells: 0,
            max_size: String::new(),
            cpu_limit_s: Some(10),
            to: None,
            profile: None,
            equiv: None,
            kit: Kit::SKY130,
            buffering: Buffering::Off,
            threads: 8,
            extra_sets: Vec::new(),
            period_ps: None,
            signoff: false,
        };
        let areas = BTreeMap::new();
        let pkg = PathBuf::from(std::env::var_os("SC_RTL_BENCH").unwrap());
        let env = Env {
            cpu_limit_s: 10,
            data_limits: &NO_LIMITS,
            pkg: &pkg,
            root,
            exe: Path::new("/nonexistent/xtask"),
            sc: Path::new("/nonexistent/siliconcraft"),
            sclibs: &[PathBuf::from("/nonexistent/lib.sclib")],
            libertys: &[PathBuf::from("/nonexistent/lib.lib")],
            logs: &logs,
            dont_use: &[],
            buffering_kit: &BufferingKit {
                buffers: vec![],
                site: String::new(),
                io_layers: crate::pulp::kit::IoLayers::default(),
                wire: Some(crate::pulp::kit_wire::WireRc::default()),
                tap: None,
                reference: None,
                tie_cells: std::collections::BTreeMap::new(),
                place_density: 0.6,
            },
            areas: &areas,
            o: &o,
            mem_cap_mib: 1024,
            opensta: None,
        };
        // The variant has no constraint file: a period gives it one clock.
        let period = rtl_bench::Period {
            ps: 10_000,
            source: "test".to_owned(),
            in_sdc: true,
        };
        let (_, sets, _) = prepare(&env, &v, Some(&period)).unwrap();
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
        let knobs = occamy.knobs().unwrap();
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
        // Empty frontend knobs (e.g. rtl-bench without flags) add no slang knobs.
        let empty_sets = set_args_with("adder", &[], &[], None, &BTreeMap::new(), None).unwrap();
        assert!(
            empty_sets.iter().all(|s| !s.starts_with("frontend.")),
            "empty knobs must not add frontend.*: {empty_sets:?}"
        );
        // VHDL knobs pass through verbatim.
        let vhdl_knobs = [(
            "frontend.vhdl_std".to_owned(),
            craft_api::knob::KnobValue::Str("vhdl-2008".to_owned()),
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
        let pulp_sets = with_serial_link(&tmp, Kit::SKY130, |env, v, _| {
            prepare(env, v, None).unwrap().1
        });
        let compat_set = pulp_compat_set();
        assert!(
            pulp_sets.contains(&compat_set),
            "PULP must keep its compatibility mode: {pulp_sets:?}"
        );
    }
}
