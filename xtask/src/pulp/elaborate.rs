//! `bench corpus elaborate`: one elaboration target over the PULP variants.
//!
//! Each variant runs in its own process, so a crash, a hang or a memory peak stays with that
//! variant. The harness reads `/proc` every 100 ms: the resident sets of the process and all
//! its descendants (the slang worker runs in its own process group) are summed, and the
//! largest sum is the peak. At the time limit or above the memory cap every process of the
//! tree is killed. Our frontend runs as `xtask bench corpus elaborate-one`, which writes its
//! outcome as JSON; Yosys runs as the package's `make elaborate`, whose log gives the outcome.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use sc_api::diag::Severity;
use sha2::{Digest as _, Sha256};

use super::filelist;
use super::manifest::{MANIFEST, Manifest, Variant, generate};
use super::results::{
    Machine, Outcome, RESULTS_DIR, Row, SCHEMA_VERSION, Skipped, Status, Sweep, WordSize, utc_stamp,
};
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
pub(crate) fn one(root: &Path, id: &str, out: &Path) -> Result<()> {
    let pkg = super::package()?;
    let m = Manifest::parse(&read(&root.join(MANIFEST))?)?;
    let v = m
        .variant
        .iter()
        .find(|v| v.id == id)
        .with_context(|| format!("{id} is not in {MANIFEST}"))?;
    let (family, name) = id.split_once('.').context("id is not design.variant")?;
    let dir = pkg.join(family).join("variants").join(name);
    let list = filelist::parse(&read(&dir.join("filelist.f"))?, &dir)?;
    let job = filelist::job(&pkg, &list, &v.top)?;
    eprintln!(
        "{id}: {} sources, {} headers, {} include dirs, {} defines; Slang options of the package not applied: {}",
        job.sources.len(),
        job.headers.len(),
        job.include_dirs.len(),
        job.defines.len(),
        if v.slang_args.is_empty() {
            "-".to_owned()
        } else {
            v.slang_args.join(" ")
        }
    );
    let runner = Runner::new()?;
    let run = runner.run(&job)?;
    for d in &run.diags {
        if d.severity() != Severity::Note {
            eprintln!(
                "{} {}: {}",
                d.code().as_str(),
                severity(d.severity()),
                d.message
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

/// The outcome of a `make elaborate` log: the error lines of slang (`file:line:col: error:`)
/// and Yosys (`ERROR:`), and the cell count of the last `stat`.
pub(crate) fn yosys_outcome(log: &str, exit_ok: bool) -> Outcome {
    let mut o = Outcome::default();
    for line in log.lines() {
        let t = line.trim();
        let kind = if t.starts_with("ERROR:") {
            Some("yosys")
        } else if t.contains(": error: ") {
            Some("slang")
        } else {
            None
        };
        if let Some(k) = kind {
            *o.error_codes.entry(k.to_owned()).or_default() += 1;
            if k == "slang"
                && let Some(name) = slang_option_name(t)
            {
                *o.slang.entry(name).or_default() += 1;
            }
            if o.first_error.is_none() {
                o.first_error = Some(short(t));
            }
        }
        if let Some(n) = cells_of_stat_line(t) {
            o.reference_cells = Some(n);
        }
    }
    // `make` reports a recipe killed by a signal as `Error 128+N`; SIGKILL from outside the
    // harness (the system's out-of-memory handling) is 137.
    let killed = log.lines().any(|l| l.contains("] Error 137"));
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
// Measuring a process tree

/// `(pid, parent pid)` of every process.
fn processes() -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return out;
    };
    for e in dir.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        if let Some(ppid) = parent_of_stat(&stat) {
            out.push((pid, ppid));
        }
    }
    out
}

/// The parent pid of a `/proc/<pid>/stat` line (the field after the state, after the name in
/// parentheses, which may hold spaces).
pub(crate) fn parent_of_stat(stat: &str) -> Option<u32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// `root` and its descendants.
pub(crate) fn tree(root: u32, procs: &[(u32, u32)]) -> Vec<u32> {
    let mut out = vec![root];
    let mut i = 0;
    while i < out.len() {
        let p = out[i];
        out.extend(procs.iter().filter(|(_, pp)| *pp == p).map(|(c, _)| *c));
        i += 1;
    }
    out
}

/// The resident set and its high-water mark of `pid` in KiB.
fn rss_kib(pid: u32) -> (u64, u64) {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let field = |name: &str| -> u64 {
        text.lines()
            .find(|l| l.starts_with(name))
            .and_then(|l| l.split_whitespace().nth(1)?.parse().ok())
            .unwrap_or(0)
    };
    (field("VmRSS:"), field("VmHWM:"))
}

/// Kills every process of `pids`.
fn kill_all(pids: &[u32]) {
    let args: Vec<String> = pids.iter().map(u32::to_string).collect();
    let _ = Command::new("kill")
        .arg("-KILL")
        .args(&args)
        .stderr(Stdio::null())
        .status();
}

/// What the harness saw of one process tree. `peak_kib` is the largest sum of the resident
/// sets read, or the largest high-water mark of a single process when that is larger.
struct Measured {
    status: Option<Status>,
    exit_code: Option<i32>,
    exit_ok: bool,
    wall: Duration,
    peak_kib: u64,
}

/// Runs `cmd` with its output in `log`, within the limits.
#[allow(
    clippy::disallowed_methods,
    reason = "wall time is a measured result here"
)]
fn measure(mut cmd: Command, log: &Path, timeout: Duration, cap_kib: u64) -> Result<Measured> {
    let file =
        std::fs::File::create(log).with_context(|| format!("cannot create {}", log.display()))?;
    cmd.stdout(file.try_clone()?)
        .stderr(file)
        .stdin(Stdio::null());
    let start = Instant::now();
    let mut child = cmd.spawn().context("cannot start the measured process")?;
    let pid = child.id();
    let mut peak = 0;
    let mut killed = None;
    let mut last_tree = vec![pid];
    loop {
        if let Some(st) = child.try_wait()? {
            // The worker can outlive a killed parent; make sure nothing is left.
            if killed.is_some() {
                kill_all(&last_tree);
            }
            return Ok(Measured {
                status: killed,
                exit_code: st.code(),
                exit_ok: st.success(),
                wall: start.elapsed(),
                peak_kib: peak,
            });
        }
        let t = tree(pid, &processes());
        let mem: Vec<(u64, u64)> = t.iter().map(|p| rss_kib(*p)).collect();
        let rss: u64 = mem.iter().map(|m| m.0).sum();
        // The sum of the resident sets, or the high-water mark of one process when that is
        // larger (a short peak between two reads).
        peak = peak
            .max(rss)
            .max(mem.iter().map(|m| m.1).max().unwrap_or(0));
        last_tree.clone_from(&t);
        if killed.is_none() {
            if start.elapsed() >= timeout {
                killed = Some(Status::Timeout);
            } else if rss > cap_kib {
                killed = Some(Status::MemoryCap);
            }
            if killed.is_some() {
                kill_all(&t);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

// ---------------------------------------------------------------------------------------
// The sweep

fn read(path: &Path) -> Result<String> {
    std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))
}

fn load_average() -> String {
    let text = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    text.split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn git(root: &Path, args: &[&str]) -> String {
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

fn machine() -> Machine {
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

/// Runs one variant within the limits and makes its row.
fn run_variant(
    root: &Path,
    o: &Options,
    v: &Variant,
    logs: &Path,
    exe: &Path,
    yosys_dir: Option<&(String, PathBuf)>,
) -> Result<Row> {
    let log = logs.join(format!("{}.log", v.id));
    let json = logs.join(format!("{}.json", v.id));
    let cmd = match &yosys_dir {
        None => {
            let mut c = Command::new(exe);
            c.args([
                "bench",
                "corpus",
                "elaborate-one",
                "--variant",
                &v.id,
                "--out",
            ])
            .arg(&json)
            .current_dir(root);
            c
        }
        Some((bin, copy)) => {
            let mut c = Command::new("make");
            c.arg("-C")
                .arg(copy)
                .arg("elaborate")
                .arg(format!("DESIGN={}", v.id))
                .arg(format!("YOSYS_COMMAND={bin}"));
            c
        }
    };
    println!("run {} ({} cells)", v.id, v.size);
    let load_start = load_average();
    let got = measure(
        cmd,
        &log,
        Duration::from_secs(o.timeout_s),
        o.mem_cap_mib * 1024,
    )?;
    let load_end = load_average();
    let mut outcome = match o.tool {
        Tool::Sc => std::fs::read_to_string(&json)
            .ok()
            .and_then(|t| serde_json::from_str::<Outcome>(&t).ok())
            .unwrap_or_default(),
        Tool::Yosys => yosys_outcome(&read(&log).unwrap_or_default(), got.exit_ok),
    };
    let status = got.status.or(outcome.status).unwrap_or(Status::Crash);
    if status == Status::Crash && outcome.first_error.is_none() {
        let text = read(&log).unwrap_or_default();
        outcome.first_error = text.lines().rev().find(|l| !l.trim().is_empty()).map(short);
    }
    let row = Row {
        design_id: format!("pulp/{}", v.id),
        cells_estimate: v.cells,
        status,
        outcome,
        exit_code: got.exit_code,
        wall_s: (got.wall.as_secs_f64() * 10.0).round() / 10.0,
        peak_rss_mib: got.peak_kib / 1024,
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
        row.peak_rss_mib,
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
    let sweep_id = format!("{}-{}", utc_stamp(secs), o.tool.target_id());
    let logs = root.join("out/corpus/pulp").join(&sweep_id);
    std::fs::create_dir_all(&logs)?;
    let exe = std::env::current_exe().context("the xtask binary")?;
    let mut rows = Vec::new();
    for v in variants {
        rows.push(run_variant(root, o, v, &logs, &exe, yosys_dir.as_ref())?);
    }
    let dirty = !git(root, &["status", "--porcelain"]).is_empty();
    let sweep = Sweep {
        schema_version: SCHEMA_VERSION,
        id: sweep_id,
        target_id: o.tool.target_id().to_owned(),
        corpus_version: version,
        corpus_commit: read(&pkg.join("SOURCE_COMMIT"))?.trim().to_owned(),
        corpus_path: pkg.to_string_lossy().into_owned(),
        siliconcraft_commit: git(root, &["rev-parse", "HEAD"]),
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
    if !o.dry {
        let path = sweep.write(&root.join(RESULTS_DIR))?;
        println!(
            "wrote {}",
            path.strip_prefix(root).unwrap_or(&path).display()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parent_pid_is_read_after_the_name() {
        assert_eq!(parent_of_stat("12 (a b) S 7 12 12 0"), Some(7));
        assert_eq!(parent_of_stat("12 (x) y) R 1 2"), Some(1));
        assert_eq!(parent_of_stat("garbage"), None);
    }

    #[test]
    fn the_tree_holds_all_descendants_only() {
        let procs = [(1, 0), (10, 1), (11, 10), (12, 11), (20, 1), (13, 10)];
        assert_eq!(tree(10, &procs), [10, 11, 13, 12]);
        assert_eq!(tree(20, &procs), [20]);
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
            design: "D".into(),
            description: "d".into(),
            top: "t".into(),
            size: size.into(),
            cells,
            period: "1.0 ns".into(),
            asap7_period_ps: None,
            technologies: vec![],
            slang_args: vec![],
            macros: vec![],
            targets: targets.iter().map(|t| (*t).to_owned()).collect(),
        }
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
