//! `cargo xtask bench place-eval`: one scorer for placed designs, ours and the reference flow's
//! alike, built on `siliconcraft` itself, with `OpenROAD` as an agreement check.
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
//! `--check-openroad` makes `OpenROAD` (`SC_OPENROAD`) score the same DEF: the LEF and Liberty
//! files of the kit, the SDC, the `setRC.tcl` of the pinned ORFS platform (`SC_ORFS`) and
//! `estimate_parasitics -placement`, then the wirelength procedure of the ORFS runner
//! ([`crate::pulp::proc::HPWL_PROC`]) and the same timing numbers. Every number of both sides is
//! compared with its tolerance ([`TOLERANCES`]); one beyond it fails the command after the
//! result file is written. On a kit with a routing grid `OpenROAD` then runs `global_route` with
//! the platform's own global routing setup (`fastroute.tcl` with the routing layers of the
//! platform `config.mk`, `make_tracks.tcl` when the DEF has no tracks) and writes its capacity
//! and usage per `GCell`; our overflow map, summed onto its `GCell`s, is compared with its
//! usage over capacity by the rank correlation over the `GCell`s ([`CONGESTION_RHO_MIN`]).
//!
//! The result file has one row per placement. Not part of CI.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

pub(crate) mod route;

use crate::pulp::kit::{Kit, WireRcRow};
use crate::pulp::kit_table::CONFIG;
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
/// The per-net lengths of `route.estimate`, in the working folder of a placement.
const ESTIMATE_NETS: &str = "out/estimate-nets.tsv";
/// The share of the compared `GCell`s that are hotspots: the highest utilisation on each side.
const HOTSPOT_SHARE: f64 = 0.05;
/// The per-net global route wirelength that `OpenROAD` writes, in the working folder.
const OPENROAD_WIRE: &str = "openroad-wire.txt";
/// The per-net detour file that `OpenROAD` writes (`report_net_detours`): the length of the
/// initial tree and of the final route between `GCell` centres.
const OPENROAD_DETOUR: &str = "openroad-detour.txt";
/// The `GCell` map that `OpenROAD` writes, in the working folder of a placement.
const OPENROAD_MAP: &str = "openroad-congestion.tsv";

/// The lowest rank correlation over the `GCell`s between our utilisation (RUDY demand over free
/// track length) and `OpenROAD`'s global routing usage over capacity that agrees. The four
/// `serial_link` sky130 placements measure 0.62 to 0.87 (method page); the threshold keeps a
/// margin below the lowest.
pub(crate) const CONGESTION_RHO_MIN: f64 = 0.5;

/// The routing grid of a kit: the tile side and the routing layers of `place.congestion`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct RouteGrid {
    pub tile_um: f64,
    pub min_layer: String,
    pub max_layer: String,
    /// The capacity reserve of the kit (`route.estimate.reserve_*`); none: the knobs keep
    /// their registered defaults.
    #[serde(default)]
    pub reserve: Option<ReserveKit>,
}

/// The capacity reserve of a kit in `bench/reference/synth.toml` (`route_reserve`): the shape
/// of the share of free tracks the global router plans with and the layers it applies to. A
/// field left out keeps the registered default of its knob.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReserveKit {
    pub max: Option<f64>,
    pub min: Option<f64>,
    pub mid: Option<f64>,
    pub slope: Option<f64>,
    pub rudy_weight: Option<f64>,
    #[serde(default)]
    pub layers: Vec<String>,
}

impl ReserveKit {
    /// The `route.estimate.reserve_*` knobs this row sets.
    pub(crate) fn knobs(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut m = serde_json::Map::new();
        for (k, v) in [
            ("max", self.max),
            ("min", self.min),
            ("mid", self.mid),
            ("slope", self.slope),
            ("rudy_weight", self.rudy_weight),
        ] {
            if let Some(v) = v {
                m.insert(format!("route.estimate.reserve_{k}"), serde_json::json!(v));
            }
        }
        if !self.layers.is_empty() {
            m.insert(
                "route.estimate.reserve_layers".into(),
                serde_json::json!(self.layers),
            );
        }
        m
    }
}

/// The routing grid of `kit`, or `None` for a kit without one (its rows have no routing
/// numbers). sky130: tiles of 6.9 um, the `GCell` that `OpenROAD` `global_route` takes on the
/// sky130hd platform (15 pitches of `met2`, 0.46 um; 72 by 72 `GCell`s on the 496.81 um die of
/// the `serial_link` placements), so both maps share one grid; the routing layers `met1` to
/// `met5` are `MIN_ROUTING_LAYER` and `MAX_ROUTING_LAYER` of the platform `config.mk`, which
/// the `OpenROAD` check reads and compares. asap7 has its own row in that file.
pub(crate) fn route_grid(kit: Kit) -> Option<RouteGrid> {
    crate::pulp::kit::route_kit(include_str!("../../bench/reference/synth.toml"), kit)
        .ok()
        .flatten()
}

/// The run folder of `siliconcraft`, in the working folder of a placement.
pub(crate) const RUN_DIR: &str = "run";

/// The command line of `bench place-eval`.
pub(crate) struct Options {
    /// The placements: `NAME=FILE` or `FILE` (the name is then the file stem).
    pub defs: Vec<String>,
    pub sdc: PathBuf,
    pub kit: Kit,
    pub check_openroad: bool,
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

/// The unit RC of the signal and the clock wires, in kOhm and fF per um.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct WireRc {
    pub signal: WireRcRow,
    pub clock: WireRcRow,
    /// The capacitance of signal wires is the kit's table by net length, not `signal`'s value:
    /// the flow sets the resistance only and `wire.signal_c_ff_per_um` stays unset. The
    /// capacitance of `signal` is then the platform value, which the comparisons with the
    /// reference tools and the clock tree data still read.
    #[serde(default)]
    pub signal_c_by_table: bool,
}

impl WireRc {
    /// The estimate of a kit from its rows `wire_signal` and `wire_clock`; `name` names the kit
    /// in the error for a missing row.
    ///
    /// # Errors
    /// A missing row.
    pub(crate) fn of(
        name: &str,
        signal: Option<WireRcRow>,
        clock: Option<WireRcRow>,
    ) -> Result<WireRc> {
        Ok(WireRc {
            signal: signal.with_context(|| format!("{CONFIG}: {name} has no `wire_signal`"))?,
            clock: clock.with_context(|| format!("{CONFIG}: {name} has no `wire_clock`"))?,
            signal_c_by_table: false,
        })
    }

    /// The knobs of the estimate and their values: the one place that names them.
    /// The signal capacitance is left out when the kit's table gives it.
    pub(crate) fn knobs(&self) -> Vec<(&'static str, f64)> {
        let mut k = vec![(
            "wire.signal_r_kohm_per_um",
            self.signal.resistance_kohm_per_um,
        )];
        if !self.signal_c_by_table {
            k.push(("wire.signal_c_ff_per_um", self.signal.capacitance_ff_per_um));
        }
        k.push((
            "wire.clock_r_kohm_per_um",
            self.clock.resistance_kohm_per_um,
        ));
        k.push(("wire.clock_c_ff_per_um", self.clock.capacitance_ff_per_um));
        k
    }
}

/// The wire estimate of the kit in `bench/reference/synth.toml` (`wire_signal`, `wire_clock`);
/// a kit without both is an error.
pub(crate) fn kit_wire(config_text: &str, kit: Kit) -> Result<WireRc> {
    let d = crate::pulp::kit::data(config_text, kit)?;
    WireRc::of(&d.what(), d.wire_signal, d.wire_clock)
}

/// The wire estimate of the corpus flow on `kit`: the rows `flow_wire_signal` and
/// `flow_wire_clock` of `bench/reference/synth.toml` where the kit has them, else the platform
/// rows of [`kit_wire`]. A `flow_wire_signal` row without a capacitance leaves the capacitance
/// of signal wires to the table of the kit (`signal_c_by_table`). The comparisons
/// with the reference tools use [`kit_wire`], so both timers see the platform RC.
pub(crate) fn flow_wire(config_text: &str, kit: Kit) -> Result<WireRc> {
    let platform = kit_wire(config_text, kit)?;
    let d = crate::pulp::kit::data(config_text, kit)?;
    let (flow_signal, flow_clock) = (d.flow_wire_signal, d.flow_wire_clock);
    let (signal, by_table) = match flow_signal {
        Some(r) => (
            WireRcRow {
                resistance_kohm_per_um: r.resistance_kohm_per_um,
                capacitance_ff_per_um: r
                    .capacitance_ff_per_um
                    .unwrap_or(platform.signal.capacitance_ff_per_um),
            },
            r.capacitance_ff_per_um.is_none(),
        ),
        None => (platform.signal, false),
    };
    Ok(WireRc {
        signal,
        clock: flow_clock.unwrap_or(platform.clock),
        signal_c_by_table: by_table,
    })
}

/// The wire estimate of the corpus flow on `kit`, or none for a kit that says `wire_layers =
/// true`: the timer then takes the mean over the routing layers of the library
/// (`wire.signal_layer_range` unset). A kit with `wire_layers` and a wire row, or with neither,
/// is an error; otherwise the kit is held to [`flow_wire`].
pub(crate) fn flow_wire_or_layers(config_text: &str, kit: Kit) -> Result<Option<WireRc>> {
    let d = crate::pulp::kit::data(config_text, kit)?;
    let rows = d.wire_signal.is_some()
        || d.wire_clock.is_some()
        || d.flow_wire_signal.is_some()
        || d.flow_wire_clock.is_some();
    match (d.wire_layers, rows) {
        (true, false) => Ok(None),
        (true, true) => bail!(
            "{}: has `wire_layers = true` and wire rows; a kit takes the RC of the library layers or the rows, not both",
            d.what()
        ),
        (false, false) => bail!(
            "{}: has no wire rows (`wire_signal`, `wire_clock`) and no `wire_layers = true`; say which RC the timer takes",
            d.what()
        ),
        (false, true) => flow_wire(config_text, kit).map(Some),
    }
}

/// The knob of the detour factor of signal nets by sink count.
pub(crate) const DETOUR_KNOB: &str = "wire.signal_detour_by_sinks";

/// The row of [`DETOUR_KNOB`] for the factor 1: an explicit capacitance of a platform is a
/// rate per um of Steiner length, and a reference tool that reads the same pair applies no
/// factor, so a comparison with it must not take the factors of the kit.
pub(crate) const STEINER_LENGTH: &str = "1:1";

/// The knobs of the timing steps: the placement wire estimate with the unit RC of the kit and
/// the delay calculation from the Liberty tables.
fn timer_knobs(w: Option<&WireRc>) -> serde_json::Value {
    let mut m = serde_json::Map::new();
    m.insert("timing.delay_calc".into(), "correlate".into());
    m.insert("timing.wire".into(), "steiner".into());
    // A kit without wire rows leaves the unit RC to the timer (the mean over the routing layers).
    if let Some(w) = w {
        for (k, v) in w.knobs() {
            m.insert(k.into(), v.into());
        }
        if !w.signal_c_by_table {
            m.insert(DETOUR_KNOB.into(), vec![STEINER_LENGTH].into());
        }
    }
    serde_json::Value::Object(m)
}

/// The `knobs = ...` line of a timed step: [`timer_knobs`] as TOML, ended by a newline. The
/// pnr flow of the corpus puts it on its repair and design-rule steps.
pub(crate) fn step_knobs(w: &WireRc) -> Result<String> {
    step_knobs_of(Some(w))
}

/// [`step_knobs`] for a kit that may have no wire rows ([`flow_wire_or_layers`]).
pub(crate) fn step_knobs_of(w: Option<&WireRc>) -> Result<String> {
    Ok(format!(
        "knobs = {}\n",
        toml::Value::try_from(timer_knobs(w)).context("timing knobs")?
    ))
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
                   "map_out": ESTIMATE_MAP, "nets_out": ESTIMATE_NETS}),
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

/// What `OpenROAD` `global_route` gave, over its `GCell`s: the overflow (usage above capacity, per
/// layer, in tracks) and the largest usage over capacity of a `GCell`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct OpenroadRouting {
    pub gcells: u64,
    pub overflow_tracks: f64,
    pub overflow_gcells: u64,
    pub peak_utilisation: f64,
    /// The wall time of `global_route` in ms, measured in the script.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_ms: Option<f64>,
    /// The total wirelength that `global_route` reports, in um.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wirelength_um: Option<f64>,
    /// The length between `GCell` centres per layer (`report_wire_length -summary`), in um.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layer_um: Vec<(String, f64)>,
}

/// What `OpenROAD` measured on a placement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct OpenroadScore {
    pub hpwl_dbu: f64,
    pub cells: u64,
    pub setup: Setup,
    pub drc: Drc,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing: Option<OpenroadRouting>,
    pub wall_s: f64,
    pub cpu_s: f64,
    pub max_rss_mib: u64,
}

/// The tag of the wirelength line of the `OpenROAD` script.
const OR_TAG: &str = "eval";

/// The `OpenROAD` script: the LEF and Liberty files, the DEF, the SDC, the platform `setRC.tcl`,
/// no recovery and removal checks (our timer has none), the placement estimate of the
/// parasitics, then the wirelength and the timing lines. `worst_slack_cmd`,
/// `total_negative_slack_cmd`, `endpoint_violation_count` and the three violation counts are
/// the ones the ORFS metrics report uses (`flow/scripts/report_metrics.tcl`); the times are in
/// the time unit of the Liberty files.
fn openroad_script(
    files: &OpenroadFiles,
    def: &Path,
    sdc: &Path,
    route: Option<&OpenroadRoute>,
) -> String {
    let mut t = String::new();
    for l in &files.lefs {
        let _ = writeln!(t, "read_lef {}", l.display());
    }
    for l in &files.libertys {
        let _ = writeln!(t, "read_liberty {}", l.display());
    }
    let _ = writeln!(t, "read_def {}", def.display());
    let _ = writeln!(t, "read_sdc {}", sdc.display());
    let _ = writeln!(t, "source {}", files.set_rc.display());
    t.push_str("set sta_recovery_removal_checks_enabled 0\n");
    t.push_str("estimate_parasitics -placement\n");
    t.push_str(crate::pulp::proc::HPWL_PROC);
    let _ = writeln!(t, "sc_report {OR_TAG}");
    t.push_str(
        "puts \"SETUP wns [sta::time_sta_ui [sta::worst_slack_cmd max]] \
         tns [sta::time_sta_ui [sta::total_negative_slack_cmd max]] \
         violators [sta::endpoint_violation_count max]\"\n\
         puts \"DRC transition [sta::max_slew_violation_count] \
         capacitance [sta::max_capacitance_violation_count] \
         fanout [sta::max_fanout_violation_count]\"\n",
    );
    if let Some(r) = route {
        t.push_str(&route_script(r));
    }
    t
}

/// The routing layers of the platform `config.mk` that its `fastroute.tcl` reads.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlatformLayers {
    pub(crate) min: String,
    pub(crate) min_clock: String,
    pub(crate) max: String,
    /// `ROUTING_LAYER_ADJUSTMENT`, which `fastroute.tcl` of some platforms reads.
    pub(crate) adjustment: Option<String>,
}

/// `MIN_ROUTING_LAYER`, `MIN_CLK_ROUTING_LAYER`, `MAX_ROUTING_LAYER` and, when it is set,
/// `ROUTING_LAYER_ADJUSTMENT` of a platform `config.mk` (`export NAME ?= value` or
/// `export NAME = value`).
pub(crate) fn platform_layers(config_mk: &str) -> Result<PlatformLayers> {
    let get = |name: &str| -> Result<String> {
        config_mk
            .lines()
            .find_map(|l| {
                let w: Vec<&str> = l.split_whitespace().collect();
                match w.as_slice() {
                    ["export", n, "?=" | "=" | ":=", v] if *n == name => Some((*v).to_owned()),
                    _ => None,
                }
            })
            .with_context(|| format!("config.mk sets no `{name}`"))
    };
    Ok(PlatformLayers {
        min: get("MIN_ROUTING_LAYER")?,
        min_clock: get("MIN_CLK_ROUTING_LAYER")?,
        max: get("MAX_ROUTING_LAYER")?,
        adjustment: get("ROUTING_LAYER_ADJUSTMENT").ok(),
    })
}

/// What the global routing part of the `OpenROAD` script needs.
pub(crate) struct OpenroadRoute {
    pub(crate) platform: PathBuf,
    pub(crate) layers: PlatformLayers,
    pub(crate) out: PathBuf,
    /// The per-net global route wirelength file of `report_wire_length`.
    pub(crate) wire: PathBuf,
    /// The per-net detour file of `report_net_detours`.
    pub(crate) detour: PathBuf,
}

/// Global routing with the platform setup, the per-net length (`report_wire_length -net *`: per
/// straight run of the route, its length between `GCell` centres plus one `GCell` side), the
/// length per layer between `GCell` centres (`-summary`, in the log), the per-net length of the
/// initial tree and of the final route between `GCell` centres (`report_net_detours`), then one
/// line per `GCell`: its lower-left corner and the capacity, usage and overflow (usage above
/// capacity per layer) summed over the routing layers of the platform.
pub(crate) fn route_script(r: &OpenroadRoute) -> String {
    let p = r.platform.display();
    let l = &r.layers;
    let adjustment = l.adjustment.as_ref().map_or(String::new(), |a| {
        format!("set ::env(ROUTING_LAYER_ADJUSTMENT) {a}\n")
    });
    format!(
        "if {{[llength [[ord::get_db_block] getTrackGrids]] == 0}} {{ source {{{p}/make_tracks.tcl}} }}\n\
         {adjustment}\
         set ::env(MIN_ROUTING_LAYER) {min}\n\
         set ::env(MIN_CLK_ROUTING_LAYER) {clk}\n\
         set ::env(MAX_ROUTING_LAYER) {max}\n\
         source {{{p}/fastroute.tcl}}\n\
         set sc_t0 [clock milliseconds]\n\
         global_route -allow_congestion -verbose\n\
         puts \"SC_GRT_MS [expr {{[clock milliseconds] - $sc_t0}}]\"\n\
         report_wire_length -net * -global_route -file {{{wire}}}\n\
         report_wire_length -global_route -summary\n\
         report_net_detours -net * -file {{{detour}}}\n\
         set sc_g [[ord::get_db_block] getGCellGrid]\n\
         set sc_xs [$sc_g getGridX]\n\
         set sc_ys [$sc_g getGridY]\n\
         set sc_lo [[[ord::get_db_tech] findLayer {min}] getRoutingLevel]\n\
         set sc_hi [[[ord::get_db_tech] findLayer {max}] getRoutingLevel]\n\
         set sc_layers {{}}\n\
         foreach l [[ord::get_db_tech] getLayers] {{\n\
         \x20 if {{[$l getType] eq \"ROUTING\" && [$l getRoutingLevel] >= $sc_lo && [$l getRoutingLevel] <= $sc_hi}} {{ lappend sc_layers $l }}\n\
         }}\n\
         set sc_f [open {{{out}}} w]\n\
         puts $sc_f \"x\\ty\\tcapacity\\tusage\\toverflow\"\n\
         for {{set i 0}} {{$i < [llength $sc_xs]}} {{incr i}} {{\n\
         \x20 for {{set j 0}} {{$j < [llength $sc_ys]}} {{incr j}} {{\n\
         \x20   set c 0.0; set u 0.0; set o 0.0\n\
         \x20   foreach l $sc_layers {{\n\
         \x20     set lc [$sc_g getCapacity $l $i $j]; set lu [$sc_g getUsage $l $i $j]\n\
         \x20     set c [expr {{$c + $lc}}]; set u [expr {{$u + $lu}}]\n\
         \x20     if {{$lu > $lc}} {{ set o [expr {{$o + $lu - $lc}}] }}\n\
         \x20   }}\n\
         \x20   puts $sc_f \"[lindex $sc_xs $i]\\t[lindex $sc_ys $j]\\t$c\\t$u\\t$o\"\n\
         \x20 }}\n\
         }}\n\
         close $sc_f\n",
        min = l.min,
        clk = l.min_clock,
        max = l.max,
        out = r.out.display(),
        wire = r.wire.display(),
        detour = r.detour.display(),
    )
}

/// A `GCell` of the `OpenROAD` map: its lower-left corner, capacity, usage and overflow.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct OrGcell {
    pub(crate) x: i64,
    pub(crate) y: i64,
    pub(crate) capacity: f64,
    pub(crate) usage: f64,
    pub(crate) overflow: f64,
}

/// The time of `global_route` in the `OpenROAD` log: the last `SC_GRT_MS` line of
/// [`route_script`].
pub(crate) fn parse_grt_ms(log: &str) -> Option<f64> {
    log.lines().rev().find_map(|l| {
        let at = l.find("SC_GRT_MS")? + "SC_GRT_MS".len();
        l[at..].split_whitespace().next()?.parse().ok()
    })
}

/// The total global route wirelength in um of the file of `report_wire_length -net *
/// -global_route`: a header, then `grt: <net> <length um> <pins>` per net.
pub(crate) fn parse_grt_wirelength(text: &str) -> Result<f64> {
    let mut total = 0.0;
    for (n, l) in text.lines().enumerate().skip(1) {
        let w: Vec<&str> = l.split_whitespace().collect();
        let [_, _, len, _] = w.as_slice() else {
            bail!("line {}: not four columns: {l}", n + 1);
        };
        total += len
            .parse::<f64>()
            .with_context(|| format!("line {}: {len}", n + 1))?;
    }
    Ok(total)
}

/// The length per layer of `report_wire_length -global_route -summary` in the log: the rows
/// `<layer> <length>um <percent>%` after the `GRT-0278` line, in um.
pub(crate) fn parse_grt_layers(log: &str) -> Vec<(String, f64)> {
    let mut out = Vec::new();
    let Some(at) = log.find("GRT-0278") else {
        return out;
    };
    for l in log[at..].lines().skip(1) {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.as_slice() {
            [name, len, pct] if pct.ends_with('%') => {
                if let Some(v) = len.strip_suffix("um").and_then(|v| v.parse::<f64>().ok()) {
                    out.push(((*name).to_owned(), v));
                }
            }
            [first, ..] if first.starts_with("Layer") || first.starts_with('-') => {}
            _ => break,
        }
    }
    out
}

/// A net name without the escapes of the DEF and Tcl forms, so both sides match.
fn plain_name(n: &str) -> String {
    n.replace('\\', "")
}

/// The `OpenROAD` length of a net: as `report_wire_length` reports it, and between `GCell`
/// centres (`None` when the detour file does not list a net with a route).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct OrNet {
    pub(crate) reported_um: f64,
    pub(crate) grid_um: Option<f64>,
}

/// The per-net files of [`route_script`], by plain net name: `grt: <net> <um> <pins>` lines
/// after a header, and `grt_detour: <net> <initial um> <final um> <delta> <ratio>` lines. A net
/// that the detour file leaves out (all its pins in one `GCell`) has no length between
/// `GCell` centres when its reported length is 0.
pub(crate) fn parse_openroad_nets(
    wire: &str,
    detour: &str,
) -> Result<std::collections::BTreeMap<String, OrNet>> {
    let mut grid = std::collections::BTreeMap::new();
    for (n, l) in detour.lines().enumerate() {
        let w: Vec<&str> = l.split_whitespace().collect();
        let ["grt_detour:", net, _, fin, _, _] = w.as_slice() else {
            bail!("detour line {}: not six columns: {l}", n + 1);
        };
        let v: f64 = fin
            .parse()
            .with_context(|| format!("detour line {}: {fin}", n + 1))?;
        grid.insert(plain_name(net), v);
    }
    let mut out = std::collections::BTreeMap::new();
    for (n, l) in wire.lines().enumerate().skip(1) {
        let w: Vec<&str> = l.split_whitespace().collect();
        let ["grt:", net, len, _] = w.as_slice() else {
            bail!("line {}: not four columns: {l}", n + 1);
        };
        let reported_um: f64 = len
            .parse()
            .with_context(|| format!("line {}: {len}", n + 1))?;
        let name = plain_name(net);
        let grid_um = grid
            .get(&name)
            .copied()
            .or((reported_um == 0.0).then_some(0.0));
        out.insert(
            name,
            OrNet {
                reported_um,
                grid_um,
            },
        );
    }
    Ok(out)
}

/// Our length of a net, from the net file of `route.estimate`: between `GCell` centres, and
/// that plus one `GCell` side per straight run (`OpenROAD`'s form), in um.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct OurNet {
    pub(crate) grid_um: f64,
    pub(crate) run_um: f64,
    pub(crate) runs: u64,
}

/// The net file of `route.estimate` (`nets_out`): the comment with the DBU per um and the
/// `GCell` side, the column line, then `net pins edges length grid_length runs vias ...`.
#[allow(clippy::type_complexity, reason = "the nets and the layer sums")]
pub(crate) fn parse_our_nets(
    text: &str,
) -> Result<(
    std::collections::BTreeMap<String, OurNet>,
    Vec<(String, f64)>,
)> {
    let mut lines = text.lines();
    let head = lines.next().context("the net file is empty")?;
    let number = |after: &str| -> Result<f64> {
        let at = head
            .find(after)
            .with_context(|| format!("the net file header has no `{after}`"))?;
        let v: String = head[at + after.len()..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        Ok(v.parse::<f64>()?)
    };
    let (dbu, side) = (number("DBU at ")?, number("grid cell side ")?);
    let cols = lines.next().context("the net file has no column line")?;
    if !cols.starts_with("net\tpins\tedges\tlength\tgrid_length\truns\tvias") {
        bail!("the net file columns are `{cols}`");
    }
    let names: Vec<&str> = cols.split('\t').skip(7).collect();
    let mut layers = vec![0_u64; names.len()];
    let mut out = std::collections::BTreeMap::new();
    for (n, l) in lines.enumerate() {
        let w: Vec<&str> = l.split('\t').collect();
        if w.len() != 7 + names.len() {
            bail!("line {}: not {} columns: {l}", n + 3, 7 + names.len());
        }
        let int = |v: &str| {
            v.parse::<u64>()
                .with_context(|| format!("line {}: {v}", n + 3))
        };
        let (grid, runs) = (int(w[4])?, int(w[5])?);
        for (s, v) in layers.iter_mut().zip(&w[7..]) {
            *s += int(v)?;
        }
        #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
        let grid_um = grid as f64 / dbu;
        #[allow(clippy::cast_precision_loss, reason = "a run count")]
        let run_um = grid_um + runs as f64 * side / dbu;
        out.insert(
            plain_name(w[0]),
            OurNet {
                grid_um,
                run_um,
                runs,
            },
        );
    }
    #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
    let layers = names
        .iter()
        .zip(layers)
        .map(|(n, v)| ((*n).to_owned(), v as f64 / dbu))
        .collect();
    Ok((out, layers))
}

/// Our per-net lengths against `OpenROAD`'s global route (metric L): the rank correlation over
/// the nets of both files and the totals, between `GCell` centres and in `OpenROAD`'s reported
/// form (one `GCell` side added per straight run).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct LengthAgreement {
    /// The nets in both files.
    pub nets: u64,
    /// Nets with a route in one file only.
    pub ours_only: u64,
    pub openroad_only: u64,
    /// Over the nets in both files with an `OpenROAD` length between `GCell` centres.
    pub grid_nets: u64,
    pub grid_spearman: f64,
    pub ours_grid_um: f64,
    pub openroad_grid_um: f64,
    /// Over the nets in both files: ours plus one `GCell` side per run against `OpenROAD`'s
    /// reported length.
    pub run_spearman: f64,
    pub ours_run_um: f64,
    pub openroad_um: f64,
    /// The straight runs: ours, and `OpenROAD`'s (reported less between `GCell` centres, over
    /// the `GCell` side).
    pub ours_runs: u64,
    pub openroad_runs: u64,
}

pub(crate) fn compare_lengths(
    ours: &std::collections::BTreeMap<String, OurNet>,
    or: &std::collections::BTreeMap<String, OrNet>,
    tile_um: f64,
) -> Result<LengthAgreement> {
    let (mut gx, mut gy, mut rx, mut ry) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut a = LengthAgreement {
        nets: 0,
        ours_only: 0,
        openroad_only: 0,
        grid_nets: 0,
        grid_spearman: 0.0,
        ours_grid_um: 0.0,
        openroad_grid_um: 0.0,
        run_spearman: 0.0,
        ours_run_um: 0.0,
        openroad_um: 0.0,
        ours_runs: 0,
        openroad_runs: 0,
    };
    for (name, o) in or {
        let Some(u) = ours.get(name) else {
            if o.reported_um > 0.0 {
                a.openroad_only += 1;
            }
            continue;
        };
        a.nets += 1;
        rx.push(u.run_um);
        ry.push(o.reported_um);
        a.ours_run_um += u.run_um;
        a.openroad_um += o.reported_um;
        a.ours_runs += u.runs;
        if let Some(g) = o.grid_um {
            gx.push(u.grid_um);
            gy.push(g);
            a.ours_grid_um += u.grid_um;
            a.openroad_grid_um += g;
            #[allow(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a run count"
            )]
            let runs = ((o.reported_um - g) / tile_um).round().max(0.0) as u64;
            a.openroad_runs += runs;
        }
    }
    a.ours_only = ours
        .iter()
        .filter(|(n, u)| u.grid_um > 0.0 && !or.contains_key(*n))
        .count() as u64;
    a.grid_nets = gx.len() as u64;
    a.grid_spearman = crate::timing::stats::spearman(&gx, &gy)
        .context("too few nets for a length correlation")?;
    a.run_spearman = crate::timing::stats::spearman(&rx, &ry)
        .context("too few nets for a length correlation")?;
    Ok(a)
}

/// The `OpenROAD` `GCell` map written by [`route_script`].
#[allow(clippy::many_single_char_names, reason = "the five columns of a line")]
pub(crate) fn parse_openroad_map(text: &str) -> Result<Vec<OrGcell>> {
    let mut out = Vec::new();
    for (n, l) in text.lines().enumerate().skip(1) {
        let w: Vec<&str> = l.split('\t').collect();
        let [x, y, c, u, o] = w.as_slice() else {
            bail!("line {}: not five columns: {l}", n + 1);
        };
        let num = |v: &str| {
            v.parse::<f64>()
                .with_context(|| format!("line {}: {v}", n + 1))
        };
        out.push(OrGcell {
            x: x.parse().with_context(|| format!("line {}: {x}", n + 1))?,
            y: y.parse().with_context(|| format!("line {}: {y}", n + 1))?,
            capacity: num(c)?,
            usage: num(u)?,
            overflow: num(o)?,
        });
    }
    if out.is_empty() {
        bail!("the OpenROAD GCell map is empty");
    }
    Ok(out)
}

/// A tile of our map: its lower-left corner, demand and free track length in DBU.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct OurTile {
    pub(crate) x: i64,
    pub(crate) y: i64,
    pub(crate) demand_dbu: f64,
    pub(crate) capacity_dbu: f64,
}

/// Our tile map written by `place.congestion` (`map_out`): the fixed-point scales come from
/// its header line.
pub(crate) fn parse_our_map(text: &str) -> Result<Vec<OurTile>> {
    let mut lines = text.lines();
    let head = lines.next().context("the tile map is empty")?;
    let scale = |key: &str| -> Result<f64> {
        let at = head
            .find(&format!("{key}: DBU"))
            .with_context(|| format!("the tile map header has no `{key}`"))?;
        let rest = &head[at..];
        let p = rest
            .find("2^")
            .context("the tile map header has no scale")?;
        let bits: String = rest[p + 2..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        Ok(f64::from(1_u32 << bits.parse::<u32>()?))
    };
    let (ds, cs) = (scale("demand")?, scale("capacity")?);
    // The edge map of `route.estimate` has more header lines (`# directions`, `# extent`)
    // between the scales and the column line.
    let cols = lines
        .find(|l| !l.starts_with('#'))
        .context("the tile map has no column line")?;
    if !cols.starts_with("column\trow\tx\ty\tdemand\tcapacity") {
        bail!("the tile map columns are `{cols}`");
    }
    let mut out = Vec::new();
    for (n, l) in lines.enumerate() {
        let w: Vec<&str> = l.split('\t').collect();
        if w.len() < 6 {
            bail!("line {}: fewer than six columns: {l}", n + 3);
        }
        let int = |v: &str| {
            v.parse::<i64>()
                .with_context(|| format!("line {}: {v}", n + 3))
        };
        #[allow(clippy::cast_precision_loss, reason = "a length for a ratio")]
        out.push(OurTile {
            x: int(w[2])?,
            y: int(w[3])?,
            demand_dbu: int(w[4])? as f64 / ds,
            capacity_dbu: int(w[5])? as f64 / cs,
        });
    }
    Ok(out)
}

/// Our map against `OpenROAD`'s: our tiles summed onto its `GCell`s (a tile goes to the `GCell`
/// that holds its lower-left corner), then the rank correlation over the `GCell`s with capacity
/// on both sides of our demand over free track length against its usage over capacity.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct CongestionAgreement {
    pub gcells: u64,
    pub compared: u64,
    pub spearman: f64,
    pub threshold: f64,
    pub agrees: bool,
    /// The rank correlation of the overflow (demand above capacity, ours summed over the
    /// layers before the difference, `OpenROAD`'s per layer); `None` when one side has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overflow_spearman: Option<f64>,
    /// The hotspots: [`HOTSPOT_SHARE`] of the compared `GCell`s, rounded up.
    #[serde(default)]
    pub hotspots: u64,
    /// The share of `OpenROAD`'s hotspots (highest usage over capacity) that are ours too
    /// (highest utilisation): precision and recall at equal hotspot count.
    #[serde(default)]
    pub hotspot_overlap: f64,
}

/// The rank correlation of our per-tile map with `OpenROAD`'s per-`GCell` map. Our 2D sum is per
/// edge (each layer's edges are shifted half a `GCell`, and the first row and column hold one
/// direction only), `OpenROAD`'s per `GCell`: the correlation compares two different measures.
#[allow(
    clippy::many_single_char_names,
    reason = "GCell, demand, capacity and the two columns"
)]
pub(crate) fn compare_congestion(ours: &[OurTile], or: &[OrGcell]) -> Result<CongestionAgreement> {
    let mut xs: Vec<i64> = or.iter().map(|g| g.x).collect();
    let mut ys: Vec<i64> = or.iter().map(|g| g.y).collect();
    xs.sort_unstable();
    xs.dedup();
    ys.sort_unstable();
    ys.dedup();
    let at = |v: &[i64], c: i64| v.partition_point(|&e| e <= c).saturating_sub(1);
    let mut sum = vec![(0.0_f64, 0.0_f64); xs.len() * ys.len()];
    for t in ours {
        let k = at(&ys, t.y) * xs.len() + at(&xs, t.x);
        sum[k].0 += t.demand_dbu;
        sum[k].1 += t.capacity_dbu;
    }
    let (mut a, mut b) = (Vec::new(), Vec::new());
    let (mut oa, mut ob) = (Vec::new(), Vec::new());
    for g in or {
        let k = at(&ys, g.y) * xs.len() + at(&xs, g.x);
        let (d, c) = sum[k];
        if c > 0.0 && g.capacity > 0.0 {
            a.push(d / c);
            b.push(g.usage / g.capacity);
            oa.push((d - c).max(0.0));
            ob.push(g.overflow);
        }
    }
    let rho =
        crate::timing::stats::spearman(&a, &b).context("no GCell has capacity on both sides")?;
    let any = |v: &[f64]| v.iter().any(|&x| x > 0.0);
    let overflow_spearman = if any(&oa) && any(&ob) {
        crate::timing::stats::spearman(&oa, &ob)
    } else {
        None
    };
    #[allow(
        clippy::cast_precision_loss,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a share of a GCell count"
    )]
    let k = ((a.len() as f64 * HOTSPOT_SHARE).ceil() as usize).max(1);
    let top = |v: &[f64]| -> BTreeSet<usize> {
        let mut idx: Vec<usize> = (0..v.len()).collect();
        idx.sort_by(|&i, &j| v[j].total_cmp(&v[i]).then(i.cmp(&j)));
        idx.into_iter().take(k).collect()
    };
    let common = top(&a).intersection(&top(&b)).count();
    #[allow(clippy::cast_precision_loss, reason = "a GCell count")]
    let hotspot_overlap = common as f64 / k as f64;
    Ok(CongestionAgreement {
        gcells: or.len() as u64,
        compared: a.len() as u64,
        spearman: rho,
        threshold: CONGESTION_RHO_MIN,
        agrees: congestion_agrees(rho),
        overflow_spearman,
        hotspots: k as u64,
        hotspot_overlap,
    })
}

/// A rank correlation at or above [`CONGESTION_RHO_MIN`] agrees.
fn congestion_agrees(rho: f64) -> bool {
    rho >= CONGESTION_RHO_MIN
}

/// The overflow and peak utilisation of the `OpenROAD` map.
pub(crate) fn openroad_routing(or: &[OrGcell]) -> OpenroadRouting {
    OpenroadRouting {
        route_ms: None,
        wirelength_um: None,
        layer_um: Vec::new(),
        gcells: or.len() as u64,
        overflow_tracks: or.iter().map(|g| g.overflow).sum(),
        overflow_gcells: or.iter().filter(|g| g.overflow > 0.0).count() as u64,
        peak_utilisation: or
            .iter()
            .filter(|g| g.capacity > 0.0)
            .map(|g| g.usage / g.capacity)
            .fold(0.0, f64::max),
    }
}

/// The wirelength, cell count and timing lines of the `OpenROAD` log; times are scaled by
/// `time_unit_ns`. The measurement fields are left 0 for the caller.
fn parse_openroad(log: &str, time_unit_ns: f64) -> Result<OpenroadScore> {
    let (cells, hpwl_dbu) = crate::pulp::proc::parse_metric(log, OR_TAG)
        .context("the OpenROAD log has no wirelength line")?;
    let words = |tag: &str| -> Option<Vec<&str>> {
        log.lines()
            .find(|l| l.starts_with(&format!("{tag} ")))
            .map(|l| l.split_whitespace().collect())
    };
    let setup = match words("SETUP").as_deref() {
        Some(["SETUP", "wns", w, "tns", t, "violators", v]) => Setup {
            wns_ns: w.parse::<f64>().context("WNS")? * time_unit_ns,
            tns_ns: t.parse::<f64>().context("TNS")? * time_unit_ns,
            violating_endpoints: v.parse().context("violators")?,
        },
        _ => bail!("the OpenROAD log has no SETUP line"),
    };
    let drc = match words("DRC").as_deref() {
        Some(["DRC", "transition", s, "capacitance", c, "fanout", f]) => Drc {
            transition: s.parse().context("transition")?,
            capacitance: c.parse().context("capacitance")?,
            fanout: f.parse().context("fanout")?,
        },
        _ => bail!("the OpenROAD log has no DRC line"),
    };
    Ok(OpenroadScore {
        hpwl_dbu,
        cells,
        setup,
        drc,
        routing: None,
        wall_s: 0.0,
        cpu_s: 0.0,
        max_rss_mib: 0,
    })
}

/// The signal and clock RC that a platform `setRC.tcl` gives `estimate_parasitics`, in kOhm
/// and fF per um: `set_wire_rc -signal|-clock` with `-resistance` and `-capacitance`, or with
/// `-layer L` and the values of `set_layer_rc -layer L`. The file is in the Liberty units
/// (kOhm and `cap_unit_pf` pF).
fn platform_wire_rc(set_rc: &str, cap_unit_pf: f64) -> Result<WireRc> {
    let value = |w: &[&str], key: &str| -> Option<f64> {
        w.iter()
            .position(|x| *x == key)
            .and_then(|i| w.get(i + 1)?.parse().ok())
    };
    let mut layers: Vec<(String, f64, f64)> = Vec::new();
    let (mut signal, mut clock) = (None, None);
    for l in set_rc.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        match w.first() {
            Some(&"set_layer_rc") => {
                if let Some(i) = w.iter().position(|x| *x == "-layer") {
                    let name =
                        (*w.get(i + 1).context("set_layer_rc -layer without a name")?).to_owned();
                    let r = value(&w, "-resistance").context("set_layer_rc without -resistance")?;
                    let c =
                        value(&w, "-capacitance").context("set_layer_rc without -capacitance")?;
                    layers.push((name, r, c));
                }
            }
            Some(&"set_wire_rc") => {
                let rc = if let Some(i) = w.iter().position(|x| *x == "-layer") {
                    let name = *w.get(i + 1).context("set_wire_rc -layer without a name")?;
                    let (_, r, c) = layers.iter().find(|(n, ..)| n == name).with_context(|| {
                        format!(
                            "set_wire_rc names layer `{name}`, which has no set_layer_rc before it"
                        )
                    })?;
                    (*r, *c)
                } else {
                    (
                        value(&w, "-resistance").context("set_wire_rc without -resistance")?,
                        value(&w, "-capacitance").context("set_wire_rc without -capacitance")?,
                    )
                };
                let row = WireRcRow {
                    resistance_kohm_per_um: rc.0,
                    capacitance_ff_per_um: rc.1 * cap_unit_pf * 1000.0,
                };
                if w.contains(&"-signal") {
                    signal = Some(row);
                }
                if w.contains(&"-clock") {
                    clock = Some(row);
                }
            }
            _ => {}
        }
    }
    Ok(WireRc {
        signal: signal.context("setRC.tcl has no set_wire_rc -signal")?,
        clock: clock.context("setRC.tcl has no set_wire_rc -clock")?,
        signal_c_by_table: false,
    })
}

/// Refuses kit data that is not the RC of the platform file, so both timers see one wire.
fn check_wire(kit: &WireRc, platform: &WireRc) -> Result<()> {
    let same = |a: f64, b: f64| (a - b).abs() <= 1e-9 * a.abs().max(b.abs());
    for (what, k, p) in [
        ("signal", kit.signal, platform.signal),
        ("clock", kit.clock, platform.clock),
    ] {
        if !same(k.resistance_kohm_per_um, p.resistance_kohm_per_um)
            || !same(k.capacitance_ff_per_um, p.capacitance_ff_per_um)
        {
            bail!(
                "the {what} wire RC of {CONFIG} ({} kOhm/um, {} fF/um) is not the one of the \
                 platform setRC.tcl ({} kOhm/um, {} fF/um)",
                k.resistance_kohm_per_um,
                k.capacitance_ff_per_um,
                p.resistance_kohm_per_um,
                p.capacitance_ff_per_um
            );
        }
    }
    Ok(())
}

/// The largest difference of two numbers that still agree: `abs`, or `rel` times the
/// magnitude of the `OpenROAD` value, whichever is larger. A number that is not `gated` is
/// compared and printed but does not fail the command.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub(crate) struct Tolerance {
    pub abs: f64,
    pub rel: f64,
    pub gated: bool,
}

impl Tolerance {
    fn agrees(self, sc: f64, openroad: f64) -> bool {
        (sc - openroad).abs() <= self.abs.max(self.rel * openroad.abs())
    }
}

/// The tolerance of every compared number. The wirelength is the same sum of exact half units
/// on both sides and must be equal; the cell count must be equal. The setup numbers come from
/// two delay calculators and two Steiner tree builders on the same unit RC; their tolerances
/// hold the largest difference measured on the four `serial_link` sky130 placements (WNS 2.2 %,
/// TNS 0.7 %, violating endpoints equal) with a margin. The design rule counts are not gated:
/// the two timers check different pins (our timer does not check the slew of a pin that no
/// launch reaches, nor the load of an input port against its driving cell), see the method
/// page.
pub(crate) const TOLERANCES: [(&str, Tolerance); 8] = [
    (
        "hpwl_dbu",
        Tolerance {
            abs: 0.5,
            rel: 0.0,
            gated: true,
        },
    ),
    (
        "cells",
        Tolerance {
            abs: 0.0,
            rel: 0.0,
            gated: true,
        },
    ),
    (
        "wns_ns",
        Tolerance {
            abs: 0.01,
            rel: 0.03,
            gated: true,
        },
    ),
    (
        "tns_ns",
        Tolerance {
            abs: 0.1,
            rel: 0.02,
            gated: true,
        },
    ),
    (
        "violating_endpoints",
        Tolerance {
            abs: 2.0,
            rel: 0.01,
            gated: true,
        },
    ),
    (
        "transition_violations",
        Tolerance {
            abs: 2.0,
            rel: 0.1,
            gated: false,
        },
    ),
    (
        "capacitance_violations",
        Tolerance {
            abs: 2.0,
            rel: 0.1,
            gated: false,
        },
    ),
    (
        "fanout_violations",
        Tolerance {
            abs: 2.0,
            rel: 0.1,
            gated: false,
        },
    ),
];

/// One compared number.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Agreement {
    pub metric: String,
    pub sc: f64,
    pub openroad: f64,
    pub delta: f64,
    pub tolerance: Tolerance,
    pub agrees: bool,
}

#[allow(clippy::cast_precision_loss, reason = "a count far below 2^53")]
fn count(n: u64) -> f64 {
    n as f64
}

/// Every number of `TOLERANCES`, ours against `OpenROAD`'s.
fn compare(sc: &Score, or: &OpenroadScore) -> Vec<Agreement> {
    let pairs = [
        (sc.hpwl_dbu, or.hpwl_dbu),
        (count(sc.cells.cells), count(or.cells)),
        (sc.setup.wns_ns, or.setup.wns_ns),
        (sc.setup.tns_ns, or.setup.tns_ns),
        (
            count(sc.setup.violating_endpoints),
            count(or.setup.violating_endpoints),
        ),
        (count(sc.drc.transition), count(or.drc.transition)),
        (count(sc.drc.capacitance), count(or.drc.capacitance)),
        (count(sc.drc.fanout), count(or.drc.fanout)),
    ];
    TOLERANCES
        .iter()
        .zip(pairs)
        .map(|((metric, tol), (a, b))| Agreement {
            metric: (*metric).to_owned(),
            sc: a,
            openroad: b,
            delta: a - b,
            tolerance: *tol,
            agrees: tol.agrees(a, b),
        })
        .collect()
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
    /// The length between `GCell` centres per layer, in um, from the net file.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub layer_grid_um: Vec<(String, f64)>,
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
        layer_grid_um: Vec::new(),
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub openroad: Option<OpenroadScore>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agreement: Vec<Agreement>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub congestion: Option<CongestionAgreement>,
    /// The map of `route.estimate` against `OpenROAD`'s, as `congestion` does for RUDY.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_congestion: Option<CongestionAgreement>,
    /// The per-net lengths of `route.estimate` against `OpenROAD`'s global route.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate_lengths: Option<LengthAgreement>,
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
    pub openroad: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub route_grid: Option<RouteGrid>,
    pub tolerances: Vec<(String, Tolerance)>,
    pub rows: Vec<Row>,
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::new(), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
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
        if let Some(o) = &row.openroad {
            let _ = writeln!(
                t,
                "{:<20} {:>14.1} {:>7} {:>7} {:>11} {:>9.4} {:>11.4} {:>6} {:>6} {:>5} {:>5} {:>7.1} {:>6}",
                "  OpenROAD",
                o.hpwl_dbu,
                o.cells,
                "",
                "",
                o.setup.wns_ns,
                o.setup.tns_ns,
                o.setup.violating_endpoints,
                o.drc.transition,
                o.drc.capacitance,
                o.drc.fanout,
                o.wall_s,
                o.max_rss_mib
            );
        }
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
                "  route.estimate: {runs} straight runs, {run_um:.0} um with one GCell side per run; between GCell centres per layer {}",
                layer_text(&e.layer_grid_um)
            );
        }
        if let Some(o) = row.openroad.as_ref().and_then(|o| o.routing.as_ref()) {
            let _ = writeln!(
                t,
                "  OpenROAD global_route: {} GCells, overflow {:.1} tracks in {} GCells, \
                 utilisation peak {:.3}, wirelength {} um, time {} ms",
                o.gcells,
                o.overflow_tracks,
                o.overflow_gcells,
                o.peak_utilisation,
                o.wirelength_um
                    .map_or("-".to_owned(), |v| format!("{v:.0}")),
                o.route_ms.map_or("-".to_owned(), |v| format!("{v:.0}"))
            );
            if !o.layer_um.is_empty() {
                let _ = writeln!(
                    t,
                    "  OpenROAD global_route between GCell centres per layer {}",
                    layer_text(&o.layer_um)
                );
            }
        }
        if let Some(l) = &row.estimate_lengths {
            let _ = writeln!(
                t,
                "  net lengths over {} nets ({} ours only, {} OpenROAD only): between GCell centres rank correlation {:.3} over {} nets, ours {:.0} um OpenROAD {:.0} um; with one GCell side per run rank correlation {:.3}, ours {:.0} um OpenROAD {:.0} um; runs ours {} OpenROAD {}",
                l.nets,
                l.ours_only,
                l.openroad_only,
                l.grid_spearman,
                l.grid_nets,
                l.ours_grid_um,
                l.openroad_grid_um,
                l.run_spearman,
                l.ours_run_um,
                l.openroad_um,
                l.ours_runs,
                l.openroad_runs
            );
        }
        for (what, c) in [
            ("congestion", &row.congestion),
            ("estimate", &row.estimate_congestion),
        ] {
            let Some(c) = c else { continue };
            let _ = writeln!(
                t,
                "  {}{what} rank correlation {:.3} over {} of {} GCells (at least {}); overflow \
                 rank correlation {}; hotspots {:.3} of {} shared",
                if c.agrees { "" } else { "differs: " },
                c.spearman,
                c.compared,
                c.gcells,
                c.threshold,
                c.overflow_spearman
                    .map_or("-".to_owned(), |v| format!("{v:.3}")),
                c.hotspot_overlap,
                c.hotspots
            );
        }
        for a in row.agreement.iter().filter(|a| !a.agrees) {
            let _ = writeln!(
                t,
                "  differs{}: {} sc {} OpenROAD {} (delta {}, tolerance {} or {} of OpenROAD)",
                if a.tolerance.gated {
                    ""
                } else {
                    " (not gated)"
                },
                a.metric,
                a.sc,
                a.openroad,
                a.delta,
                a.tolerance.abs,
                a.tolerance.rel
            );
        }
    }
    t
}

/// `name length` pairs in um, space separated.
fn layer_text(v: &[(String, f64)]) -> String {
    v.iter()
        .map(|(n, l)| format!("{n} {l:.0}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The differing gated numbers of every row, one line each; empty when they all agree.
fn disagreements(r: &Results) -> Vec<String> {
    r.rows
        .iter()
        .flat_map(|row| {
            row.agreement
                .iter()
                .filter(|a| !a.agrees && a.tolerance.gated)
                .map(move |a| format!("{}: {}", row.name, a.metric))
                .chain(
                    row.congestion
                        .iter()
                        .filter(|c| !c.agrees)
                        .map(move |_| format!("{}: congestion_rank_correlation", row.name)),
                )
                .chain(
                    row.estimate_congestion
                        .iter()
                        .filter(|c| !c.agrees)
                        .map(move |_| format!("{}: estimate_rank_correlation", row.name)),
                )
        })
        .collect()
}

/// The files `OpenROAD` reads besides the DEF and the SDC: the `TECH_LEF` and `SC_LEF` of the
/// platform `config.mk` (the RVT cells on `asap7`, the threshold of the kit), the Liberty files
/// of the kit and the platform `setRC.tcl`.
struct OpenroadFiles {
    lefs: Vec<PathBuf>,
    libertys: Vec<PathBuf>,
    set_rc: PathBuf,
}

/// What the `OpenROAD` check needs: with a routing grid, the platform folder and its routing
/// layers too.
struct OpenroadEnv {
    bin: PathBuf,
    files: OpenroadFiles,
    version: String,
    route: Option<(PathBuf, PlatformLayers)>,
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
    let score = Score {
        hpwl_dbu,
        cells: def_cells(&written, lib, buffers)?,
        setup: parse_report(&summary)?,
        drc: parse_drc(&text)?,
        routing: route.map(|r| routing_of(&metrics, r.tile_um)).transpose()?,
        estimate: route.map(|_| estimated_of(&metrics)).transpose()?,
    };
    let mut score = score;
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

/// Scores one placement with `OpenROAD`, in `work`.
fn score_openroad(
    exe: &Path,
    env: &OpenroadEnv,
    work: &Path,
    def: &Path,
    sdc: &Path,
    kit: Kit,
    limits: (u64, u64),
) -> Result<(OpenroadScore, Option<Vec<OrGcell>>)> {
    let tcl = work.join("openroad.tcl");
    let route = env.route.as_ref().map(|(platform, layers)| OpenroadRoute {
        platform: platform.clone(),
        layers: layers.clone(),
        out: work.join(OPENROAD_MAP),
        wire: work.join(OPENROAD_WIRE),
        detour: work.join(OPENROAD_DETOUR),
    });
    std::fs::write(&tcl, openroad_script(&env.files, def, sdc, route.as_ref()))?;
    let argv = [
        env.bin.display().to_string(),
        "-no_init".to_owned(),
        "-no_splash".to_owned(),
        "-exit".to_owned(),
        tcl.display().to_string(),
    ];
    let (m, log) =
        crate::pulp::proc::measure(exe, work, work, "openroad", limits.0, limits.1, &argv)?;
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    if m.exit_code != Some(0) {
        bail!(
            "OpenROAD did not score {} ({m:?}); log {}:\n{}",
            def.display(),
            log.display(),
            crate::pulp::proc::tail(&log, 40)
        );
    }
    let mut s = parse_openroad(&text, kit.time_unit_ns()?)?;
    s.wall_s = m.wall_s;
    s.cpu_s = m.cpu_s;
    s.max_rss_mib = m.max_rss_kib / 1024;
    let map = match &route {
        Some(r) => {
            let text = std::fs::read_to_string(&r.out)
                .with_context(|| format!("OpenROAD wrote no {}", r.out.display()))?;
            let map = parse_openroad_map(&text).with_context(|| r.out.display().to_string())?;
            let mut routing = openroad_routing(&map);
            let log_text = std::fs::read_to_string(&log).unwrap_or_default();
            routing.route_ms = parse_grt_ms(&log_text);
            routing.layer_um = parse_grt_layers(&log_text);
            let wire = std::fs::read_to_string(&r.wire)
                .with_context(|| format!("OpenROAD wrote no {}", r.wire.display()))?;
            routing.wirelength_um =
                Some(parse_grt_wirelength(&wire).with_context(|| r.wire.display().to_string())?);
            s.routing = Some(routing);
            Some(map)
        }
        None => None,
    };
    Ok((s, map))
}

/// The UTC time of now, as the result files name it.
#[allow(
    clippy::disallowed_methods,
    reason = "the time stamp of the result file name, not a result"
)]
pub(crate) fn now_stamp() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    crate::pulp::results::utc_stamp(secs)
}

/// Scores every placement and writes the result file; returns its path.
///
/// # Errors
/// A bad option, a missing tool or input, a scoring run that fails, or, with
/// `--check-openroad`, a number beyond its tolerance (after the file is written).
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

    let openroad = if o.check_openroad {
        let bin = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
        let orfs = std::env::var_os("SC_ORFS")
            .map(PathBuf::from)
            .context("SC_ORFS is not set (run inside `nix develop .#ref`)")?;
        let (platform, lefs) = o.kit.platform_files()?;
        let dir = orfs.join("flow/platforms").join(platform);
        let set_rc = dir.join("setRC.tcl");
        let text = std::fs::read_to_string(&set_rc)
            .with_context(|| format!("cannot read {}", set_rc.display()))?;
        check_wire(&wire, &platform_wire_rc(&text, o.kit.cap_unit_pf()?)?)
            .with_context(|| set_rc.display().to_string())?;
        let version = crate::pulp::proc::tool_version(&bin, "-version")?;
        let route = match &route {
            Some(r) => {
                let mk = dir.join("config.mk");
                let text = std::fs::read_to_string(&mk)
                    .with_context(|| format!("cannot read {}", mk.display()))?;
                let layers = platform_layers(&text).with_context(|| mk.display().to_string())?;
                if layers.min != r.min_layer || layers.max != r.max_layer {
                    bail!(
                        "{}: the routing layers {} to {} are not {} to {} of the routing grid",
                        mk.display(),
                        layers.min,
                        layers.max,
                        r.min_layer,
                        r.max_layer
                    );
                }
                Some((dir.clone(), layers))
            }
            None => None,
        };
        Some(OpenroadEnv {
            bin,
            files: OpenroadFiles {
                lefs: lefs.iter().map(|l| dir.join(l)).collect(),
                libertys: Vec::new(),
                set_rc,
            },
            version,
            route,
        })
    } else {
        None
    };

    let sc = crate::ref_designs::sc_binary(root)?;
    let mut kit = crate::pulp::kit::prepare(root, o.kit, &sc)?;
    // The views of the macros join the kit: their libraries for `siliconcraft`, their LEF and Liberty
    // files for `OpenROAD`, their areas for the counts.
    let mut macro_lefs = Vec::new();
    if let Some(dir) = &o.macros {
        // Absolute: the scoring runs in its own folder.
        let dir = std::path::absolute(dir)
            .with_context(|| format!("cannot resolve {}", dir.display()))?;
        let (sclibs, lefs, libs) = macro_views(&dir)?;
        kit.sclibs.extend(sclibs);
        kit.libertys.extend(libs);
        macro_lefs = lefs;
    }
    let mut openroad = openroad;
    if let Some(env) = &mut openroad {
        env.files.libertys.clone_from(&kit.libertys);
        env.files.lefs.extend(macro_lefs.iter().cloned());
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
        let (or, or_map) = match &openroad {
            Some(env) => {
                let (s, map) = score_openroad(&exe, env, &work, def, &sdc, o.kit, limits)
                    .with_context(|| p.name.clone())?;
                (Some(s), map)
            }
            None => (None, None),
        };
        let agreement = or.as_ref().map(|x| compare(&score, x)).unwrap_or_default();
        let against = |file: &str, step: &str| -> Result<Option<CongestionAgreement>> {
            let Some(map) = &or_map else { return Ok(None) };
            let path = work.join(file);
            let text = std::fs::read_to_string(&path)
                .with_context(|| format!("{step} wrote no {}", path.display()))?;
            let ours = parse_our_map(&text).with_context(|| path.display().to_string())?;
            Ok(Some(
                compare_congestion(&ours, map).with_context(|| p.name.clone())?,
            ))
        };
        let congestion = against(CONGESTION_MAP, "place.congestion")?;
        let estimate_congestion = against(ESTIMATE_MAP, "route.estimate")?;
        let mut score = score;
        let estimate_lengths = match (&route, &mut score.estimate) {
            (Some(r), Some(e)) => {
                let path = work.join(ESTIMATE_NETS);
                let text = std::fs::read_to_string(&path)
                    .with_context(|| format!("route.estimate wrote no {}", path.display()))?;
                let (ours, layers) =
                    parse_our_nets(&text).with_context(|| path.display().to_string())?;
                e.layer_grid_um = layers;
                if or_map.is_some() {
                    let read = |f: &str| {
                        let path = work.join(f);
                        std::fs::read_to_string(&path)
                            .with_context(|| format!("OpenROAD wrote no {}", path.display()))
                    };
                    let or_nets =
                        parse_openroad_nets(&read(OPENROAD_WIRE)?, &read(OPENROAD_DETOUR)?)
                            .with_context(|| p.name.clone())?;
                    Some(
                        compare_lengths(&ours, &or_nets, r.tile_um)
                            .with_context(|| p.name.clone())?,
                    )
                } else {
                    None
                }
            }
            _ => None,
        };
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
            openroad: or,
            agreement,
            congestion,
            estimate_congestion,
            estimate_lengths,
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
        openroad: openroad.as_ref().map(|e| e.version.clone()),
        route_grid: route,
        tolerances: TOLERANCES
            .iter()
            .map(|(m, t)| ((*m).to_owned(), *t))
            .collect(),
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
    let differ = disagreements(&results);
    if !differ.is_empty() {
        bail!(
            "sc and OpenROAD differ beyond the tolerance: {}",
            differ.join(", ")
        );
    }
    Ok(out)
}

#[cfg(test)]
mod tests {

    use super::*;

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

    const CONFIG_TEXT: &str = r#"
[design]

[library.sky130_hd]
liberty = "hd.lib"
dont_use = []
tiehi = { cell = "conb", pin = "HI" }
tielo = { cell = "conb", pin = "LO" }
driving_cell = "buf"
load_ff = 1.0
wire_signal = { resistance_kohm_per_um = 1.0e-3, capacitance_ff_per_um = 0.17 }
wire_clock = { resistance_kohm_per_um = 2.0e-4, capacitance_ff_per_um = 0.21 }

[kit.asap7]
liberty = ["a.lib"]
tech_lef = "t.lef"
cell_lefs = []
dont_use = []
"#;

    /// The RC comes from the kit entry; a kit without it is an error, never a default.
    #[test]
    fn the_wire_rc_is_the_kit_data() {
        let w = kit_wire(CONFIG_TEXT, Kit::SKY130).unwrap();
        assert_eq!(w.signal.resistance_kohm_per_um, 1.0e-3);
        assert_eq!(w.signal.capacitance_ff_per_um, 0.17);
        assert_eq!(w.clock.resistance_kohm_per_um, 2.0e-4);
        assert_eq!(w.clock.capacitance_ff_per_um, 0.21);
        let e = kit_wire(CONFIG_TEXT, Kit::ASAP7).unwrap_err().to_string();
        assert!(e.contains("kit `asap7` has no `wire_signal`"), "{e}");
    }

    /// The flow takes a calibrated row where the kit has one and the platform row otherwise;
    /// the platform rows stay what the reference tools read.
    #[test]
    fn the_flow_wire_takes_the_calibrated_rows() {
        let text = CONFIG_TEXT.replace(
            "wire_clock =",
            "flow_wire_signal = { resistance_kohm_per_um = 1.0e-3, capacitance_ff_per_um = 0.25 }\nwire_clock =",
        );
        let platform = kit_wire(&text, Kit::SKY130).unwrap();
        let flow = flow_wire(&text, Kit::SKY130).unwrap();
        assert_eq!(platform.signal.capacitance_ff_per_um, 0.17);
        assert_eq!(flow.signal.capacitance_ff_per_um, 0.25);
        assert!(!flow.signal_c_by_table);
        // A row with no capacitance leaves it to the table: only the resistance is a knob.
        let text = CONFIG_TEXT.replace(
            "wire_clock =",
            "flow_wire_signal = { resistance_kohm_per_um = 1.0e-3 }\nwire_clock =",
        );
        let flow = flow_wire(&text, Kit::SKY130).unwrap();
        assert!(flow.signal_c_by_table);
        assert_eq!(flow.signal.resistance_kohm_per_um, 1.0e-3);
        let names: Vec<&str> = flow.knobs().iter().map(|k| k.0).collect();
        assert_eq!(
            names,
            [
                "wire.signal_r_kohm_per_um",
                "wire.clock_r_kohm_per_um",
                "wire.clock_c_ff_per_um"
            ]
        );
        assert_eq!(flow.clock, platform.clock);
        let none = flow_wire(CONFIG_TEXT, Kit::SKY130).unwrap();
        assert_eq!(none, kit_wire(CONFIG_TEXT, Kit::SKY130).unwrap());
    }

    /// The signal capacitance of the corpus flow is the table of the kit (no capacitance knob),
    /// its R and the clock row are the platform's.
    #[test]
    fn the_repository_flow_wire_is_the_calibrated_one() {
        let text = std::fs::read_to_string(crate::workspace_root().join(CONFIG)).unwrap();
        let platform = kit_wire(&text, Kit::SKY130).unwrap();
        let flow = flow_wire(&text, Kit::SKY130).unwrap();
        assert!(flow.signal_c_by_table);
        assert!(
            flow.knobs()
                .iter()
                .all(|k| k.0 != "wire.signal_c_ff_per_um")
        );
        assert_eq!(
            flow.signal.capacitance_ff_per_um,
            platform.signal.capacitance_ff_per_um
        );
        assert_eq!(
            flow.signal.resistance_kohm_per_um,
            platform.signal.resistance_kohm_per_um
        );
        assert_eq!(flow.clock, platform.clock);
        // ASAP7 the same: the resistance and the clock row of the platform, the capacitance
        // of signal wires from the table of the kit.
        let (platform, flow) = (
            kit_wire(&text, Kit::ASAP7).unwrap(),
            flow_wire(&text, Kit::ASAP7).unwrap(),
        );
        assert!(flow.signal_c_by_table && !platform.signal_c_by_table);
        assert_eq!(
            flow.knobs().iter().map(|k| k.0).collect::<Vec<_>>(),
            [
                "wire.signal_r_kohm_per_um",
                "wire.clock_r_kohm_per_um",
                "wire.clock_c_ff_per_um"
            ]
        );
        assert_eq!((flow.signal, flow.clock), (platform.signal, platform.clock));
    }

    /// The repository data is the RC of the pinned platform files: each row is checked against
    /// the setRC.tcl lines it copies (a mutation of a digit in `synth.toml` fails).
    #[test]
    fn the_repository_wire_rc_is_the_platform_rc() {
        let text = std::fs::read_to_string(crate::workspace_root().join(CONFIG)).unwrap();
        let sky = kit_wire(&text, Kit::SKY130).unwrap();
        let sky130_set_rc = "set_layer_rc -layer li1 -capacitance 1.499e-04 -resistance 7.176e-02\n\
            set_layer_rc -layer met1 -capacitance 1.72375E-04 -resistance 1.20565E-03\n\
            set_layer_rc -layer met2 -capacitance 1.36233E-04 -resistance 1.22132E-03\n\
            set_layer_rc -layer met3 -capacitance 2.14962E-04 -resistance 1.66281E-04\n\
            set_wire_rc -signal -layer met1\n\
            set_wire_rc -clock -layer met3\n";
        check_wire(&sky, &platform_wire_rc(sky130_set_rc, 1.0).unwrap()).unwrap();
        let asap7 = kit_wire(&text, Kit::ASAP7).unwrap();
        let asap7_set_rc = "set_wire_rc -signal -resistance 2.65684E-02 -capacitance 1.65790E-01\n\
            set_wire_rc -clock -resistance 2.14161E-02 -capacitance 1.45426E-01\n";
        check_wire(&asap7, &platform_wire_rc(asap7_set_rc, 0.001).unwrap()).unwrap();
    }

    /// Both forms of `set_wire_rc`, the layer form through `set_layer_rc`, and the capacitance
    /// unit; a layer named before its RC, a missing clock line and a different value are
    /// refused.
    #[test]
    fn the_platform_rc_is_read_from_both_forms() {
        let w = platform_wire_rc(
            "set_layer_rc -layer met1 -capacitance 1.5E-04 -resistance 1.25E-03\n\
             set_layer_rc -via mcon -resistance 9.2E-3\n\
             set_wire_rc -signal -layer met1\n\
             set_wire_rc -clock -resistance 2.0e-4 -capacitance 2.5e-4\n",
            1.0,
        )
        .unwrap();
        assert_eq!(w.signal.resistance_kohm_per_um, 1.25e-3);
        assert!((w.signal.capacitance_ff_per_um - 0.15).abs() < 1e-15);
        assert_eq!(w.clock.resistance_kohm_per_um, 2.0e-4);
        assert!((w.clock.capacitance_ff_per_um - 0.25).abs() < 1e-15);
        // ASAP7: the file is in fF.
        let a = platform_wire_rc(
            "set_wire_rc -signal -resistance 1 -capacitance 0.2\nset_wire_rc -clock -resistance 1 -capacitance 0.3\n",
            0.001,
        )
        .unwrap();
        assert!((a.signal.capacitance_ff_per_um - 0.2).abs() < 1e-15);
        let e = platform_wire_rc("set_wire_rc -signal -layer m1\n", 1.0)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("names layer `m1`, which has no set_layer_rc"),
            "{e}"
        );
        let e = platform_wire_rc("set_wire_rc -signal -resistance 1 -capacitance 1\n", 1.0)
            .unwrap_err()
            .to_string();
        assert!(e.contains("no set_wire_rc -clock"), "{e}");
        let mut other = w;
        other.clock.capacitance_ff_per_um *= 1.001;
        let e = check_wire(&w, &other).unwrap_err().to_string();
        assert!(e.contains("the clock wire RC"), "{e}");
        check_wire(&w, &w).unwrap();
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

    /// The script reads every file, sources the platform RC before the estimate, turns off the
    /// recovery and removal checks before any timing and prints the three lines.
    #[test]
    fn the_openroad_script_estimates_the_placement_parasitics_with_the_platform_rc() {
        let files = OpenroadFiles {
            lefs: vec!["/k/t.tlef".into(), "/k/a.lef".into(), "/k/b.lef".into()],
            libertys: vec!["/k/hd.lib".into()],
            set_rc: "/o/setRC.tcl".into(),
        };
        let t = openroad_script(&files, Path::new("/d/x.def"), Path::new("/d/x.sdc"), None);
        assert!(!t.contains("global_route"), "{t}");
        assert!(
            t.starts_with(
                "read_lef /k/t.tlef\nread_lef /k/a.lef\nread_lef /k/b.lef\n\
                 read_liberty /k/hd.lib\nread_def /d/x.def\nread_sdc /d/x.sdc\n\
                 source /o/setRC.tcl\nset sta_recovery_removal_checks_enabled 0\n\
                 estimate_parasitics -placement\nproc sc_report"
            ),
            "{t}"
        );
        assert!(t.contains("\nsc_report eval\n"), "{t}");
        assert!(
            t.contains("puts \"SETUP wns [sta::time_sta_ui [sta::worst_slack_cmd max]] tns [sta::time_sta_ui [sta::total_negative_slack_cmd max]] violators [sta::endpoint_violation_count max]\""),
            "{t}"
        );
        assert!(
            t.contains("puts \"DRC transition [sta::max_slew_violation_count] capacitance [sta::max_capacitance_violation_count] fanout [sta::max_fanout_violation_count]\""),
            "{t}"
        );
    }

    const OR_LOG: &str = "[INFO ODB-0128] Design: x\n\
        METRIC eval cells 15042 hpwl_dbu 191622669.5\n\
        SETUP wns -0.1250 tns -3.5 violators 12\n\
        DRC transition 7 capacitance 3 fanout 0\n";

    /// The lines are read and the times scaled to ns; a missing line is an error.
    #[test]
    fn the_openroad_log_is_parsed() {
        let s = parse_openroad(OR_LOG, 1.0).unwrap();
        assert_eq!(s.cells, 15042);
        assert_eq!(s.hpwl_dbu, 191_622_669.5);
        assert_eq!(s.setup.wns_ns, -0.125);
        assert_eq!(s.setup.tns_ns, -3.5);
        assert_eq!(s.setup.violating_endpoints, 12);
        assert_eq!(
            s.drc,
            Drc {
                transition: 7,
                capacitance: 3,
                fanout: 0
            }
        );
        let ps = parse_openroad(OR_LOG, 0.001).unwrap();
        assert!((ps.setup.wns_ns + 0.000_125).abs() < 1e-15);
        assert!((ps.setup.tns_ns + 0.0035).abs() < 1e-15);
        for drop in ["METRIC", "SETUP", "DRC"] {
            let log: String = OR_LOG
                .lines()
                .filter(|l| !l.starts_with(drop))
                .flat_map(|l| [l, "\n"])
                .collect();
            assert!(parse_openroad(&log, 1.0).is_err(), "{drop}");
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

    fn or_score() -> OpenroadScore {
        let s = score();
        OpenroadScore {
            hpwl_dbu: s.hpwl_dbu,
            cells: s.cells.cells,
            setup: s.setup,
            drc: s.drc,
            routing: None,
            wall_s: 1.0,
            cpu_s: 1.0,
            max_rss_mib: 100,
        }
    }

    /// Equal numbers agree; each number beyond its tolerance is named, one just inside it is
    /// not. A mutation that compares the wrong pair or widens a tolerance fails.
    #[test]
    fn each_number_is_compared_with_its_tolerance() {
        let all = compare(&score(), &or_score());
        assert_eq!(all.len(), TOLERANCES.len());
        assert!(all.iter().all(|a| a.agrees), "{all:?}");
        let off = |f: &dyn Fn(&mut OpenroadScore)| {
            let mut o = or_score();
            f(&mut o);
            compare(&score(), &o)
                .into_iter()
                .filter(|a| !a.agrees)
                .map(|a| a.metric)
                .collect::<Vec<_>>()
        };
        assert_eq!(off(&|o| o.hpwl_dbu += 1.0), ["hpwl_dbu"]);
        assert_eq!(off(&|o| o.hpwl_dbu += 0.5), Vec::<String>::new());
        assert_eq!(off(&|o| o.cells += 1), ["cells"]);
        // WNS: the absolute floor of 0.01 ns is above 3 % of 0.2 ns; 3 % of 1 ns is 0.03 ns.
        assert_eq!(off(&|o| o.setup.wns_ns = -0.209), Vec::<String>::new());
        assert_eq!(off(&|o| o.setup.wns_ns = -0.211), ["wns_ns"]);
        let wns = |s: f64, o: f64| {
            let mut a = score();
            a.setup.wns_ns = s;
            let b = OpenroadScore {
                setup: Setup {
                    wns_ns: o,
                    ..a.setup
                },
                ..or_score()
            };
            compare(&a, &b)[2].agrees
        };
        assert!(wns(-1.029, -1.0));
        assert!(!wns(-1.031, -1.0));
        // TNS: 2 % of 5 ns.
        assert_eq!(off(&|o| o.setup.tns_ns = -5.09), Vec::<String>::new());
        assert_eq!(off(&|o| o.setup.tns_ns = -5.11), ["tns_ns"]);
        // Violating endpoints: the floor of 2 is above 1 % of 40.
        assert_eq!(
            off(&|o| o.setup.violating_endpoints = 42),
            Vec::<String>::new()
        );
        assert_eq!(
            off(&|o| o.setup.violating_endpoints = 43),
            ["violating_endpoints"]
        );
        assert_eq!(off(&|o| o.drc.transition = 60), ["transition_violations"]);
        assert_eq!(off(&|o| o.drc.capacitance = 13), ["capacitance_violations"]);
        assert_eq!(off(&|o| o.drc.fanout = 3), ["fanout_violations"]);
        // Only the wirelength, the cells and the setup numbers decide.
        let gated: Vec<&str> = TOLERANCES
            .iter()
            .filter(|(_, t)| t.gated)
            .map(|(m, _)| *m)
            .collect();
        assert_eq!(
            gated,
            [
                "hpwl_dbu",
                "cells",
                "wns_ns",
                "tns_ns",
                "violating_endpoints"
            ]
        );
        let a = &compare(
            &score(),
            &OpenroadScore {
                hpwl_dbu: 990.5,
                ..or_score()
            },
        )[0];
        assert_eq!((a.sc, a.openroad, a.delta), (1000.5, 990.5, 10.0));
    }

    fn results(agreement: Vec<Agreement>) -> Results {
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
            openroad: Some("6556255".into()),
            route_grid: route_grid(Kit::SKY130),
            tolerances: TOLERANCES
                .iter()
                .map(|(m, t)| ((*m).to_owned(), *t))
                .collect(),
            rows: vec![Row {
                name: "ours".into(),
                def: "/d/placed.def".into(),
                def_sha256: "11".into(),
                score: score(),
                wall_s: 2.5,
                cpu_s: 3.0,
                max_rss_mib: 120,
                sampled_peak_mib: 130,
                openroad: Some(or_score()),
                agreement,
                congestion: None,
                estimate_congestion: None,
                estimate_lengths: None,
                route: None,
            }],
        }
    }

    /// The file reads back to the same rows, one per placement, with the score fields at the
    /// top level of the row.
    #[test]
    fn the_result_file_round_trips() {
        let r = results(compare(&score(), &or_score()));
        let text = serde_json::to_string_pretty(&r).unwrap();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(v["rows"][0]["hpwl_dbu"].as_f64(), Some(1000.5));
        assert_eq!(
            v["rows"][0]["setup"]["violating_endpoints"].as_u64(),
            Some(40)
        );
        assert_eq!(v["rows"][0]["openroad"]["cells"].as_u64(), Some(100));
        let back: Results = serde_json::from_str(&text).unwrap();
        assert_eq!(back, r);
    }

    /// A differing number is listed by placement and metric and printed with both values.
    #[test]
    fn a_difference_is_named_and_printed() {
        assert_eq!(
            disagreements(&results(compare(&score(), &or_score()))),
            Vec::<String>::new()
        );
        let o = OpenroadScore {
            cells: 99,
            ..or_score()
        };
        let r = results(compare(&score(), &o));
        assert_eq!(disagreements(&r), ["ours: cells"]);
        let t = table(&r);
        assert!(
            t.contains("  differs: cells sc 100 OpenROAD 99 (delta 1"),
            "{t}"
        );
        assert!(t.contains("  OpenROAD"), "{t}");
        // A design rule count is printed but does not fail.
        let o = OpenroadScore {
            drc: Drc {
                transition: 500,
                ..or_score().drc
            },
            ..or_score()
        };
        let r = results(compare(&score(), &o));
        assert_eq!(disagreements(&r), Vec::<String>::new());
        let t = table(&r);
        assert!(
            t.contains("  differs (not gated): transition_violations sc 50 OpenROAD 500"),
            "{t}"
        );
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

    /// The routing layers come from the platform `config.mk`; a missing one is an error.
    #[test]
    fn the_platform_routing_layers_are_read() {
        let mk = "export PLATFORM = sky130hd\nexport MIN_ROUTING_LAYER ?= met1\n\
                  export MIN_CLK_ROUTING_LAYER ?= met3\nexport MAX_ROUTING_LAYER = met5\n";
        assert_eq!(
            platform_layers(mk).unwrap(),
            PlatformLayers {
                min: "met1".into(),
                min_clock: "met3".into(),
                max: "met5".into(),
                adjustment: None,
            }
        );
        let adjusted = platform_layers(&format!("{mk}export ROUTING_LAYER_ADJUSTMENT ?= 0.25\n"));
        assert_eq!(adjusted.unwrap().adjustment.as_deref(), Some("0.25"));
        let e = platform_layers("export MIN_ROUTING_LAYER ?= met1\n")
            .unwrap_err()
            .to_string();
        assert!(e.contains("no `MIN_CLK_ROUTING_LAYER`"), "{e}");
    }

    /// The routing part makes tracks only when the DEF has none, sets the layers before the
    /// platform setup, routes, and writes the `GCell` map summed over the routing layers.
    #[test]
    fn the_openroad_script_routes_with_the_platform_setup() {
        let files = OpenroadFiles {
            lefs: vec!["/k/t.tlef".into()],
            libertys: vec!["/k/hd.lib".into()],
            set_rc: "/o/setRC.tcl".into(),
        };
        let r = OpenroadRoute {
            platform: "/o/sky130hd".into(),
            layers: PlatformLayers {
                min: "met1".into(),
                min_clock: "met3".into(),
                max: "met5".into(),
                adjustment: None,
            },
            out: "/w/or.tsv".into(),
            wire: "/w/wire.txt".into(),
            detour: "/w/detour.txt".into(),
        };
        let t = openroad_script(
            &files,
            Path::new("/d/x.def"),
            Path::new("/d/x.sdc"),
            Some(&r),
        );
        let at = |needle: &str| {
            t.find(needle)
                .unwrap_or_else(|| panic!("no `{needle}` in {t}"))
        };
        let order = [
            "DRC transition",
            "if {[llength [[ord::get_db_block] getTrackGrids]] == 0} { source {/o/sky130hd/make_tracks.tcl} }",
            "set ::env(MIN_ROUTING_LAYER) met1\n",
            "set ::env(MIN_CLK_ROUTING_LAYER) met3\n",
            "set ::env(MAX_ROUTING_LAYER) met5\n",
            "source {/o/sky130hd/fastroute.tcl}\n",
            "set sc_t0 [clock milliseconds]\n",
            "global_route -allow_congestion -verbose\n",
            "puts \"SC_GRT_MS [expr {[clock milliseconds] - $sc_t0}]\"\n",
            "report_wire_length -net * -global_route -file {/w/wire.txt}\n",
            "report_wire_length -global_route -summary\n",
            "report_net_detours -net * -file {/w/detour.txt}\n",
            "findLayer met1] getRoutingLevel",
            "findLayer met5] getRoutingLevel",
            "set sc_f [open {/w/or.tsv} w]",
            "getCapacity $l $i $j",
            "getUsage $l $i $j",
            "close $sc_f",
        ];
        let pos: Vec<usize> = order.iter().map(|n| at(n)).collect();
        assert!(pos.windows(2).all(|w| w[0] < w[1]), "{pos:?}\n{t}");
        assert!(
            t.contains("puts $sc_f \"x\\ty\\tcapacity\\tusage\\toverflow\""),
            "{t}"
        );
    }

    const OUR_MAP: &str = "# demand: DBU of wire times 2^16; capacity: DBU of free track over all layers times 2^8; layers: free tracks times 2^8; x, y: the lower-left corner in DBU\n\
        column\trow\tx\ty\tdemand\tcapacity\tmet1\n\
        0\t0\t0\t0\t655360\t5120\t1\n\
        1\t0\t10\t0\t65536\t2560\t1\n\
        2\t0\t20\t0\t131072\t2560\t1\n\
        3\t0\t30\t0\t0\t2560\t1\n\
        4\t0\t40\t0\t327680\t0\t1\n";

    const OR_MAP: &str = "x\ty\tcapacity\tusage\toverflow\n\
        0\t0\t10.0\t9.0\t1.5\n\
        20\t0\t10.0\t2.0\t0.0\n\
        40\t0\t0.0\t3.0\t3.0\n";

    /// The maps are read with their scales; our tiles are summed onto the `GCell`s that hold
    /// their corners; `GCell`s without capacity on either side are left out of the correlation.
    #[test]
    fn the_congestion_maps_are_compared_by_rank() {
        let ours = parse_our_map(OUR_MAP).unwrap();
        assert_eq!(ours.len(), 5);
        assert_eq!((ours[0].demand_dbu, ours[0].capacity_dbu), (10.0, 20.0));
        let or = parse_openroad_map(OR_MAP).unwrap();
        assert_eq!(or.len(), 3);
        let r = openroad_routing(&or);
        assert_eq!((r.gcells, r.overflow_gcells), (3, 2));
        assert!((r.overflow_tracks - 4.5).abs() < 1e-12);
        assert!((r.peak_utilisation - 0.9).abs() < 1e-12);
        // `GCell` 0: ours (10 + 1) / (20 + 10) against 0.9; `GCell` 20: (2 + 0) / (10 + 10)
        // against 0.2; `GCell` 40 has no capacity: two pairs in the same order.
        let c = compare_congestion(&ours, &or).unwrap();
        assert_eq!((c.gcells, c.compared), (3, 2));
        assert!((c.spearman - 1.0).abs() < 1e-12, "{c:?}");
        assert!(c.agrees);
        // No overflow of ours on the two GCells: no overflow correlation. One hotspot (5 % of
        // two, rounded up): `GCell` 0 on both sides.
        assert_eq!(c.overflow_spearman, None);
        assert_eq!((c.hotspots, c.hotspot_overlap), (1, 1.0));
        // The order reversed: rho -1, below the threshold.
        let flipped = OR_MAP.replace("10.0\t9.0", "10.0\t1.0");
        let c = compare_congestion(&ours, &parse_openroad_map(&flipped).unwrap()).unwrap();
        assert!((c.spearman + 1.0).abs() < 1e-12, "{c:?}");
        assert!(!c.agrees);
        assert_eq!(c.hotspot_overlap, 0.0);
        assert_eq!(c.threshold, CONGESTION_RHO_MIN);
        assert!(congestion_agrees(0.5) && !congestion_agrees(0.499_999));
        assert!(parse_openroad_map("x\ty\n").is_err());
        assert!(parse_openroad_map("x\ty\tcapacity\tusage\toverflow\n0\t0\t1\n").is_err());
        assert!(parse_our_map("# nothing\ncolumn\trow\n").is_err());
    }

    /// The edge map of `route.estimate` has the directions and the extent between the scales
    /// and the column line; its tiles read like those of `place.congestion`.
    #[test]
    fn the_edge_map_reads_past_its_extra_header_lines() {
        let edge = OUR_MAP.replacen('\n', "\n# directions\th\n# extent\t50 10\n", 1);
        assert_eq!(
            parse_our_map(&edge).unwrap(),
            parse_our_map(OUR_MAP).unwrap()
        );
        assert!(parse_our_map("# demand: DBU 2^0 capacity: DBU 2^0\n# directions\th\n").is_err());
    }

    /// The time of `global_route` comes from the last line that carries it, the wirelength
    /// from the sum of the per-net file.
    #[test]
    fn the_global_route_gives_time_and_wirelength() {
        assert_eq!(parse_grt_ms("SC_GRT_MS 3\nx\nSC_GRT_MS 812\n"), Some(812.0));
        assert_eq!(parse_grt_ms("nothing\n"), None);
        let csv = "tool net total_wl #pins \ngrt: a[0] 13.8 2\ngrt: b 0 2\ngrt: c 6.9 3\n";
        assert!((parse_grt_wirelength(csv).unwrap() - 20.7).abs() < 1e-9);
        assert!(parse_grt_wirelength("h\ngrt: a 1\n").is_err());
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

    /// The length per layer comes from the summary table in the log; the table ends at the
    /// first line that is not a row.
    #[test]
    fn the_layer_lengths_come_from_the_summary_table() {
        let log = "x\n[INFO GRT-0278] Global route wire length by layer:\n\
            Layer    Wire length  Percentage\n\
            --------------------------------\n\
            met1    174466.50um    44%\n\
            met2      100.00um     0%\n\
            --------------------------------\n\
            [INFO GRT-0237] Net a global route wire length: 6.90um\n\
            met9 1.00um 5%\n";
        assert_eq!(
            parse_grt_layers(log),
            vec![("met1".to_owned(), 174_466.5), ("met2".to_owned(), 100.0)]
        );
        assert_eq!(parse_grt_layers("nothing\n"), Vec::new());
    }

    /// The per-net files of both sides are matched by the name without escapes: a net only
    /// one side routes is counted, a net without a detour line and with a length has no
    /// length between `GCell` centres, and the `OpenROAD` runs are the reported length less
    /// that, over the `GCell` side.
    #[test]
    fn net_lengths_are_matched_by_name_and_compared() {
        let wire = "tool net total_wl #pins \n\
            grt: a\\[0\\] 27.6 2\ngrt: b 0 2\ngrt: c 20.7 3\ngrt: d 6.9 2\n";
        let detour = "grt_detour: a\\[0\\] 13.8 13.8 0 1\ngrt_detour: c 6.9 6.9 0 1\n";
        let or = parse_openroad_nets(wire, detour).unwrap();
        assert_eq!(
            or["a[0]"],
            OrNet {
                reported_um: 27.6,
                grid_um: Some(13.8)
            }
        );
        assert_eq!((or["b"].grid_um, or["d"].grid_um), (Some(0.0), None));
        let ours = "# lengths in DBU at 1000 per um; grid cell side 6900 DBU\n\
            net\tpins\tedges\tlength\tgrid_length\truns\tvias\tmet1\tmet2\n\
            a[0]\t2\t1\t14000\t13800\t2\t3\t6900\t6900\n\
            c\t3\t2\t8000\t6900\t1\t2\t6900\t0\n\
            e\t2\t1\t7000\t6900\t1\t1\t6900\t0\n";
        let (nets, layers) = parse_our_nets(ours).unwrap();
        assert_eq!(
            layers,
            vec![("met1".to_owned(), 20.7), ("met2".to_owned(), 6.9)]
        );
        assert_eq!(
            nets["a[0]"],
            OurNet {
                grid_um: 13.8,
                run_um: 27.6,
                runs: 2
            }
        );
        let l = compare_lengths(&nets, &or, 6.9).unwrap();
        assert_eq!(
            (l.nets, l.ours_only, l.openroad_only, l.grid_nets),
            (2, 1, 1, 2)
        );
        assert_eq!((l.ours_runs, l.openroad_runs), (3, 4));
        let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
        assert!(
            near(l.ours_grid_um, 20.7) && near(l.openroad_grid_um, 20.7),
            "{l:?}"
        );
        assert!(
            near(l.ours_run_um, 41.4) && near(l.openroad_um, 48.3),
            "{l:?}"
        );
        assert!(
            near(l.grid_spearman, 1.0) && near(l.run_spearman, 1.0),
            "{l:?}"
        );
        // A short line, a bad number and a file without its header are errors.
        assert!(parse_openroad_nets("h\ngrt: a 1\n", "").is_err());
        assert!(parse_openroad_nets("h\n", "grt_detour: a 1 x 0 1\n").is_err());
        assert!(parse_our_nets("net\tpins\n").is_err());
        let short = ours.replace("\t6900\t0\ne", "\ne");
        assert!(parse_our_nets(&short).is_err());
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

    /// A rank correlation below the threshold fails the command and is printed.
    #[test]
    fn a_low_congestion_correlation_is_a_difference() {
        let mut r = results(compare(&score(), &or_score()));
        r.rows[0].congestion = Some(CongestionAgreement {
            gcells: 10,
            compared: 9,
            spearman: 0.5,
            threshold: CONGESTION_RHO_MIN,
            agrees: false,
            overflow_spearman: None,
            hotspots: 1,
            hotspot_overlap: 0.0,
        });
        assert_eq!(disagreements(&r), ["ours: congestion_rank_correlation"]);
        let t = table(&r);
        assert!(
            t.contains("differs: congestion rank correlation 0.500 over 9 of 10"),
            "{t}"
        );
        r.rows[0].congestion.as_mut().unwrap().agrees = true;
        assert_eq!(disagreements(&r), Vec::<String>::new());
    }

    #[test]
    fn a_kit_without_wire_rows_leaves_the_unit_rc_to_the_timer() {
        let k = timer_knobs(None);
        let m = k.as_object().unwrap();
        assert_eq!(m["timing.wire"], "steiner");
        assert!(
            m.keys()
                .all(|n| !n.starts_with("wire.") && n != DETOUR_KNOB)
        );
        assert!(step_knobs_of(None).unwrap().starts_with("knobs = {"));
    }
}
