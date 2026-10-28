//! `cargo xtask bench ispd2005 --place [names]`: the placement flow on the ISPD 2005 benchmarks.
//!
//! Per benchmark, the runner links the benchmark files as `in/design.*` in a fresh folder and
//! runs the steps of `bench/flows/ispd2005.toml` with the release `sc` binary, one `sc flow run`
//! per step (`--from S --to S`, resuming from the run of the step before), so it can time each
//! step and read its peak memory. Then it runs the contest scripts `hpwl.pl` and `legal2.pl` on
//! the written `out/design.pl`, checks that every written node is `N` and that our HPWL equals
//! the one of `hpwl.pl` to its printed precision, and prints the numbers with the ratio to the
//! reference table. The wall times and memory are printed measurements, never results.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use parquet::file::reader::{FileReader, SerializedFileReader};
use parquet::record::Field;

use crate::bench::{benchmark_files, find_benchmarks, load_reference, selected, with_ext};
use crate::place::contest;

/// The flow, relative to the workspace root.
const FLOW: &str = "bench/flows/ispd2005.toml";

/// The input files the flow reads, by extension.
const INPUTS: [&str; 5] = ["nodes", "nets", "pl", "scl", "wts"];

/// One metric row of `metrics.parquet`: name, iteration, value.
type Row = (String, Option<u32>, f64);

/// The metrics of a run directory, in file order.
fn metrics(run: &Path) -> Result<Vec<Row>> {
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

/// The step paths of the flow, in order.
fn steps(root: &Path) -> Result<Vec<String>> {
    let path = root.join(FLOW);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let f: sc_app::flow::FlowFile =
        toml::from_str(&text).with_context(|| path.display().to_string())?;
    Ok(f.steps.into_iter().map(|s| s.path).collect())
}

/// The release `sc` binary, built now.
fn sc_binary(root: &Path) -> Result<PathBuf> {
    crate::cmd::run("cargo", &["build", "--release", "-p", "sc-cli", "--locked"])?;
    let target =
        std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), |d| root.join(d));
    let bin = target.join("release").join("sc");
    if !bin.is_file() {
        bail!("{} was not built", bin.display());
    }
    Ok(bin)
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

/// Runs one step of the flow in `work` and returns its wall time and peak memory. The output
/// goes to `<step>.log`.
#[allow(
    clippy::disallowed_methods,
    reason = "the wall time is a printed measurement, not a result"
)]
fn run_step(sc: &Path, flow: &Path, work: &Path, step: &str, input: Option<&str>) -> Result<Took> {
    let log = std::fs::File::create(work.join(format!("{step}.log")))?;
    let mut c = Command::new(sc);
    c.args(["flow", "run"])
        .arg(flow)
        .args([
            "--run-dir",
            &format!("run-{step}"),
            "--from",
            step,
            "--to",
            step,
        ])
        .args(["--color", "never"])
        .current_dir(work)
        .stdout(Stdio::from(log.try_clone()?))
        .stderr(Stdio::from(log));
    if let Some(i) = input {
        c.args(["--input-run", &format!("run-{i}")]);
    }
    let start = Instant::now();
    let mut child = c
        .spawn()
        .with_context(|| format!("cannot start {}", sc.display()))?;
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
        let text = std::fs::read_to_string(work.join(format!("{step}.log"))).unwrap_or_default();
        let tail: Vec<&str> = text.lines().rev().take(30).collect();
        bail!(
            "step {step} failed ({status}):\n{}",
            tail.into_iter().rev().collect::<Vec<_>>().join("\n")
        );
    }
    Ok(Took {
        secs,
        peak_kib: peak,
    })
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

/// Runs the flow on one benchmark and prints the numbers.
fn one(
    root: &Path,
    sc: &Path,
    dir: &Path,
    name: &str,
    reference: Option<&crate::bench::Reference>,
) -> Result<()> {
    let files = benchmark_files(dir, name)?;
    let tmp = tempfile::tempdir().context("cannot make a temporary directory")?;
    let work = tmp.path();
    std::fs::create_dir(work.join("in"))?;
    std::fs::create_dir(work.join("out"))?;
    for ext in INPUTS {
        let src = std::path::absolute(with_ext(&files, ext)?)?;
        std::os::unix::fs::symlink(&src, work.join("in").join(format!("design.{ext}")))?;
    }
    let flow = root.join(FLOW);
    let mut took = Vec::new();
    let mut prev: Option<String> = None;
    for step in steps(root)? {
        let t = run_step(sc, &flow, work, &step, prev.as_deref())?;
        took.push((step.clone(), t));
        prev = Some(step);
    }
    let global = metrics(&work.join("run-global"))?;
    let check = metrics(&work.join("run-check"))?;
    let iters = global
        .iter()
        .filter(|r| r.0 == "place.global.overflow")
        .count();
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
    let tau = last(&global, "place.global.overflow").unwrap_or(f64::NAN);
    let gp_hpwl = last(&global, "place.global.hpwl").unwrap_or(f64::NAN);
    let work_units = last(&global, "place.global.work").unwrap_or(f64::NAN);
    println!(
        "{name}: global placement {iters} iterations, overflow {tau:.4}, HPWL {gp_hpwl:.0}, work units {work_units:.0}"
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

    let legalised = metrics(&work.join("run-legalize"))?;
    let detailed = metrics(&work.join("run-detailed"))?;
    let lg_hpwl = last(&legalised, "place.hpwl.dbu").unwrap_or(f64::NAN);
    let dp_hpwl = last(&detailed, "place.hpwl.dbu").unwrap_or(f64::NAN);
    let dp_gain = last(&detailed, "place.dp.gain.dbu").unwrap_or(f64::NAN);
    let dp_rounds = detailed
        .iter()
        .filter(|r| r.0 == "place.dp.round.hpwl")
        .count();
    println!(
        "{name}: HPWL after legalisation {lg_hpwl:.0}, after detailed placement {dp_hpwl:.0} (gain {dp_gain:.0}, {dp_rounds} rounds)"
    );

    let placed = work.join("out").join("design.pl");
    let bench = dir.join(name);
    let script = contest::hpwl(&bench, &placed)?;
    let ours = last(&check, "place.hpwl.dbu").context("place.check wrote no place.hpwl.dbu")?;
    let same = equal_to_printed(ours, script);
    println!("{name}: HPWL hpwl.pl {script}, ours {ours} (equal to the printed precision: {same})");
    if let (Some(r), Some(e)) = (reference, reference.and_then(|r| r.benchmark.get(name))) {
        let scaled = script / r.source.scale;
        println!(
            "{name}: HPWL {scaled:.2} at scale {}, table {} ({}), ratio {:.4}",
            r.source.scale,
            e.hpwl,
            r.source.metric,
            scaled / e.hpwl
        );
    }
    let legal = contest::legal(&bench, &placed)?;
    let bad = not_north(&std::fs::read_to_string(&placed)?);
    println!(
        "{name}: legal2.pl errors by type 0..3 {:?} (legal: {}), nodes not N: {}",
        legal.errors_by_type,
        legal.is_legal(),
        bad.len()
    );
    for (step, t) in &took {
        let mem = t
            .peak_kib
            .map_or_else(|| "n/a".to_owned(), |k| format!("{k} KiB"));
        println!("{name}: step {step} {:.1} s, peak resident {mem}", t.secs);
    }
    if !same {
        bail!("{name}: our HPWL {ours} differs from hpwl.pl {script}");
    }
    if !legal.is_legal() || !bad.is_empty() {
        bail!("{name}: the placement is not legal");
    }
    Ok(())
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

/// Runs the placement flow on `names` (all benchmarks when empty).
pub fn run(root: &Path, names: &[String]) -> Result<()> {
    let names: Vec<&str> = if names.is_empty() {
        selected(None)?
    } else {
        names
            .iter()
            .map(|n| selected(Some(n)).map(|v| v[0]))
            .collect::<Result<_>>()?
    };
    let dir = find_benchmarks(root)?;
    let reference = load_reference(root)?;
    let sc = sc_binary(root)?;
    let mut failed = Vec::new();
    for name in names {
        if let Err(e) = one(root, &sc, &dir, name, reference.as_ref()) {
            println!("{name}: FAILED: {e:#}");
            failed.push(name);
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
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
        assert_eq!(
            steps(root).unwrap(),
            ["read", "global", "legalize", "detailed", "check", "write"]
        );
    }
}
