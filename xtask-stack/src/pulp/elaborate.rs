//! `bench corpus elaborate`: one elaboration target over the PULP variants.
//!
//! Each variant runs in its own process, so a crash, a hang or a memory peak stays with that
//! variant. The harness reads `/proc` every 100 ms: the resident sets of the process and all
//! its descendants (the slang worker runs in its own process group) are summed, and the
//! largest sum is the peak. At the time limit or above the memory cap every process of the
//! tree is killed. Our frontend runs as `xtask bench corpus elaborate-one`, which writes its
//! outcome as JSON; Yosys runs as the package's `make elaborate`, whose log gives the outcome.

#[cfg(test)]
use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use sc_api::diag::{Location, Severity};
use sha2::{Digest as _, Sha256};

use super::filelist;
use super::manifest::{MANIFEST, Manifest, Variant, generate};
use super::proctree::{Killed, Measured};
use super::results::{
    DIRTY_ARGS, Machine, Outcome, Row, SCHEMA_VERSION, Skipped, Status, Sweep, WordSize,
    output_dir, utc_stamp,
};
use super::slang_args;
use super::summary;
use crate::corpus::{Runner, unsupported_constructs};

/// The tool of an elaboration target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Tool {
    /// Our frontend: `rtl.read` and `synth.elaborate` with the pinned slang worker.
    Sc,
    /// The package's own flow: `make elaborate` with Yosys and its built-in slang frontend.
    Yosys,
}

impl Tool {
    fn target_id(self) -> &'static str {
        match self {
            Tool::Sc => "sc-elaborate",
            Tool::Yosys => "yosys-elaborate",
        }
    }
}

/// The options of a sweep.
pub(crate) struct Options {
    pub tool: Tool,
    pub variants: Vec<String>,
    pub max_cells: u64,
    pub max_size: String,
    pub timeout_s: u64,
    pub mem_cap_mib: u64,
    pub dry: bool,
    /// Write to `bench/results/` instead of `target/bench/`.
    pub record: bool,
    /// Write a Markdown summary against the previous run to this file.
    pub summary: Option<PathBuf>,
    /// Whether our frontend reads with the Slang options (`false`: the baseline).
    pub with_slang_args: bool,
}

/// The longest message kept as `first_error`.
const MESSAGE_CHARS: usize = 400;

fn short(s: &str) -> String {
    let s = s.trim();
    match s.char_indices().nth(MESSAGE_CHARS) {
        Some((i, _)) => format!("{}...", &s[..i]),
        None => s.to_owned(),
    }
}

// ---------------------------------------------------------------------------------------
// One variant through our frontend (the child process)

/// The outcome of `rtl.read` and `synth.elaborate` from their diagnostics and Word IR.
fn outcome_of(run: &crate::corpus::Run) -> Outcome {
    let mut o = Outcome::default();
    let mut worker = false;
    for d in &run.diags {
        let code = d.code().as_str().to_owned();
        match d.severity() {
            Severity::Error => {
                worker |= code.starts_with("WRK");
                if let Some(name) = d.payload["slang"].as_str() {
                    *o.slang.entry(name.to_owned()).or_default() += 1;
                }
                if o.first_error.is_none() {
                    o.first_error = Some(short(&format!("{code} {}", d.message)));
                }
                *o.error_codes.entry(code).or_default() += 1;
            }
            Severity::Warning => *o.warning_codes.entry(code).or_default() += 1,
            Severity::Note => {}
        }
    }
    o.constructs = unsupported_constructs(&run.diags);
    o.word = run.word.as_ref().map(|w| WordSize {
        modules: w.summary.modules,
        ops: w.summary.ops,
        registers: w.summary.registers,
        latches: w.summary.latches,
        bytes: w.bytes.len() as u64,
        sha256: Some(sha256_hex(&w.bytes)),
        verify_errors: w.verify_errors.len() as u64,
    });
    o.status = Some(if worker {
        Status::WorkerError
    } else if !run.ok || !o.error_codes.is_empty() {
        Status::Error
    } else {
        Status::Ok
    });
    o
}

/// The child: elaborates `id` and writes the outcome to `out`.
/// With `with_slang_args` false the variant is read without any of the Slang options.
pub(crate) fn one(root: &Path, id: &str, out: &Path, with_slang_args: bool) -> Result<()> {
    let pkg = super::package()?;
    let m = Manifest::parse(&read(&root.join(MANIFEST))?)?;
    let v = m
        .variant
        .iter()
        .find(|v| v.id == id)
        .with_context(|| format!("{id} is not in {MANIFEST}"))?;
    let dir = v.package_dir(&pkg)?;
    let list = filelist::parse(&read(&dir.join("filelist.f"))?, &dir)?;
    let mut job = filelist::job(&pkg, &list, &v.top)?;
    slang_args::check_package_args(&read(&pkg.join("common/yosys.tcl"))?)?;
    let applied = slang_args::translate(&v.slang_args)?;
    eprintln!(
        "{id}: {} sources, {} headers, {} include dirs, {} defines",
        job.sources.len(),
        job.headers.len(),
        job.include_dirs.len(),
        job.defines.len(),
    );
    if with_slang_args {
        job.knobs.clone_from(&applied.knobs);
        eprintln!("Slang options of the package and the variant, as knobs:");
        for (name, value) in &applied.knobs {
            eprintln!("  knob {name} = {value:?}");
        }
        for (arg, why) in &applied.inherent {
            eprintln!("  {arg}: {why}");
        }
    } else {
        eprintln!("Slang options: none (--no-slang-options)");
    }
    let runner = Runner::new()?;
    let run = runner.run(&job)?;
    for d in &run.diags {
        if d.severity() != Severity::Note {
            let mut places = String::new();
            for l in &d.locations {
                match l {
                    Location::Span { file, start, end } => {
                        let _ = write!(places, " [{file}:{start}..{end}]");
                    }
                    other @ Location::Object { .. } => {
                        let _ = write!(places, " [{other:?}]");
                    }
                }
            }
            eprintln!(
                "{} {}: {}{places}",
                d.code().as_str(),
                severity(d.severity()),
                d.message,
            );
        }
    }
    let o = outcome_of(&run);
    std::fs::write(out, serde_json::to_string(&o)?)
        .with_context(|| format!("cannot write {}", out.display()))?;
    Ok(())
}

fn severity(s: Severity) -> &'static str {
    match s {
        Severity::Error => "error",
        Severity::Warning => "warning",
        Severity::Note => "note",
    }
}

// ---------------------------------------------------------------------------------------
// The Yosys log

/// Whether `line` is a slang diagnostic of severity error as the slang text client prints it:
/// `<file>:<line>:<column>: error: <message>`, from the first column.
pub(crate) fn is_slang_error(line: &str) -> bool {
    let Some((loc, _)) = line.split_once(": error: ") else {
        return false;
    };
    let mut parts = loc.rsplitn(3, ':');
    let (Some(col), Some(row), Some(file)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(col) && digits(row) && !file.is_empty() && !file.contains(char::is_whitespace)
}

/// Whether `line` is a Yosys error: `ERROR: ` from the first column, as `log_error` prints it.
pub(crate) fn is_yosys_error(line: &str) -> bool {
    line.starts_with("ERROR: ")
}

/// The outcome of a `make elaborate` log: the error lines of slang and Yosys in their own
/// formats ([`is_slang_error`], [`is_yosys_error`]), and the cell count of the last `stat`.
pub(crate) fn yosys_outcome(log: &str, exit_ok: bool) -> Outcome {
    let mut o = Outcome::default();
    for line in log.lines() {
        let kind = if is_yosys_error(line) {
            Some("yosys")
        } else if is_slang_error(line) {
            Some("slang")
        } else {
            None
        };
        if let Some(k) = kind {
            *o.error_codes.entry(k.to_owned()).or_default() += 1;
            if k == "slang"
                && let Some(name) = slang_option_name(line)
            {
                *o.slang.entry(name).or_default() += 1;
            }
            if o.first_error.is_none() {
                o.first_error = Some(short(line));
            }
        }
        if let Some(n) = cells_of_stat_line(line.trim()) {
            o.reference_cells = Some(n);
        }
    }
    // `make` reports a recipe killed by a signal as `Error 128+N`; SIGKILL from outside the
    // harness (the system's out-of-memory handling) is 137.
    let killed = log
        .lines()
        .any(|l| l.starts_with("make: ") && l.ends_with("] Error 137"));
    o.status = Some(if killed {
        if o.first_error.is_none() {
            o.first_error = Some("Yosys was killed by SIGKILL from outside the harness".to_owned());
        }
        Status::Crash
    } else if exit_ok && o.error_codes.is_empty() {
        Status::Ok
    } else {
        Status::Error
    });
    o
}

/// The `[-Wname]` option at the end of a slang message, if any.
fn slang_option_name(line: &str) -> Option<String> {
    let start = line.rfind("[-W")?;
    let end = line[start..].find(']')?;
    Some(line[start + 3..start + end].to_owned())
}

/// The count of a `stat` line: `Number of cells: N` or `N cells`.
fn cells_of_stat_line(t: &str) -> Option<u64> {
    if let Some(rest) = t.strip_prefix("Number of cells:") {
        return rest.trim().parse().ok();
    }
    let mut w = t.split_whitespace();
    let n = w.next()?.parse().ok()?;
    (w.next()? == "cells" && w.next().is_none()).then_some(n)
}

// ---------------------------------------------------------------------------------------
// The sweep

pub(crate) fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))
}

pub(crate) fn load_average() -> String {
    let text = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    text.split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

pub(crate) fn git(root: &Path, args: &[&str]) -> String {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default()
}

/// The number of physical cores: the distinct (package, core) pairs of the CPU topology in
/// `/sys/devices/system/cpu`; the logical processor count when that cannot be read.
pub(crate) fn physical_cores() -> u32 {
    let mut seen = std::collections::BTreeSet::new();
    if let Ok(dir) = std::fs::read_dir("/sys/devices/system/cpu") {
        for e in dir.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            if !name
                .strip_prefix("cpu")
                .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()) && !n.is_empty())
            {
                continue;
            }
            let t = e.path().join("topology");
            let get = |f: &str| {
                std::fs::read_to_string(t.join(f))
                    .ok()
                    .map(|x| x.trim().to_owned())
            };
            if let (Some(p), Some(c)) = (get("physical_package_id"), get("core_id")) {
                seen.insert((p, c));
            }
        }
    }
    u32::try_from(seen.len())
        .ok()
        .filter(|&n| n > 0)
        .unwrap_or_else(|| u32::try_from(machine().cores).unwrap_or(1).max(1))
}

pub(crate) fn machine() -> Machine {
    let cpuinfo = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let cpu_model = cpuinfo
        .lines()
        .find(|l| l.starts_with("model name"))
        .and_then(|l| l.split_once(':'))
        .map(|(_, v)| v.trim().to_owned())
        .unwrap_or_default();
    let cores = cpuinfo
        .lines()
        .filter(|l| l.starts_with("processor"))
        .count() as u64;
    let mem_total_mib = std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|t| {
            let l = t.lines().find(|l| l.starts_with("MemTotal:"))?.to_owned();
            l.split_whitespace().nth(1)?.parse::<u64>().ok()
        })
        .unwrap_or(0)
        / 1024;
    let id = std::fs::read("/etc/machine-id").unwrap_or_default();
    Machine {
        host_id: sha256_hex(&id)[..16].to_owned(),
        cpu_model,
        cores,
        mem_total_mib,
        kernel: std::fs::read_to_string("/proc/sys/kernel/osrelease")
            .unwrap_or_default()
            .trim()
            .to_owned(),
    }
}

/// The variants to run and the ones skipped, with the reason printed.
pub(crate) fn select<'a>(
    m: &'a Manifest,
    ids: &[String],
    max_cells: u64,
    max_size: &str,
) -> Result<(Vec<&'a Variant>, Vec<Skipped>)> {
    let known: BTreeSet<&str> = m.variant.iter().map(|v| v.id.as_str()).collect();
    if let Some(bad) = ids.iter().find(|i| !known.contains(i.as_str())) {
        bail!("{bad} is not a variant of {MANIFEST}");
    }
    let mut run = Vec::new();
    let mut skipped = Vec::new();
    for v in &m.variant {
        if !ids.is_empty() && !ids.contains(&v.id) {
            continue;
        }
        let reason = if !v.targets.iter().any(|t| t == "elaborate") {
            Some("the elaborate target does not apply".to_owned())
        } else if v.cells > max_cells {
            Some(format!("{} cells is above --max-size {max_size}", v.size))
        } else {
            None
        };
        match reason {
            Some(reason) => skipped.push(Skipped {
                design_id: format!("pulp/{}", v.id),
                reason,
            }),
            None => run.push(v),
        }
    }
    Ok((run, skipped))
}

/// A writable copy of the package under `out/corpus/`, for the logs of `make elaborate`.
fn writable_copy(root: &Path, pkg: &Path, version: &str) -> Result<PathBuf> {
    let dst = root
        .join("out/corpus/pulp")
        .join(format!("package-{version}"));
    if !dst.join("Makefile").is_file() {
        std::fs::create_dir_all(dst.parent().context("no parent")?)?;
        let _ = std::fs::remove_dir_all(&dst);
        crate::cmd::run(
            "cp",
            &[
                "-r",
                "--no-preserve=mode",
                &pkg.to_string_lossy(),
                &dst.to_string_lossy(),
            ],
        )?;
        crate::cmd::run(
            "chmod",
            &["-R", "u+x", &dst.join("common").to_string_lossy()],
        )?;
    }
    Ok(dst)
}

/// The command that runs `v`: our `elaborate-one` writing `json`, or the package's `make`.
fn variant_argv(
    o: &Options,
    v: &Variant,
    exe: &Path,
    json: &Path,
    yosys_dir: Option<&(String, PathBuf)>,
) -> Vec<String> {
    match yosys_dir {
        None => {
            let mut argv = vec![
                exe.to_string_lossy().into_owned(),
                "bench".into(),
                "corpus".into(),
                "elaborate-one".into(),
                "--variant".into(),
                v.id.clone(),
                "--out".into(),
                json.to_string_lossy().into_owned(),
            ];
            if !o.with_slang_args {
                argv.push("--no-slang-options".into());
            }
            argv
        }
        Some((bin, copy)) => vec![
            "make".into(),
            "-C".into(),
            copy.to_string_lossy().into_owned(),
            "elaborate".into(),
            format!("DESIGN={}", v.id),
            format!("YOSYS_COMMAND={bin}"),
        ],
    }
}

/// Runs one variant within the limits and makes its row. The command runs under the hidden
/// `bench corpus measure` (a fresh process, see `proctree`), which writes the measurement.
fn run_variant(
    root: &Path,
    o: &Options,
    v: &Variant,
    logs: &Path,
    exe: &Path,
    yosys_dir: Option<&(String, PathBuf)>,
) -> Result<Row> {
    // An option without a meaning for our frontend stops the sweep, not the variant.
    slang_args::translate(&v.slang_args).with_context(|| v.id.clone())?;
    let log = logs.join(format!("{}.log", v.id));
    let json = logs.join(format!("{}.json", v.id));
    let measured = logs.join(format!("{}.measure.json", v.id));
    let argv = variant_argv(o, v, exe, &json, yosys_dir);
    println!("run {} ({} cells)", v.id, v.size);
    let load_start = load_average();
    let st = Command::new(exe)
        .args(["bench", "corpus", "measure", "--timeout"])
        .arg(o.timeout_s.to_string())
        .arg("--cap-kib")
        .arg((o.mem_cap_mib * 1024).to_string())
        .arg("--log")
        .arg(&log)
        .arg("--out")
        .arg(&measured)
        .arg("--")
        .args(&argv)
        .current_dir(root)
        .status()
        .context("cannot start `bench corpus measure`")?;
    let load_end = load_average();
    let got: Measured = read(&measured)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .with_context(|| format!("`bench corpus measure` gave no measurement ({st})"))?;
    let exit_ok = got.exit_code == Some(0);
    let mut outcome = match o.tool {
        Tool::Sc => std::fs::read_to_string(&json)
            .ok()
            .and_then(|t| serde_json::from_str::<Outcome>(&t).ok())
            .unwrap_or_default(),
        Tool::Yosys => yosys_outcome(&read(&log).unwrap_or_default(), exit_ok),
    };
    let status = match (got.killed, got.signal) {
        (Some(Killed::Timeout | Killed::CpuLimit), _) => Status::Timeout,
        (Some(Killed::MemoryCap), _) => Status::MemoryCap,
        (None, Some(_)) => Status::Crash,
        (None, None) => outcome.status.unwrap_or(Status::Crash),
    };
    if status == Status::Crash && outcome.first_error.is_none() {
        outcome.first_error = Some(match got.signal {
            Some(sig) => format!("ended by signal {sig}"),
            None => read(&log)
                .unwrap_or_default()
                .lines()
                .rev()
                .find(|l| !l.trim().is_empty())
                .map_or_else(|| "no outcome".to_owned(), short),
        });
    }
    let row = Row {
        design_id: format!("pulp/{}", v.id),
        cells_estimate: v.cells,
        status,
        slang_args: v.slang_args.clone(),
        slang_args_applied: o.tool == Tool::Yosys || o.with_slang_args,
        outcome,
        exit_code: got.exit_code,
        signal: got.signal,
        wall_s: (got.wall_s * 10.0).round() / 10.0,
        max_rss_mib: got.max_rss_kib / 1024,
        sampled_peak_mib: got.sampled_peak_kib / 1024,
        leftover_processes: got.leftover,
        loadavg_start: load_start,
        loadavg_end: load_end,
        log: log
            .strip_prefix(root)
            .unwrap_or(&log)
            .to_string_lossy()
            .into_owned(),
    };
    println!(
        "  {} {:.1} s {} MiB {}",
        row.status.as_str(),
        row.wall_s,
        row.max_rss_mib,
        row.outcome.first_error.as_deref().unwrap_or("")
    );
    Ok(row)
}

/// Runs the sweep and writes the result file.
#[allow(
    clippy::disallowed_methods,
    reason = "the sweep id is the UTC start time"
)]
pub(crate) fn run(root: &Path, o: &Options) -> Result<()> {
    let pkg = super::package()?;
    let m = Manifest::parse(&read(&root.join(MANIFEST))?)?;
    if generate(&pkg)? != m {
        bail!("{MANIFEST} differs from the package; run `cargo xtask bench corpus manifest`");
    }
    // Checked before the sweep, which takes long.
    let out_dir = output_dir(root, o.dry, o.record)?;
    let (variants, skipped) = select(&m, &o.variants, o.max_cells, &o.max_size)?;
    for s in &skipped {
        println!("skip {}: {}", s.design_id, s.reason);
    }
    let version = read(&pkg.join("VERSION"))?.trim().to_owned();
    let (tool_version, yosys_dir) = match o.tool {
        Tool::Sc => {
            let w = std::env::var("SC_WORKERS")
                .context("SC_WORKERS is not set; run inside `nix develop .#synth`")?;
            (format!("workers {w}"), None)
        }
        Tool::Yosys => {
            let y = std::env::var("SC_YOSYS")
                .context("SC_YOSYS is not set; run inside `nix develop .#ref`")?;
            let bin = format!("{y}/bin/yosys");
            let v = Command::new(&bin).arg("-V").output().context("yosys -V")?;
            let copy = writable_copy(root, &pkg, &version)?;
            (
                String::from_utf8_lossy(&v.stdout).trim().to_owned(),
                Some((bin, copy)),
            )
        }
    };
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    // Read before the sweep: a commit made during it is not the one that was measured.
    let dirty = !git(root, &DIRTY_ARGS).is_empty();
    let commit = git(root, &["rev-parse", "HEAD"]);
    let sweep_id = format!("{}-{}", utc_stamp(secs), o.tool.target_id());
    let logs = root.join("out/corpus/pulp").join(&sweep_id);
    std::fs::create_dir_all(&logs)?;
    let exe = std::env::current_exe().context("the xtask binary")?;
    let mut rows = Vec::new();
    for v in variants {
        rows.push(run_variant(root, o, v, &logs, &exe, yosys_dir.as_ref())?);
    }
    let sweep = Sweep {
        schema_version: SCHEMA_VERSION,
        id: sweep_id,
        target_id: o.tool.target_id().to_owned(),
        corpus_version: version,
        corpus_commit: read(&pkg.join("SOURCE_COMMIT"))?.trim().to_owned(),
        corpus_path: pkg.to_string_lossy().into_owned(),
        siliconcraft_commit: commit,
        siliconcraft_dirty: dirty,
        flake_lock_sha256: sha256_hex(&std::fs::read(root.join("flake.lock")).unwrap_or_default()),
        tool_version,
        timeout_s: o.timeout_s,
        mem_cap_mib: o.mem_cap_mib,
        machine: machine(),
        rows,
        skipped,
    };
    print!("\n{}", sweep.summary());
    if let Some(dir) = out_dir {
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_are_matched_in_the_tools_own_format_only() {
        assert!(is_slang_error(
            "../../main/a.sv:3:5: error: unknown module 'x'"
        ));
        assert!(is_slang_error("a.sv:12:1: error: x [-Wfoo]"));
        // Printed by the design or the flow, not a slang diagnostic.
        assert!(!is_slang_error("Design says: error: bad thing"));
        assert!(!is_slang_error("  a.sv:3:5: error: indented"));
        assert!(!is_slang_error("a.sv:3: error: no column"));
        assert!(!is_slang_error("a.sv:x:5: error: not a line"));
        assert!(!is_slang_error("a.sv:3:5: warning: only a warning"));
        assert!(is_yosys_error("ERROR: Module `x' not found!"));
        assert!(!is_yosys_error("  ERROR: printed by a $display"));
        assert!(!is_yosys_error("Info: ERROR: in a message"));
        let log = "Design says: error: bad thing\n  ERROR: printed\n      12 cells\n";
        let o = yosys_outcome(log, true);
        assert_eq!(o.status, Some(Status::Ok));
        assert_eq!(o.error_codes, BTreeMap::new());
        assert_eq!(o.reference_cells, Some(12));
    }

    #[test]
    fn yosys_logs_give_errors_and_cells() {
        let log = "a.sv:3:5: error: unknown module 'x' [-Wunknown-module]\nERROR: Failed.\n";
        let o = yosys_outcome(log, false);
        assert_eq!(o.status, Some(Status::Error));
        assert_eq!(o.error_codes.get("slang"), Some(&1));
        assert_eq!(o.error_codes.get("yosys"), Some(&1));
        assert_eq!(o.slang.get("unknown-module"), Some(&1));
        assert_eq!(
            o.first_error.as_deref(),
            Some("a.sv:3:5: error: unknown module 'x' [-Wunknown-module]")
        );
        let ok = "   Number of cells: 12\n  ...\n      345 cells\n";
        let o = yosys_outcome(ok, true);
        assert_eq!(o.status, Some(Status::Ok));
        assert_eq!(o.reference_cells, Some(345));
        // A clean log with a failing exit is still an error.
        assert_eq!(yosys_outcome(ok, false).status, Some(Status::Error));
        assert_eq!(cells_of_stat_line("12 cells and more"), None);
        let killed = "Marked 1 switch rules\n./common/elaborate.sh: line 89: 486990 Killed\nmake: *** [Makefile:63: elaborate-x.y] Error 137\n";
        let o = yosys_outcome(killed, false);
        assert_eq!(o.status, Some(Status::Crash));
        assert_eq!(
            o.first_error.as_deref(),
            Some("Yosys was killed by SIGKILL from outside the harness")
        );
        assert_eq!(
            yosys_outcome("make: *** [Makefile:63: elaborate-x.y] Error 2\n", false).status,
            Some(Status::Error)
        );
    }

    fn variant(id: &str, size: &str, cells: u64, targets: &[&str]) -> Variant {
        Variant {
            id: id.into(),
            base: None,
            design: "D".into(),
            description: "d".into(),
            top: "t".into(),
            size: size.into(),
            cells,
            period: "1.0 ns".into(),
            asap7_period_ps: None,
            sky130_period_ps: None,
            sky130_period_source: None,
            technologies: vec![],
            slang_args: vec![],
            macros: vec![],
            targets: targets.iter().map(|t| (*t).to_owned()).collect(),
        }
    }

    fn options(with_slang_args: bool) -> Options {
        Options {
            tool: Tool::Sc,
            variants: vec![],
            max_cells: 0,
            max_size: String::new(),
            timeout_s: 1,
            mem_cap_mib: 1,
            dry: true,
            record: false,
            summary: None,
            with_slang_args,
        }
    }

    #[test]
    fn the_child_gets_no_slang_options_flag_only_for_the_baseline() {
        let v = variant("a.x", "20k", 20_000, &["elaborate"]);
        let (exe, json) = (Path::new("xtask"), Path::new("a.json"));
        let with = variant_argv(&options(true), &v, exe, json, None);
        assert_eq!(
            with,
            [
                "xtask",
                "bench",
                "corpus",
                "elaborate-one",
                "--variant",
                "a.x",
                "--out",
                "a.json"
            ]
        );
        let without = variant_argv(&options(false), &v, exe, json, None);
        assert_eq!(
            without.last().map(String::as_str),
            Some("--no-slang-options")
        );
        assert_eq!(without.len(), with.len() + 1);
    }

    #[test]
    fn selection_skips_large_variants_with_a_reason() {
        let m = Manifest {
            variant: vec![
                variant("a.x", "20k", 20_000, &["elaborate"]),
                variant("b.y", "10M", 10_000_000, &["elaborate"]),
                variant("c.z", "1M", 1_000_000, &[]),
            ],
        };
        let (run, skipped) = select(&m, &[], 5_000_000, "5M").unwrap();
        assert_eq!(
            run.iter().map(|v| v.id.as_str()).collect::<Vec<_>>(),
            ["a.x"]
        );
        assert_eq!(
            skipped,
            [
                Skipped {
                    design_id: "pulp/b.y".into(),
                    reason: "10M cells is above --max-size 5M".into()
                },
                Skipped {
                    design_id: "pulp/c.z".into(),
                    reason: "the elaborate target does not apply".into()
                },
            ]
        );
        let (run, skipped) = select(&m, &["b.y".into()], 100_000_000, "100M").unwrap();
        assert_eq!(run.len(), 1);
        assert_eq!(skipped, []);
        let e = select(&m, &["q.q".into()], 1, "1").unwrap_err();
        assert_eq!(
            e.to_string(),
            "q.q is not a variant of bench/corpus/pulp.toml"
        );
    }
}
