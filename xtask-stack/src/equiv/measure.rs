//! `cargo xtask equiv measure [--design ibex-small|cdc-fifo-gray|corpus]`: the size and speed of
//! the slang AST JSON path.
//!
//! Per design it prints the size of the sources and headers in the bundle, the size of the JSON
//! that the worker's `--ast-json` mode writes, the wall time and peak resident set of the worker,
//! and the time and peak resident set of the reader of `sc-equiv-rtl`, with the load average
//! before and after. The worker and the reader each run in a fresh process (the hidden
//! `measure-worker` and `measure-reader` actions), because `ru_maxrss` of a process counts every
//! child it ever waited for.
//!
//! Gate for `ibex-small` (proposed, for a 16-core host): the JSON is at most 20 times the size
//! of the sources, and worker plus reader take under 30 s. A miss is a non-zero exit.

use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use nix::sys::resource::{UsageWho, getrusage};
use serde::{Deserialize, Serialize};

use crate::corpus::{EquivInput, equiv_inputs};
use crate::frontend::Worker;
use crate::pulp::proctree::{Limits, Measured, ensure_supported, measure_tree};

/// The gate: the most the JSON may weigh, as a multiple of the source bytes.
pub const MAX_RATIO: f64 = 20.0;
/// The gate: the most worker plus reader may take, in seconds.
pub const MAX_SECONDS: f64 = 30.0;
/// The design the gate applies to.
pub const GATED: &str = "ibex-small";

/// What the reader process reports.
#[derive(Debug, Serialize, Deserialize)]
struct ReadMeasure {
    read_s: f64,
    max_rss_kib: u64,
    nodes: u64,
    notes: u64,
}

/// One row of the table.
#[derive(Debug)]
pub struct Row {
    pub id: String,
    pub source_bytes: u64,
    pub json_bytes: u64,
    pub worker_s: f64,
    pub worker_rss_kib: u64,
    pub reader_s: f64,
    pub reader_rss_kib: u64,
    pub nodes: u64,
}

impl Row {
    /// The JSON size over the source size.
    #[must_use]
    #[allow(clippy::cast_precision_loss, reason = "sizes far below 2^52")]
    pub fn ratio(&self) -> f64 {
        self.json_bytes as f64 / self.source_bytes.max(1) as f64
    }

    /// The failures of the gate.
    #[must_use]
    pub fn gate(&self) -> Vec<String> {
        let mut out = Vec::new();
        if self.ratio() > MAX_RATIO {
            out.push(format!(
                "{}: the JSON is {:.1} times the sources, the gate is {MAX_RATIO}",
                self.id,
                self.ratio()
            ));
        }
        let total = self.worker_s + self.reader_s;
        if total > MAX_SECONDS {
            out.push(format!(
                "{}: worker plus reader take {total:.1} s, the gate is {MAX_SECONDS} s",
                self.id
            ));
        }
        out
    }
}

fn load_average() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|t| t.split_whitespace().next().map(str::to_owned))
        .unwrap_or_else(|| "?".to_owned())
}

/// The hidden action `measure-worker`: runs the worker in `--ast-json` mode on `dir/bundle.json`
/// and writes `dir/measured.json`. A fresh process, so the rusage is the worker's alone.
pub fn measure_worker(dir: &Path) -> Result<()> {
    ensure_supported()?;
    let worker = Worker::from_env()?;
    let mut cmd = Command::new(worker.path());
    cmd.args(["--request", "bundle.json", "--ast-json", "ast.json"])
        .current_dir(dir)
        .env_clear()
        .env("LC_ALL", "C")
        .env("TZ", "UTC");
    let m = measure_tree(
        cmd,
        &dir.join("worker.log"),
        Limits {
            timeout: Duration::from_secs(3600),
            cpu: None,
            cap_kib: 256 << 20,
            grace: crate::pulp::proctree::STOP_GRACE,
        },
    )?;
    std::fs::write(dir.join("measured.json"), serde_json::to_string(&m)?)?;
    Ok(())
}

/// The hidden action `measure-reader`: reads the file and prints a [`ReadMeasure`] as JSON.
#[allow(
    clippy::disallowed_methods,
    reason = "a measurement printed for people, not a result"
)]
pub fn measure_reader(file: &Path) -> Result<()> {
    let json = std::fs::read(file).with_context(|| format!("reading {}", file.display()))?;
    let start = Instant::now();
    let result = sc_equiv_rtl::json::read(&json);
    let read_s = start.elapsed().as_secs_f64();
    let (size_nodes, size_refused) = match &result {
        Ok((ast, found)) => (ast.nodes().len() as u64, found.len() as u64),
        Err(diags) => bail!(
            "the reader refuses the JSON: {}",
            diags
                .iter()
                .map(|d| format!("{} {}", d.code().as_str(), d.message))
                .collect::<Vec<_>>()
                .join("; ")
        ),
    };
    drop(result);
    let max_rss_kib = u64::try_from(getrusage(UsageWho::RUSAGE_SELF)?.max_rss()).unwrap_or(0);
    println!(
        "{}",
        serde_json::to_string(&ReadMeasure {
            read_s,
            max_rss_kib,
            nodes: size_nodes,
            notes: size_refused
        })?
    );
    Ok(())
}

fn measure_one(input: &EquivInput) -> Result<Row> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("bundle.json"), &input.bundle)?;
    let exe = std::env::current_exe()?;
    let status = Command::new(&exe)
        .args(["equiv", "measure-worker", "--dir"])
        .arg(dir.path())
        .status()
        .context("starting the measuring process of the worker")?;
    if !status.success() {
        bail!("{}: measure-worker ended with {status}", input.id);
    }
    let measured: Measured =
        serde_json::from_slice(&std::fs::read(dir.path().join("measured.json"))?)?;
    if measured.exit_code != Some(0) || measured.killed.is_some() {
        let log = std::fs::read_to_string(dir.path().join("worker.log")).unwrap_or_default();
        let tail: Vec<&str> = log.lines().rev().take(8).collect();
        bail!(
            "{}: the worker did not finish well: {measured:?}; the end of worker.log: {}",
            input.id,
            tail.into_iter().rev().collect::<Vec<_>>().join(" | ")
        );
    }
    let json_path = dir.path().join("ast.json");
    let json_bytes = std::fs::metadata(&json_path)?.len();
    let out = Command::new(&exe)
        .args(["equiv", "measure-reader", "--file"])
        .arg(&json_path)
        .output()
        .context("starting the measuring process of the reader")?;
    if !out.status.success() {
        bail!(
            "{}: the reader failed: {}",
            input.id,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let read: ReadMeasure = serde_json::from_slice(&out.stdout)?;
    Ok(Row {
        id: input.id.clone(),
        source_bytes: input.source_bytes,
        json_bytes,
        worker_s: measured.wall_s,
        worker_rss_kib: measured.max_rss_kib,
        reader_s: read.read_s,
        reader_rss_kib: read.max_rss_kib,
        nodes: read.nodes,
    })
}

/// Measures the designs and prints the table; fails when `ibex-small` misses the gate.
pub fn run(root: &Path, design: Option<&str>) -> Result<()> {
    ensure_supported()?;
    let only = match design {
        None => None,
        Some("corpus") => Some(None),
        Some(d @ ("ibex-small" | "cdc-fifo-gray")) => Some(Some(d)),
        Some(other) => bail!("unknown design `{other}`: ibex-small, cdc-fifo-gray or corpus"),
    };
    let inputs = if let Some(one) = only {
        equiv_inputs(root, one)?
    } else {
        let mut v = equiv_inputs(root, Some("ibex-small"))?;
        v.extend(equiv_inputs(root, Some("cdc-fifo-gray"))?);
        v
    };
    let load_before = load_average();
    let mut rows = Vec::new();
    for input in &inputs {
        rows.push(measure_one(input)?);
    }
    let load_after = load_average();
    println!(
        "design\tsource bytes\tjson bytes\tratio\tworker s\tworker rss MiB\treader s\treader rss MiB\tnodes"
    );
    for r in &rows {
        println!(
            "{}\t{}\t{}\t{:.2}\t{:.2}\t{}\t{:.2}\t{}\t{}",
            r.id,
            r.source_bytes,
            r.json_bytes,
            r.ratio(),
            r.worker_s,
            r.worker_rss_kib / 1024,
            r.reader_s,
            r.reader_rss_kib / 1024,
            r.nodes
        );
    }
    println!("load average (1 min): {load_before} before, {load_after} after");
    let failures: Vec<String> = rows
        .iter()
        .filter(|r| r.id == GATED)
        .flat_map(Row::gate)
        .collect();
    for f in &failures {
        eprintln!("equiv measure: gate failed: {f}");
    }
    if !failures.is_empty() {
        bail!("the size and speed gate failed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn measure_refuses_before_reading_inputs_or_starting_tools() {
        let err = run(Path::new("/nonexistent"), Some("ibex-small")).unwrap_err();
        assert_eq!(err.to_string(), "process tree measurement requires Linux");
    }

    fn row(json: u64, worker: f64, reader: f64) -> Row {
        Row {
            id: GATED.to_owned(),
            source_bytes: 1000,
            json_bytes: json,
            worker_s: worker,
            worker_rss_kib: 0,
            reader_s: reader,
            reader_rss_kib: 0,
            nodes: 0,
        }
    }

    #[test]
    fn the_gate_can_fail_on_size_and_on_time() {
        assert_eq!(row(20_000, 10.0, 10.0).gate(), Vec::<String>::new());
        let big = row(20_001, 1.0, 1.0).gate();
        assert_eq!(big.len(), 1);
        assert!(big[0].contains("times the sources"), "{big:?}");
        let slow = row(1000, 20.0, 10.5).gate();
        assert_eq!(slow.len(), 1);
        assert!(slow[0].contains("30 s"), "{slow:?}");
        assert_eq!(row(21_000, 20.0, 20.0).gate().len(), 2);
    }
}
