//! `bench corpus identity`: the byte identity check and the cost record of the flows.
//!
//! A change that must not change a result (a refactor, the removal of dead code) is proved by
//! running the points below before and after it and comparing what each step wrote:
//!
//! - the checkpoint of every step: the digest of its manifest without the tool version (the
//!   section sizes, the chunk hashes, the high-water marks, the facts) and the checkpoint hash
//!   of the input chain; the alias file of a query step as bytes;
//! - `events.jsonl` of the step, line by line, without the fields of [`EXCLUDED_EVENT_FIELDS`];
//! - `metrics.parquet` of the step, without the metrics [`excluded_metric`] names;
//! - every file the flow wrote under `out/` (the netlist, the DEF, the guides).
//!
//! A file that a step must write and did not, or that cannot be read, fails the run: a missing
//! digest never compares equal. Not covered: the printed output of a step (`--print-output`),
//! whose counters that are no metrics (for example the rebuild counts of `opt.remap_timing`)
//! are checked by their own tests.
//!
//! [`excluded_metric`] and [`EXCLUDED_EVENT_FIELDS`] are the one exclusion list of the pass
//! infrastructure: values that differ between two runs by nature (wall time, memory) or between
//! a resumed and an uninterrupted run (analysis work).
//!
//! The flows call [`capture`] right before they delete the run folders of a variant; it does
//! nothing unless [`set_sink`] was called, which only this command does. The cost record is
//! the CPU time and the peak resident set of the flow at 1 and N threads, one run per side.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::elaborate::{git, load_average, sha256_hex};
use super::pnr;
use super::set::Corpus;

/// Where [`capture`] writes, when set: the folder and the tag of the run (`1`, `8`).
static SINK: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

/// The failures of [`capture`] since the last [`take_errors`].
static ERRORS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The version of the record text.
const VERSION: u32 = 1;

/// The fields of an event that differ between runs by nature. The meter of the payload of
/// `KRN0002` (the work of the analyses of the step that stopped) is the only one: events carry
/// no times.
pub(crate) const EXCLUDED_EVENT_FIELDS: [&str; 1] = ["meter"];

/// Prefixes of metric names whose values differ between a resumed and an uninterrupted run:
/// the work of the analyses (`analysis.*`, from the analysis manager) and the analysis counters
/// that commands write (`opt.buffer.repair.timer.*`).
pub(crate) const EXCLUDED_METRIC_PREFIXES: [&str; 2] = ["analysis.", "opt.buffer.repair.timer."];

/// Suffixes of metric names that are host measurements: wall time and resident set.
pub(crate) const EXCLUDED_METRIC_SUFFIXES: [&str; 5] =
    [".wall_ns", ".wall_s", ".cpu_s", ".rss_kib", ".max_rss_mib"];

/// Whether the metric `name` is left out of the identity check.
pub(crate) fn excluded_metric(name: &str) -> bool {
    EXCLUDED_METRIC_PREFIXES.iter().any(|p| name.starts_with(p))
        || EXCLUDED_METRIC_SUFFIXES.iter().any(|p| name.ends_with(p))
}

/// Prefixes of the metrics that exist at more than one thread only (the work counters of the
/// parallel exact passes of `synth.map`). They are compared between commits at one thread count
/// and left out of the comparison between thread counts.
pub(crate) const THREAD_DEPENDENT_METRIC_PREFIXES: [&str; 1] = ["synth.map.exact_"];

/// What one step wrote, as digests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StepHashes {
    pub step: String,
    /// The content of the checkpoint (without the tool version), or the alias file.
    pub checkpoint: String,
    /// The checkpoint hash of the input chain (empty for a query step with an alias file).
    pub chain: String,
    pub events: String,
    pub metrics: String,
    /// The metrics without those of [`THREAD_DEPENDENT_METRIC_PREFIXES`].
    pub metrics_threads: String,
}

/// What one run of a flow wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PointHashes {
    pub steps: Vec<StepHashes>,
    /// Every file under `out/`, by path, as a digest.
    pub files: BTreeMap<String, String>,
}

/// The CPU time and the peak resident set of one run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct CostRow {
    pub point: String,
    pub threads: u32,
    pub cpu_s: f64,
    pub wall_s: f64,
    pub max_rss_mib: u64,
    pub loadavg_start: String,
    pub loadavg_end: String,
}

/// The identity record: the digests of every point at every thread count.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Record {
    pub version: u32,
    pub commit: String,
    /// `<point>@<threads>` to what the run wrote.
    pub points: BTreeMap<String, PointHashes>,
}

/// The cost record.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Cost {
    pub version: u32,
    pub commit: String,
    pub rows: Vec<CostRow>,
}

/// Makes the flows write the digests of their runs to `dir` (`None`: stop).
pub(crate) fn set_sink(sink: Option<(PathBuf, String)>) {
    if let Ok(mut g) = SINK.lock() {
        *g = sink;
    }
}

/// The failures of [`capture`] since the last call.
pub(crate) fn take_errors() -> Vec<String> {
    ERRORS.lock().map_or_else(
        |poisoned| vec![format!("the error list is poisoned: {poisoned}")],
        |mut errors| std::mem::take(&mut *errors),
    )
}

/// The digest of a checkpoint: its manifest without the tool version, and the input chain hash.
fn checkpoint_digests(path: &Path, scratch: &Path) -> Result<(String, String)> {
    let r = sc_db::checkpoint::Reader::open_copy(path, scratch)
        .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    let mut m = r.manifest().clone();
    m.tool_version.clear();
    // The input chain hash holds the knob values, and one of them is the path of the
    // constraint file in the run folder, so it differs from run to run: it is recorded, not
    // compared.
    let chain = m.hash.to_string();
    m.hash = sc_db::checkpoint::CheckpointHash::root(b"");
    let bytes = m
        .encode()
        .map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
    Ok((sha256_hex(&bytes), chain))
}

/// The digest of the checkpoint of `step` in its run folder `dir` (`run-<step>`): the manifest
/// without the tool version, or the alias file of a query step as bytes. `scratch` is a folder
/// for the copy that the checkpoint reader opens.
///
/// # Errors
/// A checkpoint or alias that is missing or cannot be read.
pub(crate) fn checkpoint_digest_of(dir: &Path, step: &str, scratch: &Path) -> Result<String> {
    let ckpt = dir.join("checkpoints");
    let sckpt = ckpt.join(format!("{step}.sckpt"));
    if sckpt.is_file() {
        return Ok(checkpoint_digests(&sckpt, scratch)?.0);
    }
    let alias = ckpt.join(format!("{step}.alias"));
    let bytes = std::fs::read(&alias)
        .with_context(|| format!("step `{step}` has no checkpoint: {}", alias.display()))?;
    Ok(sha256_hex(&bytes))
}

/// Removes the fields of [`EXCLUDED_EVENT_FIELDS`] from every object that carries the code
/// `KRN0002`.
fn strip_event(v: &mut Value, in_budget_stop: bool) {
    match v {
        Value::Object(o) => {
            let stop = in_budget_stop || o.get("code").and_then(Value::as_str) == Some("KRN0002");
            if stop {
                for f in EXCLUDED_EVENT_FIELDS {
                    o.remove(f);
                }
            }
            for x in o.values_mut() {
                strip_event(x, stop);
            }
        }
        Value::Array(a) => {
            for x in a {
                strip_event(x, in_budget_stop);
            }
        }
        _ => {}
    }
}

/// The lines of `events.jsonl` as compared: every line parsed, stripped and written
/// canonically (keys in order).
pub(crate) fn events_lines(text: &str) -> Result<String> {
    let mut out = String::new();
    for (i, line) in text.lines().enumerate() {
        let mut v: Value =
            serde_json::from_str(line).with_context(|| format!("events.jsonl line {}", i + 1))?;
        strip_event(&mut v, false);
        out.push_str(&serde_json::to_string(&v)?);
        out.push('\n');
    }
    Ok(out)
}

/// The metric rows as compared, one per line (`name`, iteration, value bits and value), without
/// the excluded names, and without the thread-dependent ones when `threads` is false.
pub(crate) fn metrics_lines(
    rows: &[(String, Option<u32>, f64)],
    with_thread_dependent: bool,
) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for (name, iter, value) in rows.iter().filter(|r| {
        !excluded_metric(&r.0)
            && (with_thread_dependent
                || !THREAD_DEPENDENT_METRIC_PREFIXES
                    .iter()
                    .any(|p| r.0.starts_with(p)))
    }) {
        let _ = writeln!(
            out,
            "{name}\t{}\t{:016x}\t{value:e}",
            iter.map_or_else(|| "-".to_owned(), |i| i.to_string()),
            value.to_bits()
        );
    }
    out
}

/// The digests of one step folder `run_dir/run-<step>`. Every file must be there and read.
fn step_hashes(run_dir: &Path, step: &str, scratch: &Path, detail: &Path) -> Result<StepHashes> {
    let dir = run_dir.join(format!("run-{step}"));
    let ckpt = dir.join("checkpoints");
    let sckpt = ckpt.join(format!("{step}.sckpt"));
    let (checkpoint, chain) = if sckpt.is_file() {
        checkpoint_digests(&sckpt, scratch)?
    } else {
        let alias = ckpt.join(format!("{step}.alias"));
        let bytes = std::fs::read(&alias)
            .with_context(|| format!("step `{step}` has no checkpoint: {}", alias.display()))?;
        (sha256_hex(&bytes), String::new())
    };
    // The compared text stays beside the digests, so a difference can be shown.
    let path = dir.join("events.jsonl");
    let events =
        events_lines(&std::fs::read_to_string(&path).with_context(|| path.display().to_string())?)?;
    std::fs::write(detail.join(format!("{step}.events.txt")), &events)?;
    let rows = crate::place::ispd::metrics(&dir)?;
    let metrics = metrics_lines(&rows, true);
    std::fs::write(detail.join(format!("{step}.metrics.txt")), &metrics)?;
    Ok(StepHashes {
        step: step.to_owned(),
        checkpoint,
        chain,
        events: sha256_hex(events.as_bytes()),
        metrics: sha256_hex(metrics.as_bytes()),
        metrics_threads: sha256_hex(metrics_lines(&rows, false).as_bytes()),
    })
}

/// Every file under `dir`, by path relative to it, as a digest.
fn file_digests(dir: &Path) -> Result<BTreeMap<String, String>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) -> Result<()> {
        for e in std::fs::read_dir(dir).with_context(|| dir.display().to_string())? {
            let p = e?.path();
            if p.is_dir() {
                walk(base, &p, out)?;
            } else {
                let rel = p
                    .strip_prefix(base)
                    .unwrap_or(&p)
                    .to_string_lossy()
                    .into_owned();
                let bytes = std::fs::read(&p).with_context(|| p.display().to_string())?;
                out.insert(rel, sha256_hex(&bytes));
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out)?;
    Ok(out)
}

/// The digests of the run folders of `run_dir`, with the texts kept in `detail`.
fn point_hashes(run_dir: &Path, steps: &[&str], detail: &Path) -> Result<PointHashes> {
    let scratch = tempfile::tempdir()?;
    std::fs::create_dir_all(detail)?;
    let steps = steps
        .iter()
        .map(|s| step_hashes(run_dir, s, scratch.path(), detail))
        .collect::<Result<Vec<_>>>()?;
    Ok(PointHashes {
        steps,
        files: file_digests(&run_dir.join("out"))?,
    })
}

/// Writes the digests of the run folders of `run_dir` to the sink under `label`, when a sink is
/// set. Called by the flows before they delete the folders. `steps` is the flow in order. A
/// failure is kept for [`take_errors`], and the command fails on it.
pub(crate) fn capture(label: &str, run_dir: &Path, steps: &[&str]) {
    let Some((dir, tag)) = SINK.lock().ok().and_then(|g| g.clone()) else {
        return;
    };
    let name = format!("{}@{tag}", label.replace('/', "_"));
    let result = point_hashes(run_dir, steps, &dir.join(&name)).and_then(|point| {
        std::fs::write(
            dir.join(format!("{name}.json")),
            serde_json::to_string_pretty(&point)?,
        )
        .map_err(Into::into)
    });
    if let Err(e) = result
        && let Ok(mut errs) = ERRORS.lock()
    {
        errs.push(format!("{label}: {e:#}"));
    }
}

/// The differences between a base and a new record, as lines; empty when equal. A point or a
/// step on one side only is a difference.
pub(crate) fn compare(base: &Record, new: &Record) -> Vec<String> {
    let mut out = Vec::new();
    for (key, b) in &base.points {
        let Some(n) = new.points.get(key) else {
            out.push(format!("{key}: not run"));
            continue;
        };
        if let Some(d) = compare_point(b, n, false) {
            out.push(format!("{key}: {d}"));
        }
    }
    for key in new.points.keys().filter(|k| !base.points.contains_key(*k)) {
        out.push(format!("{key}: not in the base"));
    }
    out
}

/// The first difference between two runs of one point. `threads`: the runs are at different
/// thread counts, so the thread-dependent metrics are left out.
fn compare_point(b: &PointHashes, n: &PointHashes, threads: bool) -> Option<String> {
    for (i, bs) in b.steps.iter().enumerate() {
        let Some(ns) = n.steps.get(i) else {
            return Some(format!("step `{}` missing", bs.step));
        };
        if bs.step != ns.step {
            return Some(format!(
                "step `{}` is `{}` in the new run",
                bs.step, ns.step
            ));
        }
        let metrics = if threads {
            (&bs.metrics_threads, &ns.metrics_threads)
        } else {
            (&bs.metrics, &ns.metrics)
        };
        for (what, same) in [
            ("checkpoint", bs.checkpoint == ns.checkpoint),
            ("chain hash", bs.chain == ns.chain),
            ("events", bs.events == ns.events),
            ("metrics", metrics.0 == metrics.1),
        ] {
            if !same {
                return Some(format!("step `{}`: the {what} differs", bs.step));
            }
        }
    }
    if n.steps.len() > b.steps.len() {
        return Some(format!("step `{}` is new", n.steps[b.steps.len()].step));
    }
    for (f, d) in &b.files {
        match n.files.get(f) {
            None => return Some(format!("the file `{f}` is missing")),
            Some(e) if e != d => return Some(format!("the file `{f}` differs")),
            Some(_) => {}
        }
    }
    n.files
        .keys()
        .find(|f| !b.files.contains_key(*f))
        .map(|f| format!("the file `{f}` is new"))
}

/// The base without the points that were not asked for: of the `labels`, at 1 and `n` threads.
pub(crate) fn selected(base: &Record, labels: &[String], n: u32) -> Record {
    let keys: Vec<String> = labels
        .iter()
        .flat_map(|l| [format!("{l}@1"), format!("{l}@{n}")])
        .collect();
    Record {
        version: base.version,
        commit: base.commit.clone(),
        points: base
            .points
            .iter()
            .filter(|(k, _)| keys.contains(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    }
}

/// The thread count must not change the checkpoints, the events, the files or the metrics but
/// those of [`THREAD_DEPENDENT_METRIC_PREFIXES`]. A missing point is a difference.
pub(crate) fn thread_differences(rec: &Record, label: &str, a: u32, b: u32) -> Option<String> {
    let get = |t: u32| rec.points.get(&format!("{label}@{t}"));
    let (Some(x), Some(y)) = (get(a), get(b)) else {
        return Some(format!("{label}: no digests at {a} or {b} threads"));
    };
    compare_point(x, y, true).map(|d| format!("{label}: {a} and {b} threads: {d}"))
}

/// The first line that differs between two compared texts, with its number.
pub(crate) fn first_line_difference(left: &str, right: &str) -> String {
    let (mut lines_left, mut lines_right) = (left.lines(), right.lines());
    let mut number = 0;
    loop {
        number += 1;
        match (lines_left.next(), lines_right.next()) {
            (Some(one), Some(other)) if one == other => {}
            (None, None) => return "same lines".to_owned(),
            (one, other) => {
                return format!(
                    "line {number}: `{}` and `{}`",
                    one.unwrap_or("<end>"),
                    other.unwrap_or("<end>")
                );
            }
        }
    }
}

/// For every step whose events differ between 1 and `n` threads, the first differing line,
/// read from the texts the flows kept in `work`.
fn thread_details(work: &Path, rec: &Record, point: (&str, u64), n: u32) -> Vec<String> {
    let label = front_label(point.0, point.1);
    let (Some(a), Some(b)) = (
        rec.points.get(&format!("{label}@1")),
        rec.points.get(&format!("{label}@{n}")),
    ) else {
        return Vec::new();
    };
    let folder = |t: u32| {
        work.join(format!("{}-{}-{t}", point.0, point.1))
            .join(format!("{}@{t}", label.replace('/', "_")))
    };
    let read =
        |t: u32, file: &str| std::fs::read_to_string(folder(t).join(file)).unwrap_or_default();
    a.steps
        .iter()
        .zip(&b.steps)
        .filter(|(x, y)| x.events != y.events)
        .map(|(x, _)| {
            let file = format!("{}.events.txt", x.step);
            format!(
                "{label}: step `{}` events, 1 and {n} threads, {}",
                x.step,
                first_line_difference(&read(1, &file), &read(n, &file))
            )
        })
        .collect()
}

/// Reads the records the flows wrote to the sink folder into `point@tag` keys.
pub(crate) fn read_sink(dir: &Path) -> Result<BTreeMap<String, PointHashes>> {
    let mut out = BTreeMap::new();
    for e in std::fs::read_dir(dir).with_context(|| dir.display().to_string())? {
        let p = e?.path();
        if p.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let text = std::fs::read_to_string(&p).with_context(|| p.display().to_string())?;
        out.insert(stem.to_owned(), serde_json::from_str(&text)?);
    }
    Ok(out)
}

/// The points of the check: variant, kit and the target period of the front run in ps.
pub(crate) const POINTS: [(&str, u64); 3] = [
    ("ibex.minimal", 8000),
    ("cvfpu.fp32_fma", 20000),
    ("serial_link.default", 3500),
];

/// The label a flow gives a front run of `variant` at `ps`.
pub(crate) fn front_label(variant: &str, ps: u64) -> String {
    format!("{variant}/front-at-{ps}")
}

/// Loads a record.
pub(crate) fn load<T: for<'de> Deserialize<'de>>(path: &Path) -> Result<T> {
    let text = std::fs::read_to_string(path).with_context(|| path.display().to_string())?;
    serde_json::from_str(&text).with_context(|| path.display().to_string())
}

/// Writes a record as JSON with a final newline.
pub(crate) fn store<T: Serialize>(path: &Path, v: &T) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(path, serde_json::to_string_pretty(v)? + "\n")
        .with_context(|| path.display().to_string())
}

/// The commit of the tree, with `.dirty` for a tree with changes to tracked files.
pub(crate) fn commit(root: &Path) -> String {
    let head = git(root, &["rev-parse", "HEAD"]);
    let dirty = !git(root, &["status", "--porcelain", "--untracked-files=no"]).is_empty();
    format!("{head}{}", if dirty { ".dirty" } else { "" })
}

/// A cost row from the sweep row of a run.
pub(crate) fn cost_row(
    point: &str,
    run: &super::pnr::ThreadRun,
    load: (String, String),
) -> CostRow {
    CostRow {
        point: point.to_owned(),
        threads: run.threads,
        cpu_s: run.cpu_s,
        wall_s: run.wall_s,
        max_rss_mib: run.max_rss_mib,
        loadavg_start: load.0,
        loadavg_end: load.1,
    }
}

/// Fails with all differences of `lines`.
pub(crate) fn fail_on(lines: &[String], what: &str) -> Result<()> {
    if lines.is_empty() {
        return Ok(());
    }
    bail!("{what}:\n  {}", lines.join("\n  "))
}

/// The arguments of the command.
pub(crate) struct Args {
    pub threads: u32,
    pub variants: Vec<String>,
    pub out: Option<PathBuf>,
    pub against: Option<PathBuf>,
    pub cost_out: Option<PathBuf>,
    pub help_examples: bool,
    /// Keep the compared texts and digests of every run here (default: a temporary folder).
    pub details: Option<PathBuf>,
}

/// The options of one front run of `variant` at `ps` ps and `threads` threads, as
/// `bench corpus pnr --front-at` takes them.
fn options(variant: &str, ps: u64, threads: u32, logs: &Path) -> pnr::Options {
    pnr::Options {
        corpus: Corpus::Pulp,
        variants: vec![variant.to_owned()],
        max_cells: u64::MAX,
        max_size: "no limit".to_owned(),
        cpu_limit_s: None,
        mem_cap_mib: None,
        jobs: 1,
        dry: false,
        record: false,
        kit: super::kit::Kit::Sky130,
        threads,
        compare: false,
        extra_sets: Vec::new(),
        stop_after: None,
        front: pnr::FrontMode::FrontAt,
        front_at: vec![ps],
        margin: pnr::Margin::Meet,
        flow: pnr::Flow::Ours,
        keep_steps: Vec::new(),
        logs: Some(logs.to_owned()),
        period_ps: None,
        macro_def: None,
        macro_placer: None,
        timing_steps: pnr::TIMING_STEPS.map(str::to_owned).to_vec(),
        buffer_order: pnr::BufferOrder::Synthesis,
        rtl_trace: None,
        summary: None,
    }
}

/// The folder of the logs and run folders of every run. It is fixed, because its path is in the
/// checkpoints and the events (the constraint file of the flow), so two runs compare only from
/// the same path.
const LOGS: &str = "/var/tmp/sc-identity-logs";

/// The lock file of [`LOGS`]: two runs at once would delete each other's folders.
struct Lock(PathBuf);

impl Lock {
    fn take() -> Result<Lock> {
        let path = PathBuf::from(format!("{LOGS}.lock"));
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut f) => {
                use std::io::Write as _;
                writeln!(f, "{}", std::process::id())?;
                Ok(Lock(path))
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => bail!(
                "another identity run holds {}; if none runs, delete the file",
                path.display()
            ),
            Err(e) => Err(e).with_context(|| path.display().to_string()),
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Runs the points at 1 and `args.threads` threads and checks and stores what the arguments say.
pub(crate) fn run(root: &Path, args: &Args) -> Result<()> {
    if args.threads < 2 {
        bail!("--threads must be 2 or more: the check compares 1 thread with N");
    }
    let points: Vec<(&str, u64)> = POINTS
        .iter()
        .copied()
        .filter(|(v, _)| args.variants.is_empty() || args.variants.iter().any(|a| a == v))
        .collect();
    if points.is_empty() {
        bail!(
            "no point: the variants are {}",
            POINTS.map(|p| p.0).join(", ")
        );
    }
    let temp = tempfile::tempdir().context("the folder of the digests")?;
    let work: &Path = args.details.as_deref().unwrap_or_else(|| temp.path());
    let _lock = Lock::take()?;
    let logs = PathBuf::from(LOGS);
    let mut record = Record {
        version: VERSION,
        commit: commit(root),
        points: BTreeMap::new(),
    };
    let mut cost = Cost {
        version: VERSION,
        commit: record.commit.clone(),
        rows: Vec::new(),
    };
    let mut diffs = Vec::new();
    for threads in [1, args.threads] {
        for (variant, ps) in &points {
            let (row, errors, hashes) = one_run(root, work, (variant, *ps), threads, &logs)?;
            let label = front_label(variant, *ps);
            cost.rows.push(row);
            diffs.extend(
                errors
                    .into_iter()
                    .map(|e| format!("{label}@{threads}: {e}")),
            );
            record.points.insert(format!("{label}@{threads}"), hashes);
        }
    }
    for (variant, ps) in &points {
        let label = front_label(variant, *ps);
        diffs.extend(thread_differences(&record, &label, 1, args.threads));
        diffs.extend(thread_details(work, &record, (variant, *ps), args.threads));
    }
    if let Some(p) = &args.out {
        store(p, &record)?;
        println!("wrote {}", p.display());
    }
    if let Some(p) = &args.cost_out {
        store(p, &cost)?;
        println!("wrote {}", p.display());
    }
    print!("{}", cost_table(&cost));
    if let Some(p) = &args.against {
        let labels: Vec<String> = points.iter().map(|(v, ps)| front_label(v, *ps)).collect();
        let base = selected(&load(p)?, &labels, args.threads);
        diffs.extend(compare(&base, &record));
    }
    if args.help_examples {
        crate::help_examples::run(root, false, false)
            .context("help-examples differs from the recorded output")?;
    }
    fail_on(&diffs, "the identity check found differences")?;
    println!("identity: {} points, digests equal", record.points.len());
    Ok(())
}

/// Runs one point at one thread count with the sink set. Gives the cost row, the failures of
/// the capture and the digests of the run (one folder per run, so one file).
fn one_run(
    root: &Path,
    work: &Path,
    point: (&str, u64),
    threads: u32,
    logs: &Path,
) -> Result<(CostRow, Vec<String>, PointHashes)> {
    let (variant, ps) = point;
    let tag = format!("{threads}");
    let dir = work.join(format!("{variant}-{ps}-{tag}"));
    let _ = std::fs::remove_dir_all(logs);
    let _ = std::fs::remove_dir_all(&dir);
    let before = sweep_files(root)?;
    set_sink(Some((dir.clone(), tag)));
    let load_start = load_average();
    let sweep = pnr::run(root, &options(variant, ps, threads, logs));
    set_sink(None);
    let errors = take_errors();
    sweep.with_context(|| format!("{variant} at {ps} ps, {threads} threads"))?;
    // The result file of this run is the one that was not there before. It is deleted: the
    // grade of the fronts reads the newest file of this folder.
    let file = sweep_files(root)?
        .into_iter()
        .find(|f| !before.contains(f))
        .context("the run wrote no result file")?;
    let sweep = pnr::Sweep::parse(&std::fs::read_to_string(&file)?)?;
    std::fs::remove_file(&file)?;
    let row = sweep
        .rows
        .first()
        .with_context(|| format!("{variant}: the sweep has no row"))?;
    if row.status.as_str() != "ok" {
        bail!(
            "{variant} at {ps} ps, {threads} threads: {} at step `{}`: {}",
            row.status.as_str(),
            row.failed_step.as_deref().unwrap_or("-"),
            row.first_error.as_deref().unwrap_or("-")
        );
    }
    let run = row
        .runs
        .first()
        .with_context(|| format!("{variant}: the row has no run"))?;
    let cost = cost_row(&front_label(variant, ps), run, (load_start, load_average()));
    let hashes = read_sink(&dir)?
        .into_values()
        .next()
        .with_context(|| format!("{variant} at {ps} ps, {threads} threads: no digests written"))?;
    Ok((cost, errors, hashes))
}

/// The result files of the front runs of ours (`<stamp>-sc-frontat-sky130.json`) under the
/// scratch folder of the corpus.
fn sweep_files(root: &Path) -> Result<Vec<PathBuf>> {
    let dir = root.join(Corpus::Pulp.scratch_dir()).join(pnr::target_for(
        pnr::Flow::Ours,
        super::kit::Kit::Sky130,
        pnr::FrontMode::FrontAt,
    ));
    if !dir.is_dir() {
        return Ok(Vec::new());
    }
    Ok(std::fs::read_dir(&dir)
        .with_context(|| dir.display().to_string())?
        .flatten()
        .map(|e| e.path())
        .collect())
}

/// The cost rows as a table.
fn cost_table(c: &Cost) -> String {
    use std::fmt::Write as _;
    let mut s = String::from("point  threads  cpu_s  wall_s  max_rss_mib  load\n");
    for r in &c.rows {
        let _ = writeln!(
            s,
            "{} {} {:.1} {:.1} {} {}..{}",
            r.point, r.threads, r.cpu_s, r.wall_s, r.max_rss_mib, r.loadavg_start, r.loadavg_end
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(name: &str, c: &str) -> StepHashes {
        StepHashes {
            step: name.to_owned(),
            checkpoint: c.to_owned(),
            chain: "h".to_owned(),
            events: "e".to_owned(),
            metrics: "m".to_owned(),
            metrics_threads: "t".to_owned(),
        }
    }

    fn point(steps: Vec<StepHashes>, file: &str) -> PointHashes {
        PointHashes {
            steps,
            files: BTreeMap::from([("netlist.v".to_owned(), file.to_owned())]),
        }
    }

    fn rec(points: &[(&str, PointHashes)]) -> Record {
        Record {
            version: VERSION,
            commit: String::new(),
            points: points
                .iter()
                .map(|(k, p)| ((*k).to_owned(), p.clone()))
                .collect(),
        }
    }

    #[test]
    fn exclusion_list_names_host_measurements_and_analysis_work_only() {
        for n in [
            "analysis.timer.work",
            "opt.buffer.repair.timer.builds",
            "route.detailed.repair.wall_ns",
            "route.detailed.mem.global.rss_kib",
        ] {
            assert!(excluded_metric(n), "{n}");
        }
        for n in [
            "synth.map.area_um2",
            "synth.wallace.cells",
            "route.detailed.ctr.phase.count",
            "opt.remap_timing.table_rebuilds",
            "wall_clock_cells",
        ] {
            assert!(!excluded_metric(n), "{n}");
        }
    }

    #[test]
    fn metrics_lines_drop_excluded_names_and_see_value_bits() {
        let rows = |wall: f64, area: f64| {
            vec![
                ("x.area".to_owned(), None, area),
                ("x.wall_s".to_owned(), None, wall),
            ]
        };
        assert_eq!(
            metrics_lines(&rows(9.0, 1.5), true),
            metrics_lines(&rows(10.0, 1.5), true)
        );
        assert_ne!(
            metrics_lines(&rows(9.0, 1.5), true),
            metrics_lines(&rows(9.0, 1.500_000_000_000_000_2), true)
        );
        assert_ne!(
            metrics_lines(&rows(9.0, 0.0), true),
            metrics_lines(&rows(9.0, -0.0), true)
        );
    }

    #[test]
    fn thread_dependent_metrics_are_left_out_of_the_thread_lines_only() {
        let a = vec![("synth.map.area".to_owned(), None, 1.0)];
        let mut b = a.clone();
        b.push(("synth.map.exact_1_visits".to_owned(), None, 5.0));
        assert_ne!(metrics_lines(&a, true), metrics_lines(&b, true));
        assert_eq!(metrics_lines(&a, false), metrics_lines(&b, false));
    }

    #[test]
    fn events_lines_drop_only_the_meter_of_a_budget_stop() {
        let stop = |meter: u64, work: u64| {
            format!(
                r#"{{"step":"s","diagnostic":{{"code":"KRN0002","meter":{meter},"work":{work}}}}}"#
            )
        };
        assert_eq!(
            events_lines(&stop(1, 5)).unwrap(),
            events_lines(&stop(2, 5)).unwrap()
        );
        assert_ne!(
            events_lines(&stop(1, 5)).unwrap(),
            events_lines(&stop(1, 6)).unwrap()
        );
        let other = |code: &str, meter: u64| {
            format!(r#"{{"step":"s","diagnostic":{{"code":"{code}","meter":{meter}}}}}"#)
        };
        assert_ne!(
            events_lines(&other("SYN0001", 1)).unwrap(),
            events_lines(&other("SYN0001", 2)).unwrap()
        );
        assert_ne!(
            events_lines(&other("SYN0001", 1)).unwrap(),
            events_lines(&other("SYN0002", 1)).unwrap()
        );
        assert!(events_lines("{not json").is_err());
    }

    #[test]
    fn compare_names_the_first_differing_step_and_file() {
        let base = rec(&[("p@1", point(vec![step("a", "1"), step("b", "2")], "v"))]);
        assert_eq!(compare(&base, &base.clone()), Vec::<String>::new());
        let edit = |f: &dyn Fn(&mut PointHashes)| {
            let mut r = base.clone();
            f(r.points.get_mut("p@1").unwrap());
            compare(&base, &r)
        };
        assert_eq!(
            edit(&|p| p.steps[1].metrics = "x".into()),
            ["p@1: step `b`: the metrics differs"]
        );
        assert_eq!(
            edit(&|p| p.steps[0].chain = "x".into()),
            ["p@1: step `a`: the chain hash differs"]
        );
        assert_eq!(
            edit(&|p| p.steps[0].events = "x".into()),
            ["p@1: step `a`: the events differs"]
        );
        assert_eq!(
            edit(&|p| p.steps[0].checkpoint = "x".into()),
            ["p@1: step `a`: the checkpoint differs"]
        );
        assert_eq!(
            edit(&|p| drop(p.files.insert("netlist.v".into(), "w".into()))),
            ["p@1: the file `netlist.v` differs"]
        );
        assert_eq!(
            edit(&|p| drop(p.files.remove("netlist.v"))),
            ["p@1: the file `netlist.v` is missing"]
        );
        assert_eq!(
            edit(&|p| drop(p.files.insert("front.def".into(), "d".into()))),
            ["p@1: the file `front.def` is new"]
        );
        assert_eq!(edit(&|p| drop(p.steps.pop())), ["p@1: step `b` missing"]);
        assert_eq!(
            edit(&|p| p.steps.push(step("c", "3"))),
            ["p@1: step `c` is new"]
        );
        assert_eq!(compare(&base, &Record::default()), ["p@1: not run"]);
        assert_eq!(compare(&Record::default(), &base), ["p@1: not in the base"]);
    }

    #[test]
    fn a_point_missing_at_the_new_thread_count_is_a_difference() {
        let p = point(vec![step("a", "1")], "v");
        let base = rec(&[("x@1", p.clone()), ("x@8", p.clone()), ("y@1", p.clone())]);
        // Only the asked-for label, at the two thread counts.
        let want = selected(&base, &["x".to_owned()], 8);
        assert_eq!(want.points.keys().collect::<Vec<_>>(), ["x@1", "x@8"]);
        // A run that lost its 8-thread digests is reported, not skipped.
        let new = rec(&[("x@1", p)]);
        assert_eq!(compare(&want, &new), ["x@8: not run"]);
        assert!(
            thread_differences(&new, "x", 1, 8)
                .unwrap()
                .contains("no digests")
        );
    }

    #[test]
    fn thread_differences_ignore_thread_dependent_metrics_but_not_the_rest() {
        let mut a = point(vec![step("a", "1")], "v");
        let mut b = a.clone();
        b.steps[0].metrics = "other".into();
        assert!(thread_differences(&rec(&[("x@1", a.clone()), ("x@8", b)]), "x", 1, 8).is_none());
        a.steps[0].metrics_threads = "u".into();
        let r = rec(&[("x@1", a), ("x@8", point(vec![step("a", "1")], "v"))]);
        assert!(
            thread_differences(&r, "x", 1, 8)
                .unwrap()
                .contains("metrics")
        );
    }

    #[test]
    fn a_step_folder_without_its_files_is_an_error_and_not_an_empty_digest() {
        let t = tempfile::tempdir().unwrap();
        let detail = t.path().join("detail");
        std::fs::create_dir_all(&detail).unwrap();
        // No folder at all.
        assert!(step_hashes(t.path(), "a", t.path(), &detail).is_err());
        // An alias and the events, but no metrics.
        let dir = t.path().join("run-a");
        std::fs::create_dir_all(dir.join("checkpoints")).unwrap();
        std::fs::write(dir.join("checkpoints/a.alias"), "x\ny\nz\n").unwrap();
        std::fs::write(dir.join("events.jsonl"), "{\"step\":\"a\"}\n").unwrap();
        assert!(step_hashes(t.path(), "a", t.path(), &detail).is_err());
        // An events file that does not parse.
        std::fs::write(dir.join("events.jsonl"), "{oops\n").unwrap();
        assert!(step_hashes(t.path(), "a", t.path(), &detail).is_err());
    }

    #[test]
    fn file_digests_cover_every_file_below_out() {
        let t = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(t.path().join("sub")).unwrap();
        std::fs::write(t.path().join("netlist.v"), "a").unwrap();
        std::fs::write(t.path().join("sub/front.def"), "b").unwrap();
        let d = file_digests(t.path()).unwrap();
        assert_eq!(d.keys().collect::<Vec<_>>(), ["netlist.v", "sub/front.def"]);
        assert_ne!(d["netlist.v"], d["sub/front.def"]);
        assert!(file_digests(&t.path().join("none")).is_err());
    }

    #[test]
    fn read_sink_reads_the_json_files_only() {
        let t = tempfile::tempdir().unwrap();
        let p = point(vec![step("a", "1")], "v");
        std::fs::write(
            t.path().join("x@1.json"),
            serde_json::to_string(&p).unwrap(),
        )
        .unwrap();
        std::fs::create_dir_all(t.path().join("x@1")).unwrap();
        std::fs::write(t.path().join("x@1/a.events.txt"), "t").unwrap();
        let got = read_sink(t.path()).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got["x@1"], p);
    }

    #[test]
    fn first_line_difference_names_the_line() {
        assert_eq!(first_line_difference("a\nb\n", "a\nb\n"), "same lines");
        assert_eq!(
            first_line_difference("a\nb\n", "a\nc\n"),
            "line 2: `b` and `c`"
        );
        assert_eq!(
            first_line_difference("a\n", "a\nb\n"),
            "line 2: `<end>` and `b`"
        );
    }
}
