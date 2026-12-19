//! `cargo xtask bench ispd2005 --place [names]`: the placement flow on the ISPD 2005 benchmarks.
//!
//! Per benchmark, the runner links the benchmark files as `in/design.*` in a fresh folder and
//! runs the steps of `bench/flows/ispd2005.toml` with the release `siliconcraft` binary, one `siliconcraft run`
//! per step (`--from S --to S`, resuming from the run of the step before), so it can time each
//! step and read its peak memory. Then it runs the contest scripts `hpwl.pl` and `legal2.pl` on
//! the written `out/design.pl`, checks that every written node is `N` and that our HPWL equals
//! the one of `hpwl.pl` to its printed precision, and prints the numbers with the ratio to the
//! reference table. The wall times and memory are printed measurements, never results.
//!
//! After the last benchmark it applies the gate of the placement quality page: every placement
//! legal by `legal2.pl`, the geometric mean of the ratios to the reference table at most
//! [`GEOMEAN_MAX`] and each ratio at most [`EACH_MAX`]. A miss is a non-zero exit, after the
//! table that says in which stage (global placement, legalisation, detailed placement) each
//! benchmark stands.
//!
//! `--place-determinism <benchmark>` runs the flow at 1 and at 16 threads and resumed from each
//! step, and requires equal checkpoint hashes per step. `--place-sweep [names]` runs the flow up
//! to legalisation once and detailed placement with one `place.dp` setting changed at a time,
//! to measure the defaults of that namespace.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::record::Field;
use sha2::{Digest, Sha256};

use crate::bench::{
    Reference, benchmark_files, find_benchmarks, load_reference, selected, with_ext,
};
use crate::place::contest;

/// The flow, relative to the workspace root.
const FLOW: &str = "bench/flows/ispd2005.toml";

/// The input files the flow reads, by extension.
const INPUTS: [&str; 5] = ["nodes", "nets", "pl", "scl", "wts"];

/// The geometric mean of the ratios to the reference table may not exceed this.
pub const GEOMEAN_MAX: f64 = 1.05;

/// No single ratio to the reference table may exceed this.
pub const EACH_MAX: f64 = 1.10;

/// The thread counts of the determinism gate.
const THREADS: [usize; 2] = [1, 16];

/// One metric row of `metrics.parquet`: name, iteration, value.
pub type Row = (String, Option<u32>, f64);

/// The metrics of a run directory, in file order.
pub fn metrics(run: &Path) -> Result<Vec<Row>> {
    let path = run.join("metrics.parquet");
    let file =
        std::fs::File::open(&path).with_context(|| format!("cannot open {}", path.display()))?;
    let r = SerializedFileReader::new(file).with_context(|| path.display().to_string())?;
    let mut out = Vec::new();
    for row in r.get_row_iter(None)? {
        let f: Vec<Field> = row?.get_column_iter().map(|(_, f)| f.clone()).collect();
        let (Some(Field::Str(name)), Some(Field::Double(value))) = (f.get(3), f.get(4)) else {
            bail!("{}: unexpected columns {f:?}", path.display());
        };
        let iter = match f.get(2) {
            Some(Field::UInt(i)) => Some(*i),
            _ => None,
        };
        out.push((name.clone(), iter, *value));
    }
    Ok(out)
}

/// The value of the last row named `name`.
fn last(rows: &[Row], name: &str) -> Option<f64> {
    rows.iter().rev().find(|r| r.0 == name).map(|r| r.2)
}

/// The value of the last row named `name`, or an error naming it.
fn need(rows: &[Row], name: &str, step: &str) -> Result<f64> {
    last(rows, name).with_context(|| format!("the {step} run wrote no metric `{name}`"))
}

/// True when `ours` equals `script` to the precision `hpwl.pl` prints: Perl writes a number
/// with 15 significant digits, so the two may differ by half a unit of the 15th digit.
pub fn equal_to_printed(ours: f64, script: f64) -> bool {
    if script == 0.0 {
        return ours == 0.0;
    }
    let digit = floor_log10(script.abs()) - 14;
    (ours - script).abs() <= 0.5 * 10_f64.powi(digit)
}

/// `floor(log10(v))` for a positive finite `v`.
fn floor_log10(v: f64) -> i32 {
    let mut e = 0_i32;
    let mut x = v;
    while x >= 10.0 {
        x /= 10.0;
        e += 1;
    }
    while x < 1.0 {
        x *= 10.0;
        e -= 1;
    }
    e
}

/// The verdict of the HPWL gate over a set of ratios to the reference table.
#[derive(Debug, Clone, PartialEq)]
pub struct Gate {
    /// The geometric mean of the ratios.
    pub geomean: f64,
    /// The greatest ratio.
    pub max: f64,
    /// True when the geometric mean is at most [`GEOMEAN_MAX`] and the greatest ratio at most
    /// [`EACH_MAX`].
    pub ok: bool,
}

/// The gate over `ratios`. An empty list, a ratio that is not positive and finite, or a miss
/// of either limit is `ok == false`. The limits are compared with a slack of 1e-9, so a ratio
/// of exactly 1.05 that went through a logarithm still passes.
pub fn gate(ratios: &[f64]) -> Gate {
    let valid = !ratios.is_empty() && ratios.iter().all(|r| r.is_finite() && *r > 0.0);
    if !valid {
        return Gate {
            geomean: f64::NAN,
            max: f64::NAN,
            ok: false,
        };
    }
    #[allow(clippy::cast_precision_loss, reason = "a count of at most eight")]
    let n = ratios.len() as f64;
    let geomean = (ratios.iter().map(|r| r.ln()).sum::<f64>() / n).exp();
    let max = ratios.iter().copied().fold(f64::MIN, f64::max);
    Gate {
        geomean,
        max,
        ok: geomean <= GEOMEAN_MAX + 1e-9 && max <= EACH_MAX + 1e-9,
    }
}

/// The numbers of the flow read from its metrics.
#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    /// HPWL of the committed global placement, in DBU.
    pub gp_hpwl: f64,
    /// HPWL after legalisation.
    pub lg_hpwl: f64,
    /// HPWL after detailed placement.
    pub dp_hpwl: f64,
    /// The HPWL detailed placement gained.
    pub dp_gain: f64,
    /// The detailed placement passes that ran.
    pub dp_rounds: usize,
    /// The global placement iterations, with those of the second global placement of a mixed
    /// size run.
    pub gp_iters: usize,
    /// The density overflow at the end of the (last) global placement.
    pub overflow: f64,
    /// The work units of the solver.
    pub work_units: f64,
}

/// Reads a [`Report`] from the metrics of the `place.global`, `place.legalize` and
/// `place.detailed` steps.
pub fn report(global: &[Row], legalised: &[Row], detailed: &[Row]) -> Result<Report> {
    let count = |rows: &[Row], name: &str| rows.iter().filter(|r| r.0 == name).count();
    let overflow = last(global, "place.global.cgp.overflow")
        .or_else(|| last(global, "place.global.overflow"))
        .context("the global run wrote no overflow")?;
    Ok(Report {
        gp_hpwl: need(global, "place.hpwl.dbu", "global")?,
        lg_hpwl: need(legalised, "place.hpwl.dbu", "legalize")?,
        dp_hpwl: need(detailed, "place.hpwl.dbu", "detailed")?,
        dp_gain: last(detailed, "place.dp.gain.dbu").unwrap_or(0.0),
        dp_rounds: count(detailed, "place.dp.round.hpwl"),
        gp_iters: count(global, "place.global.overflow")
            + count(global, "place.global.cgp.overflow"),
        overflow,
        work_units: last(global, "place.global.work").unwrap_or(0.0),
    })
}

/// The step paths of the flow, in order.
fn steps(root: &Path) -> Result<Vec<String>> {
    let path = root.join(FLOW);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let f: sc_app::flow::FlowFile =
        toml::from_str(&text).with_context(|| path.display().to_string())?;
    Ok(f.steps.into_iter().map(|s| s.path).collect())
}

/// The release `siliconcraft` binary, built now.
fn sc_binary(root: &Path) -> Result<PathBuf> {
    crate::ref_designs::sc_binary(root)
}

/// The high-water resident set of process `pid` in KiB, from `/proc`, where available.
fn hwm_kib(pid: u32) -> Option<u64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let line = text.lines().find(|l| l.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// What one step took.
struct Took {
    secs: f64,
    /// The last high-water mark read while the step ran (it can miss the last 50 ms).
    peak_kib: Option<u64>,
}

/// One `siliconcraft run` in the folder `work`.
struct Exec<'a> {
    sc: &'a Path,
    flow: &'a Path,
    work: &'a Path,
    /// The run directory name and the stem of the log file.
    tag: &'a str,
    from: Option<&'a str>,
    to: Option<&'a str>,
    /// The run directory (in `work`) whose checkpoints the run resumes from.
    input: Option<&'a str>,
    /// `--set` arguments, `name=value`.
    set: &'a [String],
}

/// Runs one `siliconcraft run` and returns its wall time and peak memory. The output goes to
/// `<tag>.log`.
#[allow(
    clippy::disallowed_methods,
    reason = "the wall time is a printed measurement, not a result"
)]
fn exec(e: &Exec) -> Result<Took> {
    let log_path = e.work.join(format!("{}.log", e.tag));
    let log = std::fs::File::create(&log_path)?;
    let mut c = Command::new(e.sc);
    c.args(["run"])
        .arg(e.flow)
        .args(["--run-dir", e.tag])
        .args(["--color", "never"])
        .current_dir(e.work)
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    if let Some(f) = e.from {
        c.args(["--from", f]);
    }
    if let Some(t) = e.to {
        c.args(["--to", t]);
    }
    if let Some(i) = e.input {
        c.args(["--input-run", i]);
    }
    for s in e.set {
        c.args(["--set", s]);
    }
    let start = Instant::now();
    let mut child = c
        .spawn()
        .with_context(|| format!("cannot start {}", e.sc.display()))?;
    let mut peak = None;
    let status = loop {
        if let Some(kib) = hwm_kib(child.id()) {
            peak = Some(kib);
        }
        if let Some(s) = child.try_wait()? {
            break s;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let secs = start.elapsed().as_secs_f64();
    if !status.success() {
        let text = std::fs::read_to_string(&log_path).unwrap_or_default();
        let tail: Vec<&str> = text.lines().rev().take(30).collect();
        bail!(
            "run {} failed ({status}):\n{}",
            e.tag,
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        );
    }
    Ok(Took {
        secs,
        peak_kib: peak,
    })
}

/// Runs one step of the flow in `work`, resuming from the run directory `run-<input>`.
fn run_step(sc: &Path, flow: &Path, work: &Path, step: &str, input: Option<&str>) -> Result<Took> {
    let input = input.map(|i| format!("run-{i}"));
    exec(&Exec {
        sc,
        flow,
        work,
        tag: &format!("run-{step}"),
        from: Some(step),
        to: Some(step),
        input: input.as_deref(),
        set: &[],
    })
}

/// The load averages (1, 5 and 15 minutes) of the host, printed with every timing.
fn load_average() -> String {
    let text = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    let w: Vec<&str> = text.split_whitespace().take(3).collect();
    if w.len() == 3 {
        w.join(" ")
    } else {
        "n/a".to_owned()
    }
}

/// A fresh folder with `in/design.*` linked to the benchmark `name` and an empty `out/`.
fn work_dir(dir: &Path, name: &str) -> Result<tempfile::TempDir> {
    let files = benchmark_files(dir, name)?;
    let tmp = tempfile::tempdir().context("cannot make a temporary directory")?;
    std::fs::create_dir(tmp.path().join("in"))?;
    std::fs::create_dir(tmp.path().join("out"))?;
    for ext in INPUTS {
        let src = std::path::absolute(with_ext(&files, ext)?)?;
        std::os::unix::fs::symlink(&src, tmp.path().join("in").join(format!("design.{ext}")))?;
    }
    Ok(tmp)
}

/// The objects of a written `.pl` whose orientation is not `N`.
fn not_north(pl: &str) -> Vec<String> {
    pl.lines()
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            if w.len() < 3 || w[0].starts_with('#') || w[0] == "UCLA" {
                return None;
            }
            let colon = w.iter().position(|t| *t == ":")?;
            (w.get(colon + 1) != Some(&"N")).then(|| w[0].to_owned())
        })
        .collect()
}

/// What one benchmark gave.
struct Outcome {
    name: &'static str,
    report: Report,
    /// The HPWL `hpwl.pl` printed.
    script: f64,
    /// True when ours equals it to the printed precision.
    same: bool,
    legal: bool,
    /// The ratio to the reference table after detailed placement, with the ratios after the
    /// global placement and after legalisation.
    ratios: Option<[f64; 3]>,
    /// The seconds of each step.
    secs: Vec<(String, f64)>,
    peak_kib: Option<u64>,
    /// The load average when the benchmark started and when it ended.
    load: (String, String),
}

/// Runs the flow on one benchmark and prints the numbers.
fn one(
    root: &Path,
    sc: &Path,
    dir: &Path,
    name: &'static str,
    reference: Option<&Reference>,
) -> Result<Outcome> {
    let tmp = work_dir(dir, name)?;
    let work = tmp.path();
    let flow = root.join(FLOW);
    let load_start = load_average();
    let mut took = Vec::new();
    let mut prev: Option<String> = None;
    for step in steps(root)? {
        let t = run_step(sc, &flow, work, &step, prev.as_deref())?;
        took.push((step.clone(), t));
        prev = Some(step);
    }
    let load_end = load_average();
    let global = metrics(&work.join("run-global"))?;
    let check = metrics(&work.join("run-check"))?;
    let legalised = metrics(&work.join("run-legalize"))?;
    let detailed = metrics(&work.join("run-detailed"))?;
    let rep = report(&global, &legalised, &detailed)?;
    let mut hist: BTreeMap<u64, u64> = BTreeMap::new();
    for r in global.iter().filter(|r| r.0 == "place.global.backtracks") {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a count"
        )]
        let b = r.2 as u64;
        *hist.entry(b).or_default() += 1;
    }
    println!(
        "{name}: global placement {} iterations, overflow {:.4}, HPWL {:.0}, work units {:.0}",
        rep.gp_iters, rep.overflow, rep.gp_hpwl, rep.work_units
    );
    let total: u64 = hist.values().sum();
    let mean = if total == 0 {
        0.0
    } else {
        #[allow(clippy::cast_precision_loss, reason = "counts for a printed mean")]
        let m = hist.iter().map(|(b, n)| b * n).sum::<u64>() as f64 / total as f64;
        m
    };
    println!("{name}: backtracks per iteration (count: iterations) {hist:?}, mean {mean:.3}");
    print_mixed(name, &global);
    println!(
        "{name}: HPWL after legalisation {:.0}, after detailed placement {:.0} (gain {:.0}, {} rounds)",
        rep.lg_hpwl, rep.dp_hpwl, rep.dp_gain, rep.dp_rounds
    );

    let placed = work.join("out").join("design.pl");
    let bench = dir.join(name);
    let script = contest::hpwl(&bench, &placed)?;
    let ours = last(&check, "place.hpwl.dbu").context("place.check wrote no place.hpwl.dbu")?;
    let same = equal_to_printed(ours, script);
    println!("{name}: HPWL hpwl.pl {script}, ours {ours} (equal to the printed precision: {same})");
    let mut ratios = None;
    if let (Some(r), Some(e)) = (reference, reference.and_then(|r| r.benchmark.get(name))) {
        let to_table = |v: f64| v / r.source.scale / e.hpwl;
        let scaled = script / r.source.scale;
        println!(
            "{name}: HPWL {scaled:.2} at scale {}, table {} ({}), ratio {:.4}",
            r.source.scale,
            e.hpwl,
            r.source.metric,
            scaled / e.hpwl
        );
        ratios = Some([
            to_table(rep.gp_hpwl),
            to_table(rep.lg_hpwl),
            to_table(script),
        ]);
    }
    let legal_report = contest::legal(&bench, &placed)?;
    let bad = not_north(&std::fs::read_to_string(&placed)?);
    let legal = legal_report.is_legal() && bad.is_empty();
    println!(
        "{name}: legal2.pl errors by type 0..3 {:?} (legal: {}), nodes not N: {}",
        legal_report.errors_by_type,
        legal_report.is_legal(),
        bad.len()
    );
    let mut secs = Vec::new();
    let mut peak: Option<u64> = None;
    for (step, t) in &took {
        let mem = t
            .peak_kib
            .map_or_else(|| "n/a".to_owned(), |k| format!("{k} KiB"));
        println!("{name}: step {step} {:.1} s, peak resident {mem}", t.secs);
        secs.push((step.clone(), t.secs));
        peak = peak.max(t.peak_kib);
    }
    println!("{name}: load average {load_start} at start, {load_end} at end");
    Ok(Outcome {
        name,
        report: rep,
        script,
        same,
        legal,
        ratios,
        secs,
        peak_kib: peak,
        load: (load_start, load_end),
    })
}

/// Prints the macro legalisation and cGP numbers of a mixed-size run, if any.
fn print_mixed(name: &str, global: &[Row]) {
    let mlg_iters = global.iter().filter(|r| r.0 == "place.mlg.overlap").count();
    if mlg_iters > 0 {
        let accepted: f64 = global
            .iter()
            .filter(|r| r.0 == "place.mlg.accepted")
            .map(|r| r.2)
            .sum();
        let cgp = global
            .iter()
            .filter(|r| r.0 == "place.global.cgp.overflow")
            .count();
        println!(
            "{name}: macro legalisation {mlg_iters} iterations, {accepted:.0} moves accepted, overlap {:.0}, HPWL {:.0}, covered cell area {:.0}; cGP {cgp} iterations, overflow {:.4}, HPWL {:.0}",
            last(global, "place.mlg.overlap").unwrap_or(f64::NAN),
            last(global, "place.mlg.hpwl").unwrap_or(f64::NAN),
            last(global, "place.mlg.covered").unwrap_or(f64::NAN),
            last(global, "place.global.cgp.overflow").unwrap_or(f64::NAN),
            last(global, "place.global.cgp.hpwl").unwrap_or(f64::NAN),
        );
    }
}

/// The label of a run over some of the benchmarks, or `None` when every benchmark of the suite
/// is among `names` (counted by distinct name).
fn partial_note(names: &[&str]) -> Option<String> {
    let all = selected(None).unwrap_or_default();
    let have = all.iter().filter(|a| names.contains(a)).count();
    (have < all.len()).then(|| {
        format!(
            "partial gate ({have} of {}): not the M1a gate; the full gate needs all {} benchmarks",
            all.len(),
            all.len()
        )
    })
}

/// The table of the outcomes and the gate verdict; true when the gate holds.
fn print_gate(outcomes: &[Outcome]) -> bool {
    println!(
        "benchmark  GP/ref  LG/ref  DP/ref  legal  hpwl.pl (DBU)  hpwl.pl=ours  iters  secs  peak MiB  load at end"
    );
    for o in outcomes {
        let r = o.ratios.map_or_else(
            || "n/a n/a n/a".to_owned(),
            |r| format!("{:.4} {:.4} {:.4}", r[0], r[1], r[2]),
        );
        let secs: f64 = o.secs.iter().map(|s| s.1).sum();
        let mib = o
            .peak_kib
            .map_or_else(|| "n/a".to_owned(), |k| format!("{}", k / 1024));
        println!(
            "{} {r} {} {:.0} {} {} {secs:.0} {mib} {}",
            o.name, o.legal, o.script, o.same, o.report.gp_iters, o.load.1
        );
    }
    let ratios: Vec<f64> = outcomes
        .iter()
        .filter_map(|o| o.ratios.map(|r| r[2]))
        .collect();
    let all_legal = outcomes.iter().all(|o| o.legal && o.same);
    let g = gate(&ratios);
    let complete = ratios.len() == outcomes.len();
    println!(
        "gate over {} benchmark(s): geometric mean {:.4} (at most {GEOMEAN_MAX}), greatest ratio {:.4} (at most {EACH_MAX}), all legal and equal to hpwl.pl: {all_legal}, every reference present: {complete}",
        outcomes.len(),
        g.geomean,
        g.max
    );
    let names: Vec<&str> = outcomes.iter().map(|o| o.name).collect();
    if let Some(note) = partial_note(&names) {
        println!("{note}");
    }
    for o in outcomes {
        if let Some(r) = o.ratios
            && r[2] > GEOMEAN_MAX
        {
            println!(
                "above {GEOMEAN_MAX}: {} is {:.4} after detailed placement (global placement {:.4}, legalisation {:.4})",
                o.name, r[2], r[0], r[1]
            );
        }
    }
    g.ok && all_legal && complete
}

/// Runs the placement flow on `names` (all benchmarks when empty).
pub fn run(root: &Path, names: &[String]) -> Result<()> {
    let names = pick(names)?;
    let dir = find_benchmarks(root)?;
    let reference = load_reference(root)?;
    let sc = sc_binary(root)?;
    let mut failed = Vec::new();
    let mut outcomes = Vec::new();
    for name in names {
        match one(root, &sc, &dir, name, reference.as_ref()) {
            Ok(o) => outcomes.push(o),
            Err(e) => {
                println!("{name}: FAILED: {e:#}");
                failed.push(name);
            }
        }
    }
    let gate_ok = print_gate(&outcomes);
    if !failed.is_empty() {
        bail!(
            "{} benchmark(s) failed: {}",
            failed.len(),
            failed.join(", ")
        );
    }
    if !gate_ok {
        bail!("the HPWL gate was missed");
    }
    Ok(())
}

/// The benchmarks named, all when none.
fn pick(names: &[String]) -> Result<Vec<&'static str>> {
    if names.is_empty() {
        selected(None)
    } else {
        names
            .iter()
            .map(|n| selected(Some(n)).map(|v| v[0]))
            .collect()
    }
}

/// The first 8 bytes of the SHA-256 of a file, in hex.
fn file_hash(p: &Path) -> Result<String> {
    let bytes = std::fs::read(p).with_context(|| p.display().to_string())?;
    let mut hex = String::new();
    for b in Sha256::digest(&bytes).iter().take(8) {
        write!(hex, "{b:02x}")?;
    }
    Ok(hex)
}

/// The hash of what a step stored in the run directory `run`: its checkpoint, or its alias.
fn step_hash(run: &Path, step: &str) -> Result<String> {
    let dir = run.join("checkpoints");
    for ext in ["sckpt", "alias"] {
        let p = dir.join(format!("{step}.{ext}"));
        if p.is_file() {
            return file_hash(&p);
        }
    }
    bail!(
        "{} holds neither a checkpoint nor an alias of `{step}`",
        dir.display()
    )
}

/// The determinism gate: the flow at [`THREADS`] threads, and resumed (at the larger thread count,
/// from the run at the smaller one) from each step after the first that stores a checkpoint,
/// must give equal checkpoint hashes for every step, and the full runs the same written
/// `out/design.pl`. A query step (`check`, `write`) stores an alias of the step before; a run
/// resumed at one has no such step in its folder and stores a full checkpoint, so resuming
/// there would compare two kinds of file.
pub fn determinism(root: &Path, name: &str) -> Result<()> {
    let name = selected(Some(name))?[0];
    let dir = find_benchmarks(root)?;
    let sc = sc_binary(root)?;
    let flow = root.join(FLOW);
    let all = steps(root)?;
    let tmp = work_dir(&dir, name)?;
    let work = tmp.path();
    println!("{name}: load average {} at start", load_average());
    // The runs: the tag and the index of the first step each ran.
    let mut runs: Vec<(String, usize)> = Vec::new();
    let mut written: Vec<(usize, String)> = Vec::new();
    for t in THREADS {
        let tag = format!("threads-{t}");
        let took = exec(&Exec {
            sc: &sc,
            flow: &flow,
            work,
            tag: &tag,
            from: None,
            to: None,
            input: None,
            set: &[format!("run.threads={t}")],
        })?;
        println!(
            "{name}: full flow at {t} threads {:.0} s (load average {})",
            took.secs,
            load_average()
        );
        written.push((t, file_hash(&work.join("out").join("design.pl"))?));
        runs.push((tag, 0));
    }
    let wide = THREADS[THREADS.len() - 1];
    for (k, step) in all.iter().enumerate().skip(1) {
        let base = work.join(format!("threads-{}", THREADS[0]));
        if !base
            .join("checkpoints")
            .join(format!("{step}.sckpt"))
            .is_file()
        {
            println!("{name}: {step} is a query step (an alias), no resume from it");
            continue;
        }
        let tag = format!("resume-{step}");
        let took = exec(&Exec {
            sc: &sc,
            flow: &flow,
            work,
            tag: &tag,
            from: Some(step),
            to: None,
            input: Some(&format!("threads-{}", THREADS[0])),
            set: &[format!("run.threads={wide}")],
        })?;
        println!(
            "{name}: resumed from {step} at {wide} threads {:.0} s (load average {})",
            took.secs,
            load_average()
        );
        runs.push((tag, k));
    }
    let mut bad = Vec::new();
    let out: Vec<String> = written
        .iter()
        .map(|(t, h)| format!("{t} threads {h}"))
        .collect();
    println!(
        "{name}: out/design.pl (first 8 bytes of SHA-256): {}",
        out.join(", ")
    );
    if written.iter().any(|w| w.1 != written[0].1) {
        bad.push("out/design.pl".to_owned());
    }
    println!("{name}: checkpoint hash (first 8 bytes of SHA-256) per step and run");
    for (k, step) in all.iter().enumerate() {
        let mut seen: Vec<(String, String)> = Vec::new();
        for (tag, first) in &runs {
            if k >= *first {
                seen.push((tag.clone(), step_hash(&work.join(tag), step)?));
            }
        }
        let base = seen[0].1.clone();
        let line: Vec<String> = seen.iter().map(|(t, h)| format!("{t} {h}")).collect();
        println!("{name}: {step}: {}", line.join(", "));
        if seen.iter().any(|(_, h)| *h != base) {
            bad.push(step.clone());
        }
    }
    if !bad.is_empty() {
        bail!(
            "{name}: checkpoint hashes differ at step(s) {}",
            bad.join(", ")
        );
    }
    println!(
        "{name}: determinism gate holds: {} steps, {} runs, equal hashes",
        all.len(),
        runs.len()
    );
    Ok(())
}

/// The settings of a combined sweep: the default, then one setting per argument, each a comma
/// separated list of `knob=value` of `place.dp` (for example `rounds=20,min_gain=0.0001`).
pub fn combined_settings(args: &[String]) -> Vec<(String, Vec<String>)> {
    let mut v: Vec<(String, Vec<String>)> = vec![("default".to_owned(), Vec::new())];
    for a in args {
        v.push((
            a.clone(),
            a.split(',').map(|kv| format!("place.dp.{kv}")).collect(),
        ));
    }
    v
}

/// The `place.dp` settings of the sweep: the default, then one knob changed at a time, then
/// one pass kind off at a time. Each is a label and `--set` arguments.
pub fn sweep_settings() -> Vec<(String, Vec<String>)> {
    let mut v: Vec<(String, Vec<String>)> = vec![("default".to_owned(), Vec::new())];
    let axes: [(&str, &[&str]); 6] = [
        ("rounds", &["1", "3", "5", "20"]),
        ("min_gain", &["0", "0.0001", "0.0005", "0.002", "0.005"]),
        ("candidates", &["4", "8", "32", "64"]),
        ("net_degree_max", &["100", "300", "3000"]),
        ("ism_size", &["25", "50", "200", "400"]),
        ("ism_window", &["4", "16", "32"]),
    ];
    for (knob, values) in axes {
        for value in values {
            v.push((
                format!("{knob}={value}"),
                vec![format!("place.dp.{knob}={value}")],
            ));
        }
    }
    for knob in ["swap", "reorder", "ism"] {
        v.push((
            format!("{knob}=false"),
            vec![format!("place.dp.{knob}=false")],
        ));
    }
    v
}

/// The detailed placement sweep: the flow up to legalisation once per benchmark, then
/// `place.detailed` once per setting of [`sweep_settings`], printing HPWL, ratio to the
/// default, wall time and load average.
pub fn sweep(root: &Path, args: &[String]) -> Result<()> {
    let (combined, names): (Vec<String>, Vec<String>) =
        args.iter().cloned().partition(|a| a.contains('='));
    let settings = if combined.is_empty() {
        sweep_settings()
    } else {
        combined_settings(&combined)
    };
    let names = pick(&names)?;
    let dir = find_benchmarks(root)?;
    let sc = sc_binary(root)?;
    let flow = root.join(FLOW);
    for name in names {
        let tmp = work_dir(&dir, name)?;
        let work = tmp.path();
        let mut prev: Option<String> = None;
        for step in ["read", "global", "legalize"] {
            run_step(&sc, &flow, work, step, prev.as_deref())?;
            prev = Some(step.to_owned());
        }
        let lg = metrics(&work.join("run-legalize"))?;
        println!(
            "{name}: HPWL after legalisation {:.0}",
            need(&lg, "place.hpwl.dbu", "legalize")?
        );
        let mut base = f64::NAN;
        for (i, (label, set)) in settings.iter().enumerate() {
            let tag = format!("dp-{i}");
            let t = exec(&Exec {
                sc: &sc,
                flow: &flow,
                work,
                tag: &tag,
                from: Some("detailed"),
                to: Some("detailed"),
                input: Some("run-legalize"),
                set,
            })?;
            let m = metrics(&work.join(&tag))?;
            let hpwl = need(&m, "place.hpwl.dbu", "detailed")?;
            if i == 0 {
                base = hpwl;
            }
            println!(
                "{name}\t{label}\tHPWL {hpwl:.0}\trelative to default {:.5}\trounds {}\t{:.1} s\tload {}",
                hpwl / base,
                m.iter().filter(|r| r.0 == "place.dp.round.hpwl").count(),
                t.secs,
                load_average()
            );
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn printed_precision() {
        assert!(equal_to_printed(73_301_234.5, 73_301_234.5));
        // 15 significant digits of 7.3e7 leave 7 decimals: half of 1e-7 apart is equal.
        assert!(equal_to_printed(73_301_234.500_000_04, 73_301_234.5));
        assert!(!equal_to_printed(73_301_234.6, 73_301_234.5));
        assert!(!equal_to_printed(73_301_235.0, 73_301_234.5));
        assert!(equal_to_printed(0.0, 0.0));
        assert!(!equal_to_printed(1e-9, 0.0));
    }

    #[test]
    fn written_orientations() {
        let pl = "UCLA pl 1.0\n# c\n\na 1 2 : N\nb 3 4 : FS\nt 0 0 : N /FIXED\n";
        assert_eq!(not_north(pl), ["b"]);
    }

    #[test]
    fn the_flow_names_its_steps() {
        let root = crate::xtask_dir().parent().unwrap();
        assert_eq!(
            steps(root).unwrap(),
            ["read", "global", "legalize", "detailed", "check", "write"]
        );
    }

    /// The value of knob `name` that the step of `command` in the flow gives, from the step or
    /// from the flow.
    fn flow_knob(command: &str, name: &str) -> Option<toml::Value> {
        let root = crate::xtask_dir().parent().unwrap();
        let text = std::fs::read_to_string(root.join(FLOW)).unwrap();
        let f: sc_app::flow::FlowFile = toml::from_str(&text).unwrap();
        let steps: Vec<_> = f.steps.iter().filter(|s| s.command == command).collect();
        assert_eq!(steps.len(), 1, "one {command} step in {FLOW}");
        steps[0]
            .knobs
            .get(name)
            .or_else(|| f.knobs.get(name))
            .cloned()
    }

    /// The reference table places at the contest density, 1.0 (ePlace15 section 7.1, p. A:25).
    /// The default of `place.global.target_density` is the rule for real designs (0.60 or what
    /// the cells need), so the flow must give 1.0 itself: without it adaptec1 misses the gate.
    #[test]
    fn the_flow_places_at_the_contest_density() {
        let d = flow_knob("place.global", "place.global.target_density");
        assert_eq!(d.as_ref().and_then(toml::Value::as_float), Some(1.0));
    }

    /// The detailed placer of the reference table bounds no displacement. The default bound of
    /// `place.dp` is the one of the reference flow scripts for real designs, so the flow must
    /// give 0 (no bound) itself: with the bound adaptec1 loses more than half of the gain.
    #[test]
    fn the_flow_bounds_no_displacement() {
        for axis in ["x", "y"] {
            let name = format!("place.dp.max_displacement_{axis}");
            let v = flow_knob("place.detailed", &name);
            assert_eq!(
                v.as_ref().and_then(toml::Value::as_integer),
                Some(0),
                "{name}"
            );
        }
    }

    #[test]
    fn gate_math_geomean_and_max() {
        // 1.02 * 1.04 * 1.06 * 1.08 = 1.21440..., fourth root 1.04976.
        let g = gate(&[1.02, 1.04, 1.06, 1.08]);
        assert!((g.geomean - 1.049_76).abs() < 1e-4, "{g:?}");
        assert!((g.max - 1.08).abs() < 1e-12);
        assert!(g.ok);
        // Every ratio within 1.10 but the geometric mean 1.09 is over 1.05.
        let g = gate(&[1.09, 1.09, 1.09]);
        assert!((g.geomean - 1.09).abs() < 1e-12, "{g:?}");
        assert!(g.max <= EACH_MAX);
        assert!(!g.ok);
        // One ratio over 1.10 fails although the mean is 1.0245.
        let g = gate(&[1.0, 1.0, 1.0, 1.101]);
        assert!(g.geomean < GEOMEAN_MAX, "{g:?}");
        assert!(!g.ok);
        // Exactly at both limits passes.
        assert!(gate(&[1.05]).ok);
        assert!(gate(&[1.0, 1.10, 1.0, 1.0]).ok);
        // A ratio that is not a number, zero, or no ratio at all fails.
        assert!(!gate(&[]).ok);
        assert!(!gate(&[1.0, f64::NAN]).ok);
        assert!(!gate(&[1.0, 0.0]).ok);
    }

    fn row(name: &str, iter: Option<u32>, v: f64) -> Row {
        (name.to_owned(), iter, v)
    }

    #[test]
    fn report_parses_flow_metrics() {
        let global = [
            row("place.global.overflow", Some(0), 0.9),
            row("place.global.overflow", Some(1), 0.5),
            row("place.global.overflow", Some(2), 0.09),
            row("place.global.work", None, 1234.0),
            row("place.hpwl.dbu", None, 80.0e6),
        ];
        let legalised = [row("place.hpwl.dbu", None, 78.0e6)];
        let detailed = [
            row("place.dp.round.hpwl", Some(1), 77.0e6),
            row("place.dp.round.hpwl", Some(2), 76.5e6),
            row("place.dp.gain.dbu", None, 1.5e6),
            row("place.hpwl.dbu", None, 76.5e6),
        ];
        let r = report(&global, &legalised, &detailed).unwrap();
        assert_eq!(
            r,
            Report {
                gp_hpwl: 80.0e6,
                lg_hpwl: 78.0e6,
                dp_hpwl: 76.5e6,
                dp_gain: 1.5e6,
                dp_rounds: 2,
                gp_iters: 3,
                overflow: 0.09,
                work_units: 1234.0,
            }
        );
        // A mixed-size run counts the iterations of the second global placement too and
        // reports its overflow.
        let mut mixed = global.to_vec();
        mixed.push(row("place.global.cgp.overflow", Some(0), 0.3));
        mixed.push(row("place.global.cgp.overflow", Some(1), 0.06));
        let r = report(&mixed, &legalised, &detailed).unwrap();
        assert_eq!(r.gp_iters, 5);
        assert!((r.overflow - 0.06).abs() < 1e-15);
        // A missing metric is an error that names it and the step.
        let e = report(&global, &[], &detailed).unwrap_err().to_string();
        assert!(
            e.contains("place.hpwl.dbu") && e.contains("legalize"),
            "{e}"
        );
        let e = report(&[], &legalised, &detailed).unwrap_err().to_string();
        assert!(e.contains("overflow"), "{e}");
    }

    #[test]
    fn sweep_settings_are_distinct_place_dp_sets() {
        let s = sweep_settings();
        assert_eq!(s[0], ("default".to_owned(), Vec::new()));
        let mut labels: Vec<&str> = s.iter().map(|x| x.0.as_str()).collect();
        labels.sort_unstable();
        labels.dedup();
        assert_eq!(labels.len(), s.len());
        for (label, set) in &s[1..] {
            assert_eq!(set.len(), 1, "{label}");
            assert_eq!(set[0], format!("place.dp.{label}"));
        }
    }

    #[test]
    fn a_subset_run_is_labelled_partial() {
        let note = partial_note(&["adaptec1", "adaptec2", "adaptec1"]).unwrap();
        assert_eq!(
            note,
            "partial gate (2 of 8): not the M1a gate; the full gate needs all 8 benchmarks"
        );
        assert!(
            partial_note(&[])
                .unwrap()
                .starts_with("partial gate (0 of 8)")
        );
        let all = selected(None).unwrap();
        assert_eq!(partial_note(&all), None);
        // Eight outcomes that repeat one benchmark are not the full suite.
        assert!(partial_note(&["bigblue4"; 8]).is_some());
    }

    #[test]
    fn combined_settings_set_several_knobs() {
        let s = combined_settings(&[
            "rounds=20,min_gain=0.0001".to_owned(),
            "ism=false".to_owned(),
        ]);
        assert_eq!(s.len(), 3);
        assert_eq!(s[0], ("default".to_owned(), Vec::new()));
        assert_eq!(s[1].0, "rounds=20,min_gain=0.0001");
        assert_eq!(s[1].1, ["place.dp.rounds=20", "place.dp.min_gain=0.0001"]);
        assert_eq!(s[2].1, ["place.dp.ism=false"]);
    }

    #[test]
    fn a_step_hash_reads_the_checkpoint_or_the_alias() {
        let d = tempfile::tempdir().unwrap();
        let cp = d.path().join("checkpoints");
        std::fs::create_dir(&cp).unwrap();
        std::fs::write(cp.join("a.sckpt"), b"abc").unwrap();
        std::fs::write(cp.join("b.alias"), b"abd").unwrap();
        let a = step_hash(d.path(), "a").unwrap();
        // SHA-256("abc") starts ba7816bf8f01cfea.
        assert_eq!(a, "ba7816bf8f01cfea");
        assert_ne!(step_hash(d.path(), "b").unwrap(), a);
        let e = step_hash(d.path(), "c").unwrap_err().to_string();
        assert!(e.contains("`c`"), "{e}");
    }
}
