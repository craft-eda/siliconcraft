//! `bench corpus elaborate`: one elaboration target over the variants of a corpus (PULP or
//! rtl-bench).
//!
//! Each variant runs in its own process, so a crash, a hang or a memory peak stays with that
//! variant. The harness reads `/proc` every 100 ms: the resident sets of the process and all
//! its descendants (the slang worker runs in its own process group) are summed, and the
//! largest sum is the peak. At the time limit or above the memory cap every process of the
//! tree is killed. Our frontend runs as `xtask bench corpus elaborate-one`, which writes its
//! outcome as JSON. Yosys runs as the package's `make elaborate` for PULP; for rtl-bench it
//! runs a generated script with `read_slang` on the same file list, defines, include
//! directories and top. The log gives the outcome.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use sc_api::diag::{Location, Severity};
use sha2::{Digest as _, Sha256};

use super::filelist;
use super::kit::Kit;
use super::manifest::{MANIFEST, Manifest, Variant, generate};
use super::proctree::{Killed, Measured};
use super::results::{
    DIRTY_ARGS, Machine, Outcome, Row, SCHEMA_VERSION, Skipped, Status, Sweep, WordSize,
    output_dir_of, utc_stamp,
};
use super::rtl_bench;
use super::rtl_macros;
use super::set::Corpus;
use super::slang_args;
use super::summary;
use crate::corpus::{Job, Macros, Runner, unsupported_constructs};

/// The tool of an elaboration target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Tool {
    /// Our frontend: `read` and `elaborate` with the pinned slang worker.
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
    pub corpus: Corpus,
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

/// The outcome of `read` and `elaborate` from their diagnostics and Word IR.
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

/// A variant of a corpus as the sweep sees it.
pub(crate) trait Entry {
    fn id(&self) -> &str;
    /// The cell count estimate as written, for the log and the skip reason.
    fn size(&self) -> &str;
    /// The cell count estimate as a number; 0 when the package has none.
    fn cells(&self) -> u64;
    /// The slang options of the variant, as the package writes them.
    fn slang_args(&self) -> &[String];
    /// Whether the elaborate target applies.
    fn elaborates(&self) -> bool;
}

impl Entry for Variant {
    fn id(&self) -> &str {
        &self.id
    }
    fn size(&self) -> &str {
        &self.size
    }
    fn cells(&self) -> u64 {
        self.cells
    }
    fn slang_args(&self) -> &[String] {
        &self.slang_args
    }
    fn elaborates(&self) -> bool {
        self.targets.iter().any(|t| t == "elaborate")
    }
}

impl Entry for rtl_bench::Variant {
    fn id(&self) -> &str {
        &self.id
    }
    fn size(&self) -> &'static str {
        "none"
    }
    fn cells(&self) -> u64 {
        0
    }
    fn slang_args(&self) -> &[String] {
        &self.slang_flags
    }
    fn elaborates(&self) -> bool {
        true
    }
}

/// The job of a PULP variant and the log of its options. With `with_slang_args` false the
/// variant is read without any of the Slang options.
fn pulp_job(root: &Path, id: &str, with_slang_args: bool) -> Result<Job> {
    let pkg = Corpus::Pulp.package()?;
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
    log_sources(id, &job);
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
    Ok(job)
}

/// The job of an rtl-bench variant: the file list as the package gives it, one compilation
/// unit when `single_unit` is set (else one per file, as slang reads files by default), and the
/// `slang_flags` of the design as knobs.
///
/// The modules that `kit` builds from an adapter (`[[replace]]` of the overlay) are read from the
/// adapter in place of their upstream source, which must still have the hash of the row, and are
/// no black boxes; the library of the I/O cells the adapter instantiates is loaded with the
/// views.
pub(crate) fn rtl_bench_job(
    root: &Path,
    id: &str,
    with_slang_args: bool,
    runner: &Runner,
    kit: Kit,
) -> Result<(Job, Macros)> {
    let pkg = Corpus::RtlBench.package()?;
    let manifest = Corpus::RtlBench.manifest();
    let m = rtl_bench::Manifest::parse(&read(&root.join(&manifest))?)?;
    let v = m
        .variant
        .iter()
        .find(|v| v.id == id)
        .with_context(|| format!("{id} is not in {manifest}"))?;
    let mut list = v.file_list(&pkg)?;
    let replaced = v.replacements_for(kit.technology());
    let corpus = root.join(filelist::CORPUS_DIR);
    let sources: Vec<filelist::Replace> = replaced.iter().map(|r| r.source_of(&v.id)).collect();
    filelist::replace_sources_of(
        rtl_bench::OVERLAY,
        &mut list,
        &sources,
        &pkg,
        &corpus,
        &v.id,
    )?;
    let mut job = filelist::job_of("RTL_BENCH", &pkg, &list, &v.top)?;
    if !sources.is_empty() {
        job.roots.push(format!("CORPUS={}", corpus.display()));
    }
    job.vhdl_library.clone_from(&v.vhdl_library);
    let is_vhdl = v.language.starts_with("vhdl-");
    if is_vhdl {
        job.unit.clear();
    } else {
        (if v.single_unit { "single" } else { "per_file" }).clone_into(&mut job.unit);
    }
    job.parameters = v
        .parameters
        .iter()
        .map(|(k, val)| format!("{k}={val}"))
        .collect();
    log_sources(id, &job);
    if is_vhdl {
        job.knobs.push((
            "frontend.vhdl_std".to_owned(),
            sc_api::knob::KnobValue::Str(v.language.clone()),
        ));
        eprintln!(
            "VHDL standard: {}, library: {}",
            v.language,
            v.vhdl_library.as_deref().unwrap_or("work")
        );
    } else if with_slang_args {
        job.knobs = rtl_bench::knobs(&v.slang_flags)?;
        eprintln!("Slang options of the variant, as knobs:");
        for (name, value) in &job.knobs {
            eprintln!("  knob {name} = {value:?}");
        }
    } else {
        eprintln!("Slang options: none (--no-slang-options)");
    }
    if !is_vhdl {
        eprintln!("compilation unit: {}", job.unit);
    }
    let data = rtl_macros::RtlMacroData::builtin()?;
    data.check_against(&m)?;
    let dir = root
        .join(Corpus::RtlBench.logs_dir())
        .join("views")
        .join(id);
    for r in &replaced {
        r.check_also(&v.id, &pkg)?;
    }
    let skip: Vec<&str> = replaced.iter().map(|r| r.module.as_str()).collect();
    let mut views = data.views(runner, v, &job, Kit::Sky130, &dir, &skip)?;
    eprintln!("{} macro views in {}", views.sclibs.len(), dir.display());
    for line in &views.summaries {
        eprintln!("  {line}");
    }
    for r in &replaced {
        for cell in &r.cells {
            views.black_boxes.push(serde_json::json!({
                "module": cell,
                "parameters": Vec::<String>::new(),
                "ignore": Vec::<String>::new(),
                "cell": cell,
            }));
        }
        let lib = rtl_macros::io_library(&data, kit, r, &dir)?;
        eprintln!(
            "  {}: the adapter {} with the library {}",
            r.module,
            r.adapter,
            lib.display()
        );
        views.sclibs.push(lib);
    }
    let macros = Macros {
        sclibs: views.sclibs,
        black_boxes: views.black_boxes,
        read_only: false,
    };
    Ok((job, macros))
}

fn log_sources(id: &str, job: &Job) {
    eprintln!(
        "{id}: {} sources, {} headers, {} include dirs, {} defines",
        job.sources.len(),
        job.headers.len(),
        job.include_dirs.len(),
        job.defines.len(),
    );
}

/// The child: elaborates `id` of `corpus` and writes the outcome to `out`.
/// With `with_slang_args` false the variant is read without any of the Slang options.
pub(crate) fn one(
    root: &Path,
    corpus: Corpus,
    id: &str,
    out: &Path,
    with_slang_args: bool,
) -> Result<()> {
    let runner = Runner::new()?;
    let (job, macros) = match corpus {
        Corpus::Pulp => (pulp_job(root, id, with_slang_args)?, Macros::default()),
        Corpus::RtlBench => rtl_bench_job(root, id, with_slang_args, &runner, Kit::Sky130)?,
        Corpus::Epfl => {
            let pkg = Corpus::Epfl.package()?;
            let v = super::epfl::variant_of(root, &pkg, id)?;
            (super::epfl::job(&pkg, &v), Macros::default())
        }
    };
    let run = runner.run_with_macros(&job, &macros)?;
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

/// Whether `line` is a diagnostic of severity error as the slang frontend of Yosys prints it:
/// `<file>:<line>: ERROR: <message>`, from the first column.
pub(crate) fn is_yosys_slang_error(line: &str) -> bool {
    let Some((loc, _)) = line.split_once(": ERROR: ") else {
        return false;
    };
    let Some((file, row)) = loc.rsplit_once(':') else {
        return false;
    };
    !row.is_empty()
        && row.bytes().all(|b| b.is_ascii_digit())
        && !file.is_empty()
        && !file.contains(char::is_whitespace)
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
        } else if is_slang_error(line) || is_yosys_slang_error(line) {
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
#[cfg(not(target_os = "macos"))]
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

#[cfg(not(target_os = "macos"))]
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

/// The physical cores of the host, as the system reports them; the logical processor count
/// when it does not.
#[cfg(target_os = "macos")]
pub(crate) fn physical_cores() -> u32 {
    sysinfo::System::physical_core_count()
        .ok()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|&n| n > 0)
        .unwrap_or_else(|| u32::try_from(machine().cores).unwrap_or(1).max(1))
}

/// The host as macOS reports it (there is no `/proc`): the brand of the first processor, the
/// logical processor count, the installed memory and the kernel version; `host_id` is of the
/// host name (macOS has no `/etc/machine-id`).
#[cfg(target_os = "macos")]
pub(crate) fn machine() -> Machine {
    let mut sys = sysinfo::System::new().ok();
    if let Some(s) = sys.as_mut() {
        s.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
        s.refresh_memory();
    }
    let cpu_model = sys
        .as_ref()
        .and_then(|s| s.cpus().first().map(|c| c.brand().trim().to_owned()))
        .unwrap_or_default();
    let cores = sys.as_ref().map_or(0, |s| s.cpus().len() as u64);
    let mem_total_mib = sys.as_ref().map_or(0, sysinfo::System::total_memory) / (1024 * 1024);
    let name = sysinfo::System::host_name().unwrap_or_default();
    Machine {
        host_id: sha256_hex(name.as_bytes())[..16].to_owned(),
        cpu_model,
        cores,
        mem_total_mib,
        kernel: sysinfo::System::kernel_version().unwrap_or_default(),
    }
}

/// The variants to run and the ones skipped, with the reason printed. `manifest` and `corpus`
/// name the corpus in messages and ids.
pub(crate) fn select_in<'a, V: Entry>(
    variants: &'a [V],
    corpus: Corpus,
    ids: &[String],
    max_cells: u64,
    max_size: &str,
) -> Result<(Vec<&'a V>, Vec<Skipped>)> {
    let known: BTreeSet<&str> = variants.iter().map(Entry::id).collect();
    if let Some(bad) = ids.iter().find(|i| !known.contains(i.as_str())) {
        bail!("{bad} is not a variant of {}", corpus.manifest());
    }
    let mut run = Vec::new();
    let mut skipped = Vec::new();
    for v in variants {
        if !ids.is_empty() && !ids.iter().any(|i| i == v.id()) {
            continue;
        }
        let reason = if !v.elaborates() {
            Some("the elaborate target does not apply".to_owned())
        } else if v.cells() > max_cells {
            Some(format!("{} cells is above --max-size {max_size}", v.size()))
        } else {
            None
        };
        match reason {
            Some(reason) => skipped.push(Skipped {
                design_id: corpus.design_id(v.id()),
                reason,
            }),
            None => run.push(v),
        }
    }
    Ok((run, skipped))
}

/// [`select_in`] over the variants of the PULP manifest.
pub(crate) fn select<'a>(
    m: &'a Manifest,
    ids: &[String],
    max_cells: u64,
    max_size: &str,
) -> Result<(Vec<&'a Variant>, Vec<Skipped>)> {
    select_in(&m.variant, Corpus::Pulp, ids, max_cells, max_size)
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

/// The command that runs `id`: our `elaborate-one` writing `json`, or the package's `make`
/// (PULP) with `yosys_dir`. For rtl-bench `yosys_dir` is the Yosys binary and the script that
/// [`yosys_script`] wrote.
fn variant_argv(
    o: &Options,
    id: &str,
    exe: &Path,
    json: &Path,
    yosys_dir: Option<&(String, PathBuf)>,
) -> Vec<String> {
    match (yosys_dir, o.corpus) {
        (None, corpus) => {
            let mut argv = vec![
                exe.to_string_lossy().into_owned(),
                "bench".into(),
                "corpus".into(),
                "elaborate-one".into(),
                "--variant".into(),
                id.to_owned(),
                "--out".into(),
                json.to_string_lossy().into_owned(),
            ];
            if corpus != Corpus::Pulp {
                argv.push("--corpus".into());
                argv.push(corpus.name().into());
            }
            if !o.with_slang_args {
                argv.push("--no-slang-options".into());
            }
            argv
        }
        (Some((bin, script)), Corpus::RtlBench) => vec![
            bin.clone(),
            "-c".into(),
            script.to_string_lossy().into_owned(),
        ],
        // Refused before the sweep: the EPFL corpus has no Yosys elaboration.
        (Some(_), Corpus::Epfl) => Vec::new(),
        (Some((bin, copy)), Corpus::Pulp) => vec![
            "make".into(),
            "-C".into(),
            copy.to_string_lossy().into_owned(),
            "elaborate".into(),
            format!("DESIGN={id}"),
            format!("YOSYS_COMMAND={bin}"),
        ],
    }
}

/// `s` as one Tcl word: a brace-quoted string when it has no brace, backslash or quote that
/// could break it.
fn tcl_word(s: &str) -> Result<String> {
    if s.contains(['{', '}', '\\', '\n']) {
        bail!("{s:?} cannot be passed to Yosys as one word");
    }
    Ok(format!("{{{s}}}"))
}

/// The Yosys script of an rtl-bench variant: `read_slang` with the top, the compilation unit,
/// the language level, the `slang_flags`, the include directories, defines and parameters and
/// the files of the list, in order, then `hierarchy -check` and `stat`, as the PULP flow ends.
/// Paths are absolute, so the script runs from any directory.
pub(crate) fn yosys_script(v: &rtl_bench::Variant, pkg: &Path) -> Result<String> {
    let list = v.file_list(pkg)?;
    let mut args: Vec<String> = vec!["--top".into(), v.top.clone(), "--error-limit=10000".into()];
    if v.single_unit {
        args.push("--single-unit".into());
    }
    if v.language == "sv-2017" {
        args.push("--std=1800-2017".into());
    }
    args.extend(v.slang_flags.iter().cloned());
    for d in &list.include_dirs {
        args.push("-I".into());
        args.push(d.to_string_lossy().into_owned());
    }
    for d in &list.defines {
        args.push("-D".into());
        args.push(d.clone());
    }
    for (k, val) in &v.parameters {
        args.push("-G".into());
        args.push(format!("{k}={val}"));
    }
    args.extend(
        list.sources
            .iter()
            .map(|p| p.to_string_lossy().into_owned()),
    );
    let words = args
        .iter()
        .map(|a| tcl_word(a))
        .collect::<Result<Vec<_>>>()?
        .join(" ");
    Ok(format!(
        "yosys read_slang {words}\nyosys hierarchy -check -top {}\nyosys stat -tech cmos\n",
        tcl_word(&v.top)?
    ))
}

/// Runs one variant within the limits and makes its row. The command runs under the hidden
/// `bench corpus measure` (a fresh process, see `proctree`), which writes the measurement.
fn run_variant(
    root: &Path,
    o: &Options,
    v: &dyn Entry,
    logs: &Path,
    exe: &Path,
    argv: &[String],
) -> Result<Row> {
    let id = v.id();
    let log = logs.join(format!("{id}.log"));
    let json = logs.join(format!("{id}.json"));
    let measured = logs.join(format!("{id}.measure.json"));
    println!("run {id} (cell estimate: {})", v.size());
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
        .args(argv)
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
        design_id: o.corpus.design_id(id),
        cells_estimate: v.cells(),
        status,
        slang_args: v.slang_args().to_vec(),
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
#[allow(
    clippy::too_many_lines,
    reason = "one sequence: load the corpus, set up the tool, run the variants, write the file"
)]
pub(crate) fn run(root: &Path, o: &Options) -> Result<()> {
    let pkg = o.corpus.package()?;
    let manifest = o.corpus.manifest();
    let text = read(&root.join(&manifest))?;
    // The variants to run, the ones skipped, and for rtl-bench and Yosys the script of each.
    let pulp;
    let rtl;
    let epfl;
    let mut scripts: BTreeMap<String, String> = BTreeMap::new();
    let (variants, skipped): (Vec<&dyn Entry>, Vec<Skipped>) = match o.corpus {
        Corpus::Pulp => {
            pulp = Manifest::parse(&text)?;
            if generate(&pkg)? != pulp {
                bail!(
                    "{manifest} differs from the package; run `cargo xtask bench corpus manifest`"
                );
            }
            let (run, skipped) = select_in(
                &pulp.variant,
                o.corpus,
                &o.variants,
                o.max_cells,
                &o.max_size,
            )?;
            // An option without a meaning for our frontend stops the sweep, not the variant.
            for v in &run {
                slang_args::translate(&v.slang_args).with_context(|| v.id.clone())?;
            }
            (run.into_iter().map(|v| v as &dyn Entry).collect(), skipped)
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
            for v in &run {
                rtl_bench::knobs(&v.slang_flags).with_context(|| v.id.clone())?;
                if o.tool == Tool::Yosys {
                    scripts.insert(v.id.clone(), yosys_script(v, &pkg)?);
                }
            }
            (run.into_iter().map(|v| v as &dyn Entry).collect(), skipped)
        }
        Corpus::Epfl => {
            if o.tool == Tool::Yosys {
                bail!("--tool yosys is not offered for the EPFL corpus");
            }
            epfl = super::epfl::load(root, &pkg)?;
            let (run, skipped) = select_in(
                &epfl.variant,
                o.corpus,
                &o.variants,
                o.max_cells,
                &o.max_size,
            )?;
            (run.into_iter().map(|v| v as &dyn Entry).collect(), skipped)
        }
    };
    // Checked before the sweep, which takes long.
    let out_dir = output_dir_of(root, o.corpus, o.dry, o.record)?;
    for s in &skipped {
        println!("skip {}: {}", s.design_id, s.reason);
    }
    let (version, corpus_commit) = match o.corpus {
        Corpus::Epfl => (super::epfl::REPO.to_owned(), super::epfl::COMMIT.to_owned()),
        _ => (
            read(&pkg.join("VERSION"))?.trim().to_owned(),
            read(&pkg.join("SOURCE_COMMIT"))?.trim().to_owned(),
        ),
    };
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
            let copy = match o.corpus {
                Corpus::Pulp => writable_copy(root, &pkg, &version)?,
                Corpus::RtlBench | Corpus::Epfl => PathBuf::new(),
            };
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
    let logs = root.join(o.corpus.logs_dir()).join(&sweep_id);
    std::fs::create_dir_all(&logs)?;
    let exe = std::env::current_exe().context("the xtask binary")?;
    let mut rows = Vec::new();
    for v in variants {
        let json = logs.join(format!("{}.json", v.id()));
        let argv = match (&yosys_dir, scripts.get(v.id())) {
            (Some((bin, _)), Some(script)) => {
                let path = logs.join(format!("{}.tcl", v.id()));
                std::fs::write(&path, script)
                    .with_context(|| format!("cannot write {}", path.display()))?;
                variant_argv(o, v.id(), &exe, &json, Some(&(bin.clone(), path)))
            }
            (yosys, _) => variant_argv(o, v.id(), &exe, &json, yosys.as_ref()),
        };
        rows.push(run_variant(root, o, v, &logs, &exe, &argv)?);
    }
    let sweep = Sweep {
        schema_version: SCHEMA_VERSION,
        id: sweep_id,
        target_id: o.tool.target_id().to_owned(),
        corpus_version: version,
        corpus_commit,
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
    Ok(())
}

#[cfg(test)]
mod tests {
    // macOS has no `/proc` and no `/sys`: the host comes from the system, never zeros (a memory
    // cap of 0 would kill every step at once, and one thread would be the default).
    #[test]
    #[cfg(target_os = "macos")]
    fn the_host_is_read_on_macos() {
        let m = super::machine();
        assert!(m.cores > 0 && m.mem_total_mib > 0, "{m:?}");
        assert!(!m.cpu_model.is_empty() && !m.kernel.is_empty(), "{m:?}");
        assert_eq!(m.host_id.len(), 16);
        let p = u64::from(super::physical_cores());
        assert!(p > 0 && p <= m.cores, "{p} physical of {} logical", m.cores);
    }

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
        assert!(is_yosys_slang_error(
            "../p/a.sv:107: ERROR: expected a declaration name"
        ));
        assert!(!is_yosys_slang_error("ERROR: Design elaboration failed"));
        assert!(!is_yosys_slang_error("  ../p/a.sv:107: ERROR: indented"));
        assert!(!is_yosys_slang_error("a.sv:x: ERROR: not a line"));
        assert!(!is_yosys_slang_error("a.sv:7: Warning: only a warning"));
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
    fn yosys_slang_errors_come_first_with_their_file_and_line() {
        let log = "../p/a.sv:107: ERROR: expected a declaration name\nERROR: Design elaboration failed; see full log for details\n";
        let o = yosys_outcome(log, false);
        assert_eq!(o.status, Some(Status::Error));
        assert_eq!(o.error_codes.get("slang"), Some(&1));
        assert_eq!(o.error_codes.get("yosys"), Some(&1));
        assert_eq!(
            o.first_error.as_deref(),
            Some("../p/a.sv:107: ERROR: expected a declaration name")
        );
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
            sky130_min_ps: None,
            sky130_min_source: None,
            orfs_min_ps: None,
            orfs_min_source: None,
            pnr_relaxed_ps: None,
            pnr_relaxed_source: None,
            technologies: vec![],
            slang_args: vec![],
            macros: vec![],
            targets: targets.iter().map(|t| (*t).to_owned()).collect(),
            blocks: vec![],
        }
    }

    fn options(with_slang_args: bool) -> Options {
        Options {
            corpus: Corpus::Pulp,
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
        let with = variant_argv(&options(true), &v.id, exe, json, None);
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
        let without = variant_argv(&options(false), &v.id, exe, json, None);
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

    fn rtl_variant() -> rtl_bench::Variant {
        rtl_bench::Variant {
            id: "d.v".into(),
            design: "d".into(),
            name: "D".into(),
            description: "d".into(),
            licence: "MIT".into(),
            top: "top".into(),
            language: "sv-2017".into(),
            vhdl_library: None,
            files: "designs/d/synth.f".into(),
            include_dirs: vec!["designs/d/inc".into()],
            defines: std::collections::BTreeMap::from([
                ("SYNTHESIS".to_owned(), String::new()),
                ("W".to_owned(), "8".to_owned()),
            ]),
            single_unit: true,
            slang_flags: vec!["--timescale=1ns/1ps".into()],
            parameters: std::collections::BTreeMap::from([("P".to_owned(), "3".to_owned())]),
            macros: vec![],
            clocks: vec![],
            resets: vec![],
            sky130_period_ps: None,
            asap7_period_ps: None,
            period_source: None,
            sdc: Vec::new(),
            sdc_variables: Vec::new(),
            sdc_skips: Vec::new(),
            sdc_unresolved: Vec::new(),
            cpu_limits: Vec::new(),
            replace: Vec::new(),
            base: None,
            blocks: Vec::new(),
        }
    }

    #[test]
    fn the_yosys_script_of_an_rtl_bench_variant_has_every_input_in_order() {
        let dir = std::env::temp_dir().join(format!("rtlb-ys-{}", std::process::id()));
        let v = rtl_variant();
        std::fs::create_dir_all(dir.join("designs/d")).unwrap();
        std::fs::write(dir.join(&v.files), "a.sv\nb.sv\na.sv\n").unwrap();
        let script = yosys_script(&v, &dir).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let d = dir.display();
        let want = format!(
            "yosys read_slang {{--top}} {{top}} {{--error-limit=10000}} {{--single-unit}} \
             {{--std=1800-2017}} {{--timescale=1ns/1ps}} {{-I}} {{{d}/designs/d/inc}} {{-D}} \
             {{SYNTHESIS}} {{-D}} {{W=8}} {{-G}} {{P=3}} {{{d}/designs/d/a.sv}} \
             {{{d}/designs/d/b.sv}} {{{d}/designs/d/a.sv}}\n\
             yosys hierarchy -check -top {{top}}\nyosys stat -tech cmos\n"
        );
        // A duplicate entry of the list stays: the list is read as it is.
        assert_eq!(script, want);
        assert!(tcl_word("a{b").is_err());
        assert!(tcl_word("a\\b").is_err());
    }

    #[test]
    fn rtl_bench_runs_say_their_corpus_and_the_yosys_command_runs_the_script() {
        let mut o = options(true);
        o.corpus = Corpus::RtlBench;
        let (exe, json) = (Path::new("xtask"), Path::new("a.json"));
        let argv = variant_argv(&o, "d.v", exe, json, None);
        assert_eq!(
            argv[argv.len() - 2..],
            ["--corpus".to_owned(), "rtl-bench".to_owned()]
        );
        let y = ("yosys".to_owned(), PathBuf::from("a.tcl"));
        assert_eq!(
            variant_argv(&o, "d.v", exe, json, Some(&y)),
            ["yosys", "-c", "a.tcl"]
        );
        let vs = [rtl_variant()];
        let (run, skipped) = select_in(&vs, Corpus::RtlBench, &[], 1, "1").unwrap();
        assert_eq!((run.len(), skipped.len()), (1, 0));
        let e = select_in(&vs, Corpus::RtlBench, &["x.y".into()], 1, "1").unwrap_err();
        assert_eq!(
            e.to_string(),
            "x.y is not a variant of bench/corpus/rtl-bench.toml"
        );
    }
}
