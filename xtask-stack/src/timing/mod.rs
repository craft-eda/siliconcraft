//! `cargo xtask bench timing-correlate [--design NAME]`: the timing correlation of the pinned
//! designs with `OpenSTA` and `OpenROAD` (the M1a gate of the timer).
//!
//! For each design of [`DESIGNS`] (the netlist of the synthesis stage of ORFS), the
//! release `siliconcraft` runs `bench/flows/timing-correlate.toml` in `out/timing/<name>/`: it times the
//! netlist before placement, places it, writes the Verilog, the DEF and the SPEF of its wire
//! model, and times it after placement in the `correlate` delay mode. Then:
//!
//! 1. Before placement: `OpenSTA` with our Verilog and the SDC, no parasitics, against `siliconcraft` in
//!    `correlate` mode with no wires. Every correlation endpoint must agree
//!    within the stored limit.
//! 2. SPEF: `OpenSTA` with our Verilog, our SPEF and the SDC, against `siliconcraft` after placement.
//!    Spearman's rho of the endpoint slacks must be at least 0.9 in `correlate` mode (the timing
//!    engine design, section 11); the median absolute error is reported. The stage delays of
//!    the worst paths are compared by the wire length of their net (`stages`).
//! 3. Independent extraction: `OpenROAD` reads the placed DEF, the LEF, the Liberty file and
//!    the SDC, estimates its own trees and RC from the same unit RC (`set_wire_rc`,
//!    `estimate_parasitics -placement`) and times them. Its endpoint slacks are compared like
//!    the SPEF run (rho at least 0.9 too), and per net its SPEF against ours: the total wire
//!    capacitance and the largest Elmore delay to a sink (median and 99th percentile of the
//!    relative error, the 20 worst nets by absolute and by relative difference).
//!
//! In every comparison the endpoints must match: each correlation endpoint of `siliconcraft` needs a
//! slack in the reference, `siliconcraft` must have the stored number of them, and an endpoint only the
//! reference times must be listed in the limits with the kind `siliconcraft` gives it (`reference_only`),
//! so a change that makes `siliconcraft` stop timing an endpoint fails.
//!
//! The limits are in `bench/reference/timing.toml`: the rank correlations of `correlate` mode
//! are the gate's 0.9 and the error limits are `proposed` values
//! next to a measured run; a result beyond a limit fails. `--set NAME=VALUE` passes a knob to
//! every step of `siliconcraft` for a measurement; the limits are then not checked. Every tool runs as a
//! separate process. Not part of CI.

pub mod bench;
#[cfg(test)]
mod cell_models;
pub mod correlate;
pub mod design;
pub mod extract;
mod extracted;
pub(crate) use extracted::route_items;
mod power;
mod power_regs;
mod power_saif;
mod power_sim;
mod power_sim_report;
mod rtl_counts;
mod rtl_error;
mod rtl_exact;
mod rtl_sta;
mod rtl_step;
mod rtl_trace;
#[cfg(test)]
pub(crate) use rtl_trace::PROGRAMS as RTL_PROGRAMS;
pub(crate) use rtl_trace::{REPLAY_CLOCK, REPLAY_SCOPE, Trace as RtlTrace, traces as rtl_traces};
mod predict;
pub(crate) mod stage_bench;
pub(crate) mod stage_clock;
pub mod stages;
pub(crate) use predict::{
    Mode as PredictMode, SUITE as PREDICT_SUITE, run as predict_run, validate as predict_validate,
};
mod bound;
mod placed;
pub(crate) use placed::run as placed_run;
pub(crate) use placed::run_regions as placed_regions;
mod predict_match;
mod role_error;
pub mod stats;
pub mod steiner;
mod terms;
pub mod trace;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use self::correlate::{Script, ToolOut, parse_tool, sc_endpoints, script};
use self::extract::{Net, max_elmore, nets_of, read_spef};
use self::stats::{Matched, match_by_name, median, quantile, spearman};

/// The designs of the correlation gate: corpus variants on sky130, each with the netlist of the
/// synthesis stage of ORFS (`pnr::synth_run`). `serial_link.default` has five clocks.
const DESIGNS: [&str; 2] = ["ibex.minimal", "serial_link.default"];

/// One design of the gate: its name, top, constraint file and netlist.
struct GateDesign {
    name: String,
    top: String,
    sdc: PathBuf,
    netlist: PathBuf,
}

impl GateDesign {
    /// Runs or restores the synthesis stage of ORFS for the corpus variant `name`.
    fn of(root: &Path, name: &str) -> Result<Self> {
        let r = crate::pulp::pnr::synth_run(root, crate::pulp::kit::Kit::SKY130, name)?;
        Ok(Self {
            name: name.to_owned(),
            top: r.top,
            sdc: r.sdc,
            netlist: r.netlist,
        })
    }
}

/// `bench timing-correlate --rtl-trace`: the RTL simulation of `ibex.minimal` and the mapping of
/// its trace (see `rtl_trace`). It is a run of its own: no other mode, no knobs and no corners.
///
/// # Errors
/// Another mode, a knob or a corner is given, or the run fails.
pub fn run_rtl_trace(
    root: &Path,
    names: &[String],
    set: &[String],
    corner_names: &[String],
    other_mode: bool,
) -> Result<()> {
    if other_mode {
        bail!("--rtl-trace is a run of its own: drop --power, --simulate and --parasitics");
    }
    if !set.is_empty() {
        bail!("--rtl-trace has no knobs: drop --set");
    }
    if !corner_names.is_empty() {
        bail!("--rtl-trace has no corners: drop --corner");
    }
    let design = if names.is_empty() {
        vec!["ibex.minimal".to_owned()]
    } else {
        names.to_vec()
    };
    let t = make_tools(root, set, corner_names)?;
    rtl_trace::run(&t, &design)
}

/// The flow `siliconcraft` runs.
const FLOW: &str = "bench/flows/timing-correlate.toml";

/// The stored limits.
const LIMITS: &str = "bench/reference/timing.toml";

/// The rank correlation the timing engine design requires (section 11).
const RHO_MIN: f64 = 0.9;

/// How many nets the extraction report lists.
const WORST_NETS: usize = 20;

/// The limits of one design: the endpoints, then values that must not be exceeded. The rank
/// correlations are not stored: they are [`RHO_MIN`]. An entry with `to_measure = true` holds
/// no numbers (they read as 0) and the gate refuses it; an entry without it holds them all.
#[derive(Debug, Deserialize)]
#[serde(try_from = "RawLimits")]
pub struct Limits {
    pub name: String,
    /// The numbers below are not measured for this design: the gate refuses to pass.
    pub to_measure: bool,
    /// The number of correlation endpoints of `siliconcraft`.
    pub endpoints: usize,
    /// The endpoints that the references time and `siliconcraft` does not correlate, with the kind `siliconcraft`
    /// gives them.
    pub reference_only: Vec<RefOnly>,
    /// The endpoints both timers time and read differently before placement, a known
    /// divergence of the timer with its kind. They are left out of `pre_max_abs_ps` and must be
    /// the endpoints beyond 1 ps in a plain run, exactly.
    pub known_divergence: Vec<Divergence>,
    pub pre_max_abs_ps: f64,
    pub spef_median_abs_ps: f64,
    pub openroad_median_abs_ps: f64,
    pub net_c_median_rel: f64,
    pub net_c_p99_rel: f64,
    pub elmore_median_rel: f64,
    pub elmore_p99_rel: f64,
    /// The limits of a run with corners (`--corner`), by corner name. The corner names of a run
    /// must all be listed.
    pub corners: BTreeMap<String, CornerLimits>,
}

/// The entry as written: the numbers are optional so that `to_measure` can leave them out.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawLimits {
    name: String,
    #[serde(default)]
    to_measure: bool,
    endpoints: Option<usize>,
    #[serde(default)]
    reference_only: Vec<RefOnly>,
    #[serde(default)]
    known_divergence: Vec<Divergence>,
    pre_max_abs_ps: Option<f64>,
    spef_median_abs_ps: Option<f64>,
    openroad_median_abs_ps: Option<f64>,
    net_c_median_rel: Option<f64>,
    net_c_p99_rel: Option<f64>,
    elmore_median_rel: Option<f64>,
    elmore_p99_rel: Option<f64>,
    #[serde(default)]
    corners: BTreeMap<String, CornerLimits>,
}

impl TryFrom<RawLimits> for Limits {
    type Error = String;

    fn try_from(r: RawLimits) -> Result<Self, String> {
        let numbers = [
            ("endpoints", r.endpoints.map(|_| 0.0)),
            ("pre_max_abs_ps", r.pre_max_abs_ps),
            ("spef_median_abs_ps", r.spef_median_abs_ps),
            ("openroad_median_abs_ps", r.openroad_median_abs_ps),
            ("net_c_median_rel", r.net_c_median_rel),
            ("net_c_p99_rel", r.net_c_p99_rel),
            ("elmore_median_rel", r.elmore_median_rel),
            ("elmore_p99_rel", r.elmore_p99_rel),
        ];
        let name = &r.name;
        if r.to_measure {
            if let Some((key, _)) = numbers.iter().find(|(_, v)| v.is_some()) {
                return Err(format!(
                    "{name}: `{key}` is set with `to_measure`; a design to measure holds no numbers"
                ));
            }
        } else if let Some((key, _)) = numbers.iter().find(|(_, v)| v.is_none()) {
            return Err(format!(
                "{name}: missing `{key}` (only `to_measure` leaves out the numbers)"
            ));
        }
        if let Some(d) = r
            .known_divergence
            .iter()
            .find(|d| !DIVERGENCE_KINDS.contains(&d.kind.as_str()))
        {
            return Err(format!(
                "{name}: known divergence of `{}` has the kind `{}`, one of {}",
                d.endpoint,
                d.kind,
                DIVERGENCE_KINDS.join(", ")
            ));
        }
        Ok(Self {
            name: r.name,
            to_measure: r.to_measure,
            endpoints: r.endpoints.unwrap_or(0),
            reference_only: r.reference_only,
            known_divergence: r.known_divergence,
            pre_max_abs_ps: r.pre_max_abs_ps.unwrap_or(0.0),
            spef_median_abs_ps: r.spef_median_abs_ps.unwrap_or(0.0),
            openroad_median_abs_ps: r.openroad_median_abs_ps.unwrap_or(0.0),
            net_c_median_rel: r.net_c_median_rel.unwrap_or(0.0),
            net_c_p99_rel: r.net_c_p99_rel.unwrap_or(0.0),
            elmore_median_rel: r.elmore_median_rel.unwrap_or(0.0),
            elmore_p99_rel: r.elmore_p99_rel.unwrap_or(0.0),
            corners: r.corners,
        })
    }
}

/// An endpoint on which the timer and `OpenSTA` differ by more than 1 ps before placement, by a
/// known cause.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct Divergence {
    pub endpoint: String,
    /// One of [`DIVERGENCE_KINDS`].
    pub kind: String,
    /// The check that differs: `setup` (also in a plain run) or `hold` (runs with corners).
    #[serde(default = "setup_side")]
    pub side: String,
}

fn setup_side() -> String {
    "setup".to_owned()
}

/// The endpoints of the known divergences of a design, by check.
#[derive(Debug, Default, Clone)]
struct Known {
    setup: BTreeSet<String>,
    hold: BTreeSet<String>,
}

impl Known {
    /// The known divergences of design `name` in the limits file.
    fn in_file(f: &LimitsFile, name: &str) -> Self {
        Self::of(
            f.design
                .iter()
                .find(|l| l.name == name)
                .map_or(&[][..], |l| &l.known_divergence),
        )
    }

    fn of(l: &[Divergence]) -> Self {
        let mut k = Self::default();
        for d in l {
            if d.side == "hold" {
                k.hold.insert(d.endpoint.clone());
            } else {
                k.setup.insert(d.endpoint.clone());
            }
        }
        k
    }
}

/// The kind of a reference-only endpoint that `siliconcraft` does not check at all.
const NO_CHECK: &str = "no_check";

/// The kinds of a known divergence: a construct on which the timer reads the constraints
/// differently from `OpenSTA`, and the endpoints it changes.
/// `generated_clock_launch`: a generated clock on a register output also carries the data that
/// the register launches with its master clock, so a path through it is timed from the master
/// edge as well as from the generated clock (`cons/clocks.rs`, `keep_clock_paths`).
const DIVERGENCE_KINDS: [&str; 1] = ["generated_clock_launch"];

/// The refusal of a design whose limits are not measured, `None` when they are.
fn not_measured(l: &Limits) -> Option<String> {
    l.to_measure
        .then(|| format!("limits not measured for {}: see {LIMITS}", l.name))
}

/// The limits of one corner of a run with corners: the largest endpoint difference in ps of
/// the pre-placement setup and hold slacks between `siliconcraft` and `OpenSTA`, both read at that corner.
/// They are the 1 ps of `pre_max_abs_ps`. A run checks each corner against its own limits.
#[derive(Debug, Deserialize, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct CornerLimits {
    pub setup_max_abs_ps: f64,
    pub hold_max_abs_ps: f64,
}

/// An endpoint that a reference times and `siliconcraft` leaves out of the correlation.
#[derive(Debug, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct RefOnly {
    pub endpoint: String,
    /// The capture kind `siliconcraft` gives it (`clock_gate`, `latch`), or `no_check` when it
    /// makes no check there (the clock gating check of a plain gate).
    pub kind: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LimitsFile {
    design: Vec<Limits>,
    /// The entries of `--parasitics extracted`, read by `extracted.rs`.
    #[serde(default)]
    #[allow(
        dead_code,
        reason = "named so the file has no unknown field; read elsewhere"
    )]
    extracted: Vec<toml::Value>,
    /// The entries of `--power`, read by `power.rs`.
    #[serde(default)]
    #[allow(
        dead_code,
        reason = "named so the file has no unknown field; read elsewhere"
    )]
    power: Vec<toml::Value>,
    /// The limits of `--stages`, read by `stage_bench.rs`.
    #[serde(default)]
    #[allow(
        dead_code,
        reason = "named so the file has no unknown field; read elsewhere"
    )]
    stages: Option<toml::Value>,
    /// The entries of `--rtl-trace`, read by `rtl_error.rs`.
    #[serde(default)]
    #[allow(
        dead_code,
        reason = "named so the file has no unknown field; read elsewhere"
    )]
    replay: Vec<toml::Value>,
}

/// The tools of a run.
struct Tools {
    root: PathBuf,
    /// Knobs for every step of `siliconcraft`, as `NAME=VALUE`.
    set: Vec<String>,
    sc: PathBuf,
    sclib: PathBuf,
    /// The corners of the run (`--corner`); none: the `tt` library alone.
    corners: Vec<CornerLib>,
    sta: PathBuf,
    openroad: PathBuf,
    hd: PathBuf,
}

/// A corner of a run: its name, its Liberty file and the library `siliconcraft` reads for it.
#[derive(Debug, Clone)]
struct CornerLib {
    name: String,
    liberty: PathBuf,
    sclib: PathBuf,
}

/// The Liberty file of each corner `names` asks for, from the `corners` of the library entry of
/// `bench/reference/synth.toml`, in the order asked.
///
/// # Errors
/// A name the library does not have (the message names it and lists the known ones) or a name
/// given twice.
fn corner_files(
    lib: &crate::pulp::kit_table::Library,
    names: &[String],
) -> Result<Vec<(String, String)>> {
    let mut out: Vec<(String, String)> = Vec::new();
    for n in names {
        let Some(file) = lib.corners.get(n) else {
            bail!(
                "corner `{n}` is not a corner of the library (known: {})",
                lib.corners.keys().cloned().collect::<Vec<_>>().join(", ")
            );
        };
        if out.iter().any(|(m, _)| m == n) {
            bail!("corner `{n}` is given twice");
        }
        out.push((n.clone(), file.clone()));
    }
    Ok(out)
}

/// The flow of a run with corners, from the text of the flow of one corner: `lib.load` also
/// loads each corner (`in/<name>.sclib`), and `timing.scenarios` right after the constraints
/// declares one scenario per corner (mode `default`, setup and hold), so `siliconcraft` and `OpenSTA`
/// time the same corners. Only the steps before placement stay: the Steiner wire model does not
/// work with a scenario in a corner other than the first (`TIM0805`). The step `pre` becomes one
/// step `pre_<corner>` per corner, which reports the scenario of that corner.
///
/// Returns the flow and the paths of the steps it leaves out.
///
/// # Errors
/// A flow without the steps `load`, `constraints` and `pre`.
fn corner_flow(text: &str, corners: &[CornerLib]) -> Result<(String, Vec<String>)> {
    use toml::Value;
    let mut doc: toml::Table = toml::from_str(text).context("bad flow")?;
    let steps = doc
        .get_mut("step")
        .and_then(Value::as_array_mut)
        .context("the flow has no steps")?;
    let at = |steps: &[Value], path: &str| {
        steps
            .iter()
            .position(|s| s.get("path").and_then(Value::as_str) == Some(path))
            .with_context(|| format!("the flow has no step `{path}`"))
    };
    let load = at(steps, "load")?;
    let list: Vec<Value> = corners
        .iter()
        .map(|c| {
            let mut t = toml::Table::new();
            t.insert("name".into(), Value::String(c.name.clone()));
            t.insert(
                "sclib".into(),
                Value::Array(vec![Value::String(format!("in/{}.sclib", c.name))]),
            );
            Value::Table(t)
        })
        .collect();
    steps[load]
        .get_mut("params")
        .and_then(Value::as_table_mut)
        .context("the step `load` has no params")?
        .insert("corners".into(), Value::Array(list));
    let scenarios: Vec<Value> = corners
        .iter()
        .map(|c| {
            let mut t = toml::Table::new();
            t.insert("name".into(), Value::String(c.name.clone()));
            t.insert("corner".into(), Value::String(c.name.clone()));
            t.insert("mode".into(), Value::String("default".into()));
            t.insert(
                "checks".into(),
                Value::Array(vec![
                    Value::String("setup".into()),
                    Value::String("hold".into()),
                ]),
            );
            Value::Table(t)
        })
        .collect();
    let mut params = toml::Table::new();
    params.insert("scenarios".into(), Value::Array(scenarios));
    let mut step = toml::Table::new();
    step.insert("path".into(), Value::String("scenarios".into()));
    step.insert("command".into(), Value::String("timing.scenarios".into()));
    step.insert("params".into(), Value::Table(params));
    let after = at(steps, "constraints")? + 1;
    steps.insert(after, Value::Table(step));
    // One report per corner instead of `pre`, for the scenario of that corner.
    let pre = at(steps, "pre")?;
    let template = steps.remove(pre);
    for (k, c) in corners.iter().enumerate() {
        let mut step = template.clone();
        let t = step.as_table_mut().context("the step `pre` is no table")?;
        t.insert("path".into(), Value::String(format!("pre_{}", c.name)));
        let params = t
            .get_mut("params")
            .and_then(Value::as_table_mut)
            .context("the step `pre` has no params")?;
        params.insert(
            "out_dir".into(),
            Value::String(format!("out/pre_{}", c.name)),
        );
        params.insert("scenario".into(), Value::String(c.name.clone()));
        steps.insert(pre + k, step);
    }
    // The steps before placement only.
    let keep = |p: &str| {
        ["load", "netlist", "constraints", "scenarios", "verilog"].contains(&p)
            || corners.iter().any(|c| p == format!("pre_{}", c.name))
    };
    let mut skipped = Vec::new();
    steps.retain(|s| {
        let p = s.get("path").and_then(Value::as_str).unwrap_or_default();
        if !keep(p) {
            skipped.push(p.to_owned());
        }
        keep(p)
    });
    Ok((
        toml::to_string(&doc).context("cannot write the flow")?,
        skipped,
    ))
}

/// The knobs of `set` (`NAME=VALUE`) that only a skipped step uses: the name space of the knob
/// (`place`, `floorplan`) is that of a skipped command and of no kept command.
///
/// # Errors
/// A flow that is not TOML.
fn knobs_of_skipped_steps(text: &str, skipped: &[String], set: &[String]) -> Result<Vec<String>> {
    let doc: toml::Table = toml::from_str(text).context("bad flow")?;
    let space = |s: &toml::Value| {
        s.get("command")
            .and_then(toml::Value::as_str)
            .and_then(|c| c.split('.').next())
            .map(str::to_owned)
    };
    let (mut gone, mut kept) = (BTreeSet::new(), BTreeSet::new());
    for s in doc
        .get("step")
        .and_then(toml::Value::as_array)
        .map_or(&[][..], Vec::as_slice)
    {
        let path = s
            .get("path")
            .and_then(toml::Value::as_str)
            .unwrap_or_default();
        let Some(sp) = space(s) else { continue };
        if skipped.iter().any(|k| k == path) {
            gone.insert(sp);
        } else {
            kept.insert(sp);
        }
    }
    Ok(set
        .iter()
        .filter_map(|k| {
            let name = k.split('=').next().unwrap_or(k);
            let sp = name.split('.').next().unwrap_or(name);
            (gone.contains(sp) && !kept.contains(sp)).then(|| name.to_owned())
        })
        .collect())
}

/// The differences of one side (setup or hold) of one corner between `siliconcraft` and `OpenSTA`, in ps.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Side {
    pub max_abs_ps: f64,
    pub median_abs_ps: f64,
    /// The endpoints both tools time.
    pub endpoints: usize,
    pub only_sc: usize,
    pub only_sta: usize,
}

/// The pre-placement comparison of one corner, read at that corner on both sides.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct CornerResult {
    pub name: String,
    pub setup: Side,
    pub hold: Side,
}

/// The numbers of one design.
#[derive(Debug, Default)]
pub struct Results {
    pub endpoints: usize,
    /// The endpoints `siliconcraft` times and does not correlate, with their kind.
    pub other: BTreeMap<String, String>,
    /// Per reference run, the endpoints only it times.
    pub reference_only: Vec<(String, Vec<String>)>,
    pub pre_max_abs_ps: f64,
    pub pre_median_abs_ps: f64,
    /// The listed known divergences that are beyond 1 ps before placement, with the delta in
    /// ps (a plain run).
    pub known_beyond: Vec<(String, f64)>,
    /// With corners: the pre-placement comparison of each corner, in the order of `--corner`.
    pub corners: Vec<CornerResult>,
    pub spef_rho: f64,
    pub spef_median_abs_ps: f64,
    pub openroad_rho: f64,
    pub openroad_median_abs_ps: f64,
    pub net_c_median_rel: f64,
    pub net_c_p99_rel: f64,
    pub elmore_median_rel: f64,
    pub elmore_p99_rel: f64,
}

/// The endpoint checks of `r` against `l`, as failure lines: the count of correlation
/// endpoints, and in each reference run the endpoints only the reference times, which must be
/// exactly the listed ones, each with the kind `siliconcraft` gives it.
pub fn check_endpoints(r: &Results, l: &Limits) -> Vec<String> {
    let mut bad = Vec::new();
    if r.endpoints != l.endpoints {
        bad.push(format!(
            "sc has {} correlation endpoints, {} expected",
            r.endpoints, l.endpoints
        ));
    }
    if r.corners.is_empty() {
        let seen: BTreeSet<&str> = r.known_beyond.iter().map(|(n, _)| n.as_str()).collect();
        let want: BTreeSet<&str> = l
            .known_divergence
            .iter()
            .filter(|d| d.side != "hold")
            .map(|d| d.endpoint.as_str())
            .collect();
        for n in want.difference(&seen) {
            bad.push(format!(
                "`{n}` is listed as a known divergence and agrees with OpenSTA within 1 ps now"
            ));
        }
    }
    let listed: BTreeMap<&str, &str> = l
        .reference_only
        .iter()
        .map(|e| (e.endpoint.as_str(), e.kind.as_str()))
        .collect();
    for (run, only) in &r.reference_only {
        for n in only {
            match (listed.get(n.as_str()), r.other.get(n)) {
                (Some(want), Some(kind)) if want == kind => {}
                // `siliconcraft` makes no check there at all (the clock gating check of a plain
                // gate, `TIM0514`).
                (Some(&NO_CHECK), None) => {}
                (Some(want), got) => bad.push(format!(
                    "{run} times `{n}`, listed as {want}, and sc gives it {}",
                    got.map_or("no path", String::as_str)
                )),
                (None, _) => bad.push(format!("{run} times `{n}` and sc does not")),
            }
        }
        for n in listed.keys() {
            if !only.iter().any(|o| o == n) {
                bad.push(format!(
                    "`{n}` is listed as reference only, and {run} does not time it apart"
                ));
            }
        }
    }
    bad
}

/// The checks of a run with corners: the endpoints, and for each corner the largest difference
/// of its setup slack and of its hold slack before placement against the limits of that corner.
/// The later comparisons are measured only.
pub fn check_corners(r: &Results, l: &Limits) -> Vec<String> {
    let mut bad = check_endpoints(r, l);
    if r.corners.is_empty() {
        bad.push("no corner was compared".to_owned());
    }
    for c in &r.corners {
        let Some(cl) = l.corners.get(&c.name) else {
            bad.push(format!("no limits for corner `{}`", c.name));
            continue;
        };
        for (what, side, limit) in [
            ("setup", &c.setup, cl.setup_max_abs_ps),
            ("hold", &c.hold, cl.hold_max_abs_ps),
        ] {
            if side.max_abs_ps.is_nan() || side.max_abs_ps > limit {
                bad.push(format!(
                    "{what} slack at corner `{}` before placement differs by {:.4} ps, above \
                     {limit}",
                    c.name, side.max_abs_ps
                ));
            }
        }
    }
    bad
}

/// The checks of `r` against `l`, as failure lines.
pub fn check(r: &Results, l: &Limits) -> Vec<String> {
    let mut bad = check_endpoints(r, l);
    let mut at_least = |what: &str, v: f64, min: f64| {
        if v.is_nan() || v < min {
            bad.push(format!("{what} is {v:.4}, below {min}"));
        }
    };
    at_least("rho (SPEF, correlate)", r.spef_rho, RHO_MIN);
    at_least("rho (OpenROAD)", r.openroad_rho, RHO_MIN);
    let mut at_most = |what: &str, v: f64, max: f64| {
        if v.is_nan() || v > max {
            bad.push(format!("{what} is {v:.4}, above {max}"));
        }
    };
    at_most(
        "pre-placement max |delta| (ps)",
        r.pre_max_abs_ps,
        l.pre_max_abs_ps,
    );
    at_most(
        "median |error| (SPEF, correlate, ps)",
        r.spef_median_abs_ps,
        l.spef_median_abs_ps,
    );
    at_most(
        "median |error| (OpenROAD, ps)",
        r.openroad_median_abs_ps,
        l.openroad_median_abs_ps,
    );
    at_most(
        "net wire C median relative error",
        r.net_c_median_rel,
        l.net_c_median_rel,
    );
    at_most(
        "net wire C p99 relative error",
        r.net_c_p99_rel,
        l.net_c_p99_rel,
    );
    at_most(
        "net Elmore median relative error",
        r.elmore_median_rel,
        l.elmore_median_rel,
    );
    at_most(
        "net Elmore p99 relative error",
        r.elmore_p99_rel,
        l.elmore_p99_rel,
    );
    bad
}

/// Runs `bin` on the Tcl `script` in `dir` and returns standard output then standard error;
/// the text is also kept in `<tag>.log`.
fn run_tcl(bin: &Path, dir: &Path, tag: &str, text: &str) -> Result<String> {
    let tcl = dir.join(format!("{tag}.tcl"));
    std::fs::write(&tcl, text)?;
    let out = Command::new(bin)
        .args(["-no_init", "-no_splash", "-exit"])
        .arg(&tcl)
        .current_dir(dir)
        .output()
        .with_context(|| format!("cannot run {}", bin.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(dir.join(format!("{tag}.log")), &text)?;
    if !out.status.success() {
        bail!(
            "{} exited with {} (see {tag}.log):\n{}",
            bin.display(),
            out.status,
            text.lines().rev().take(20).collect::<Vec<_>>().join("\n")
        );
    }
    Ok(text)
}

/// Runs the flow of `siliconcraft` in `work`.
fn run_sc(t: &Tools, work: &Path, flow: &Path) -> Result<()> {
    run_sc_in(t, work, flow, "run", "sc.log")
}

/// Runs the flow with the run folder `run_dir` and writes the output to `log` (both in `work`).
fn run_sc_in(t: &Tools, work: &Path, flow: &Path, run_dir: &str, log: &str) -> Result<()> {
    let out = Command::new(&t.sc)
        .args(["run"])
        .arg(flow)
        .args(["--run-dir", run_dir, "--color", "never"])
        .args(t.set.iter().flat_map(|k| ["--set", k.as_str()]))
        .current_dir(work)
        .output()
        .with_context(|| format!("cannot run {}", t.sc.display()))?;
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::write(work.join(log), &text)?;
    if !out.status.success() {
        bail!("sc failed ({}), see {}/{log}", out.status, work.display());
    }
    Ok(())
}

/// The metric `name` of the run in `work`.
fn metric(work: &Path, name: &str) -> Result<f64> {
    let rows = crate::place::ispd::metrics(&work.join("run"))?;
    rows.iter()
        .rev()
        .find(|r| r.0 == name)
        .map(|r| r.2)
        .with_context(|| format!("no metric {name} in the run"))
}

/// The tech LEF and the LEF of every cell the netlist uses.
pub(crate) fn lefs(hd: &Path, netlist: &str) -> Vec<String> {
    let cells: BTreeSet<&str> = netlist
        .split_whitespace()
        .filter(|w| w.starts_with("sky130_fd_sc_hd__"))
        .collect();
    std::iter::once(hd.join("sky130_fd_sc_hd__nom.tlef"))
        .chain(
            cells
                .iter()
                .map(|c| hd.join("cells").join(format!("{c}.lef"))),
        )
        .map(|p| p.display().to_string())
        .collect()
}

/// Prints one comparison of endpoint slacks (with the worst slack of each side) and returns
/// rho and the median absolute error.
fn compare(label: &str, m: &Matched) -> (f64, f64) {
    let (a, b) = m.columns();
    let rho = spearman(&a, &b).unwrap_or(f64::NAN);
    let err = m.abs_errors();
    let med = median(&err).unwrap_or(f64::NAN);
    let max = err.iter().copied().fold(0.0, f64::max);
    let worst = m
        .pairs
        .iter()
        .max_by(|x, y| (x.1 - x.2).abs().total_cmp(&(y.1 - y.2).abs()))
        .map_or_else(String::new, |(n, a, b)| {
            format!("; worst {n}: sc {a:.2}, reference {b:.2}")
        });
    let wns = |v: &[f64]| v.iter().copied().fold(f64::INFINITY, f64::min);
    println!(
        "  {label:<34} rho {rho:.4}  median |err| {med:8.2} ps  max |err| {max:8.2} ps  \
         worst slack {:.2} / {:.2} ps{worst}",
        wns(&a),
        wns(&b)
    );
    (rho, med)
}

/// Relative errors of `ours` against `theirs` for every pair with a positive reference.
fn rel(pairs: &[(f64, f64)]) -> Vec<f64> {
    pairs
        .iter()
        .filter(|(_, t)| *t > 0.0)
        .map(|(o, t)| (o - t).abs() / t)
        .collect()
}

/// One net of the extraction report: name, wire C ours and `OpenROAD`'s, largest Elmore delay
/// ours and `OpenROAD`'s.
type NetRow = (String, f64, f64, f64, f64);

/// How the worst nets are ranked: a label and the key, larger first.
type NetKey = (&'static str, fn(&NetRow) -> f64);

/// Per net the total wire capacitance and the largest Elmore delay of both SPEF files.
#[allow(
    clippy::many_single_char_names,
    reason = "c and e are the pairs, r the results"
)]
fn nets(ours: &[Net], theirs: &[Net], pin_cap: &BTreeMap<String, f64>, r: &mut Results) {
    let by_name: BTreeMap<&str, &Net> = theirs.iter().map(|n| (n.name.as_str(), n)).collect();
    let (mut c, mut e) = (Vec::new(), Vec::new());
    let mut rows = Vec::new();
    let mut missing: Vec<&str> = Vec::new();
    let mut no_tree = 0;
    for n in ours {
        let Some(t) = by_name.get(n.name.as_str()) else {
            missing.push(&n.name);
            continue;
        };
        c.push((n.total_c(), t.total_c()));
        match (max_elmore(n, pin_cap), max_elmore(t, pin_cap)) {
            (Some(a), Some(b)) => {
                e.push((a, b));
                rows.push((n.name.clone(), n.total_c(), t.total_c(), a, b));
            }
            _ => no_tree += 1,
        }
    }
    let (rc, re) = (rel(&c), rel(&e));
    r.net_c_median_rel = median(&rc).unwrap_or(f64::NAN);
    r.net_c_p99_rel = quantile(&rc, 0.99).unwrap_or(f64::NAN);
    r.elmore_median_rel = median(&re).unwrap_or(f64::NAN);
    r.elmore_p99_rel = quantile(&re, 0.99).unwrap_or(f64::NAN);
    println!(
        "  nets: {} of ours matched by name ({} not in the OpenROAD SPEF{}, {} only there), \
         {no_tree} without a tree to every sink",
        c.len(),
        missing.len(),
        if missing.is_empty() {
            String::new()
        } else {
            format!(
                ": {}",
                missing
                    .iter()
                    .take(5)
                    .copied()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        },
        theirs.len().saturating_sub(c.len())
    );
    println!(
        "  wire C relative error: median {:.4}, p99 {:.4}; largest Elmore delay relative \
         error: median {:.4}, p99 {:.4}",
        r.net_c_median_rel, r.net_c_p99_rel, r.elmore_median_rel, r.elmore_p99_rel
    );
    let by: [NetKey; 2] = [
        ("the difference of", |x| (x.3 - x.4).abs()),
        ("the relative difference of", |x| {
            (x.3 - x.4).abs() / x.4.max(f64::MIN_POSITIVE)
        }),
    ];
    for (what, key) in by {
        rows.sort_by(|a, b| key(b).total_cmp(&key(a)).then_with(|| a.0.cmp(&b.0)));
        println!(
            "  {WORST_NETS} worst nets by {what} the Elmore delay (C in fF, Elmore in ps, ours / \
             OpenROAD):"
        );
        for (name, ca, cb, ea, eb) in rows.iter().take(WORST_NETS) {
            println!("    {name:<48} C {ca:9.3} / {cb:9.3}  Elmore {ea:9.3} / {eb:9.3}");
        }
    }
}

/// The platform wire RC of the sky130 kit (`wire_signal`, `wire_clock` of
/// `bench/reference/synth.toml`): the rows the reference tools read, and so the unit RC that
/// `OpenROAD` estimates with and that `siliconcraft` must time with.
fn gate_wire() -> Result<crate::pulp::kit_wire::WireRc> {
    crate::pulp::kit_wire::kit_wire(
        include_str!("../../../bench/reference/synth.toml"),
        crate::pulp::kit::Kit::SKY130,
    )
}

/// The flow text with the wire knobs of `w` on the steps that write the SPEF and time after
/// placement: the knobs of `kit_wire::step_knobs` that start with `wire.` (the unit RC of the
/// kit as an explicit rate, the detour factor of the Steiner length) and
/// `wire.signal_c_table = "none"`, so no table of the kit and no via stack is in the wire.
fn with_wire_knobs(text: &str, w: &crate::pulp::kit_wire::WireRc) -> Result<String> {
    let line = crate::pulp::kit_wire::step_knobs(w)?;
    let parsed: toml::Table = toml::from_str(&line)?;
    let mut wire: toml::Table = parsed["knobs"]
        .as_table()
        .context("the step knobs are a table")?
        .iter()
        .filter(|(k, _)| k.starts_with("wire."))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    wire.insert("wire.signal_c_table".into(), "none".into());
    let mut doc: toml::Table = toml::from_str(text)?;
    let steps = doc
        .get_mut("step")
        .and_then(toml::Value::as_array_mut)
        .context("the flow has no steps")?;
    let mut done = 0;
    for s in steps {
        let Some(s) = s.as_table_mut() else { continue };
        if !matches!(
            s.get("path").and_then(toml::Value::as_str),
            Some("spef" | "correlate")
        ) {
            continue;
        }
        let knobs = s
            .entry("knobs")
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .context("knobs is a table")?;
        knobs.extend(wire.clone());
        done += 1;
    }
    if done != 2 {
        bail!("the flow has {done} of the steps spef and correlate, 2 expected");
    }
    Ok(toml::to_string(&doc)?)
}

/// Makes the folder of a design (`out/timing/<name>/`), links its inputs, runs the flow of `siliconcraft`
/// there and returns the folder and the SDC file. A run with corners runs the flow of
/// [`corner_flow`].
fn prepare(t: &Tools, d: &GateDesign) -> Result<(PathBuf, PathBuf)> {
    let netlist = d.netlist.clone();
    let work = t.root.join("out/timing").join(&d.name);
    if work.exists() {
        std::fs::remove_dir_all(&work)?;
    }
    std::fs::create_dir_all(work.join("in"))?;
    std::fs::create_dir_all(work.join("out"))?;
    let sdc = d.sdc.clone();
    std::os::unix::fs::symlink(&t.sclib, work.join("in/design.sclib"))?;
    std::os::unix::fs::symlink(&netlist, work.join("in/netlist.v"))?;
    std::os::unix::fs::symlink(&sdc, work.join("in/design.sdc"))?;
    println!("{}: SDC {}", d.name, d.sdc.display());
    let text = std::fs::read_to_string(t.root.join(FLOW))?;
    let flow = work.join("flow.toml");
    std::fs::write(&flow, with_wire_knobs(&text, &gate_wire()?)?)?;
    if !t.corners.is_empty() {
        for c in &t.corners {
            std::os::unix::fs::symlink(&c.sclib, work.join(format!("in/{}.sclib", c.name)))?;
        }
        let text = std::fs::read_to_string(&flow)?;
        let (corner_text, skipped) = corner_flow(&text, &t.corners)?;
        let ignored = knobs_of_skipped_steps(&text, &skipped, &t.set)?;
        if !ignored.is_empty() {
            bail!(
                "--set {} only changes steps a run with corners skips ({}); drop it",
                ignored.join(", "),
                skipped.join(", ")
            );
        }
        println!(
            "  skipped steps in a run with corners: {} (the Steiner wire model does not work \
             with a second corner, TIM0805)",
            skipped.join(", ")
        );
        std::fs::write(&flow, corner_text)?;
        println!(
            "  corners: {}",
            t.corners
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    run_sc(t, &work, &flow)?;
    Ok((work, sdc))
}

/// Prints the first five endpoints of `m` whose slacks differ by more than 1 ps.
fn print_beyond_1ps(m: &Matched) {
    for (n, a, b) in m
        .pairs
        .iter()
        .filter(|(_, a, b)| (a - b).abs() > 1.0)
        .take(5)
    {
        println!("    {n}: sc {a:.4}, OpenSTA {b:.4}");
    }
}

/// Fails when the run of `OpenSTA` printed warnings or errors.
fn no_diagnostics(d: &GateDesign, sta: &ToolOut) -> Result<()> {
    if sta.diagnostics.is_empty() {
        return Ok(());
    }
    bail!(
        "{}: OpenSTA printed {} warnings or errors:\n{}",
        d.name,
        sta.diagnostics.len(),
        sta.diagnostics
            .iter()
            .take(10)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    )
}

/// `m` without the pairs of the known divergences, and the known ones that differ by more than
/// 1 ps with their delta.
fn split_known(m: Matched, known: &BTreeSet<String>) -> (Matched, Vec<(String, f64)>) {
    let beyond = m
        .pairs
        .iter()
        .filter(|(n, a, b)| known.contains(n) && (a - b).abs() > 1.0)
        .map(|(n, a, b)| (n.clone(), a - b))
        .collect();
    let rest = Matched {
        pairs: m
            .pairs
            .into_iter()
            .filter(|(n, _, _)| !known.contains(n))
            .collect(),
        only_a: m.only_a,
        only_b: m.only_b,
    };
    (rest, beyond)
}

/// The differences of one side of one corner, with the endpoints only one tool times; the
/// known divergences are left out.
fn side_of(
    sc: &BTreeMap<String, f64>,
    sta: &BTreeMap<String, f64>,
    known: &BTreeSet<String>,
) -> (Side, Matched) {
    let (m, _) = split_known(match_by_name(sc, sta), known);
    let err = m.abs_errors();
    let side = Side {
        max_abs_ps: err.iter().copied().fold(0.0, f64::max),
        median_abs_ps: median(&err).unwrap_or(f64::NAN),
        endpoints: m.pairs.len(),
        only_sc: m.only_a.len(),
        only_sta: m.only_b.len(),
    };
    (side, m)
}

/// The correlation of one design in a run with corners: before placement, `siliconcraft` against
/// `OpenSTA` with every corner library read, setup and hold of each corner by name (the
/// scenario of `siliconcraft` and `report_checks -corner` of `OpenSTA`). The placed flow is not run: the
/// Steiner wire model does not work with a scenario in a corner other than the first (`TIM0805`).
fn design_corners(t: &Tools, d: &GateDesign, known: &Known) -> Result<Results> {
    let (work, _) = prepare(t, d)?;
    let out = work.join("out");
    let ours_v = out.join("netlist.v");
    let libs: Vec<(&str, &Path)> = t
        .corners
        .iter()
        .map(|c| (c.name.as_str(), c.liberty.as_path()))
        .collect();
    let dir = work.join("sta-corners");
    std::fs::create_dir_all(&dir)?;
    let sta = parse_tool(&run_tcl(
        &t.sta,
        &work,
        "sta-pre",
        &script(&Script {
            lefs: &[],
            liberty: &t.corners[0].liberty,
            corners: libs,
            corner_dir: Some(&dir),
            design: &ours_v,
            top: &d.top,
            sdc: &d.sdc,
            spef: None,
            estimate: None,
            pin_caps: false,
            paths_json: None,
            power: false,
            power_pre: "",
            power_post: "",
        }),
    )?)?;
    no_diagnostics(d, &sta)?;
    let mut r = Results::default();
    for c in &t.corners {
        let name = c.name.as_str();
        let pre = sc_endpoints(&out.join(format!("pre_{name}/paths.json")))?;
        let read = |side: &str| -> Result<BTreeMap<String, f64>> {
            let f = correlate::corner_json(&dir, name, side);
            correlate::sta_slacks(
                &std::fs::read_to_string(&f)
                    .with_context(|| format!("cannot read {}", f.display()))?,
            )
        };
        let (setup, m) = side_of(&pre.slack, &read("setup")?, &known.setup);
        if !m.only_a.is_empty() {
            bail!(
                "{}: {} correlation endpoints of sc have no setup slack in OpenSTA at corner \
                 {name}; first: {}",
                d.name,
                m.only_a.len(),
                m.only_a
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            );
        }
        if r.corners.is_empty() {
            r.endpoints = pre.slack.len();
            r.other.clone_from(&pre.other);
        } else if r.endpoints != pre.slack.len() {
            bail!("{}: the corners time different endpoints", d.name);
        }
        r.reference_only.push((
            format!("OpenSTA without parasitics, {name}"),
            m.only_b.clone(),
        ));
        println!(
            "  corner {name}: setup, pre-placement (no wires): max |delta| {:.4} ps, \
             median {:.4} ps over {} endpoints; {} only in sc, {} only in OpenSTA",
            setup.max_abs_ps, setup.median_abs_ps, setup.endpoints, setup.only_sc, setup.only_sta
        );
        print_beyond_1ps(&m);
        let (hold, m) = side_of(&pre.hold, &read("hold")?, &known.hold);
        println!(
            "  corner {name}: hold: max |delta| {:.4} ps, median {:.4} ps over {} endpoints; {} \
             only in sc, {} only in OpenSTA",
            hold.max_abs_ps, hold.median_abs_ps, hold.endpoints, hold.only_sc, hold.only_sta
        );
        print_beyond_1ps(&m);
        r.corners.push(CornerResult {
            name: c.name.clone(),
            setup,
            hold,
        });
    }
    Ok(r)
}

/// Prints the failures of `r` against the limits of design `d`; true when it passes.
fn within_limits(limits: &LimitsFile, d: &GateDesign, r: &Results, corners: bool) -> bool {
    let Some(l) = limits.design.iter().find(|l| l.name == d.name) else {
        println!("  FAIL no limits for {} in {LIMITS}", d.name);
        return false;
    };
    if let Some(m) = not_measured(l) {
        println!("  FAIL {m}");
        return false;
    }
    let bad = if corners {
        check_corners(r, l)
    } else {
        check(r, l)
    };
    for b in &bad {
        println!("  FAIL {b}");
    }
    bad.is_empty()
}

/// Correlates one design and returns its numbers.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "one block per comparison, in the order of the report; m is each match"
)]
fn design(t: &Tools, d: &GateDesign, known: &Known) -> Result<Results> {
    let (work, sdc) = prepare(t, d)?;
    let out = work.join("out");
    let pre = sc_endpoints(&out.join("pre/paths.json"))?;
    let corr = sc_endpoints(&out.join("correlate/paths.json"))?;
    let liberty = t.hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    let ours_v = out.join("netlist.v");
    let base = Script {
        lefs: &[],
        liberty: &liberty,
        corners: Vec::new(),
        corner_dir: None,
        design: &ours_v,
        top: &d.top,
        sdc: &sdc,
        spef: None,
        estimate: None,
        pin_caps: true,
        paths_json: None,
        power: false,
        power_pre: "",
        power_post: "",
    };
    let sta_pre = parse_tool(&run_tcl(&t.sta, &work, "sta-pre", &script(&base))?)?;
    let spef = out.join("design.spef");
    let sta_paths = work.join("sta-paths.json");
    let sta_spef = parse_tool(&run_tcl(
        &t.sta,
        &work,
        "sta-spef",
        &script(&Script {
            corners: Vec::new(),
            corner_dir: None,
            spef: Some(&spef),
            pin_caps: false,
            paths_json: Some(&sta_paths),
            ..base
        }),
    )?)?;
    let wire = gate_wire()?;
    // The judge takes the platform rows; what `io.write_spef` reports as its unit RC must be
    // the same numbers, or the flow did not apply the knobs.
    let signal = [
        wire.signal.resistance_kohm_per_um,
        wire.signal.capacitance_ff_per_um,
        wire.signal.resistance_kohm_per_um,
        wire.signal.capacitance_ff_per_um,
    ];
    for (name, want) in [
        ("io.spef.r_kohm_per_um.horizontal", signal[0]),
        ("io.spef.c_ff_per_um.horizontal", signal[1]),
        ("io.spef.r_kohm_per_um.vertical", signal[2]),
        ("io.spef.c_ff_per_um.vertical", signal[3]),
    ] {
        let got = metric(&work, name)?;
        if (got - want).abs() > want.abs() * 1e-5 {
            bail!(
                "{name} is {got}, the platform row is {want}: the wire knobs did not reach the SPEF step"
            );
        }
    }
    let clock = [
        wire.clock.resistance_kohm_per_um,
        wire.clock.capacitance_ff_per_um,
        wire.clock.resistance_kohm_per_um,
        wire.clock.capacitance_ff_per_um,
    ];
    let or_spef = out.join("openroad.spef");
    let lef = lefs(&t.hd, &std::fs::read_to_string(&ours_v)?);
    let def = out.join("design.def");
    let or = parse_tool(&run_tcl(
        &t.openroad,
        &work,
        "openroad",
        &script(&Script {
            lefs: &lef,
            design: &def,
            spef: None,
            estimate: Some((signal, clock, &or_spef)),
            pin_caps: false,
            ..base
        }),
    )?)?;
    for (tool, o) in [
        ("OpenSTA (no parasitics)", &sta_pre),
        ("OpenSTA (our SPEF)", &sta_spef),
        ("OpenROAD", &or),
    ] {
        if !o.diagnostics.is_empty() {
            bail!(
                "{}: {tool} printed {} warnings or errors:\n{}",
                d.name,
                o.diagnostics.len(),
                o.diagnostics
                    .iter()
                    .take(10)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
    }
    if sta_spef.partial != Some(0) {
        bail!(
            "{}: OpenSTA finds {:?} partially annotated drivers with our SPEF",
            d.name,
            sta_spef.partial
        );
    }

    let mut r = Results {
        endpoints: corr.slack.len(),
        other: corr.other.clone(),
        ..Results::default()
    };
    let others: Vec<String> = corr
        .other
        .iter()
        .map(|(n, k)| format!("{n} ({k})"))
        .collect();
    println!(
        "  {} correlation endpoints (flip-flop data pins and output ports){}; unit RC \
         kOhm/um, fF/um: horizontal {:.6e}, {:.6e}, vertical {:.6e}, {:.6e}",
        r.endpoints,
        if others.is_empty() {
            String::new()
        } else {
            format!(", not compared: {}", others.join(", "))
        },
        signal[0],
        signal[1],
        signal[2],
        signal[3]
    );
    println!(
        "  OpenSTA with our SPEF: drivers without parasitics: {} ({})",
        sta_spef.unannotated.len(),
        sta_spef
            .unannotated
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ")
    );
    let need = |m: &Matched, what: &str| -> Result<()> {
        if m.only_a.is_empty() {
            Ok(())
        } else {
            bail!(
                "{}: {} correlation endpoints of sc have no slack in {what}; first: {}",
                d.name,
                m.only_a.len(),
                m.only_a
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        }
    };

    // 1. Before placement.
    let (m, known_beyond) = split_known(match_by_name(&pre.slack, &sta_pre.slack), &known.setup);
    need(&m, "OpenSTA without parasitics")?;
    r.reference_only
        .push(("OpenSTA without parasitics".to_owned(), m.only_b.clone()));
    for (n, delta) in &known_beyond {
        println!("    known divergence {n}: sc - OpenSTA {delta:.4} ps");
    }
    r.known_beyond = known_beyond;
    let err = m.abs_errors();
    r.pre_max_abs_ps = err.iter().copied().fold(0.0, f64::max);
    r.pre_median_abs_ps = median(&err).unwrap_or(f64::NAN);
    let over: Vec<&(String, f64, f64)> = m
        .pairs
        .iter()
        .filter(|(_, a, b)| (a - b).abs() > 1.0)
        .collect();
    println!(
        "  pre-placement (no wires): max |delta| {:.4} ps, median {:.4} ps, {} of {} \
         endpoints beyond 1 ps",
        r.pre_max_abs_ps,
        r.pre_median_abs_ps,
        over.len(),
        m.pairs.len()
    );
    for (n, a, b) in over.iter().take(5) {
        println!("    {n}: sc {a:.4}, OpenSTA {b:.4}");
    }

    // 2. With our SPEF.
    let m = match_by_name(&corr.slack, &sta_spef.slack);
    need(&m, "OpenSTA with our SPEF")?;
    r.reference_only
        .push(("OpenSTA with our SPEF".to_owned(), m.only_b.clone()));
    (r.spef_rho, r.spef_median_abs_ps) = compare("SPEF, sc correlate vs OpenSTA", &m);
    let ours = nets_of(&read_spef(&std::fs::read_to_string(&spef)?, "our SPEF")?)?;
    let unit_c = f64::midpoint(signal[1], signal[3]);
    let len_um: BTreeMap<String, f64> = ours
        .iter()
        .map(|n| (n.name.clone(), n.total_c() / unit_c))
        .collect();
    let sta_st = stages::sta_stages(&std::fs::read_to_string(&sta_paths)?)?;
    let ours_st = stages::sc_stages(&corr.path);
    println!(
        "  stage delay (cell arc and wire to the next pin of the worst path), sc - OpenSTA on our \
         SPEF, ps, by net length:"
    );
    print!(
        "{}",
        stages::render(
            &stages::table(&sta_st, &[&ours_st], &len_um),
            &["correlate"]
        )
    );

    // 3. OpenROAD's own trees.
    let m = match_by_name(&corr.slack, &or.slack);
    need(&m, "OpenROAD")?;
    r.reference_only
        .push(("OpenROAD".to_owned(), m.only_b.clone()));
    (r.openroad_rho, r.openroad_median_abs_ps) = compare("OpenROAD trees vs sc correlate", &m);
    // The same delay calculation on both sides: the difference is the wire model.
    let m = match_by_name(&sta_spef.slack, &or.slack);
    let _ = compare("OpenROAD trees vs OpenSTA our SPEF", &m);
    let theirs = nets_of(&read_spef(
        &std::fs::read_to_string(&or_spef)?,
        "OpenROAD SPEF",
    )?)?;
    nets(&ours, &theirs, &sta_pre.pin_cap, &mut r);

    // Per endpoint, for the design pages and the issues.
    let mut tsv = String::from("endpoint\tsc_pre\tsta_pre\tsc_correlate\tsta_spef\topenroad\n");
    for (n, v) in &corr.slack {
        let g = |m: &BTreeMap<String, f64>| m.get(n).map_or_else(String::new, |x| format!("{x}"));
        let _ = writeln!(
            tsv,
            "{n}\t{}\t{}\t{v}\t{}\t{}",
            g(&pre.slack),
            g(&sta_pre.slack),
            g(&sta_spef.slack),
            g(&or.slack)
        );
    }
    std::fs::write(work.join("endpoints.tsv"), tsv)?;
    Ok(r)
}

/// The corners `names` ask for, each with its Liberty file and the library `siliconcraft` reads for it.
///
/// # Errors
/// An unknown or repeated corner name, or a library that cannot be built.
fn build_corners(root: &Path, hd: &Path, sc: &Path, names: &[String]) -> Result<Vec<CornerLib>> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let cfg: crate::pulp::kit_table::Config = toml::from_str(
        &std::fs::read_to_string(root.join(crate::pulp::kit_table::CONFIG))
            .with_context(|| format!("cannot read {}", crate::pulp::kit_table::CONFIG))?,
    )
    .with_context(|| format!("bad {}", crate::pulp::kit_table::CONFIG))?;
    let lib = cfg
        .library
        .get("sky130_hd")
        .context("no library `sky130_hd` in the reference synthesis config")?;
    corner_files(lib, names)?
        .into_iter()
        .map(|(name, file)| {
            let sclib = crate::sc_tools::build_sclib_of(
                root,
                hd,
                sc,
                &file,
                &format!("sky130_fd_sc_hd.{name}.sclib"),
            )?;
            Ok(CornerLib {
                liberty: hd.join(&file),
                name,
                sclib,
            })
        })
        .collect()
}

/// The tools of a run: the release build of `siliconcraft`, the library it reads, the reference tools and
/// the corners.
///
/// # Errors
/// A tool that is missing (run inside `nix develop .#ref`) or a library that cannot be built.
fn make_tools(root: &Path, set: &[String], corner_names: &[String]) -> Result<Tools> {
    let hd = std::env::var_os("SC_SKY130_HD")
        .map(PathBuf::from)
        .context("SC_SKY130_HD is not set (run inside `nix develop .#ref`)")?;
    let sc = crate::sc_tools::sc_binary(root)?;
    let sclib = crate::sc_tools::build_sclib(root, &hd, &sc)?;
    let corners = build_corners(root, &hd, &sc, corner_names)?;
    Ok(Tools {
        corners,
        root: root.to_path_buf(),
        set: set.to_vec(),
        sta: crate::reference::binary("OpenSTA", "SC_OPENSTA", "bin/sta")?,
        openroad: crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?,
        sc,
        sclib,
        hd,
    })
}

/// Runs the correlation of `names` (all pinned designs when empty).
///
/// # Errors
/// A tool that is missing or fails, an endpoint without a match, a result beyond its limit.
#[allow(
    clippy::too_many_arguments,
    reason = "the options of `bench timing-correlate`, one each"
)]
pub fn run(
    root: &Path,
    names: &[String],
    set: &[String],
    corner_names: &[String],
    parasitics: crate::bench::ParasiticsKind,
    power: bool,
    simulate: bool,
    stages: Option<stage_bench::Mode>,
) -> Result<()> {
    if let Some(m) = stages {
        if power || simulate || !set.is_empty() || !corner_names.is_empty() || !names.is_empty() {
            bail!(
                "--stages runs the generated nets alone: drop --design, --set, --corner and --power"
            );
        }
        return stage_bench::run(root, &m);
    }
    let t = make_tools(root, set, corner_names)?;
    if simulate && !power {
        bail!("--simulate is a part of --power: add --power");
    }
    if power {
        if !corner_names.is_empty() {
            bail!("--power times one corner (tt): drop --corner (TIM0805)");
        }
        return power::run(&t, names, simulate);
    }
    if parasitics == crate::bench::ParasiticsKind::Extracted {
        if !corner_names.is_empty() {
            bail!("--parasitics extracted times one corner (tt): drop --corner (TIM0805)");
        }
        return extracted::run(&t, names);
    }
    let limits: LimitsFile = toml::from_str(
        &std::fs::read_to_string(root.join(LIMITS))
            .with_context(|| format!("cannot read {LIMITS}"))?,
    )
    .with_context(|| format!("bad {LIMITS}"))?;
    let rev = |nix: &str| -> String {
        std::fs::read_to_string(root.join(nix))
            .ok()
            .and_then(|s| crate::sc_tools::nix_rev(&s).map(str::to_owned))
            .unwrap_or_else(|| "unknown".to_owned())
    };
    // The OpenROAD commit is the only string of its own file.
    let openroad_rev = std::fs::read_to_string(root.join("nix/openroad-rev.nix"))
        .ok()
        .and_then(|s| s.split('"').nth(1).map(str::to_owned))
        .unwrap_or_else(|| "unknown".to_owned());
    println!(
        "tools: sc {} (release build), OpenSTA {} (nix/opensta.nix), OpenROAD {openroad_rev} \
         (nix/openroad-rev.nix)",
        crate::sc_tools::repo_commit(root),
        rev("nix/opensta.nix"),
    );
    let wanted: Vec<&str> = if names.is_empty() {
        DESIGNS.to_vec()
    } else {
        names
            .iter()
            .map(|n| {
                DESIGNS
                    .iter()
                    .find(|d| **d == n.as_str())
                    .copied()
                    .with_context(|| format!("{n} is not one of {}", DESIGNS.join(", ")))
            })
            .collect::<Result<_>>()?
    };
    let selected: Vec<GateDesign> = wanted
        .iter()
        .map(|n| GateDesign::of(root, n))
        .collect::<Result<_>>()?;
    let mut failed = Vec::new();
    for d in &selected {
        let known = Known::in_file(&limits, &d.name);
        let r = if t.corners.is_empty() {
            design(&t, d, &known)?
        } else {
            design_corners(&t, d, &known)?
        };
        if !set.is_empty() {
            println!("  limits not checked: knobs set ({})", set.join(", "));
            continue;
        }
        if !within_limits(&limits, d, &r, !corner_names.is_empty()) {
            failed.push(d.name.clone());
        }
    }
    if !failed.is_empty() {
        bail!("beyond the limits of {LIMITS}: {}", failed.join(", "));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_design_to_measure_holds_no_numbers_and_is_refused() {
        let f: LimitsFile =
            toml::from_str("[[design]]\nname = \"d\"\nto_measure = true\n").unwrap();
        let l = &f.design[0];
        assert!(l.to_measure);
        let m = not_measured(l).unwrap();
        assert!(
            m.contains("limits not measured for d") && m.contains(LIMITS),
            "{m}"
        );
        let e = toml::from_str::<LimitsFile>(
            "[[design]]\nname = \"d\"\nto_measure = true\nendpoints = 3\n",
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("`endpoints` is set with `to_measure`"), "{e}");
        let e = toml::from_str::<LimitsFile>("[[design]]\nname = \"d\"\nendpoints = 3\n")
            .unwrap_err()
            .to_string();
        assert!(e.contains("missing `pre_max_abs_ps`"), "{e}");
    }

    #[test]
    fn measured_limits_are_not_refused() {
        assert_eq!(not_measured(&limits()), None);
    }

    fn limits() -> Limits {
        Limits {
            to_measure: false,
            name: "d".to_owned(),
            endpoints: 10,
            reference_only: vec![RefOnly {
                endpoint: "g/GATE".to_owned(),
                kind: "clock_gate".to_owned(),
            }],
            known_divergence: vec![
                Divergence {
                    endpoint: "o[0]".to_owned(),
                    kind: "generated_clock_launch".to_owned(),
                    side: "setup".to_owned(),
                },
                Divergence {
                    endpoint: "d/D".to_owned(),
                    kind: "generated_clock_launch".to_owned(),
                    side: "hold".to_owned(),
                },
            ],
            pre_max_abs_ps: 1.0,
            spef_median_abs_ps: 2.0,
            openroad_median_abs_ps: 10.0,
            net_c_median_rel: 0.1,
            net_c_p99_rel: 0.5,
            elmore_median_rel: 0.2,
            elmore_p99_rel: 1.0,
            corners: BTreeMap::new(),
        }
    }

    fn good() -> Results {
        Results {
            endpoints: 10,
            other: [("g/GATE".to_owned(), "clock_gate".to_owned())]
                .into_iter()
                .collect(),
            reference_only: vec![("OpenSTA".to_owned(), vec!["g/GATE".to_owned()])],
            pre_max_abs_ps: 0.5,
            pre_median_abs_ps: 0.1,
            known_beyond: vec![("o[0]".to_owned(), -2000.0)],
            corners: Vec::new(),
            spef_rho: 0.99,
            spef_median_abs_ps: 1.0,
            openroad_rho: 0.95,
            openroad_median_abs_ps: 5.0,
            net_c_median_rel: 0.05,
            net_c_p99_rel: 0.4,
            elmore_median_rel: 0.1,
            elmore_p99_rel: 0.9,
        }
    }

    #[test]
    fn results_within_the_limits_pass_and_each_regression_fails() {
        let l = limits();
        assert_eq!(check(&good(), &l), Vec::<String>::new());
        // Both rank correlations are held at the gate's 0.9.
        let r = Results {
            spef_rho: 0.85,
            openroad_rho: 0.89,
            ..good()
        };
        assert_eq!(
            check(&r, &l),
            [
                "rho (SPEF, correlate) is 0.8500, below 0.9",
                "rho (OpenROAD) is 0.8900, below 0.9"
            ]
        );
        let r = Results {
            pre_max_abs_ps: 1.5,
            elmore_p99_rel: f64::NAN,
            ..good()
        };
        assert_eq!(
            check(&r, &l),
            [
                "pre-placement max |delta| (ps) is 1.5000, above 1",
                "net Elmore p99 relative error is NaN, above 1"
            ]
        );
    }

    #[test]
    fn limits_file_is_read() {
        let root = crate::xtask_dir().join("..");
        let text = std::fs::read_to_string(root.join(LIMITS)).unwrap();
        let f: LimitsFile = toml::from_str(&text).unwrap();
        let names: Vec<&str> = f.design.iter().map(|d| d.name.as_str()).collect();
        for p in DESIGNS {
            assert!(names.contains(&p), "{p} has no limits");
        }
        for d in &f.design {
            assert!(d.to_measure || d.endpoints > 0, "{}", d.name);
        }
    }

    /// The wire knobs of the steps after placement come from `kit_wire` (the rows the judge
    /// reads), not from literals in the flow file, and the table of the kit is off.
    #[test]
    fn the_flow_wires_come_from_kit_wire() {
        let text = include_str!("../../../bench/flows/timing-correlate.toml");
        assert!(
            !text.contains("wire."),
            "a wire knob is a literal in the flow file"
        );
        let w = gate_wire().unwrap();
        let out = with_wire_knobs(text, &w).unwrap();
        let doc: toml::Table = toml::from_str(&out).unwrap();
        let steps = doc["step"].as_array().unwrap();
        for path in ["spef", "correlate"] {
            let k = steps
                .iter()
                .find(|s| s["path"].as_str() == Some(path))
                .unwrap()["knobs"]
                .as_table()
                .unwrap();
            let f = |n: &str| k[n].as_float().unwrap();
            assert_eq!(
                f("wire.signal_r_kohm_per_um"),
                w.signal.resistance_kohm_per_um
            );
            assert_eq!(f("wire.signal_c_ff_per_um"), w.signal.capacitance_ff_per_um);
            assert_eq!(
                f("wire.clock_r_kohm_per_um"),
                w.clock.resistance_kohm_per_um
            );
            assert_eq!(f("wire.clock_c_ff_per_um"), w.clock.capacitance_ff_per_um);
            assert_eq!(k["wire.signal_c_table"].as_str(), Some("none"));
            assert_eq!(
                k[crate::pulp::kit_wire::DETOUR_KNOB].as_array().unwrap()[0].as_str(),
                Some(crate::pulp::kit_wire::STEINER_LENGTH)
            );
        }
        // The other steps are untouched.
        let pre = steps
            .iter()
            .find(|s| s["path"].as_str() == Some("pre"))
            .unwrap();
        assert!(
            pre["knobs"]
                .as_table()
                .unwrap()
                .keys()
                .all(|k| !k.starts_with("wire."))
        );
    }

    #[test]
    fn a_reference_only_endpoint_sc_does_not_check_is_listed_as_no_check() {
        let mut l = limits();
        l.reference_only.push(RefOnly {
            endpoint: "u/A".to_owned(),
            kind: "no_check".to_owned(),
        });
        let mut r = good();
        r.reference_only = vec![(
            "OpenSTA".to_owned(),
            vec!["g/GATE".to_owned(), "u/A".to_owned()],
        )];
        assert_eq!(check_endpoints(&r, &l), Vec::<String>::new());
        // sc now gives it a kind: the listing is stale.
        r.other.insert("u/A".to_owned(), "clock_gate".to_owned());
        let bad = check_endpoints(&r, &l);
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(bad[0].contains("listed as no_check"), "{bad:?}");
    }

    /// A known divergence is reported and left out of the maximum, and the gate still fails on
    /// a divergence that is not listed, a listed one that is gone and an unknown kind.
    #[test]
    fn known_divergences_are_exact() {
        let known: BTreeSet<String> = ["o[0]".to_owned()].into_iter().collect();
        let sc: BTreeMap<String, f64> = [("o[0]", -900.0), ("o[1]", 5.0), ("r/D", 1.0)]
            .into_iter()
            .map(|(n, v)| (n.to_owned(), v))
            .collect();
        let sta: BTreeMap<String, f64> = [("o[0]", 1200.0), ("o[1]", 5.0), ("r/D", 3.0)]
            .into_iter()
            .map(|(n, v)| (n.to_owned(), v))
            .collect();
        let (rest, beyond) = split_known(match_by_name(&sc, &sta), &known);
        assert_eq!(beyond, [("o[0]".to_owned(), -2100.0)]);
        assert_eq!(rest.abs_errors(), [0.0, 2.0]);
        let l = limits();
        assert_eq!(check_endpoints(&good(), &l), Vec::<String>::new());
        let gone = Results {
            known_beyond: Vec::new(),
            ..good()
        };
        let bad = check_endpoints(&gone, &l);
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(
            bad[0].contains("`o[0]` is listed as a known divergence"),
            "{bad:?}"
        );
        let e = toml::from_str::<LimitsFile>(
            "[[design]]\nname = \"d\"\nto_measure = true\n[[design.known_divergence]]\n\
             endpoint = \"o\"\nkind = \"whatever\"\n",
        )
        .unwrap_err()
        .to_string();
        assert!(e.contains("one of generated_clock_launch"), "{e}");
    }

    /// `siliconcraft` must keep timing every endpoint it timed: one fewer correlation endpoint, an
    /// endpoint only a reference times, a listed endpoint that `siliconcraft` now gives another kind, and
    /// a listed endpoint the reference no longer times apart all fail, each by name.
    #[test]
    fn endpoints_sc_stops_timing_fail() {
        let l = limits();
        assert_eq!(check_endpoints(&good(), &l), Vec::<String>::new());
        let r = Results {
            endpoints: 9,
            ..good()
        };
        assert_eq!(
            check_endpoints(&r, &l),
            ["sc has 9 correlation endpoints, 10 expected"]
        );
        let r = Results {
            reference_only: vec![(
                "OpenSTA".to_owned(),
                vec!["g/GATE".to_owned(), "r/RESET_B".to_owned()],
            )],
            ..good()
        };
        assert_eq!(
            check_endpoints(&r, &l),
            ["OpenSTA times `r/RESET_B` and sc does not"]
        );
        let r = Results {
            other: [("g/GATE".to_owned(), "latch".to_owned())]
                .into_iter()
                .collect(),
            ..good()
        };
        assert_eq!(
            check_endpoints(&r, &l),
            ["OpenSTA times `g/GATE`, listed as clock_gate, and sc gives it latch"]
        );
        let r = Results {
            other: BTreeMap::new(),
            ..good()
        };
        assert_eq!(
            check_endpoints(&r, &l),
            ["OpenSTA times `g/GATE`, listed as clock_gate, and sc gives it no path"]
        );
        let r = Results {
            reference_only: vec![("OpenSTA".to_owned(), vec![])],
            ..good()
        };
        assert_eq!(
            check_endpoints(&r, &l),
            ["`g/GATE` is listed as reference only, and OpenSTA does not time it apart"]
        );
        // The endpoint checks are part of `check`.
        let r = Results {
            endpoints: 9,
            ..good()
        };
        assert_eq!(check(&r, &l).len(), 1);
    }

    #[test]
    fn only_used_cells_have_their_lef_read() {
        let l = lefs(
            Path::new("/hd"),
            "module m();\n  sky130_fd_sc_hd__buf_1 a (.A(x));\n  sky130_fd_sc_hd__buf_1 b \
             (.A(x));\n  sky130_fd_sc_hd__inv_2 c (.A(x));\nendmodule\n",
        );
        assert_eq!(
            l,
            [
                "/hd/sky130_fd_sc_hd__nom.tlef",
                "/hd/cells/sky130_fd_sc_hd__buf_1.lef",
                "/hd/cells/sky130_fd_sc_hd__inv_2.lef"
            ]
        );
    }

    fn synth_library() -> crate::pulp::kit_table::Library {
        let cfg: crate::pulp::kit_table::Config =
            toml::from_str(include_str!("../../../bench/reference/synth.toml")).unwrap();
        cfg.library["sky130_hd"].clone()
    }

    #[test]
    fn corner_names_find_their_liberty_files() {
        let lib = synth_library();
        let got = corner_files(&lib, &["ss".to_owned(), "ff".to_owned()]).unwrap();
        assert_eq!(
            got,
            [
                (
                    "ss".to_owned(),
                    "sky130_fd_sc_hd__ss_100C_1v60.lib".to_owned()
                ),
                (
                    "ff".to_owned(),
                    "sky130_fd_sc_hd__ff_n40C_1v95.lib".to_owned()
                )
            ]
        );
        let e = corner_files(&lib, &["xx".to_owned()])
            .unwrap_err()
            .to_string();
        assert!(e.contains("`xx`") && e.contains("ff, ss"), "{e}");
        let e = corner_files(&lib, &["ss".to_owned(), "ss".to_owned()])
            .unwrap_err()
            .to_string();
        assert!(e.contains("`ss`") && e.contains("twice"), "{e}");
    }

    #[test]
    fn the_corner_flow_loads_each_corner_and_declares_its_scenario() {
        let corners = ["ss", "ff"].map(|n| CornerLib {
            name: n.to_owned(),
            liberty: PathBuf::from(format!("{n}.lib")),
            sclib: PathBuf::from(format!("{n}.sclib")),
        });
        let text = include_str!("../../../bench/flows/timing-correlate.toml");
        let (out, skipped) = corner_flow(text, &corners).unwrap();
        let doc: toml::Table = toml::from_str(&out).unwrap();
        let steps = doc["step"].as_array().unwrap();
        let path = |i: usize| steps[i]["path"].as_str().unwrap();
        assert_eq!(
            (path(0), path(1), path(2), path(3)),
            ("load", "netlist", "constraints", "scenarios")
        );
        let load = &steps[0]["params"];
        assert_eq!(load["sclib"][0].as_str(), Some("in/design.sclib"));
        let list = load["corners"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0]["name"].as_str(), Some("ss"));
        assert_eq!(list[1]["sclib"][0].as_str(), Some("in/ff.sclib"));
        assert_eq!(steps[3]["command"].as_str(), Some("timing.scenarios"));
        // One report per corner, for the scenario of that corner, instead of `pre`.
        assert_eq!(path(5), "pre_ss");
        assert_eq!(steps[5]["params"]["scenario"].as_str(), Some("ss"));
        assert_eq!(steps[5]["params"]["out_dir"].as_str(), Some("out/pre_ss"));
        assert_eq!(steps[6]["params"]["scenario"].as_str(), Some("ff"));
        assert_eq!(steps[6]["params"]["out_dir"].as_str(), Some("out/pre_ff"));
        assert_eq!(steps[6]["knobs"]["timing.wire"].as_str(), Some("none"));
        let sc = steps[3]["params"]["scenarios"].as_array().unwrap();
        assert_eq!(sc.len(), 2);
        assert_eq!(sc[1]["name"].as_str(), Some("ff"));
        assert_eq!(sc[1]["corner"].as_str(), Some("ff"));
        assert_eq!(sc[1]["checks"][1].as_str(), Some("hold"));
        // Only the steps before placement are kept.
        let all: Vec<&str> = (0..steps.len()).map(path).collect();
        assert_eq!(
            all,
            [
                "load",
                "netlist",
                "constraints",
                "scenarios",
                "verilog",
                "pre_ss",
                "pre_ff"
            ]
        );
        // The steps it leaves out are named.
        assert_eq!(skipped.first().map(String::as_str), Some("floorplan"));
        assert!(skipped.iter().any(|s| s == "spef"), "{skipped:?}");
        assert!(!skipped.iter().any(|s| s == "pre"), "{skipped:?}");
        // A knob that only a skipped step uses is found; one of a kept step is not.
        let set = |k: &[&str]| k.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            knobs_of_skipped_steps(
                text,
                &skipped,
                &set(&["place.threads=2", "timing.wire=none"])
            )
            .unwrap(),
            ["place.threads"]
        );
        assert_eq!(
            knobs_of_skipped_steps(text, &skipped, &set(&["floorplan.seed=1"])).unwrap(),
            ["floorplan.seed"]
        );
    }

    fn side(max: f64) -> Side {
        Side {
            max_abs_ps: max,
            ..Side::default()
        }
    }

    fn corner(name: &str, setup: f64, hold: f64) -> CornerResult {
        CornerResult {
            name: name.to_owned(),
            setup: side(setup),
            hold: side(hold),
        }
    }

    /// Each corner is held to its own limits: with ss at 1 ps and ff at 2 ps, 1.5 ps fails at
    /// ss and passes at ff, for setup and for hold.
    #[test]
    fn corner_checks_hold_each_corner_to_its_own_limits() {
        let mut l = limits();
        let at = |s, h| CornerLimits {
            setup_max_abs_ps: s,
            hold_max_abs_ps: h,
        };
        l.corners = [
            ("ss".to_owned(), at(1.0, 1.0)),
            ("ff".to_owned(), at(2.0, 2.0)),
        ]
        .into_iter()
        .collect();
        let r = Results {
            corners: vec![corner("ss", 0.5, 0.5), corner("ff", 1.5, 1.5)],
            ..good()
        };
        assert_eq!(check_corners(&r, &l), Vec::<String>::new());
        let r = Results {
            corners: vec![corner("ss", 1.5, 2.0), corner("ff", 1.5, 2.5)],
            ..good()
        };
        assert_eq!(
            check_corners(&r, &l),
            [
                "setup slack at corner `ss` before placement differs by 1.5000 ps, above 1",
                "hold slack at corner `ss` before placement differs by 2.0000 ps, above 1",
                "hold slack at corner `ff` before placement differs by 2.5000 ps, above 2"
            ]
        );
        let r = Results {
            corners: vec![corner("tt", 0.0, 0.0)],
            ..good()
        };
        assert_eq!(check_corners(&r, &l), ["no limits for corner `tt`"]);
        let r = Results {
            corners: vec![corner("ss", f64::NAN, 0.0)],
            ..good()
        };
        assert_eq!(check_corners(&r, &l).len(), 1);
        assert_eq!(check_corners(&good(), &l), ["no corner was compared"]);
    }
}
