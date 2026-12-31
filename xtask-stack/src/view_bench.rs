//! `cargo xtask view-bench`: the viewer gate of the tile pyramid design (`bench/view.toml`).
//!
//! For each design it builds the pyramid (`siliconcraft tiles build`: G1 time and peak memory, G2 size,
//! G6 tile bytes), serves the checkpoint (`siliconcraft serve`) and replays the route of `tile-route` over
//! an injected link (G3 first picture, G5 pans and zooms). Thresholds are data in
//! `bench/view.toml`; a gate that is missed fails the command with the design, the gate, the
//! value and the limit. G4 (cached frame time) needs a GPU and is the workstation's.

#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "byte counts, tile counts and milliseconds are far below 2^52"
)]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use clap::Args;
use sc_app::flow::StepPath;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::pulp::pnr;
use crate::pulp::results::Status;

/// The file with the route, the limits and the designs.
const CONFIG: &str = "bench/view.toml";

/// The CPU limit in s of a placed flow: about ten times the cost of `ibex.minimal` (150 to 190 s
/// at 16 threads), to stop a run that does not end. The stage budgets of
/// `bench/corpus/pnr-budgets.toml` bound the speed of a recorded run at 8 threads with the
/// design alone on its machine; this gate measures the viewer, on shared machines and at any
/// thread count.
const FLOW_CPU_LIMIT_S: u64 = 2000;

/// `cargo xtask view-bench` arguments.
#[derive(Args, Debug)]
pub struct Options {
    /// A design of `bench/view.toml` to run; repeatable. The designs that run in CI when none
    /// is given.
    #[arg(long = "design", value_name = "ID")]
    designs: Vec<String>,
    /// The `siliconcraft` program. The release build of this workspace when not given.
    #[arg(long, value_name = "FILE")]
    sc: Option<PathBuf>,
    /// The `tile-route` program. Built from this workspace when not given.
    #[arg(long, value_name = "FILE")]
    route_bin: Option<PathBuf>,
    /// Where the results go: one JSON file per design. `target/bench/view` when not given.
    #[arg(long, value_name = "DIR")]
    out: Option<PathBuf>,
    /// Threads of the pyramid build; 0 uses all cores.
    #[arg(long, default_value_t = 0)]
    threads: usize,
    /// Run the route with every group of tiles on (the technology layers as well as the
    /// placement layers), against the `_all` limits. The result goes to `<id>-all.json`.
    #[arg(long)]
    all_groups: bool,
    /// The plain limits and one route run (manual runs, the large design). Without it the time
    /// limits are the limits times the `[ci]` factor and the best of the `[ci]` runs counts.
    #[arg(long)]
    strict: bool,
    /// The measurement of the client of the workstation (`--client`).
    #[command(flatten)]
    client: ClientMode,
}

/// `view-bench --client`: the tile viewer of the workstation against a running server.
#[derive(Args, Debug)]
pub struct ClientMode {
    /// Measure the tile viewer of the workstation instead of the gates: run the ignored
    /// measurement of `sc-ui` against a running `siliconcraft serve` (`--run` or `--url`) and print its
    /// JSON line per run (memory, frame time, the way back to a sharp view, the adapter). No
    /// design is built and no gate is checked.
    #[arg(long, conflicts_with_all = ["designs", "sc", "route_bin", "out", "all_groups", "strict"])]
    client: bool,
    /// With `--client`: the run directory of `siliconcraft serve --run`, whose session socket is measured.
    #[arg(long = "run", value_name = "DIR", requires = "client")]
    run_dir: Option<PathBuf>,
    /// With `--client`: the address of the server instead (`http://host:port` or `unix:/path`).
    #[arg(long, requires = "client")]
    url: Option<String>,
    /// With `--client`: frames timed in each run.
    #[arg(long, default_value_t = 60)]
    frames: usize,
    /// With `--client`: runs, one after the other.
    #[arg(long, default_value_t = 1)]
    runs: usize,
    /// With `--client`: build the client with the release profile, as the window ships.
    #[arg(long, requires = "client")]
    release: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    schema: u32,
    route: Route,
    ci: CiMode,
    gates: Gates,
    #[serde(rename = "design")]
    designs: Vec<Design>,
}

/// How `cargo xtask ci` treats the clock: the route runs in real time with injected sleeps, so a
/// loaded host moves every time. Counts and bytes are checked as they are; a time limit is the
/// limit times `time_factor`, and the best of `route_runs` runs counts.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct CiMode {
    time_factor: f64,
    route_runs: usize,
}

/// The injected link.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Route {
    rtt_ms: f64,
    mbit: f64,
    conns: u32,
    screen: String,
    timeout_s: u64,
    /// How long `siliconcraft serve` may take to print its ready line (load and pyramid build).
    ready_timeout_s: u64,
}

/// The limits of the gates. A limit that is absent is reported and not gated.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Gates {
    g1_build_wall_s: Option<f64>,
    g1_peak_rss_gib: Option<f64>,
    g2_size_ratio: Option<f64>,
    g3_first_picture_ms: Option<f64>,
    g5_pan_sharp_p95_ms: Option<f64>,
    g5_zoom_sharp_factor: Option<f64>,
    g5_zoom_no_hole_ms: Option<f64>,
    g6_p99_tile_bytes: Option<u64>,
    /// The most rounds a zoom step needs: its requests over the connections, rounded up.
    g5_zoom_rounds: Option<u64>,
    /// The bytes and the requests of the whole route.
    route_bytes: Option<u64>,
    route_requests: Option<u64>,
    /// The same for the route with every group of tiles on (its bytes need time on the link, so
    /// the pans have a limit of their own; without one they keep the plain limit).
    g5_pan_sharp_p95_ms_all: Option<f64>,
    g5_zoom_rounds_all: Option<u64>,
    route_bytes_all: Option<u64>,
    route_requests_all: Option<u64>,
}

impl Gates {
    /// The limits for a route with the placement group only (`all` false), or with every group on:
    /// the counts and bytes of the second take the `_all` limits, and are not gated without them.
    fn for_groups(&self, all: bool) -> Gates {
        let mut g = self.clone();
        if all {
            g.g5_pan_sharp_p95_ms = self.g5_pan_sharp_p95_ms_all.or(self.g5_pan_sharp_p95_ms);
            g.g5_zoom_rounds = self.g5_zoom_rounds_all;
            g.route_bytes = self.route_bytes_all;
            g.route_requests = self.route_requests_all;
        }
        g
    }

    /// The limits of `self` where it has one, else those of `base`.
    fn over(&self, base: &Gates) -> Gates {
        Gates {
            g1_build_wall_s: self.g1_build_wall_s.or(base.g1_build_wall_s),
            g1_peak_rss_gib: self.g1_peak_rss_gib.or(base.g1_peak_rss_gib),
            g2_size_ratio: self.g2_size_ratio.or(base.g2_size_ratio),
            g3_first_picture_ms: self.g3_first_picture_ms.or(base.g3_first_picture_ms),
            g5_pan_sharp_p95_ms: self.g5_pan_sharp_p95_ms.or(base.g5_pan_sharp_p95_ms),
            g5_zoom_sharp_factor: self.g5_zoom_sharp_factor.or(base.g5_zoom_sharp_factor),
            g5_zoom_no_hole_ms: self.g5_zoom_no_hole_ms.or(base.g5_zoom_no_hole_ms),
            g6_p99_tile_bytes: self.g6_p99_tile_bytes.or(base.g6_p99_tile_bytes),
            g5_zoom_rounds: self.g5_zoom_rounds.or(base.g5_zoom_rounds),
            route_bytes: self.route_bytes.or(base.route_bytes),
            route_requests: self.route_requests.or(base.route_requests),
            g5_pan_sharp_p95_ms_all: self
                .g5_pan_sharp_p95_ms_all
                .or(base.g5_pan_sharp_p95_ms_all),
            g5_zoom_rounds_all: self.g5_zoom_rounds_all.or(base.g5_zoom_rounds_all),
            route_bytes_all: self.route_bytes_all.or(base.route_bytes_all),
            route_requests_all: self.route_requests_all.or(base.route_requests_all),
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Design {
    id: String,
    /// Runs when no design is named (CI).
    ci: bool,
    source: Source,
    /// Overrides `route.ready_timeout_s`.
    ready_timeout_s: Option<u64>,
    #[serde(default)]
    gates: Gates,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Source {
    /// A checkpoint made here by our placed flow from a corpus variant.
    Flow { variant: String },
    /// A checkpoint file whose path is in the environment variable `env`.
    Checkpoint { env: String },
}

fn parse(text: &str) -> Result<Config> {
    let c: Config = toml::from_str(text).with_context(|| format!("bad {CONFIG}"))?;
    if c.schema != 1 {
        bail!("{CONFIG}: schema {} is not 1", c.schema);
    }
    if c.route.rtt_ms < 0.0 || c.route.mbit <= 0.0 {
        bail!("{CONFIG}: the route needs rtt_ms >= 0 and mbit > 0");
    }
    // The route stands for the workstation: as many connections as it has fetch threads.
    if c.route.conns as usize != sc_tiles::http::CLIENT_CONNECTIONS {
        bail!(
            "{CONFIG}: route.conns is {}, the client of the workstation uses {} connections (sc_tiles::http::CLIENT_CONNECTIONS)",
            c.route.conns,
            sc_tiles::http::CLIENT_CONNECTIONS
        );
    }
    if c.ci.time_factor < 1.0 || c.ci.route_runs == 0 {
        bail!("{CONFIG}: ci.time_factor must be at least 1 and ci.route_runs at least 1");
    }
    let mut seen = std::collections::BTreeSet::new();
    for d in &c.designs {
        if !seen.insert(d.id.as_str()) {
            bail!("{CONFIG}: design {} is listed twice", d.id);
        }
    }
    Ok(c)
}

/// One leg of the route, as `tile-route` reports it.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Leg {
    kind: String,
    no_hole_ms: Option<f64>,
    sharp_ms: Option<f64>,
    bytes: u64,
    requests: u64,
}

/// What one design measured.
#[derive(Clone, Debug)]
struct Measured {
    build_wall_s: f64,
    peak_rss_gib: Option<f64>,
    archive_bytes: u64,
    checkpoint_bytes: u64,
    p99_tile_bytes: u64,
    first_picture_ms: Option<f64>,
    legs: Vec<Leg>,
    total_bytes: u64,
    total_requests: u64,
}

/// The verdict of one gate.
#[derive(Debug, PartialEq, Serialize)]
struct Verdict {
    gate: &'static str,
    what: String,
    value: Option<f64>,
    limit: Option<f64>,
    /// `None` when there is no limit or nothing to compare.
    pass: Option<bool>,
    /// A time: scaled by the factor of the mode, and the best of several runs counts.
    time: bool,
}

impl Verdict {
    fn at_most(
        gate: &'static str,
        what: &str,
        value: Option<f64>,
        limit: Option<f64>,
        time: Option<f64>,
    ) -> Verdict {
        // A time limit is scaled; a count or a size is not.
        let limit = limit.map(|l| l * time.unwrap_or(1.0));
        let pass = match (value, limit) {
            (_, None) => None,
            // A number that was not measured is a miss, never a pass.
            (None, Some(_)) => Some(false),
            (Some(v), Some(l)) => Some(v <= l),
        };
        Verdict {
            gate,
            what: what.to_owned(),
            value,
            limit,
            pass,
            time: time.is_some(),
        }
    }
}

/// The verdicts of several runs of the route as one: a time gate takes its best value, a gate of
/// counts and sizes the first run's (they do not depend on the clock).
fn best(runs: Vec<Vec<Verdict>>) -> Vec<Verdict> {
    let mut it = runs.into_iter();
    let mut out = it.next().unwrap_or_default();
    for run in it {
        for (mine, other) in out.iter_mut().zip(run) {
            if !mine.time {
                continue;
            }
            let better = match (mine.value, other.value) {
                (_, None) => false,
                (None, Some(_)) => true,
                (Some(a), Some(b)) => b < a,
            };
            if better {
                *mine = other;
            }
        }
    }
    out
}

/// The 95th percentile by nearest rank; `None` when a value is missing or there is none.
fn p95(values: &[Option<f64>]) -> Option<f64> {
    let mut v: Vec<f64> = values.iter().copied().collect::<Option<_>>()?;
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    let rank = (0.95 * v.len() as f64).ceil() as usize;
    Some(v[rank.clamp(1, v.len()) - 1])
}

/// The time that the bytes of a zoom step alone need: over the link, plus two round trips.
fn zoom_floor_ms(bytes: u64, route: &Route) -> f64 {
    bytes as f64 * 8.0 / (route.mbit * 1e6) * 1e3 + 2.0 * route.rtt_ms
}

/// All gates of one design: a verdict each, in the order of the plan.
#[allow(clippy::too_many_lines, reason = "one verdict per gate in a row")]
fn evaluate(g: &Gates, m: &Measured, route: &Route, factor: f64) -> Vec<Verdict> {
    let t = Some(factor);
    let mut v = vec![
        Verdict::at_most(
            "G1",
            "pyramid build wall time (s)",
            Some(m.build_wall_s),
            g.g1_build_wall_s,
            t,
        ),
        Verdict::at_most(
            "G1",
            "pyramid build peak memory (GiB)",
            m.peak_rss_gib,
            g.g1_peak_rss_gib,
            None,
        ),
        Verdict::at_most(
            "G2",
            "archive over checkpoint bytes",
            Some(m.archive_bytes as f64 / m.checkpoint_bytes.max(1) as f64),
            g.g2_size_ratio,
            None,
        ),
        Verdict::at_most(
            "G3",
            "first picture (ms)",
            m.first_picture_ms,
            g.g3_first_picture_ms,
            t,
        ),
        Verdict::at_most(
            "G6",
            "p99 compressed tile (bytes)",
            Some(m.p99_tile_bytes as f64),
            g.g6_p99_tile_bytes.map(|b| b as f64),
            None,
        ),
        Verdict::at_most(
            "G5",
            "route bytes",
            Some(m.total_bytes as f64),
            g.route_bytes.map(|b| b as f64),
            None,
        ),
        Verdict::at_most(
            "G5",
            "route requests",
            Some(m.total_requests as f64),
            g.route_requests.map(|b| b as f64),
            None,
        ),
    ];
    let pans: Vec<Option<f64>> = m
        .legs
        .iter()
        .filter(|l| l.kind == "pan")
        .map(|l| l.sharp_ms)
        .collect();
    v.push(Verdict::at_most(
        "G5",
        "pans: p95 time until sharp (ms)",
        if pans.is_empty() { None } else { p95(&pans) },
        g.g5_pan_sharp_p95_ms,
        t,
    ));
    // Zooms: every step is judged alone; the worst ratio to its floor is the value.
    let zooms: Vec<&Leg> = m
        .legs
        .iter()
        .filter(|l| l.kind == "zoom_in" || l.kind == "zoom_out")
        .collect();
    let worst_ratio = zooms
        .iter()
        .map(|l| l.sharp_ms.map(|s| s / zoom_floor_ms(l.bytes, route)))
        .collect::<Option<Vec<f64>>>()
        .and_then(|r| r.into_iter().max_by(f64::total_cmp));
    v.push(Verdict::at_most(
        "G5",
        "zooms: worst time until sharp over its floor (bytes / rate + 2 RTT)",
        if zooms.is_empty() { None } else { worst_ratio },
        g.g5_zoom_sharp_factor,
        t,
    ));
    let worst_hole = zooms
        .iter()
        .map(|l| l.no_hole_ms)
        .collect::<Option<Vec<f64>>>()
        .and_then(|r| r.into_iter().max_by(f64::total_cmp));
    v.push(Verdict::at_most(
        "G5",
        "zooms: worst time with a hole (ms)",
        if zooms.is_empty() { None } else { worst_hole },
        g.g5_zoom_no_hole_ms,
        None,
    ));
    let rounds = zooms
        .iter()
        .map(|l| l.requests.div_ceil(u64::from(route.conns.max(1))))
        .max();
    v.push(Verdict::at_most(
        "G5",
        "zooms: most request rounds of a step (requests over connections)",
        rounds.map(|r| r as f64),
        g.g5_zoom_rounds.map(|r| r as f64),
        None,
    ));
    v
}

fn failures(design: &str, verdicts: &[Verdict]) -> Vec<String> {
    verdicts
        .iter()
        .filter(|v| v.pass == Some(false))
        .map(|v| {
            let value = v
                .value
                .map_or("not measured".to_owned(), |x| format!("{x:.3}"));
            let limit = v.limit.map_or(String::new(), |x| format!("{x}"));
            format!("{design}: {} {}: {value}, limit {limit}", v.gate, v.what)
        })
        .collect()
}

fn load_average() -> String {
    let text = std::fs::read_to_string("/proc/loadavg").unwrap_or_default();
    text.split_whitespace()
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

/// The high-water mark of the resident set of a process, in GiB (Linux).
fn peak_rss_gib(pid: u32) -> Option<f64> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    let kib: f64 = text
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))?
        .split_whitespace()
        .next()?
        .parse()
        .ok()?;
    Some(kib / (1024.0 * 1024.0))
}

/// Runs `cmd` to its end and returns its output, its wall time and the largest high-water mark
/// of its resident set that was seen while it ran.
fn timed(cmd: &mut Command) -> Result<(std::process::Output, f64, Option<f64>)> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[allow(clippy::disallowed_methods, reason = "a measured wall time")]
    let start = Instant::now();
    let child = cmd
        .spawn()
        .with_context(|| format!("cannot start {}", cmd.get_program().to_string_lossy()))?;
    let pid = child.id();
    // The output pipes are read on threads by `wait_with_output`; the memory is sampled here.
    let (tx, rx) = std::sync::mpsc::channel();
    let handle = std::thread::Builder::new()
        .name("view-bench-wait".into())
        .spawn(move || {
            let _ = tx.send(child.wait_with_output());
        })?;
    let mut peak: Option<f64> = None;
    let out = loop {
        if let Some(p) = peak_rss_gib(pid) {
            peak = Some(peak.map_or(p, |q| q.max(p)));
        }
        match rx.recv_timeout(Duration::from_millis(20)) {
            Ok(r) => break r?,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => bail!("lost the process"),
        }
    };
    let _ = handle.join();
    Ok((out, start.elapsed().as_secs_f64(), peak))
}

fn text(out: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// Makes the placed checkpoint of the corpus variant `variant` and returns its path: `bench
/// corpus pnr --variant V --to placement` (synthesis, floorplan, global and detailed placement)
/// into `work`, then the checkpoint of the one run folder that run keeps
/// (`work/<variant>/t<threads>/run-<last step>`).
fn flow_checkpoint(variant: &str, work: &Path) -> Result<PathBuf> {
    if work.exists() {
        std::fs::remove_dir_all(work)?;
    }
    std::fs::create_dir_all(work)?;
    eprintln!("view-bench: {variant}: our flow (synthesis and placement), this takes minutes");
    let args = flow_args(variant, work);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    xtask::cmd::run("cargo", &args)
        .with_context(|| format!("the placed flow of {variant} failed"))?;
    let (run, step) = kept_run(&work.join(variant))?;
    placed_row_ok(work, variant, &step)?;
    let path = StepPath::parse(&step).map_err(|d| anyhow::anyhow!("{d:?}"))?;
    sc_app::store::resolve_step(&run, &path)
        .map_err(|d| anyhow::anyhow!("the checkpoint of `{step}`: {d:?}"))
}

/// The arguments of `cargo` for the placed flow of `variant` into `work`, with
/// [`FLOW_CPU_LIMIT_S`] in place of the stage budgets of the corpus.
fn flow_args(variant: &str, work: &Path) -> Vec<String> {
    let limit = FLOW_CPU_LIMIT_S.to_string();
    let work = work.to_string_lossy();
    [
        "xtask",
        "bench",
        "corpus",
        "pnr",
        "--variant",
        variant,
        "--to",
        "placement",
        "--dry",
        "--cpu-limit",
        &limit,
        "--run-dir",
        &work,
    ]
    .map(str::to_owned)
    .to_vec()
}

/// Refuses a placed flow that did not end well: the row of `variant` in `<work>/rows.jsonl` must
/// have the status `ok`, end at the step whose run folder is kept (`kept`), and have run the
/// step `detailed`, so that the kept checkpoint is the end of `--to placement` and not the
/// result of a flow that stopped or failed earlier.
///
/// # Errors
/// There is no such row, or it fails one of these, naming the step.
fn placed_row_ok(work: &Path, variant: &str, kept: &str) -> Result<()> {
    let file = work.join("rows.jsonl");
    let text = std::fs::read_to_string(&file).with_context(|| {
        format!(
            "cannot read {} (the rows of the placed flow)",
            file.display()
        )
    })?;
    let row = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| {
            serde_json::from_str::<pnr::Row>(l)
                .with_context(|| format!("{}: a line is no row", file.display()))
        })
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .rfind(|r| r.design_id == variant)
        .with_context(|| format!("{} has no row of `{variant}`", file.display()))?;
    if row.status != Status::Ok {
        bail!(
            "the placed flow of {variant} ended with status `{}` at step `{}`: {}",
            row.status.as_str(),
            row.failed_step.as_deref().unwrap_or("unknown"),
            row.first_error.as_deref().unwrap_or("no error line")
        );
    }
    // The kept run is the last one, at the most threads.
    let steps: Vec<&str> = row
        .runs
        .last()
        .map(|r| r.steps.iter().map(|s| s.step.as_str()).collect())
        .unwrap_or_default();
    if steps.last() != Some(&kept) {
        bail!(
            "the placed flow of {variant} ended at step `{}`, but the kept run is `run-{kept}`",
            steps.last().copied().unwrap_or("none")
        );
    }
    if !steps.contains(&"detailed") {
        bail!(
            "the placed flow of {variant} stopped at step `{kept}` before the step `detailed`: it is not a placed design"
        );
    }
    Ok(())
}

/// The run folder that a pnr run keeps in `variant_dir` (`t<threads>/run-<step>`) and its step.
///
/// # Errors
/// There is not exactly one such folder.
fn kept_run(variant_dir: &Path) -> Result<(PathBuf, String)> {
    let mut found = Vec::new();
    for t in std::fs::read_dir(variant_dir)
        .with_context(|| format!("cannot read {}", variant_dir.display()))?
    {
        let t = t?.path();
        if !t.is_dir() {
            continue;
        }
        for r in std::fs::read_dir(&t)? {
            let r = r?.path();
            let name = r.file_name().map(|n| n.to_string_lossy().into_owned());
            if let Some(step) = name.as_deref().and_then(|n| n.strip_prefix("run-")) {
                found.push((r.clone(), step.to_owned()));
            }
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        n => bail!(
            "{} holds {n} kept run folders (`t<threads>/run-<step>`), not one",
            variant_dir.display()
        ),
    }
}

fn tile_route(root: &Path, given: Option<&Path>) -> Result<PathBuf> {
    if let Some(p) = given {
        return Ok(p.to_owned());
    }
    let target = xtask::claim::target_dir(root);
    xtask::claim::claim_target(root, &target)?;
    xtask::cmd::run(
        "cargo",
        &[
            "build",
            "--locked",
            "-p",
            "sc-tiles",
            "--features",
            "client",
            "--bin",
            "tile-route",
        ],
    )?;
    let bin = target.join("debug/tile-route");
    if !bin.is_file() {
        bail!("{} was not built", bin.display());
    }
    Ok(bin)
}

/// Builds, serves and replays one design.
#[allow(
    clippy::too_many_arguments,
    reason = "one design with its tools and folders"
)]
fn measure(
    d: &Design,
    cfg: &Config,
    sc: &Path,
    route_bin: &Path,
    out_dir: &Path,
    threads: usize,
    runs: usize,
    all_groups: bool,
) -> Result<(Vec<Measured>, Value, Vec<Value>)> {
    let work = out_dir.join(&d.id);
    if work.exists() {
        std::fs::remove_dir_all(&work)?;
    }
    std::fs::create_dir_all(&work)?;
    let checkpoint = match &d.source {
        Source::Flow { variant } => flow_checkpoint(variant, &work.join("flow"))?,
        Source::Checkpoint { env } => {
            let path = std::env::var_os(env).map(PathBuf::from).with_context(|| {
                format!("{}: set {env} to a checkpoint of the current schema", d.id)
            })?;
            if !path.is_file() {
                bail!(
                    "{}: the checkpoint {} (from {env}) does not exist",
                    d.id,
                    path.display()
                );
            }
            path
        }
    };
    let checkpoint_bytes = std::fs::metadata(&checkpoint)?.len();
    let archive = work.join("pyramid.sctiles");
    let (built, wall, rss) = timed(
        Command::new(sc)
            .args(["tiles", "build"])
            .arg(&checkpoint)
            .arg("-o")
            .arg(&archive)
            .args(["--threads", &threads.to_string(), "--color", "never"]),
    )?;
    if !built.status.success() {
        bail!(
            "{}: `siliconcraft tiles build` failed:\n{}",
            d.id,
            text(&built)
        );
    }
    let report: Value = serde_json::from_slice(&built.stdout)
        .with_context(|| format!("{}: the build report is not JSON", d.id))?;
    let archive_bytes = report["total_bytes"]
        .as_u64()
        .context("the build report has no total_bytes")?;
    let p99 = report["p99_tile_bytes"]
        .as_u64()
        .context("the build report has no p99_tile_bytes")?;

    // The server runs in a short temporary folder: a socket path is limited to about 100 bytes.
    let run = tempfile::Builder::new().prefix("sc-view-").tempdir()?;
    let mut server = Command::new(sc)
        .arg("serve")
        .arg(&checkpoint)
        .arg("--run")
        .arg(run.path())
        .args(["--threads", &threads.to_string(), "--color", "never"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("cannot start `siliconcraft serve`")?;
    let ready_s = d.ready_timeout_s.unwrap_or(cfg.route.ready_timeout_s);
    let routed = serve_and_route(
        &mut server,
        route_bin,
        &cfg.route,
        runs,
        ready_s,
        all_groups,
    );
    stop(&mut server);
    let routed = routed.with_context(|| format!("{}: the route", d.id))?;
    let mut measured = Vec::new();
    for r in &routed {
        let legs: Vec<Leg> =
            serde_json::from_value(r["legs"].clone()).context("the route report has no legs")?;
        measured.push(Measured {
            build_wall_s: wall,
            peak_rss_gib: rss,
            archive_bytes,
            checkpoint_bytes,
            p99_tile_bytes: p99,
            first_picture_ms: r["first_picture_ms"].as_f64(),
            legs,
            total_bytes: r["total_bytes"].as_u64().context("no total_bytes")?,
            total_requests: r["total_requests"].as_u64().context("no total_requests")?,
        });
    }
    Ok((measured, report, routed))
}

/// Stops our own server: SIGTERM, then SIGKILL when it has not ended in ten seconds.
fn stop(server: &mut std::process::Child) {
    let _ = Command::new("kill")
        .arg("-TERM")
        .arg(server.id().to_string())
        .status();
    #[allow(clippy::disallowed_methods, reason = "a bound on waiting")]
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if server.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = server.kill();
    let _ = server.wait();
}

/// Waits for the one JSON line of `siliconcraft serve`, then runs `tile-route` against its socket.
fn serve_and_route(
    server: &mut std::process::Child,
    route_bin: &Path,
    r: &Route,
    runs: usize,
    ready_s: u64,
    all_groups: bool,
) -> Result<Vec<Value>> {
    use std::io::BufRead as _;
    let out = server.stdout.take().context("no output of the server")?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("view-bench-ready".into())
        .spawn(move || {
            let mut line = String::new();
            let mut r = std::io::BufReader::new(out);
            if r.read_line(&mut line).is_ok_and(|n| n > 0) {
                let _ = tx.send(line);
            }
            // Keep the pipe drained.
            let _ = std::io::copy(&mut r, &mut std::io::sink());
        })?;
    let line = rx
        .recv_timeout(Duration::from_secs(ready_s))
        .with_context(|| {
            format!("the server printed no ready line in {ready_s} s (route.ready_timeout_s)")
        })?;
    let ready: Value = serde_json::from_str(line.trim()).context("the ready line is not JSON")?;
    let socket = ready["socket"]
        .as_str()
        .context("the ready line has no socket")?;
    let mut reports = Vec::new();
    // Every run starts with an empty client cache; the server and its pyramid stay.
    for _ in 0..runs {
        let out = Command::new(route_bin)
            .arg(format!("unix:{socket}"))
            .args([
                "--rtt-ms",
                &r.rtt_ms.to_string(),
                "--mbit",
                &r.mbit.to_string(),
                "--conns",
                &r.conns.to_string(),
                "--screen",
                &r.screen,
                "--timeout-s",
                &r.timeout_s.to_string(),
                "--groups",
                if all_groups { "all" } else { "placement" },
            ])
            .stdin(Stdio::null())
            .output()
            .context("cannot run tile-route")?;
        if !out.status.success() {
            bail!("tile-route failed:\n{}", text(&out));
        }
        reports.push(serde_json::from_slice(&out.stdout).context("tile-route printed no JSON")?);
    }
    Ok(reports)
}

fn print_table(id: &str, verdicts: &[Verdict]) {
    println!("{id}:");
    for v in verdicts {
        let status = match v.pass {
            Some(true) => "pass",
            Some(false) => "FAIL",
            None => "report",
        };
        let value = v.value.map_or("-".to_owned(), |x| format!("{x:.3}"));
        let limit = v.limit.map_or("-".to_owned(), |x| format!("{x}"));
        println!(
            "  {} {:<6} {:<66} {value:>12}  limit {limit}",
            v.gate, status, v.what
        );
    }
}

/// Runs the designs; fails when a gate is missed.
///
/// # Errors
/// A design that cannot be built, served or replayed, or a gate that is missed (all designs run
/// first; the message lists every miss).
pub fn run(root: &Path, o: &Options) -> Result<()> {
    let c = &o.client;
    if c.client {
        return crate::view_client::run(
            c.run_dir.as_deref(),
            c.url.as_deref(),
            c.frames,
            c.runs,
            c.release,
        );
    }
    gates(root, o)
}

/// The gates of the designs of `bench/view.toml` (see [`run`]).
fn gates(root: &Path, o: &Options) -> Result<()> {
    let cfg = parse(&std::fs::read_to_string(root.join(CONFIG))?)?;
    let chosen: Vec<&Design> = if o.designs.is_empty() {
        cfg.designs.iter().filter(|d| d.ci).collect()
    } else {
        o.designs
            .iter()
            .map(|id| {
                cfg.designs
                    .iter()
                    .find(|d| &d.id == id)
                    .with_context(|| format!("{CONFIG}: no design `{id}`"))
            })
            .collect::<Result<_>>()?
    };
    if chosen.is_empty() {
        bail!("{CONFIG}: no design to run");
    }
    let sc = match &o.sc {
        Some(p) => p.canonicalize()?,
        None => crate::sc_tools::sc_binary(root)?,
    };
    let route_bin = tile_route(root, o.route_bin.as_deref())?;
    let out_dir = o
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/bench/view"));
    std::fs::create_dir_all(&out_dir)?;
    // Two runs in one worktree would share the work folders and the library file.
    std::fs::create_dir_all(root.join("out"))?;
    let lock = std::fs::File::create(root.join("out/.view-bench.lock"))?;
    if lock.try_lock().is_err() {
        bail!("another view-bench is running in this workspace (out/.view-bench.lock)");
    }
    // A design that is not part of CI runs strictly: the plain limits and one route.
    let strict = o.strict || chosen.iter().any(|d| !d.ci);
    let (factor, runs) = if strict {
        (1.0, 1)
    } else {
        (cfg.ci.time_factor, cfg.ci.route_runs)
    };
    println!(
        "view-bench: {} (time limits x {factor}, best of {runs} route run(s))",
        if strict { "strict" } else { "ci" }
    );
    let mut missed = Vec::new();
    for d in chosen {
        let load_before = load_average();
        let (ms, report, routed) = measure(
            d,
            &cfg,
            &sc,
            &route_bin,
            &out_dir,
            o.threads,
            runs,
            o.all_groups,
        )?;
        let gates = d.gates.over(&cfg.gates).for_groups(o.all_groups);
        let verdicts = best(
            ms.iter()
                .map(|m| evaluate(&gates, m, &cfg.route, factor))
                .collect(),
        );
        let m = &ms[0];
        print_table(&d.id, &verdicts);
        missed.extend(failures(&d.id, &verdicts));
        let record = json!({
            "design": d.id,
            "groups": if o.all_groups { "all" } else { "placement" },
            "route": cfg.route,
            "mode": if strict { "strict" } else { "ci" },
            "time_factor": factor,
            "limits": gates,
            "verdicts": verdicts,
            "load_before": load_before,
            "load_after": load_average(),
            "build": report,
            "route_report": routed,
            "peak_rss_gib": m.peak_rss_gib,
            "build_wall_s": m.build_wall_s,
        });
        let file = out_dir.join(format!(
            "{}{}.json",
            d.id,
            if o.all_groups { "-all" } else { "" }
        ));
        std::fs::write(&file, serde_json::to_vec_pretty(&record)?)
            .with_context(|| format!("cannot write {}", file.display()))?;
        println!("  result: {}", file.display());
    }
    if missed.is_empty() {
        Ok(())
    } else {
        bail!("view gate missed:\n  {}", missed.join("\n  "))
    }
}

#[cfg(test)]
mod tests {
    /// Writes the row a pnr run writes, through its own type: the steps are those of its last
    /// run.
    fn write_row(work: &std::path::Path, status: &str, steps: &[&str]) {
        let step = |s: &&str| {
            json!({"step": s, "status": "ok", "wall_s": 0.2, "cpu_s": 0.1, "max_rss_mib": 195,
                "sampled_peak_mib": 195, "exit_code": 0, "signal": null, "first_error": null})
        };
        let run = |threads: u32, steps: Vec<Value>| {
            json!({"threads": threads, "steps": steps, "wall_s": 35.3, "cpu_s": 149.9,
                "max_rss_mib": 584, "sampled_peak_mib": 600})
        };
        let row: pnr::Row = serde_json::from_value(json!({
            "design_id": "v.d", "cells_estimate": 20_000, "status": status,
            "failed_step": "map", "first_error": "boom", "error_code": null, "cells": 9861,
            "hpwl_dbu": 483_999_565.0, "overflow": 0.099, "kept_step": steps.last(),
            "runs": [run(1, vec![]), run(8, steps.iter().map(step).collect())],
            "loadavg_start": "0.5 0.5 0.5", "loadavg_end": "0.5 0.5 0.5", "log_dir": "out/x"
        }))
        .unwrap();
        let line = serde_json::to_string(&row).unwrap();
        std::fs::write(work.join("rows.jsonl"), format!("{line}\n")).unwrap();
    }

    /// The placed flow of the viewer has a limit of its own: under the stage budgets a machine
    /// with more threads stops it.
    #[test]
    fn the_placed_flow_runs_under_its_own_cpu_limit() {
        let args = super::flow_args("v.d", std::path::Path::new("w"));
        let at = args.iter().position(|a| a == "--cpu-limit").unwrap();
        assert_eq!(args[at + 1], super::FLOW_CPU_LIMIT_S.to_string());
        assert!(!args.iter().any(|a| a == "--record"), "{args:?}");
    }

    #[test]
    fn a_placed_flow_that_stopped_or_failed_is_refused_naming_the_step() {
        let t = tempfile::tempdir().unwrap();
        let w = t.path();
        write_row(w, "ok", &["map", "detailed", "legalize_new"]);
        super::placed_row_ok(w, "v.d", "legalize_new").unwrap();
        // The run that is kept is `run-map`: the flow stopped before placement.
        write_row(w, "ok", &["synth", "map"]);
        let e = super::placed_row_ok(w, "v.d", "map")
            .unwrap_err()
            .to_string();
        assert!(e.contains("before the step `detailed`"), "{e}");
        // A row that failed.
        write_row(w, "error", &["synth", "map"]);
        let e = super::placed_row_ok(w, "v.d", "map")
            .unwrap_err()
            .to_string();
        assert!(e.contains("status `error` at step `map`: boom"), "{e}");
        // The kept run is not the last step of the row.
        write_row(w, "ok", &["detailed", "legalize_new"]);
        let e = super::placed_row_ok(w, "v.d", "detailed")
            .unwrap_err()
            .to_string();
        assert!(e.contains("ended at step `legalize_new`"), "{e}");
        let e = super::placed_row_ok(w, "other", "detailed")
            .unwrap_err()
            .to_string();
        assert!(e.contains("no row of `other`"), "{e}");
    }

    #[test]
    fn the_kept_run_is_the_one_run_folder_of_the_pnr_run() {
        let t = tempfile::tempdir().unwrap();
        let v = t.path().join("v");
        std::fs::create_dir_all(v.join("t8/run-pre_cts_def")).unwrap();
        std::fs::write(v.join("t8/flow.sdc"), "").unwrap();
        let (run, step) = super::kept_run(&v).unwrap();
        assert_eq!(
            (run, step),
            (v.join("t8/run-pre_cts_def"), "pre_cts_def".to_owned())
        );
        std::fs::create_dir_all(v.join("t8/run-other")).unwrap();
        let err = super::kept_run(&v).unwrap_err().to_string();
        assert!(err.contains("2 kept run folders"), "{err}");
        let err = super::kept_run(&t.path().join("none"))
            .unwrap_err()
            .to_string();
        assert!(err.contains("cannot read"), "{err}");
    }

    use super::*;

    fn route() -> Route {
        Route {
            rtt_ms: 50.0,
            mbit: 20.0,
            conns: 16,
            screen: "2048x1536".into(),
            timeout_s: 60,
            ready_timeout_s: 60,
        }
    }

    fn leg(kind: &str, no_hole: Option<f64>, sharp: Option<f64>, bytes: u64) -> Leg {
        Leg {
            kind: kind.into(),
            no_hole_ms: no_hole,
            sharp_ms: sharp,
            bytes,
            requests: bytes / 10_000,
        }
    }

    fn good() -> Measured {
        Measured {
            build_wall_s: 10.0,
            peak_rss_gib: Some(1.0),
            archive_bytes: 100,
            checkpoint_bytes: 1000,
            p99_tile_bytes: 1000,
            first_picture_ms: Some(400.0),
            total_bytes: 260_000,
            total_requests: 26,
            legs: vec![
                leg("fit", Some(300.0), Some(400.0), 1000),
                // 250 000 bytes: 100 ms of link plus 100 ms of round trips = 200 ms floor.
                leg("zoom_in", Some(0.0), Some(230.0), 250_000),
                leg("pan", Some(0.0), Some(120.0), 5000),
                leg("pan", Some(0.0), Some(200.0), 5000),
                leg("zoom_out", Some(0.0), Some(100.0), 1000),
            ],
        }
    }

    fn limits() -> Gates {
        Gates {
            g1_build_wall_s: Some(30.0),
            g1_peak_rss_gib: Some(4.0),
            g2_size_ratio: Some(0.25),
            g3_first_picture_ms: Some(1000.0),
            g5_pan_sharp_p95_ms: Some(300.0),
            g5_zoom_sharp_factor: Some(1.2),
            g5_zoom_no_hole_ms: Some(50.0),
            g6_p99_tile_bytes: Some(262_144),
            g5_zoom_rounds: Some(2),
            route_bytes: Some(300_000),
            route_requests: Some(40),
            g5_pan_sharp_p95_ms_all: None,
            g5_zoom_rounds_all: None,
            route_bytes_all: None,
            route_requests_all: None,
        }
    }

    fn missed(m: &Measured) -> Vec<String> {
        failures("d", &evaluate(&limits(), m, &route(), 1.0))
    }

    #[test]
    fn a_good_run_passes_every_gate() {
        assert_eq!(missed(&good()), Vec::<String>::new());
    }

    #[test]
    fn each_gate_can_fail_and_names_itself() {
        type Change = Box<dyn Fn(&mut Measured)>;
        let cases: Vec<(&str, Change)> = vec![
            ("G1 pyramid build wall", Box::new(|m| m.build_wall_s = 31.0)),
            (
                "G1 pyramid build peak memory",
                Box::new(|m| m.peak_rss_gib = Some(5.0)),
            ),
            (
                "G2 archive over checkpoint",
                Box::new(|m| m.archive_bytes = 300),
            ),
            (
                "G3 first picture",
                Box::new(|m| m.first_picture_ms = Some(1001.0)),
            ),
            ("G6 p99", Box::new(|m| m.p99_tile_bytes = 262_145)),
            ("G5 pans", Box::new(|m| m.legs[3].sharp_ms = Some(301.0))),
            ("G5 route bytes", Box::new(|m| m.total_bytes = 300_001)),
            ("G5 route requests", Box::new(|m| m.total_requests = 41)),
            // 250 000 bytes are 25 requests: two rounds over 16 connections; 33 are three.
            (
                "G5 zooms: most request rounds",
                Box::new(|m| m.legs[1].requests = 33),
            ),
            // 1.2 times the 200 ms floor is 240 ms.
            (
                "G5 zooms: worst time until sharp",
                Box::new(|m| m.legs[1].sharp_ms = Some(241.0)),
            ),
            (
                "G5 zooms: worst time with a hole",
                Box::new(|m| m.legs[4].no_hole_ms = Some(51.0)),
            ),
        ];
        for (what, change) in cases {
            let mut m = good();
            change(&mut m);
            let got = missed(&m);
            assert_eq!(got.len(), 1, "{what}: {got:?}");
            assert!(
                got[0].starts_with("d: ") && got[0].contains(what),
                "{what}: {got:?}"
            );
        }
    }

    #[test]
    fn a_number_that_was_not_measured_is_a_miss_but_only_with_a_limit() {
        let mut m = good();
        m.first_picture_ms = None;
        assert!(missed(&m)[0].contains("not measured"));
        let mut g = limits();
        g.g3_first_picture_ms = None;
        assert_eq!(
            failures("d", &evaluate(&g, &m, &route(), 1.0)),
            Vec::<String>::new()
        );
        // A leg that never got sharp fails the pans and the zooms.
        let mut m = good();
        m.legs[2].sharp_ms = None;
        assert!(missed(&m)[0].contains("pans"));
    }

    #[test]
    fn p95_is_the_nearest_rank() {
        let v: Vec<Option<f64>> = (1..=20).map(|x| Some(f64::from(x))).collect();
        assert_eq!(p95(&v), Some(19.0));
        assert_eq!(p95(&[Some(5.0)]), Some(5.0));
        assert_eq!(p95(&[Some(5.0), None]), None);
        assert_eq!(p95(&[]), None);
    }

    #[test]
    fn the_zoom_floor_is_bytes_over_rate_plus_two_round_trips() {
        assert!((zoom_floor_ms(250_000, &route()) - 200.0).abs() < 1e-9);
        assert!((zoom_floor_ms(0, &route()) - 100.0).abs() < 1e-9);
    }

    #[test]
    fn a_design_overrides_the_shared_limits() {
        let base = limits();
        let own = Gates {
            g1_build_wall_s: Some(120.0),
            ..Gates::default()
        };
        let merged = own.over(&base);
        assert_eq!(merged.g1_build_wall_s, Some(120.0));
        assert_eq!(merged.g3_first_picture_ms, Some(1000.0));
    }

    #[test]
    fn the_committed_config_parses_and_names_the_designs() {
        let root = xtask::workspace_root();
        let c = parse(&std::fs::read_to_string(root.join(CONFIG)).unwrap()).unwrap();
        let ci: Vec<&str> = c
            .designs
            .iter()
            .filter(|d| d.ci)
            .map(|d| d.id.as_str())
            .collect();
        assert_eq!(ci, ["ibex.minimal"]);
        assert!(
            !std::fs::read_to_string(root.join(CONFIG))
                .unwrap()
                .contains("/home/"),
            "no personal path in the file"
        );
        let redmule = c.designs.iter().find(|d| d.id == "redmule").unwrap();
        assert!(!redmule.ci);
        // The limits of the plan.
        let g = redmule.gates.over(&c.gates);
        assert_eq!(g.g1_build_wall_s, Some(120.0));
        assert_eq!(g.g1_peak_rss_gib, Some(24.0));
        assert_eq!(g.g2_size_ratio, Some(0.25));
        assert_eq!(g.g3_first_picture_ms, Some(1000.0));
        assert_eq!(g.g5_pan_sharp_p95_ms, Some(300.0));
        assert_eq!(g.g5_zoom_sharp_factor, Some(1.2));
        assert_eq!(g.g6_p99_tile_bytes, Some(262_144));
        assert_eq!((c.route.rtt_ms, c.route.mbit), (50.0, 20.0));
        assert_eq!(c.route.conns as usize, sc_tiles::http::CLIENT_CONNECTIONS);
        assert!(c.ci.time_factor >= 2.0 && c.ci.route_runs >= 3);
    }

    #[test]
    fn a_misspelt_key_is_an_error() {
        let bad = "schema = 1\n[route]\nrtt_ms = 1.0\nmbit = 1.0\nconns = 1\nscreen = \"1x1\"\ntimeout_s = 1\n[gates]\ng9 = 1\n";
        assert!(parse(bad).is_err());
    }

    #[test]
    fn ci_mode_scales_times_only() {
        // Times over their plain limits: G3 1.5x and 2.5x, pans 1.5x and 2.5x, the zoom floor
        // factor 1.5x and 2.5x (1.2 x 1.5 = 1.8 and 1.2 x 2.5 = 3.0 over the floor).
        let slow = |k: f64| {
            let mut m = good();
            m.first_picture_ms = Some(1000.0 * k);
            m.build_wall_s = 30.0 * k;
            m.legs[2].sharp_ms = Some(300.0 * k);
            m.legs[3].sharp_ms = Some(300.0 * k);
            // The floor of this step is 200 ms.
            m.legs[1].sharp_ms = Some(200.0 * 1.2 * k);
            m
        };
        let v = |m: &Measured| failures("d", &evaluate(&limits(), m, &route(), 2.0));
        assert_eq!(v(&slow(1.5)), Vec::<String>::new());
        let got = v(&slow(2.5));
        assert_eq!(got.len(), 4, "{got:?}");
        for what in [
            "G1 pyramid build wall",
            "G3 first picture",
            "G5 pans",
            "G5 zooms: worst time until sharp",
        ] {
            assert!(got.iter().any(|g| g.contains(what)), "{what}: {got:?}");
        }
        // Sizes, bytes, counts and holes fail at any overshoot, whatever the factor.
        for (what, change) in [
            (
                "G6 p99",
                Box::new(|m: &mut Measured| m.p99_tile_bytes = 262_145)
                    as Box<dyn Fn(&mut Measured)>,
            ),
            ("G2 archive", Box::new(|m| m.archive_bytes = 300)),
            ("G5 route bytes", Box::new(|m| m.total_bytes = 300_001)),
            ("G5 route requests", Box::new(|m| m.total_requests = 41)),
            (
                "G5 zooms: most request rounds",
                Box::new(|m| m.legs[1].requests = 33),
            ),
            (
                "G5 zooms: worst time with a hole",
                Box::new(|m| m.legs[4].no_hole_ms = Some(51.0)),
            ),
            (
                "G1 pyramid build peak",
                Box::new(|m| m.peak_rss_gib = Some(4.1)),
            ),
        ] {
            let mut m = good();
            change(&mut m);
            let got = v(&m);
            assert_eq!(got.len(), 1, "{what}: {got:?}");
            assert!(got[0].contains(what), "{what}: {got:?}");
        }
    }

    #[test]
    fn the_best_of_the_runs_counts_for_times_only() {
        let g = limits();
        let mut slow = good();
        slow.first_picture_ms = Some(5000.0);
        slow.total_bytes = 300_001;
        let fast = good();
        let verdicts = best(vec![
            evaluate(&g, &slow, &route(), 2.0),
            evaluate(&g, &fast, &route(), 2.0),
        ]);
        let got = failures("d", &verdicts);
        // The slow first run is beaten by the second on the time, but its bytes still count.
        assert_eq!(got.len(), 1, "{got:?}");
        assert!(got[0].contains("route bytes"), "{got:?}");
    }

    #[test]
    fn the_route_with_every_group_has_its_own_limits() {
        let mut g = limits();
        g.route_bytes_all = Some(5_000_000);
        g.route_requests_all = Some(120);
        g.g5_zoom_rounds_all = Some(5);
        // The placement route keeps the plain limits, the other takes the `_all` ones.
        assert_eq!(g.for_groups(false).route_bytes, Some(300_000));
        // The pans of the all-groups route have their own limit when the design gives one.
        assert_eq!(g.for_groups(true).g5_pan_sharp_p95_ms, Some(300.0));
        g.g5_pan_sharp_p95_ms_all = Some(900.0);
        assert_eq!(g.for_groups(true).g5_pan_sharp_p95_ms, Some(900.0));
        assert_eq!(g.for_groups(false).g5_pan_sharp_p95_ms, Some(300.0));
        // The time factor is the same for both routes.
        assert_eq!(g.for_groups(true).g5_zoom_sharp_factor, Some(1.2));
        let all = g.for_groups(true);
        assert_eq!(
            (all.route_bytes, all.route_requests, all.g5_zoom_rounds),
            (Some(5_000_000), Some(120), Some(5))
        );
        let mut m = good();
        m.total_bytes = 4_000_000;
        m.total_requests = 100;
        let miss = |gates: &Gates| failures("d", &evaluate(gates, &m, &route(), 1.0));
        assert!(
            miss(&g.for_groups(false))
                .iter()
                .any(|f| f.contains("route bytes"))
        );
        assert!(miss(&all).is_empty(), "{:?}", miss(&all));
        // Without an `_all` limit the all-groups route is reported, not gated.
        let none = limits().for_groups(true);
        assert_eq!(none.route_bytes, None);
        assert_eq!(miss(&none).len(), 0);
    }

    #[test]
    fn route_connections_must_equal_the_clients() {
        let root = xtask::workspace_root();
        let text = std::fs::read_to_string(root.join(CONFIG)).unwrap();
        let bad = text.replace("conns = 16", "conns = 8");
        let e = parse(&bad).unwrap_err().to_string();
        assert!(e.contains("route.conns is 8") && e.contains("16"), "{e}");
    }
}
