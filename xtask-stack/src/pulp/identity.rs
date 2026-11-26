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
//! - the post-synthesis Verilog of the flow.
//!
//! [`excluded_metric`] and [`EXCLUDED_EVENT_FIELDS`] are the one exclusion list of the pass
//! infrastructure: values that differ between two runs by nature (wall time, memory, phase
//! times) or between a resumed and an uninterrupted run (analysis work). The resume equality
//! test of the analysis manager reads the same list.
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

/// Where [`capture`] writes, when set: the folder and the tag of the run (`t1`, `t8`).
static SINK: Mutex<Option<(PathBuf, String)>> = Mutex::new(None);

/// The version of the manifest text.
const VERSION: u32 = 1;

/// The fields of an event that differ between runs by nature. The meter of the payload of
/// `KRN0002` (the work of the analyses of the step that stopped) is the only one: events carry
/// no times.
pub(crate) const EXCLUDED_EVENT_FIELDS: [&str; 1] = ["meter"];

/// Prefixes of metric names whose values differ between runs or between a resumed and an
/// uninterrupted run: the work of the analyses (`analysis.*`, from the analysis manager) and the
/// analysis counters that commands write (`opt.buffer.repair.timer.*`, the rebuild counts of
/// `opt.remap_timing`).
pub(crate) const EXCLUDED_METRIC_PREFIXES: [&str; 3] = [
    "analysis.",
    "opt.buffer.repair.timer.",
    "opt.remap_timing.timer_rebuilds",
];

/// Parts of metric names that mark a host measurement: wall and CPU time, resident set, phase
/// times.
pub(crate) const EXCLUDED_METRIC_PARTS: [&str; 6] =
    ["wall", "cpu_s", "rss", "phase", "elapsed", "_ms"];

/// Whether the metric `name` is left out of the identity check.
pub(crate) fn excluded_metric(name: &str) -> bool {
    EXCLUDED_METRIC_PREFIXES.iter().any(|p| name.starts_with(p))
        || EXCLUDED_METRIC_PARTS.iter().any(|p| name.contains(p))
}

/// What one step wrote, as digests.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StepHashes {
    pub step: String,
    /// The content of the checkpoint (without the tool version), or the alias file.
    pub checkpoint: Option<String>,
    /// The checkpoint hash of the input chain. Recorded for reading; it holds the knob values,
    /// among them the path of the constraint file of the run folder, so it is not compared.
    pub chain: Option<String>,
    pub events: Option<String>,
    pub metrics: Option<String>,
}

/// What one run of a flow wrote.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PointHashes {
    pub steps: Vec<StepHashes>,
    /// The Verilog of the last step that wrote one.
    pub verilog: Option<String>,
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
        let mut v: Value = serde_json::from_str(line)
            .with_context(|| format!("events.jsonl line {}", i + 1))?;
        strip_event(&mut v, false);
        out.push_str(&serde_json::to_string(&v)?);
        out.push('\n');
    }
    Ok(out)
}

/// The metric rows as compared, one per line (`name`, iteration, value bits and value), without
/// the excluded names.
pub(crate) fn metrics_lines(rows: &[(String, Option<u32>, f64)]) -> String {
    use std::fmt::Write as _;
    let mut out = String::new();
    for (name, iter, value) in rows.iter().filter(|r| !excluded_metric(&r.0)) {
        let _ = writeln!(
            out,
            "{name}\t{}\t{:016x}\t{value:e}",
            iter.map_or_else(|| "-".to_owned(), |i| i.to_string()),
            value.to_bits()
        );
    }
    out
}

/// The digests of one step folder `run_dir/run-<step>`. A missing file is `None`.
fn step_hashes(run_dir: &Path, step: &str, scratch: &Path, detail: &Path) -> StepHashes {
    let dir = run_dir.join(format!("run-{step}"));
    let mut out = StepHashes {
        step: step.to_owned(),
        ..StepHashes::default()
    };
    let ckpt = dir.join("checkpoints");
    if let Ok((content, chain)) = checkpoint_digests(&ckpt.join(format!("{step}.sckpt")), scratch)
    {
        out.checkpoint = Some(content);
        out.chain = Some(chain);
    } else if let Ok(bytes) = std::fs::read(ckpt.join(format!("{step}.alias"))) {
        out.checkpoint = Some(sha256_hex(&bytes));
    }
    // The compared text stays beside the digests, so a difference can be shown.
    let events = std::fs::read_to_string(dir.join("events.jsonl"))
        .ok()
        .and_then(|t| events_lines(&t).ok());
    if let Some(t) = &events {
        let _ = std::fs::write(detail.join(format!("{step}.events.txt")), t);
        out.events = Some(sha256_hex(t.as_bytes()));
    }
    if let Ok(rows) = crate::place::ispd::metrics(&dir) {
        let t = metrics_lines(&rows);
        let _ = std::fs::write(detail.join(format!("{step}.metrics.txt")), &t);
        out.metrics = Some(sha256_hex(t.as_bytes()));
    }
    out
}

/// Writes the digests of the run folders of `run_dir` to the sink under `label`, when a sink is
/// set. Called by the flows before they delete the folders. `steps` is the flow in order. A
/// failure is printed and leaves the file out, which the comparison reports.
pub(crate) fn capture(label: &str, run_dir: &Path, steps: &[&str]) {
    let Some((dir, tag)) = SINK.lock().ok().and_then(|g| g.clone()) else {
        return;
    };
    let result = (|| -> Result<()> {
        let scratch = tempfile::tempdir()?;
        let name = format!("{}@{tag}", label.replace('/', "_"));
        let detail = dir.join(&name);
        std::fs::create_dir_all(&detail)?;
        let steps: Vec<StepHashes> = steps
            .iter()
            .map(|s| step_hashes(run_dir, s, scratch.path(), &detail))
            .collect();
        let verilog = std::fs::read(run_dir.join("out/netlist.v"))
            .ok()
            .map(|b| sha256_hex(&b));
        let point = PointHashes { steps, verilog };
        std::fs::create_dir_all(&dir)?;
        std::fs::write(
            dir.join(format!("{name}.json")),
            serde_json::to_string_pretty(&point)?,
        )?;
        Ok(())
    })();
    if let Err(e) = result {
        println!("identity: {label}: {e:#}");
    }
}

/// The first difference between a base and a new record, as lines; empty when equal. A point
/// or a step on one side only is a difference, and so is a step without a digest on one side.
pub(crate) fn compare(base: &Record, new: &Record) -> Vec<String> {
    let mut out = Vec::new();
    for (key, b) in &base.points {
        let Some(n) = new.points.get(key) else {
            out.push(format!("{key}: not run"));
            continue;
        };
        if let Some(d) = compare_point(b, n) {
            out.push(format!("{key}: {d}"));
        }
    }
    for key in new.points.keys().filter(|k| !base.points.contains_key(*k)) {
        out.push(format!("{key}: not in the base"));
    }
    out
}

fn compare_point(b: &PointHashes, n: &PointHashes) -> Option<String> {
    compare_point_with(b, n, true)
}

fn compare_point_with(b: &PointHashes, n: &PointHashes, metrics: bool) -> Option<String> {
    for (i, bs) in b.steps.iter().enumerate() {
        let Some(ns) = n.steps.get(i) else {
            return Some(format!("step `{}` missing", bs.step));
        };
        if bs.step != ns.step {
            return Some(format!("step `{}` is `{}` in the new run", bs.step, ns.step));
        }
        for (what, x, y) in [
            ("checkpoint", &bs.checkpoint, &ns.checkpoint),
            ("events", &bs.events, &ns.events),
            ("metrics", &bs.metrics, &ns.metrics),
        ] {
            if x != y && (metrics || what != "metrics") {
                return Some(format!("step `{}`: the {what} differs", bs.step));
            }
        }
    }
    if n.steps.len() > b.steps.len() {
        return Some(format!("step `{}` is new", n.steps[b.steps.len()].step));
    }
    (b.verilog != n.verilog).then(|| "the Verilog differs".to_owned())
}

/// The thread count must not change the checkpoints, the events or the Verilog. The metrics are
/// left out: `synth.map.exact_*` (work counters of the parallel exact passes) exist only at more
/// than one thread, so they are compared between commits at one thread count, not between
/// thread counts.
pub(crate) fn thread_differences(rec: &Record, label: &str, a: u32, b: u32) -> Option<String> {
    let (x, y) = (
        rec.points.get(&format!("{label}@{a}"))?,
        rec.points.get(&format!("{label}@{b}"))?,
    );
    compare_point_with(x, y, false).map(|d| format!("{label}: {a} and {b} threads: {d}"))
}

/// The first line that differs between two compared texts, with its number, or the line count
/// when one is a prefix of the other.
pub(crate) fn first_line_difference(a: &str, b: &str) -> String {
    let (mut x, mut y) = (a.lines(), b.lines());
    for n in 1.. {
        match (x.next(), y.next()) {
            (Some(l), Some(m)) if l == m => {}
            (None, None) => return "same lines".to_owned(),
            (l, m) => {
                return format!(
                    "line {n}: `{}` and `{}`",
                    l.unwrap_or("<end>"),
                    m.unwrap_or("<end>")
                );
            }
        }
    }
    unreachable!()
}

/// For every step whose events or metrics differ between 1 and `n` threads, the first differing
/// line, read from the texts the flows kept in `work`.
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
    let mut out = Vec::new();
    for (x, y) in a.steps.iter().zip(&b.steps) {
        for (what, same) in [("events", x.events == y.events)] {
            if same {
                continue;
            }
            let file = format!("{}.{what}.txt", x.step);
            let read = |t: u32| std::fs::read_to_string(folder(t).join(&file)).unwrap_or_default();
            out.push(format!(
                "{label}: step `{}` {what}, 1 and {n} threads, {}",
                x.step,
                first_line_difference(&read(1), &read(n))
            ));
        }
    }
    out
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
pub(crate) fn cost_row(point: &str, run: &super::pnr::ThreadRun, load: (String, String)) -> CostRow {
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

/// Runs the points at 1 and `args.threads` threads and checks and stores what the arguments say.
pub(crate) fn run(root: &Path, args: &Args) -> Result<()> {
    let points: Vec<(&str, u64)> = POINTS
        .iter()
        .copied()
        .filter(|(v, _)| args.variants.is_empty() || args.variants.iter().any(|a| a == v))
        .collect();
    if points.is_empty() {
        bail!("no point: the variants are {}", POINTS.map(|p| p.0).join(", "));
    }
    let temp = tempfile::tempdir().context("the folder of the digests")?;
    let work: &Path = args.details.as_deref().unwrap_or_else(|| temp.path());
    // The paths of the run folder are in the checkpoints and the events: every run of every
    // commit uses this one.
    let logs = std::env::temp_dir().join("sc-identity-logs");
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
    for threads in [1, args.threads] {
        for (variant, ps) in &points {
            let tag = format!("{threads}");
            let dir = work.join(format!("{variant}-{ps}-{tag}"));
            let _ = std::fs::remove_dir_all(&logs);
            set_sink(Some((dir.clone(), tag.clone())));
            let load_start = load_average();
            let sweep = pnr::run(root, &options(variant, *ps, threads, &logs));
            set_sink(None);
            sweep.with_context(|| format!("{variant} at {ps} ps, {threads} threads"))?;
            let sweep = pnr::Sweep::parse(&std::fs::read_to_string(sweep_file(root)?)?)?;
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
            let label = front_label(variant, *ps);
            cost.rows.push(cost_row(&label, run, (load_start, load_average())));
            // One folder per run, so one file: the digests of the run.
            for p in read_sink(&dir)?.into_values() {
                record.points.insert(format!("{label}@{threads}"), p);
            }
        }
    }
    let mut diffs = Vec::new();
    for (variant, ps) in &points {
        let label = front_label(variant, *ps);
        if !record.points.contains_key(&format!("{label}@1")) {
            diffs.push(format!("{label}: no digests (the run wrote no folders)"));
        }
        diffs.extend(thread_differences(&record, &label, 1, args.threads));
        diffs.extend(thread_details(
            work,
            &record,
            (variant, *ps),
            args.threads,
        ));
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
        let base: Record = load(p)?;
        // Only the points that ran are compared, so one design can be checked alone.
        let mut base = base;
        base.points
            .retain(|k, _| record.points.contains_key(k));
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

/// The newest result file of the front runs of ours (`<stamp>-sc-frontat-sky130.json`, the
/// stamp sorts by time) under the scratch folder of the corpus.
fn sweep_file(root: &Path) -> Result<PathBuf> {
    let dir = root
        .join(Corpus::Pulp.scratch_dir())
        .join(pnr::target_for(
            pnr::Flow::Ours,
            super::kit::Kit::Sky130,
            pnr::FrontMode::FrontAt,
        ));
    let mut files: Vec<PathBuf> = std::fs::read_dir(&dir)
        .with_context(|| dir.display().to_string())?
        .flatten()
        .map(|e| e.path())
        .collect();
    files.sort();
    files
        .pop()
        .with_context(|| format!("no result file under {}", dir.display()))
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
            checkpoint: Some(c.to_owned()),
            chain: Some("h".to_owned()),
            events: Some("e".to_owned()),
            metrics: Some("m".to_owned()),
        }
    }

    fn rec(steps: Vec<StepHashes>, verilog: &str) -> Record {
        let mut r = Record::default();
        r.points.insert(
            "p@1".to_owned(),
            PointHashes {
                steps,
                verilog: Some(verilog.to_owned()),
            },
        );
        r
    }

    #[test]
    fn exclusion_list_names_times_memory_phases_and_analyses() {
        for n in [
            "cost.map.wall_s",
            "map.cpu_s",
            "run.max_rss_mib",
            "phase.map.lower",
            "analysis.timer.work",
            "opt.buffer.repair.timer.builds",
            "opt.remap_timing.timer_rebuilds",
        ] {
            assert!(excluded_metric(n), "{n}");
        }
        for n in ["map.area_um2", "opt.buffer.inserted", "opt.remap_timing.table_rebuilds"] {
            assert!(!excluded_metric(n), "{n}");
        }
    }

    #[test]
    fn metrics_digest_ignores_excluded_names_and_sees_value_bits() {
        let a = vec![
            ("x.area".to_owned(), None, 1.5),
            ("x.wall_s".to_owned(), None, 9.0),
        ];
        let b = vec![
            ("x.area".to_owned(), None, 1.5),
            ("x.wall_s".to_owned(), None, 10.0),
        ];
        assert_eq!(metrics_lines(&a), metrics_lines(&b));
        let c = vec![("x.area".to_owned(), None, 1.5000000000000002)];
        assert_ne!(metrics_lines(&a), metrics_lines(&c));
        let z = vec![("x.area".to_owned(), None, 0.0)];
        let nz = vec![("x.area".to_owned(), None, -0.0)];
        assert_ne!(metrics_lines(&z), metrics_lines(&nz));
    }

    #[test]
    fn events_digest_drops_only_the_meter_of_a_budget_stop() {
        let stop = |meter: u64| {
            format!(
                r#"{{"step":"s","kind":"diagnostic","diagnostic":{{"code":"KRN0002","meter":{meter},"work":5}}}}"#
            )
        };
        assert_eq!(
            events_lines(&stop(1)).unwrap(),
            events_lines(&stop(2)).unwrap()
        );
        let other = |w: u64| {
            format!(r#"{{"step":"s","diagnostic":{{"code":"SYN0001","meter":1,"work":{w}}}}}"#)
        };
        assert_ne!(
            events_lines(&other(1)).unwrap(),
            events_lines(&other(2)).unwrap()
        );
        let w = |n: u64| format!(r#"{{"step":"s","diagnostic":{{"code":"KRN0002","work":{n}}}}}"#);
        assert_ne!(events_lines(&w(5)).unwrap(), events_lines(&w(6)).unwrap());
        assert_ne!(
            events_lines(&other(1)).unwrap(),
            events_lines(&other(1).replace("SYN0001", "SYN0002")).unwrap()
        );
        assert_ne!(
            events_lines(&other(1)).unwrap(),
            events_lines(&other(1).replace("\"meter\":1", "\"meter\":2")).unwrap()
        );
    }

    #[test]
    fn compare_names_the_first_differing_step_and_file() {
        let base = rec(vec![step("a", "1"), step("b", "2")], "v");
        assert!(compare(&base, &base.clone()).is_empty());
        let mut changed = base.clone();
        changed.points.get_mut("p@1").unwrap().steps[1].metrics = Some("x".to_owned());
        assert_eq!(
            compare(&base, &changed),
            ["p@1: step `b`: the metrics differs"]
        );
        let mut v = base.clone();
        v.points.get_mut("p@1").unwrap().verilog = Some("w".to_owned());
        assert_eq!(compare(&base, &v), ["p@1: the Verilog differs"]);
        let mut fewer = base.clone();
        fewer.points.get_mut("p@1").unwrap().steps.pop();
        assert_eq!(compare(&base, &fewer), ["p@1: step `b` missing"]);
        assert_eq!(compare(&fewer, &base), ["p@1: step `b` is new"]);
        assert_eq!(compare(&base, &Record::default()), ["p@1: not run"]);
        assert_eq!(compare(&Record::default(), &base), ["p@1: not in the base"]);
    }
}
