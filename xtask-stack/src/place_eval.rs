//! `cargo xtask bench place-eval`: one scorer for placed designs, ours and the reference flow's
//! alike, built on `siliconcraft` itself.
//!
//! For each placed DEF the release `siliconcraft` runs one flow under the hidden `bench corpus measure`
//! (wall time, CPU time and peak memory of the scoring): `io.read_placed_def` builds the
//! netlist, die, rows, pins and placement from the file (and requires every instance placed),
//! `io.read_sdc` reads the constraints, `place.check` measures the half-perimeter wirelength,
//! `place.rudy` the wire demand and `place.congestion` the routing capacity and the overflow of
//! the demand over it on the routing grid of the kit ([`route_grid`]), `io.write_def` writes
//! the design back (its `COMPONENTS` give the cells, buffers and area), and `timing.report` and
//! `timing.drc` time it
//! with ideal clocks and the placement wire estimate of the timer (`timing.wire = steiner`, the
//! unit RC of the kit, `timing.delay_calc = correlate`). These knobs are set in the knobs of
//! those two steps only, so the checkpoints of the other steps do not depend on them.
//!
//! The result file has one row per placement. Not part of CI.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

pub(crate) mod route;

use crate::pulp::kit::Kit;
use crate::pulp::kit_table::CONFIG;
use crate::pulp::kit_wire::{RouteGrid, WireRc, kit_wire, route_grid, step_knobs};
use crate::pulp::results::{now_stamp, sha256_hex};
use crate::synth_area::{LibCells, liberty_files_cells};

/// The version of the result file.
const SCHEMA_VERSION: u32 = 2;

/// The wall time limit of each scoring run when `--timeout` is omitted, in seconds.
const DEFAULT_TIMEOUT_S: u64 = 1800;
/// The memory cap of each scoring run when `--mem-cap-gib` is omitted.
const DEFAULT_MEM_CAP_GIB: u64 = 8;

/// The folder of the timing report, in the working folder of a placement.
const REPORT_DIR: &str = "out/timing";
/// The DEF that `siliconcraft` writes back, in the working folder of a placement.
const SCORED_DEF: &str = "out/scored.def";
/// The tile map of `place.congestion`, in the working folder of a placement.
const CONGESTION_MAP: &str = "out/congestion.tsv";
/// The `GCell` map of `route.estimate`, in the working folder of a placement.
const ESTIMATE_MAP: &str = "out/estimate.tsv";

/// The run folder of `siliconcraft`, in the working folder of a placement.
pub(crate) const RUN_DIR: &str = "run";

/// The command line of `bench place-eval`.
pub(crate) struct Options {
    /// The placements: `NAME=FILE` or `FILE` (the name is then the file stem).
    pub defs: Vec<String>,
    pub sdc: PathBuf,
    pub kit: Kit,
    /// The result file; `target/bench/place-eval/<UTC time>-place-eval-<kit>.json` when omitted.
    pub out: Option<PathBuf>,
    pub threads: Option<u32>,
    pub timeout_s: Option<u64>,
    pub mem_cap_gib: Option<u64>,
    /// The folder of the generated macro views (`--macros`).
    pub macros: Option<PathBuf>,
    /// The routability score of a placement (`--route`), none for the row of level 0.
    pub route: Option<route::run::RouteOptions>,
}

/// The views of the memory macros in `dir`: per `<name>.sclib`, sorted by name, the library and
/// its `<name>.lef` and `<name>.lib`; a missing file is an error.
pub(crate) fn macro_views(dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>)> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .with_context(|| format!("cannot read {}", dir.display()))?
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_suffix(".sclib").map(str::to_owned)
        })
        .collect();
    names.sort();
    if names.is_empty() {
        bail!("{} holds no `.sclib` view", dir.display());
    }
    let (mut sclibs, mut lefs, mut libs) = (Vec::new(), Vec::new(), Vec::new());
    for n in names {
        for (ext, list) in [
            ("sclib", &mut sclibs),
            ("lef", &mut lefs),
            ("lib", &mut libs),
        ] {
            let f = dir.join(format!("{n}.{ext}"));
            if !f.is_file() {
                bail!("{} does not exist", f.display());
            }
            list.push(f);
        }
    }
    Ok((sclibs, lefs, libs))
}

/// A placement to score.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Placement {
    pub(crate) name: String,
    pub(crate) def: PathBuf,
}

/// `NAME=FILE` or `FILE`. A name is letters, digits, `.`, `_` and `-`.
fn placement(arg: &str) -> Result<Placement> {
    let (name, file) = match arg.split_once('=') {
        Some((n, f)) => (n.to_owned(), f),
        None => (
            Path::new(arg)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            arg,
        ),
    };
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        bail!("--def {arg}: the name `{name}` is not letters, digits, `.`, `_` and `-`");
    }
    if file.is_empty() {
        bail!("--def {arg}: no file");
    }
    Ok(Placement {
        name,
        def: PathBuf::from(file),
    })
}

/// The placements of the command line; two with one name are refused.
pub(crate) fn placements(args: &[String]) -> Result<Vec<Placement>> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for a in args {
        let p = placement(a)?;
        if !seen.insert(p.name.clone()) {
            bail!(
                "two placements are named `{}`; name them with --def NAME=FILE",
                p.name
            );
        }
        out.push(p);
    }
    if out.is_empty() {
        bail!("`bench place-eval` needs at least one --def");
    }
    Ok(out)
}

/// The scoring flow of one placement. `timing.drc` is the last step, so `--print-output`
/// prints its counts.
fn flow_text(
    sclibs: &[PathBuf],
    def: &Path,
    sdc: &Path,
    w: &WireRc,
    route: Option<&RouteGrid>,
) -> Result<String> {
    use crate::corpus::step_text;
    use serde_json::json;
    let knobs = step_knobs(w)?;
    let report = json!({"out_dir": REPORT_DIR, "summary": true, "paths_txt": false,
        "paths_json": false, "points": false, "paths_per_endpoint": 1, "paths": 0,
        "digits": 4, "fanout": false, "cap": false, "nets": false,
        "endpoint_slacks": "none", "slack_bins": []});
    let mut steps = vec![
        (
            "load",
            "lib.load",
            json!({"corner": "tt", "sclib": sclibs.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>()}),
            false,
        ),
        (
            "def",
            "io.read_placed_def",
            json!({"def": def.to_string_lossy()}),
            false,
        ),
        (
            "constraints",
            "io.read_sdc",
            json!({"files": [sdc.to_string_lossy()]}),
            false,
        ),
        ("hpwl", "place.check", json!({"require": "report"}), false),
    ];
    if let Some(r) = route {
        steps.push(("rudy", "place.rudy", json!({"tile_um": r.tile_um}), false));
        steps.push((
            "congestion",
            "place.congestion",
            json!({"tile_um": r.tile_um, "min_layer": r.min_layer, "max_layer": r.max_layer,
                   "map_out": CONGESTION_MAP}),
            false,
        ));
        steps.push((
            "estimate",
            "route.estimate",
            json!({"tile_um": r.tile_um, "min_layer": r.min_layer, "max_layer": r.max_layer,
                   "map_out": ESTIMATE_MAP}),
            false,
        ));
    }
    steps.extend([
        (
            "write",
            "io.write_def",
            json!({"out": SCORED_DEF, "def_version": "5.8", "special_via_form": "path"}),
            false,
        ),
        ("report", "timing.report", report, true),
        ("drc", "timing.drc", json!({"nets": "all"}), true),
    ]);
    let mut t = String::new();
    for (path, command, params, timed) in steps {
        t += &step_text(path, command, &params)?;
        if timed {
            t += &knobs;
        }
        t.push('\n');
    }
    Ok(t)
}

/// The violation counts of the design rule check: pins above their transition limit, drivers
/// above their capacitance limit and above their fanout limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Drc {
    pub transition: u64,
    pub capacitance: u64,
    pub fanout: u64,
}

/// The counts of the `--print-output` JSON of `timing.drc` in a step log.
fn parse_drc(log: &str) -> Result<Drc> {
    let v: serde_json::Value = serde_json::from_str(crate::pulp::timing::first_json(log)?)
        .context("the output of timing.drc is not JSON")?;
    let count = |class: &str| {
        v[class]["violations"]
            .as_u64()
            .with_context(|| format!("the output of timing.drc has no `{class}.violations`"))
    };
    Ok(Drc {
        transition: count("transition")?,
        capacitance: count("capacitance")?,
        fanout: count("fanout")?,
    })
}

/// Setup timing with ideal clocks: worst and total negative slack in ns, endpoints with a
/// negative slack, and timed endpoints.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Setup {
    pub wns_ns: f64,
    pub tns_ns: f64,
    pub violating_endpoints: u64,
}

/// The setup `(total) all` row of `summary.txt` (ps in the file).
fn parse_report(summary: &str) -> Result<Setup> {
    let t = crate::ref_designs::parse_summary(summary)
        .context("summary.txt has no `(total) all` rows")?;
    Ok(Setup {
        wns_ns: t.setup_worst,
        tns_ns: t.setup_tns,
        violating_endpoints: t.setup_violators.context("summary.txt has no violators")?,
    })
}

/// Whether a Liberty cell is a buffer: no sequential group, no clock gate, one input pin and
/// one output pin whose `function` is that input.
fn is_buffer(c: &sc_liberty::Cell) -> bool {
    let dir = |d: &str| {
        c.pins
            .iter()
            .filter(|p| p.direction.as_deref() == Some(d))
            .collect::<Vec<_>>()
    };
    let (ins, outs) = (dir("input"), dir("output"));
    let ([a], [y]) = (ins.as_slice(), outs.as_slice()) else {
        return false;
    };
    let function = y.function.as_ref().map(|f| {
        f.value
            .chars()
            .filter(|ch| !matches!(ch, '"' | '(' | ')') && !ch.is_whitespace())
            .collect::<String>()
    });
    c.seq.is_none()
        && c.clock_gating_integrated_cell.is_none()
        && y.three_state.is_none()
        && function.as_deref() == Some(a.name.as_str())
}

/// The buffer cells of Liberty files.
fn buffer_cells(libertys: &[PathBuf]) -> Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for f in libertys {
        let bytes = std::fs::read(f).with_context(|| format!("cannot read {}", f.display()))?;
        let (lib, _) = sc_liberty::read(&bytes, &f.display().to_string())
            .map_err(|d| anyhow::anyhow!("{}: {d:?}", f.display()))?;
        out.extend(
            lib.cells
                .iter()
                .filter(|c| is_buffer(c))
                .map(|c| c.name.clone()),
        );
    }
    Ok(out)
}

/// Cells, buffers, the cells with no Liberty cell (physical only: well taps, end caps) and the
/// Liberty area of the others, in um^2.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct CellCounts {
    pub cells: u64,
    pub buffers: u64,
    pub physical_only: u64,
    pub area_um2: f64,
}

/// The cells of the `COMPONENTS` section of the DEF that `io.write_def` wrote: each statement
/// `- <name> <master> ... ;`. A master without a Liberty cell has no timing and no Liberty
/// area; it counts as a cell and as `physical_only`.
fn def_cells(def: &str, lib: &LibCells, buffers: &BTreeSet<String>) -> Result<CellCounts> {
    let start = def
        .lines()
        .position(|l| l.trim_start().starts_with("COMPONENTS "))
        .context("the written DEF has no COMPONENTS")?;
    let mut text = String::new();
    let mut ended = false;
    for l in def.lines().skip(start + 1) {
        if l.trim_start().starts_with("END COMPONENTS") {
            ended = true;
            break;
        }
        text += l;
        text.push('\n');
    }
    if !ended {
        bail!("the written DEF has no END COMPONENTS");
    }
    let mut out = CellCounts {
        cells: 0,
        buffers: 0,
        physical_only: 0,
        area_um2: 0.0,
    };
    for stmt in text.split(';') {
        let w: Vec<&str> = stmt.split_whitespace().collect();
        let ["-", _, master, ..] = w.as_slice() else {
            if w.is_empty() {
                continue;
            }
            bail!(
                "a COMPONENTS statement that is not `- name master`: {}",
                w.join(" ")
            );
        };
        out.cells += 1;
        match lib.get(*master) {
            Some(c) => out.area_um2 += c.area,
            None => out.physical_only += 1,
        }
        if buffers.contains(*master) {
            out.buffers += 1;
        }
    }
    Ok(out)
}

/// The wire demand and routing overflow of `siliconcraft` on the routing grid of the kit, from the
/// metrics of `place.rudy` and `place.congestion`: RUDY density (um of wire per square um, peak
/// and densest 1 percent of the tiles), demand and free track length in um, the overflow in um
/// and tiles, and the peak and highest 1 percent of the utilisation.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Routing {
    pub tile_um: f64,
    pub rudy_peak: f64,
    pub rudy_top_1: f64,
    pub demand_um: f64,
    pub capacity_um: f64,
    pub overflow_um: f64,
    pub overflow_tiles: u64,
    pub peak_overflow_um: f64,
    pub peak_utilisation: f64,
    pub utilisation_top_1: f64,
}

/// The routing numbers of a run's metrics.
fn routing_of(metrics: &[crate::place::ispd::Row], tile_um: f64) -> Result<Routing> {
    let get = |name: &str| {
        metrics
            .iter()
            .rev()
            .find(|r| r.0 == name)
            .map(|r| r.2)
            .with_context(|| format!("the run wrote no metric `{name}`"))
    };
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a tile count"
    )]
    let overflow_tiles = get("place.congestion.overflow_tiles")? as u64;
    Ok(Routing {
        tile_um,
        rudy_peak: get("place.rudy.peak")?,
        rudy_top_1: get("place.rudy.top_1")?,
        demand_um: get("place.congestion.demand_um")?,
        capacity_um: get("place.congestion.capacity_um")?,
        overflow_um: get("place.congestion.overflow_um")?,
        overflow_tiles,
        peak_overflow_um: get("place.congestion.peak_overflow_um")?,
        peak_utilisation: get("place.congestion.peak_utilisation")?,
        utilisation_top_1: get("place.congestion.top_1")?,
    })
}

/// What `route.estimate` gave, from its metrics, and the wall time of the three routing steps
/// from `stream.jsonl` (step ends, in ms; times are not results and move with the load).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Estimated {
    pub wirelength_um: f64,
    /// The wirelength between `GCell` centres, the measure of `OpenROAD`'s global route.
    pub grid_wirelength_um: f64,
    pub vias: u64,
    pub ripped: u64,
    pub overflow_um: f64,
    pub overflow_gcells: u64,
    pub peak_utilisation: f64,
    pub utilisation_top_1: f64,
    /// The straight runs on the grid, and the length between `GCell` centres plus one `GCell`
    /// side per run (`OpenROAD`'s reported form).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_wirelength_um: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rudy_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub congestion_ms: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_ms: Option<f64>,
}

/// The numbers of `route.estimate` in a run's metrics.
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "counts"
)]
fn estimated_of(metrics: &[crate::place::ispd::Row]) -> Result<Estimated> {
    let get = |name: &str| {
        metrics
            .iter()
            .rev()
            .find(|r| r.0 == name)
            .map(|r| r.2)
            .with_context(|| format!("the run wrote no metric `{name}`"))
    };
    Ok(Estimated {
        wirelength_um: get("route.estimate.wirelength_um")?,
        grid_wirelength_um: get("route.estimate.grid_wirelength_um")?,
        vias: get("route.estimate.vias")? as u64,
        ripped: get("route.estimate.ripped")? as u64,
        overflow_um: get("route.estimate.overflow_um")?,
        overflow_gcells: get("route.estimate.overflow_gcells")? as u64,
        peak_utilisation: get("route.estimate.peak_utilisation")?,
        utilisation_top_1: get("route.estimate.top_1")?,
        runs: Some(get("route.estimate.runs")? as u64),
        run_wirelength_um: Some(get("route.estimate.run_wirelength_um")?),
        rudy_ms: None,
        congestion_ms: None,
        estimate_ms: None,
    })
}

/// The wall time of each step of `stream.jsonl`: the time from the end of the step before (or
/// the start of the file) to its own end, in ms, in file order.
pub(crate) fn step_times(live: &str) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let mut last = 0.0;
    for line in live.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if v["kind"] == "step_end"
            && let (Some(step), Some(t)) = (v["step"].as_str(), v["t_ms"].as_f64())
        {
            out.push((step.to_owned(), t - last));
            last = t;
        }
    }
    out
}

/// What `siliconcraft` measured on a placement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Score {
    pub hpwl_dbu: f64,
    pub cells: CellCounts,
    pub setup: Setup,
    pub drc: Drc,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<Routing>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<Estimated>,
}

/// One row of the result file: a placement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Row {
    pub name: String,
    pub def: String,
    pub def_sha256: String,
    #[serde(flatten)]
    pub score: Score,
    pub wall_s: f64,
    pub cpu_s: f64,
    pub max_rss_mib: u64,
    pub sampled_peak_mib: u64,
    /// The routability score of the placement, levels 1 to 3 (`--route`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route: Option<route::run::RouteScore>,
}

/// The result file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Results {
    pub schema_version: u32,
    pub kit: String,
    pub sdc: String,
    pub sdc_sha256: String,
    pub siliconcraft_commit: String,
    pub threads: u32,
    pub wire: WireRc,
    pub load_average_start: String,
    pub load_average_end: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_grid: Option<RouteGrid>,
    pub rows: Vec<Row>,
}

/// The table that the command prints.
#[allow(
    clippy::too_many_lines,
    reason = "one block per row, the routing lines with it"
)]
fn table(r: &Results) -> String {
    let mut t = format!(
        "{:<20} {:>14} {:>7} {:>7} {:>11} {:>9} {:>11} {:>6} {:>6} {:>5} {:>5} {:>7} {:>6}\n",
        "placement",
        "hpwl_dbu",
        "cells",
        "bufs",
        "area_um2",
        "wns_ns",
        "tns_ns",
        "viol",
        "slew",
        "cap",
        "fan",
        "wall_s",
        "mib"
    );
    for row in &r.rows {
        let s = &row.score;
        let _ = writeln!(
            t,
            "{:<20} {:>14.1} {:>7} {:>7} {:>11.1} {:>9.4} {:>11.4} {:>6} {:>6} {:>5} {:>5} {:>7.1} {:>6}",
            row.name,
            s.hpwl_dbu,
            s.cells.cells,
            s.cells.buffers,
            s.cells.area_um2,
            s.setup.wns_ns,
            s.setup.tns_ns,
            s.setup.violating_endpoints,
            s.drc.transition,
            s.drc.capacitance,
            s.drc.fanout,
            row.wall_s,
            row.max_rss_mib
        );
        if let Some(g) = &row.score.routing {
            let _ = writeln!(
                t,
                "  routing: tiles of {} um; RUDY peak {:.3} top 1 % {:.3}; demand {:.1} um, \
                 capacity {:.1} um, overflow {:.1} um in {} tiles, peak {:.1} um; utilisation \
                 peak {:.3} top 1 % {:.3}",
                g.tile_um,
                g.rudy_peak,
                g.rudy_top_1,
                g.demand_um,
                g.capacity_um,
                g.overflow_um,
                g.overflow_tiles,
                g.peak_overflow_um,
                g.peak_utilisation,
                g.utilisation_top_1
            );
        }
        if let Some(e) = &row.score.estimate {
            let ms = |v: Option<f64>| v.map_or("-".to_owned(), |v| format!("{v:.0} ms"));
            let _ = writeln!(
                t,
                "  route.estimate: wirelength {:.1} um ({:.1} um between GCell centres), {} vias, {} nets ripped up, overflow \
                 {:.1} um in {} GCell layers, utilisation peak {:.3} top 1 % {:.3}; time {} \
                 (place.rudy {}, place.congestion {})",
                e.wirelength_um,
                e.grid_wirelength_um,
                e.vias,
                e.ripped,
                e.overflow_um,
                e.overflow_gcells,
                e.peak_utilisation,
                e.utilisation_top_1,
                ms(e.estimate_ms),
                ms(e.rudy_ms),
                ms(e.congestion_ms)
            );
        }
        if let Some(e) = &row.score.estimate
            && let (Some(runs), Some(run_um)) = (e.runs, e.run_wirelength_um)
        {
            let _ = writeln!(
                t,
                "  route.estimate: {runs} straight runs, {run_um:.0} um with one GCell side per run"
            );
        }
    }
    t
}

/// The command line of the scoring run. The benchmarks run the self-checks of our own work
/// (`run.self_check`, off in production), so the repairs stay checked in every measurement.
fn sc_argv(sc: &Path, flow_file: &Path, threads: u32) -> Vec<String> {
    vec![
        sc.display().to_string(),
        "run".to_owned(),
        flow_file.display().to_string(),
        "--color".to_owned(),
        "never".to_owned(),
        "--run-dir".to_owned(),
        RUN_DIR.to_owned(),
        "--set".to_owned(),
        format!("run.threads={threads}"),
        "--set".to_owned(),
        "run.self_check=true".to_owned(),
        "--print-output".to_owned(),
    ]
}

/// Scores one placement with `siliconcraft`, in `work`.
#[allow(
    clippy::too_many_arguments,
    reason = "the inputs of one scoring run, passed down from `run`"
)]
fn score_sc(
    exe: &Path,
    sc: &Path,
    work: &Path,
    flow: &str,
    threads: u32,
    limits: (u64, u64),
    lib: &LibCells,
    buffers: &BTreeSet<String>,
    route: Option<&RouteGrid>,
) -> Result<(Score, crate::pulp::proctree::Measured)> {
    std::fs::create_dir_all(work.join("out"))?;
    let flow_file = work.join("flow.toml");
    std::fs::write(&flow_file, flow)?;
    let argv = sc_argv(sc, &flow_file, threads);
    let (m, log) = crate::pulp::proc::measure(exe, work, work, "sc", limits.0, limits.1, &argv)?;
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    if m.exit_code != Some(0) {
        bail!(
            "sc did not score the placement ({m:?}); log {}:\n{}",
            log.display(),
            crate::pulp::proc::tail(&log, 40)
        );
    }
    let metrics = crate::place::ispd::metrics(&work.join(RUN_DIR))?;
    let hpwl_dbu = metrics
        .iter()
        .rev()
        .find(|r| r.0 == "place.hpwl.dbu")
        .map(|r| r.2)
        .context("the run wrote no metric `place.hpwl.dbu`")?;
    let summary = std::fs::read_to_string(work.join(REPORT_DIR).join("summary.txt"))
        .context("timing.report wrote no summary.txt")?;
    let written = std::fs::read_to_string(work.join(SCORED_DEF))
        .with_context(|| format!("io.write_def wrote no {SCORED_DEF}"))?;
    let mut score = Score {
        hpwl_dbu,
        cells: def_cells(&written, lib, buffers)?,
        setup: parse_report(&summary)?,
        drc: parse_drc(&text)?,
        routing: route.map(|r| routing_of(&metrics, r.tile_um)).transpose()?,
        estimate: route.map(|_| estimated_of(&metrics)).transpose()?,
    };
    if let Some(e) = &mut score.estimate {
        let live =
            std::fs::read_to_string(work.join(RUN_DIR).join("stream.jsonl")).unwrap_or_default();
        let times = step_times(&live);
        let find = |s: &str| times.iter().find(|t| t.0 == s).map(|t| t.1);
        (e.rudy_ms, e.congestion_ms, e.estimate_ms) =
            (find("rudy"), find("congestion"), find("estimate"));
    }
    // The checkpoints and the written DEF are as large as the design; the logs stay.
    std::fs::remove_dir_all(work.join(RUN_DIR)).ok();
    std::fs::remove_file(work.join(SCORED_DEF)).ok();
    Ok((score, m))
}

/// Scores every placement and writes the result file; returns its path.
///
/// # Errors
/// A bad option, a missing input or a scoring run that fails.
#[allow(
    clippy::too_many_lines,
    reason = "the inputs, the scoring of each placement and the result file in one place"
)]
pub(crate) fn run(root: &Path, o: &Options) -> Result<PathBuf> {
    let list = placements(&o.defs)?;
    let defs: Vec<PathBuf> = list
        .iter()
        .map(|p| std::path::absolute(&p.def).with_context(|| p.def.display().to_string()))
        .collect::<Result<_>>()?;
    for d in &defs {
        if !d.is_file() {
            bail!("{} does not exist", d.display());
        }
    }
    let sdc = std::path::absolute(&o.sdc)?;
    let sdc_bytes =
        std::fs::read(&sdc).with_context(|| format!("cannot read {}", sdc.display()))?;
    let timeout_s = o.timeout_s.unwrap_or(DEFAULT_TIMEOUT_S);
    let mem_cap_gib = o.mem_cap_gib.unwrap_or(DEFAULT_MEM_CAP_GIB);
    crate::pulp::proc::check_mem_cap(mem_cap_gib, crate::pulp::proc::mem_available_kib()?)?;
    let threads = o.threads.unwrap_or_else(crate::pulp::host::physical_cores);
    let config_text =
        std::fs::read_to_string(root.join(CONFIG)).with_context(|| CONFIG.to_owned())?;
    let wire = kit_wire(&config_text, o.kit)?;
    let route = route_grid(o.kit);

    let sc = crate::ref_designs::sc_binary(root)?;
    let mut kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    // The views of the macros join the kit: their libraries for `siliconcraft`, their Liberty
    // files for the counts.
    if let Some(dir) = &o.macros {
        // Absolute: the scoring runs in its own folder.
        let dir = std::path::absolute(dir)
            .with_context(|| format!("cannot resolve {}", dir.display()))?;
        let (sclibs, _, libs) = macro_views(&dir)?;
        kit.sclibs.extend(sclibs);
        kit.libertys.extend(libs);
    }
    let lib = liberty_files_cells(&kit.libertys)?;
    let buffers = buffer_cells(&kit.libertys)?;
    let exe = std::env::current_exe().context("the xtask binary")?;
    let stamp = now_stamp();
    let kit_name = o.kit.technology();
    let work_root = root.join("out/place-eval").join(&stamp);
    let load_start = crate::pulp::host::load_average();
    match &route {
        Some(r) => println!(
            "routing grid: tiles of {} um, layers {} to {}",
            r.tile_um, r.min_layer, r.max_layer
        ),
        None => println!("routing grid: none for {kit_name}; no demand, capacity or overflow"),
    }
    println!(
        "inputs: sdc {}; kit {kit_name}; threads {threads}; timeout {timeout_s} s and memory cap \
         {mem_cap_gib} GiB per run; signal wire {} kOhm/um {} fF/um, clock wire {} kOhm/um {} \
         fF/um; load average {load_start}",
        sdc.display(),
        wire.signal.resistance_kohm_per_um,
        wire.signal.capacitance_ff_per_um,
        wire.clock.resistance_kohm_per_um,
        wire.clock.capacitance_ff_per_um,
    );
    let limits = (timeout_s, mem_cap_gib);
    let mut rows = Vec::new();
    for (p, def) in list.iter().zip(&defs) {
        let work = work_root.join(&p.name);
        std::fs::create_dir_all(&work)?;
        let def_bytes =
            std::fs::read(def).with_context(|| format!("cannot read {}", def.display()))?;
        let flow = flow_text(&kit.sclibs, def, &sdc, &wire, route.as_ref())?;
        let (score, m) = score_sc(
            &exe,
            &sc,
            &work,
            &flow,
            threads,
            limits,
            &lib,
            &buffers,
            route.as_ref(),
        )
        .with_context(|| p.name.clone())?;
        let route_score = match &o.route {
            Some(ro) => {
                let grid = route.as_ref().with_context(|| {
                    format!("--route needs a routing grid; {kit_name} has none")
                })?;
                let t0 = crate::pulp::host::load_average();
                let s = route::run::run_levels(
                    root,
                    &exe,
                    &sc,
                    &work,
                    &p.name,
                    def,
                    o.kit,
                    &kit.sclibs,
                    grid,
                    threads,
                    limits,
                    ro,
                )
                .with_context(|| format!("{}: --route {}", p.name, ro.level))?;
                print!("{}", route::run::report_text(&p.name, &s));
                println!(
                    "  digest of the score without its costs: {}",
                    route::run::digest(&s)?
                );
                if s.repair.is_some() {
                    let rows = route::run::kept_rows(
                        &s,
                        &p.name,
                        &crate::ref_designs::repo_commit(root),
                        o.kit.id(),
                        &format!("bench place-eval --route 3 --iterations {}", ro.iterations),
                    )?;
                    let f = work.join("kept-share.toml");
                    std::fs::write(&f, route::run::kept_toml(&rows)?)?;
                    println!("  kept-share rows of this run: {}", f.display());
                }
                println!("  load average before the level runs: {t0}");
                Some(s)
            }
            None => None,
        };
        rows.push(Row {
            name: p.name.clone(),
            def: def.display().to_string(),
            def_sha256: sha256_hex(&def_bytes),
            score,
            wall_s: (m.wall_s * 10.0).round() / 10.0,
            cpu_s: (m.cpu_s * 10.0).round() / 10.0,
            max_rss_mib: m.max_rss_kib / 1024,
            sampled_peak_mib: m.sampled_peak_kib / 1024,
            route: route_score,
        });
    }
    let results = Results {
        schema_version: SCHEMA_VERSION,
        kit: kit_name.to_owned(),
        sdc: sdc.display().to_string(),
        sdc_sha256: sha256_hex(&sdc_bytes),
        siliconcraft_commit: crate::ref_designs::repo_commit(root),
        threads,
        wire,
        load_average_start: load_start,
        load_average_end: crate::pulp::host::load_average(),
        route_grid: route,
        rows,
    };
    print!("{}", table(&results));
    let out = match &o.out {
        Some(p) => p.clone(),
        None => root
            .join("target/bench/place-eval")
            .join(format!("{stamp}-place-eval-{kit_name}.json")),
    };
    if let Some(dir) = out.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(&out, serde_json::to_string_pretty(&results)? + "\n")?;
    println!(
        "wrote {}; load average {}",
        out.display(),
        results.load_average_end
    );
    Ok(out)
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::pulp::kit::WireRcRow;

    #[test]
    fn the_scoring_run_sets_the_self_check() {
        let argv = sc_argv(
            std::path::Path::new("siliconcraft"),
            std::path::Path::new("flow.toml"),
            4,
        );
        let at = argv.iter().position(|a| a == "run.self_check=true");
        assert!(at.is_some_and(|i| argv[i - 1] == "--set"), "{argv:?}");
    }

    #[test]
    fn macro_views_come_in_triples_sorted_by_name() {
        let d = tempfile::tempdir().unwrap();
        for n in ["b", "a"] {
            for ext in ["sclib", "lef", "lib"] {
                std::fs::write(d.path().join(format!("{n}.{ext}")), "").unwrap();
            }
        }
        let (sclibs, lefs, libs) = macro_views(d.path()).unwrap();
        let names = |v: &[PathBuf]| {
            v.iter()
                .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&sclibs), ["a.sclib", "b.sclib"]);
        assert_eq!(names(&lefs), ["a.lef", "b.lef"]);
        assert_eq!(names(&libs), ["a.lib", "b.lib"]);
        std::fs::remove_file(d.path().join("b.lib")).unwrap();
        let e = macro_views(d.path()).unwrap_err().to_string();
        assert!(e.ends_with("b.lib does not exist"), "{e}");
        let empty = tempfile::tempdir().unwrap();
        let e = macro_views(empty.path()).unwrap_err().to_string();
        assert!(e.contains("holds no `.sclib` view"), "{e}");
    }

    #[test]
    fn a_placement_is_named_by_its_option_or_its_file() {
        assert_eq!(
            placement("ours=/x/placed.def").unwrap(),
            Placement {
                name: "ours".into(),
                def: "/x/placed.def".into()
            }
        );
        assert_eq!(placement("/x/orfs-repair.def").unwrap().name, "orfs-repair");
        let e = placement("a b=/x.def").unwrap_err().to_string();
        assert!(e.contains("the name `a b` is not letters"), "{e}");
        let e = placement("x=").unwrap_err().to_string();
        assert!(e.contains("no file"), "{e}");
        let e = placements(&["/a/placed.def".into(), "/b/placed.def".into()])
            .unwrap_err()
            .to_string();
        assert!(e.contains("two placements are named `placed`"), "{e}");
        assert!(placements(&[]).is_err());
    }

    fn wire() -> WireRc {
        WireRc {
            signal: WireRcRow {
                resistance_kohm_per_um: 1.0e-3,
                capacitance_ff_per_um: 0.17,
            },
            clock: WireRcRow {
                resistance_kohm_per_um: 2.0e-4,
                capacitance_ff_per_um: 0.21,
            },
            signal_c_by_table: false,
        }
    }

    /// The flow reads the DEF and the SDC, measures, writes, then times; the timer knobs are on
    /// the two timing steps only (a mutation that puts them on every step or drops one knob
    /// fails), and the design rule check is last so its output is printed.
    #[test]
    fn the_flow_times_with_its_own_knobs_on_the_timing_steps_only() {
        let t = flow_text(
            &[PathBuf::from("/l/hd.sclib")],
            Path::new("/d/placed.def"),
            Path::new("/d/flow.sdc"),
            &wire(),
            None,
        )
        .unwrap();
        let v: toml::Value = toml::from_str(&t).unwrap();
        let steps = v["step"].as_array().unwrap();
        let names: Vec<&str> = steps
            .iter()
            .map(|s| s["command"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "lib.load",
                "io.read_placed_def",
                "io.read_sdc",
                "place.check",
                "io.write_def",
                "timing.report",
                "timing.drc"
            ]
        );
        assert_eq!(
            steps[4]["params"]["special_via_form"].as_str(),
            Some("path")
        );
        assert_eq!(steps[1]["params"]["def"].as_str(), Some("/d/placed.def"));
        assert_eq!(steps[2]["params"]["files"][0].as_str(), Some("/d/flow.sdc"));
        assert_eq!(steps[3]["params"]["require"].as_str(), Some("report"));
        assert_eq!(steps[4]["params"]["out"].as_str(), Some(SCORED_DEF));
        assert_eq!(steps[5]["params"]["out_dir"].as_str(), Some(REPORT_DIR));
        assert_eq!(steps[6]["params"]["nets"].as_str(), Some("all"));
        for (i, s) in steps.iter().enumerate() {
            let knobs = s.get("knobs");
            if i < 5 {
                assert!(knobs.is_none(), "step {i} has knobs: {t}");
                continue;
            }
            let k = knobs.unwrap();
            assert_eq!(k["timing.delay_calc"].as_str(), Some("correlate"));
            assert_eq!(k["timing.wire"].as_str(), Some("steiner"));
            assert_eq!(k["wire.signal_r_kohm_per_um"].as_float(), Some(1.0e-3));
            assert_eq!(k["wire.signal_c_ff_per_um"].as_float(), Some(0.17));
            assert_eq!(k["wire.clock_r_kohm_per_um"].as_float(), Some(2.0e-4));
            assert_eq!(k["wire.clock_c_ff_per_um"].as_float(), Some(0.21));
        }
    }

    /// The counts of `timing.drc` come from its printed output after the diagnostics.
    #[test]
    fn the_drc_counts_are_read_from_the_printed_output() {
        let log = "✓ drc\nwarning[TIM0708]: 3 pins\n{\n  \"nets\": \"all\",\n  \
            \"transition\": { \"checked\": 10, \"violations\": 3 },\n  \
            \"capacitance\": { \"checked\": 9, \"violations\": 2 },\n  \
            \"fanout\": { \"checked\": 0, \"violations\": 0 },\n  \"violations\": []\n}\n";
        assert_eq!(
            parse_drc(log).unwrap(),
            Drc {
                transition: 3,
                capacitance: 2,
                fanout: 0
            }
        );
        assert!(parse_drc("✓ drc\n").is_err());
        let e = parse_drc("{\n  \"transition\": {}\n}\n")
            .unwrap_err()
            .to_string();
        assert!(e.contains("no `transition.violations`"), "{e}");
    }

    /// The setup row of the summary, in ns.
    #[test]
    fn the_setup_numbers_come_from_the_total_row() {
        let summary = "Endpoints: 4\nTimed: setup 4, hold 4\nNot timed: setup 0, hold 0\n\nSetup\n\
            Group Class WNS (ps) TNS (ps) Violators\nclk all -125.0 -300.0 2\n\
            (total)  all  -125.0  -300.0  2\n\nHold\n(total)  all  10.0  0.0  0\n";
        let s = parse_report(summary).unwrap();
        assert_eq!(s.wns_ns, -0.125);
        assert_eq!(s.tns_ns, -0.3);
        assert_eq!(s.violating_endpoints, 2);
        assert!(parse_report("Endpoints: 4\n").is_err());
    }

    const LIB: &str = r#"library (t) {
  cell (buf_1) {
    area : 3.75;
    pin (A) { direction : input; }
    pin (X) { direction : output; function : "(A)"; }
  }
  cell (inv_1) {
    area : 3.75;
    pin (A) { direction : input; }
    pin (Y) { direction : output; function : "(!A)"; }
  }
  cell (and2_1) {
    area : 6.25;
    pin (A) { direction : input; }
    pin (B) { direction : input; }
    pin (X) { direction : output; function : "(A&B)"; }
  }
  cell (dff_1) {
    area : 20.0;
    ff (IQ, IQN) { clocked_on : "CLK"; next_state : "D"; }
    pin (D) { direction : input; }
    pin (Q) { direction : output; function : "IQ"; }
  }
  cell (ebuf_1) {
    area : 5.0;
    pin (A) { direction : input; }
    pin (Z) { direction : output; function : "A"; three_state : "!TE"; }
  }
}
"#;

    /// A buffer has one input, one output that follows it and no state; an inverter, a gate, a
    /// flop and a tri-state driver are not buffers.
    #[test]
    fn buffers_are_found_by_their_function() {
        let (lib, _) = sc_liberty::read(LIB.as_bytes(), "t.lib").unwrap();
        let bufs: Vec<&str> = lib
            .cells
            .iter()
            .filter(|c| is_buffer(c))
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(bufs, ["buf_1"]);
    }

    /// Cells, buffers and area of the written DEF; a master that is no Liberty cell counts as a
    /// physical-only cell without area; a section without its end is an error.
    #[test]
    fn the_cells_of_the_written_def_are_counted() {
        let mut cells = LibCells::new();
        crate::synth_area::liberty_cells(LIB, &mut cells);
        let buffers: BTreeSet<String> = ["buf_1".to_owned()].into();
        let def = "DESIGN t ;\nCOMPONENTS 4 ;\n- u1 buf_1 + PLACED ( 0 0 ) N ;\n\
            - u2 and2_1\n  + PLACED ( 10 0 ) FS ;\n- u3 buf_1 + PLACED ( 20 0 ) N ;\n\
            - tap tap_1 + FIXED ( 30 0 ) N ;\nEND COMPONENTS\nPINS 0 ;\nEND PINS\n";
        let c = def_cells(def, &cells, &buffers).unwrap();
        assert_eq!(c.cells, 4);
        assert_eq!(c.buffers, 2);
        assert_eq!(c.physical_only, 1);
        assert!((c.area_um2 - 13.75).abs() < 1e-12);
        assert!(def_cells("COMPONENTS 1 ;\n- u1 buf_1 ;\n", &cells, &buffers).is_err());
        assert!(def_cells("DESIGN t ;\n", &cells, &buffers).is_err());
    }

    fn score() -> Score {
        Score {
            hpwl_dbu: 1000.5,
            cells: CellCounts {
                cells: 100,
                buffers: 5,
                physical_only: 0,
                area_um2: 1.0,
            },
            setup: Setup {
                wns_ns: -0.2,
                tns_ns: -5.0,
                violating_endpoints: 40,
            },
            drc: Drc {
                transition: 50,
                capacitance: 10,
                fanout: 0,
            },
            routing: None,
            estimate: None,
        }
    }

    fn results() -> Results {
        Results {
            schema_version: SCHEMA_VERSION,
            kit: "sky130".into(),
            sdc: "/d/flow.sdc".into(),
            sdc_sha256: "00".into(),
            siliconcraft_commit: "abc".into(),
            threads: 8,
            wire: wire(),
            load_average_start: "1.0 1.0 1.0".into(),
            load_average_end: "1.0 1.0 1.0".into(),
            route_grid: route_grid(Kit::SKY130),
            rows: vec![Row {
                name: "ours".into(),
                def: "/d/placed.def".into(),
                def_sha256: "11".into(),
                score: score(),
                wall_s: 2.5,
                cpu_s: 3.0,
                max_rss_mib: 120,
                sampled_peak_mib: 130,
                route: None,
            }],
        }
    }

    /// The file reads back to the same rows, one per placement, with the score fields at the
    /// top level of the row.
    #[test]
    fn the_result_file_round_trips() {
        let r = results();
        let text = serde_json::to_string_pretty(&r).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["rows"][0]["hpwl_dbu"].as_f64(), Some(1000.5));
        assert_eq!(
            v["rows"][0]["setup"]["violating_endpoints"].as_u64(),
            Some(40)
        );
        let back: Results = serde_json::from_str(&text).unwrap();
        assert_eq!(back, r);
    }

    /// With a routing grid the flow measures the demand and the congestion on it after the
    /// wirelength, with the tile and layers of the kit and the map file; asap7 has none.
    #[test]
    fn the_flow_measures_congestion_on_the_routing_grid() {
        let r = route_grid(Kit::SKY130).unwrap();
        assert_eq!(
            (r.tile_um, r.min_layer.as_str(), r.max_layer.as_str()),
            (6.9, "met1", "met5")
        );
        assert!(route_grid(Kit::ASAP7).is_some());
        let t = flow_text(
            &[PathBuf::from("/l/hd.sclib")],
            Path::new("/d/placed.def"),
            Path::new("/d/flow.sdc"),
            &wire(),
            Some(&r),
        )
        .unwrap();
        let v: toml::Value = toml::from_str(&t).unwrap();
        let steps = v["step"].as_array().unwrap();
        let names: Vec<&str> = steps
            .iter()
            .map(|s| s["command"].as_str().unwrap())
            .collect();
        assert_eq!(
            names,
            [
                "lib.load",
                "io.read_placed_def",
                "io.read_sdc",
                "place.check",
                "place.rudy",
                "place.congestion",
                "route.estimate",
                "io.write_def",
                "timing.report",
                "timing.drc"
            ]
        );
        assert_eq!(steps[4]["params"]["tile_um"].as_float(), Some(6.9));
        let c = &steps[5]["params"];
        assert_eq!(c["tile_um"].as_float(), Some(6.9));
        assert_eq!(c["min_layer"].as_str(), Some("met1"));
        assert_eq!(c["max_layer"].as_str(), Some("met5"));
        assert_eq!(c["map_out"].as_str(), Some(CONGESTION_MAP));
        assert!(steps[4].get("knobs").is_none() && steps[5].get("knobs").is_none());
        let est = &steps[6]["params"];
        assert_eq!(est["tile_um"].as_float(), Some(6.9));
        assert_eq!(est["min_layer"].as_str(), Some("met1"));
        assert_eq!(est["max_layer"].as_str(), Some("met5"));
        assert_eq!(est["map_out"].as_str(), Some(ESTIMATE_MAP));
        assert!(steps[6].get("knobs").is_none());
    }

    /// A step's time runs from the end of the step before it.
    #[test]
    fn step_times_come_from_the_step_ends() {
        let live = "{\"kind\":\"step_end\",\"t_ms\":100,\"step\":\"load\"}\n\
                    {\"kind\":\"work\",\"t_ms\":150,\"step\":\"rudy\",\"done\":1,\"total\":0}\n\
                    not json\n\
                    {\"kind\":\"step_end\",\"t_ms\":180,\"step\":\"rudy\"}\n\
                    {\"kind\":\"step_end\",\"t_ms\":500,\"step\":\"estimate\"}\n";
        assert_eq!(
            step_times(live),
            vec![
                ("load".to_owned(), 100.0),
                ("rudy".to_owned(), 80.0),
                ("estimate".to_owned(), 320.0)
            ]
        );
    }

    /// The numbers of `route.estimate` come from its metrics; a missing one is named.
    #[test]
    fn the_estimate_numbers_come_from_the_metrics() {
        let names = [
            ("route.estimate.wirelength_um", 900.0),
            ("route.estimate.grid_wirelength_um", 700.0),
            ("route.estimate.vias", 40.0),
            ("route.estimate.ripped", 3.0),
            ("route.estimate.overflow_um", 2.5),
            ("route.estimate.overflow_gcells", 2.0),
            ("route.estimate.peak_utilisation", 1.2),
            ("route.estimate.top_1", 0.9),
            ("route.estimate.runs", 12.0),
            ("route.estimate.run_wirelength_um", 782.8),
        ];
        let rows: Vec<crate::place::ispd::Row> = names
            .iter()
            .map(|(n, v)| ((*n).to_owned(), None, *v))
            .collect();
        let e = estimated_of(&rows).unwrap();
        assert_eq!(
            (
                e.wirelength_um,
                e.grid_wirelength_um,
                e.vias,
                e.ripped,
                e.overflow_gcells
            ),
            (900.0, 700.0, 40, 3, 2)
        );
        assert_eq!(
            (e.overflow_um, e.peak_utilisation, e.utilisation_top_1),
            (2.5, 1.2, 0.9)
        );
        assert_eq!((e.runs, e.run_wirelength_um), (Some(12), Some(782.8)));
        let err = estimated_of(&rows[1..]).unwrap_err().to_string();
        assert!(err.contains("`route.estimate.wirelength_um`"), "{err}");
    }

    /// The routing numbers come from the metrics of the two steps; a missing one is named.
    #[test]
    fn the_routing_numbers_come_from_the_metrics() {
        let names = [
            ("place.rudy.peak", 3.0),
            ("place.rudy.top_1", 2.0),
            ("place.congestion.demand_um", 100.0),
            ("place.congestion.capacity_um", 400.0),
            ("place.congestion.overflow_um", 5.0),
            ("place.congestion.overflow_tiles", 2.0),
            ("place.congestion.peak_overflow_um", 4.0),
            ("place.congestion.peak_utilisation", 1.5),
            ("place.congestion.top_1", 1.1),
        ];
        let rows: Vec<crate::place::ispd::Row> = names
            .iter()
            .map(|(n, v)| ((*n).to_owned(), None, *v))
            .collect();
        let r = routing_of(&rows, 6.9).unwrap();
        assert_eq!(
            r,
            Routing {
                tile_um: 6.9,
                rudy_peak: 3.0,
                rudy_top_1: 2.0,
                demand_um: 100.0,
                capacity_um: 400.0,
                overflow_um: 5.0,
                overflow_tiles: 2,
                peak_overflow_um: 4.0,
                peak_utilisation: 1.5,
                utilisation_top_1: 1.1,
            }
        );
        let e = routing_of(&rows[1..], 6.9).unwrap_err().to_string();
        assert!(e.contains("`place.rudy.peak`"), "{e}");
    }
}
