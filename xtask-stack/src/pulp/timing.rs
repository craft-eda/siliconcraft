//! The timing columns of the synthesis flow (`synth::run`): the critical path of the
//! written netlist, from our timer in both delay modes and from `OpenSTA` when it is present.
//!
//! The netlist is timed once, with no wires (`timing.wire = none`) and the clocks of the
//! constraint file of the variant set to [`CLOCK_PERIOD`] (written in the time unit of the
//! library), which is so large that no check fails and small enough for the single-precision
//! times of `OpenSTA`. The input and output delays are set to 0 for every kit (the corpus files
//! are written in ps; read in the ns of sky130 their 100 would dominate every path from or to a
//! port, and on ASAP7 the column keeps the same meaning).
//! The arrival is then the pure logic delay of the critical path (register to register, port to
//! register, register to port, port to port), the shortest clock period of the area-only flow.
//!
//! The main column of a timer is `setup_worst`: the setup path with the least setup slack, its
//! delay from the launch edge (the time of the launch edge itself is not counted), start and end
//! (pin or port names in both timers). `OpenSTA` also checks recovery and removal; its worst
//! recovery path is its own column (`async_worst`), never the main one. Two cross columns time
//! the worst setup endpoint of one timer in the other. The numbers at the clock period of the
//! variant (`at_design_period`: TNS, WNS and the violating setup endpoints) come from a second
//! constraint file read in the same run.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use super::results::Status;

/// The period of every clock of the timed constraint file, in ns ([`timed_text`] writes it in the
/// time unit of the library).
/// Half of it is above the longest critical path of the corpus (3.3 us), and `OpenSTA`, which
/// holds times in single precision, keeps a time near it to better than 1 ps (at 1000000 ns
/// the step is 62.5 ps in ns or 116 ps in seconds, enough to report another path than the
/// worst).
pub(crate) const CLOCK_PERIOD: f64 = 10_000.0;

// Half a period stays above the longest critical path of the corpus (3.3 us).
const _: () = assert!(CLOCK_PERIOD / 2.0 > 3300.0);

/// What the delay of the critical path includes, recorded in every row of a sweep on a kit with
/// a reference cell (sky130).
pub(crate) fn constraints(r: &Reference) -> String {
    match &r.load_rule {
        LoadRule::Fixed => format!(
            "clock periods set to the recorded period, io delays 0, set_driving_cell uses {} pin {} \
(the ASAP7 cell is not in the library), set_load is {} in the capacitance unit of the library, \
the other times and capacitances converted from the ps and fF of the file to the units of the \
library",
            r.driving_cell, r.driving_pin, r.load
        ),
        LoadRule::FanoutOf { input_pin, fanout } => format!(
            "clock periods set to the recorded period, io delays 0, set_driving_cell uses {} pin {} \
(the ASAP7 cell is not in the library), set_load is {} times the input capacitance of {} pin {} \
({} in the capacitance unit of the library), the other times and capacitances converted from \
the ps and fF of the file to the units of the library",
            r.driving_cell, r.driving_pin, fanout, r.driving_cell, input_pin, r.load
        ),
    }
}

/// What the delay of the critical path includes, recorded in every row of an ASAP7 sweep.
pub(crate) const CONSTRAINTS_KEPT_DRIVERS: &str = "clock periods set to the recorded period, \
io delays 0, the rest of the constraint file as written (set_driving_cell and set_load in the \
ps and fF of the library)";

/// The constraint text that both timers read: every clock period set to `period_ns`
/// ([`CLOCK_PERIOD`] or the period of the variant; written in the time unit of the library),
/// the other values converted to the units of the kit and the reference cells put in
/// ([`with_kit_units`]), and the io delays set to 0 for both kits (the column is the logic delay,
/// so a port path has no budget of its own).
///
/// # Errors
/// The errors of [`with_period`].
pub(crate) fn timed_text(sdc: &str, period_ns: f64, units: &SdcUnits) -> Result<String> {
    let t = with_kit_units(sdc, units)?;
    Ok(with_zero_io_delays(&with_period(
        &t,
        period_ns / units.time_ns,
    )?))
}

/// The relative difference at or below which the two timers agree on a path delay (a proposal of
/// ours, not a published figure). The agreement of the setup paths of the corpus so far is about
/// 2e-5; 1e-3 leaves room for the single-precision times of `OpenSTA` and the rounding of its
/// report and is far below the differences of a different path.
pub(crate) const AGREEMENT_THRESHOLD: f64 = 1e-3;

/// One timed path of a timer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PathTiming {
    /// The delay (ns) from the launch edge to the endpoint.
    pub path_delay_ns: f64,
    /// The slack (ns) of the path at the clock period of the run. Absent in files from before
    /// the field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slack_ns: Option<f64>,
    pub startpoint: Option<String>,
    /// The endpoint pin, or the port.
    pub endpoint: Option<String>,
}

/// The setup checks of a timer at the clock period of the variant.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DesignPeriod {
    /// The period (ns) of every clock: the period of the variant (`Variant::period_ps`) in
    /// ns.
    pub period_ns: f64,
    /// The sum (ns, not positive) of the negative setup slacks, one slack per endpoint.
    pub tns_ns: f64,
    /// The worst setup slack (ns).
    pub wns_ns: f64,
    /// The setup endpoints with a negative slack.
    pub violating_endpoints: u64,
}

/// The columns of one timer.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct ModeTiming {
    /// The setup path with the least setup slack.
    pub setup_worst: PathTiming,
    /// The endpoints with a setup slack (recovery and removal checks are not counted).
    pub setup_endpoints: u64,
    /// The recovery or removal path with the least slack. `OpenSTA` only: our timer has no such
    /// check yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub async_worst: Option<PathTiming>,
    /// Absent when the variant has no period or the step failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_design_period: Option<DesignPeriod>,
}

/// The fields of [`ModeTiming`] and those of the files from before `setup_worst`
/// (`critical_path_ns`, `startpoint`, `endpoint`, `timed_endpoints`), which stay readable.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModeWire {
    setup_worst: Option<PathTiming>,
    setup_endpoints: Option<u64>,
    async_worst: Option<PathTiming>,
    at_design_period: Option<DesignPeriod>,
    critical_path_ns: Option<f64>,
    startpoint: Option<String>,
    endpoint: Option<String>,
    timed_endpoints: Option<u64>,
}

impl<'de> Deserialize<'de> for ModeTiming {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        use serde::de::Error as _;
        let w = ModeWire::deserialize(d)?;
        let setup_worst = match (w.setup_worst, w.critical_path_ns) {
            (Some(p), None) => p,
            (None, Some(path_delay_ns)) => PathTiming {
                path_delay_ns,
                slack_ns: None,
                startpoint: w.startpoint,
                endpoint: w.endpoint,
            },
            _ => {
                return Err(D::Error::custom(
                    "a timer has `setup_worst` or, in a file from before it, `critical_path_ns`",
                ));
            }
        };
        let setup_endpoints = w
            .setup_endpoints
            .or(w.timed_endpoints)
            .ok_or_else(|| D::Error::missing_field("setup_endpoints"))?;
        Ok(Self {
            setup_worst,
            setup_endpoints,
            async_worst: w.async_worst,
            at_design_period: w.at_design_period,
        })
    }
}

/// The worst setup endpoint of one timer, timed in the other.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CrossPath {
    /// The endpoint pin, as the timer that chose it names it.
    pub endpoint: String,
    /// The delay (ns) of the worst setup path to that endpoint in the timer that did not choose it.
    pub path_delay_ns: f64,
    /// That delay minus the `setup_worst` delay of the timer that chose the endpoint (ns).
    pub delta_ns: f64,
    /// `|delta_ns|` over the delay of the timer that chose the endpoint.
    pub delta_relative: f64,
    /// Whether `delta_relative` is at most the threshold of the row.
    pub agrees: bool,
}

/// The two cross columns. Our side is the `correlate` delay mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Cross {
    /// The relative delta at or below which a cross column agrees ([`AGREEMENT_THRESHOLD`]).
    pub agreement_threshold_relative: f64,
    /// Our worst setup endpoint, timed in `OpenSTA`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ours_worst_endpoint_in_opensta: Option<CrossPath>,
    /// The worst setup endpoint of `OpenSTA`, timed in our timer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opensta_worst_endpoint_in_ours: Option<CrossPath>,
}

impl CrossPath {
    /// The cross column of `endpoint`, chosen by a timer whose worst setup delay is `chosen_ns`
    /// and timed at `other_ns` by the other timer.
    pub(crate) fn new(endpoint: &str, chosen_ns: f64, other_ns: f64) -> Self {
        let delta_ns = other_ns - chosen_ns;
        let delta_relative = if chosen_ns == 0.0 {
            if delta_ns == 0.0 { 0.0 } else { f64::INFINITY }
        } else {
            delta_ns.abs() / chosen_ns.abs()
        };
        Self {
            endpoint: endpoint.to_owned(),
            path_delay_ns: other_ns,
            delta_ns,
            delta_relative,
            agrees: delta_relative <= AGREEMENT_THRESHOLD,
        }
    }
}

/// The timing columns of a row. A timer that did not run or failed has no entry (not measured).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TimingRow {
    pub clock_period_ns: f64,
    pub constraints: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// A result file with an `estimate` column still reads; no step writes it.
    pub estimate: Option<ModeTiming>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlate: Option<ModeTiming>,
    /// Absent when `SC_OPENSTA` is not set or the run failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opensta: Option<ModeTiming>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cross: Option<Cross>,
    /// The warning lines of `OpenSTA`, recorded and not fatal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opensta_warnings: Vec<String>,
    /// The setup slack of each endpoint in the two timers at the period of the variant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub endpoint_compare: Option<super::endpoints::EndpointCompare>,
    /// The outcome of each timing step that ran, by step name (`timing_correlate`, ...). Absent:
    /// not measured (files before the field have none). The status of the row is that of the
    /// synthesis flow, never of these.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub steps: BTreeMap<String, TimingOutcome>,
}

/// How one timing step ended.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TimingOutcome {
    pub status: Status,
    /// The first error of a step that did not end well.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_error: Option<String>,
    /// The diagnostic code of that error, read from the step log.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
}

/// The timing steps of a synthesis row, in the order the first failure is looked for. The two
/// `timing_estimate` steps are no longer run; recorded files still have them.
pub(crate) const SYNTH_TIMING_STEPS: [&str; 7] = [
    "timing",
    "timing_estimate",
    "timing_estimate_design",
    "timing_correlate",
    "timing_correlate_design",
    "timing_opensta",
    "timing_cross",
];

impl TimingRow {
    /// The setup check of our timer at the design period as the printed output of a step, the
    /// `outputs` entry `timing_correlate` of the row (the timing steps print text, not JSON):
    /// `period_ps`, `setup_wns_ps`, `setup_tns_ps` and `violating`. `None` when the timer
    /// did not run or the variant has no period.
    pub(crate) fn correlate_output(&self) -> Option<serde_json::Value> {
        let d = self.correlate.as_ref()?.at_design_period.as_ref()?;
        let ps = |ns: f64| {
            let v = ns * 1000.0;
            if v == 0.0 { 0.0 } else { v }
        };
        Some(serde_json::json!({
            "period_ps": ps(d.period_ns),
            "setup_wns_ps": ps(d.wns_ns),
            "setup_tns_ps": ps(d.tns_ns),
            "violating": d.violating_endpoints,
        }))
    }

    /// The first timing step that did not end well, in step order, with its outcome.
    #[cfg(test)]
    pub(crate) fn first_failure(&self) -> Option<(&str, &TimingOutcome)> {
        SYNTH_TIMING_STEPS
            .iter()
            .filter_map(|n| self.steps.get_key_value(*n))
            .map(|(k, v)| (k.as_str(), v))
            .find(|(_, o)| o.status != Status::Ok)
    }
}

fn number(token: &str) -> Option<f64> {
    token.parse::<f64>().ok().filter(|x| x.is_finite())
}

/// The commands of a constraint file, the way Tcl splits them: a newline inside braces or
/// brackets does not end a command, and a backslash before a newline continues it. A comment
/// or a blank line is a command of its own. The texts keep their inner newlines and lose the
/// last one.
fn commands(sdc: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth: i64 = 0;
    for line in sdc.lines() {
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(line);
        let comment = depth == 0 && cur == line && line.trim_start().starts_with('#');
        let mut continued = false;
        if !comment {
            let mut chars = line.chars();
            while let Some(c) = chars.next() {
                match c {
                    '\\' => continued = chars.next().is_none(),
                    '{' | '[' => depth += 1,
                    '}' | ']' => depth -= 1,
                    _ => {}
                }
                if c != '\\' {
                    continued = false;
                }
            }
        }
        if depth <= 0 && !continued {
            depth = 0;
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The constraint text with every clock period set to `period`: a number after `-period`, or
/// the `set <variable> <number>` of a variable used there.
///
/// # Errors
/// A `-waveform` (its edges would no longer fit the period), or a period that is neither a
/// number nor a variable set by `set`.
pub(crate) fn with_period(sdc: &str, period: f64) -> Result<String> {
    map_periods(sdc, |_| period)
}

/// The constraint text with every clock period replaced by `f(period)`; the forms and the
/// errors are those of [`with_period`].
fn map_periods(sdc: &str, f: impl Fn(f64) -> f64) -> Result<String> {
    if sdc.contains("-waveform") {
        bail!("the constraint file has a -waveform; the period cannot be replaced");
    }
    let cmds = commands(sdc);
    let mut vars: Vec<&str> = Vec::new();
    for l in &cmds {
        let t: Vec<&str> = l.split_whitespace().collect();
        if let Some(i) = t.iter().position(|x| *x == "-period")
            && let Some(v) = t.get(i + 1)
            && number(v).is_none()
        {
            vars.push(v.strip_prefix('$').unwrap_or(v));
        }
    }
    let mut out = String::new();
    let mut set = Vec::new();
    for l in &cmds {
        let t: Vec<&str> = l.split_whitespace().collect();
        let mut line = l.clone();
        if t.len() == 3
            && t[0] == "set"
            && vars.contains(&t[1])
            && let Some(old) = number(t[2])
        {
            set.push(t[1]);
            line = format!("set {} {}", t[1], f(old));
        } else if let Some(i) = t.iter().position(|x| *x == "-period")
            && let Some(old) = t.get(i + 1).and_then(|v| number(v))
        {
            let mut parts: Vec<&str> = l.split(' ').collect();
            let k = parts
                .iter()
                .position(|x| *x == "-period")
                .context("-period")?;
            let at = parts[k + 1..]
                .iter()
                .position(|x| !x.is_empty())
                .context("-period value")?
                + k
                + 1;
            let new = f(old).to_string();
            parts[at] = &new;
            line = parts.join(" ");
        }
        out += &line;
        out.push('\n');
    }
    for name in vars {
        if !set.contains(&name) {
            bail!("the period variable {name} is not set by a `set <name> <number>` line");
        }
    }
    Ok(out)
}

/// The time unit of the corpus constraint files, in ns: they are written in ps, the unit of the
/// ASAP7 Liberty files.
pub(crate) const SOURCE_TIME_NS: f64 = 0.001;

/// The capacitance unit of the corpus constraint files, in pF: they are written in fF, the unit
/// of the ASAP7 Liberty files (`capacitive_load_unit (1,ff)`).
pub(crate) const SOURCE_CAP_PF: f64 = 0.001;

/// The cells that replace the driver and the load of the corpus files on a kit that does not
/// have their driving cell: a fanout-of-`fanout` load of a reference inverter, and that inverter
/// as the driving cell (Sutherland, Sproull and Harris, Logical Effort, 1999; Harris and others,
/// The Fanout-of-4 Inverter Delay Metric, 1997).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Reference {
    pub driving_cell: String,
    /// The output pin of the driving cell (`set_driving_cell -pin`).
    pub driving_pin: String,
    /// What the load is.
    pub load_rule: LoadRule,
    /// `set_load`, in the capacitance unit of the kit.
    pub load: f64,
}

/// Where the load of a [`Reference`] comes from.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LoadRule {
    /// `fanout` times the capacitance of the input pin `input_pin` of the driving cell.
    FanoutOf { input_pin: String, fanout: u32 },
    /// A fixed capacitance the owners of the kit give.
    Fixed,
}

/// The units of the constraint file as the flow of a kit reads it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SdcUnits<'a> {
    /// The time unit of the library, in ns.
    pub time_ns: f64,
    /// The capacitance unit of the library, in pF.
    pub cap_pf: f64,
    /// The reference cells of the kit; none: the driving cells and the loads stay as written.
    pub reference: Option<&'a Reference>,
}

/// What the value of a command of a constraint file is measured in.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Quantity {
    Time,
    Capacitance,
}

/// The commands whose first number is a value in a library unit, and that unit. The number is
/// the first word that parses as one; options before it (`-rise`, `-max`) and the objects after
/// it carry none.
const UNIT_COMMANDS: &[(&str, Quantity)] = &[
    ("set_load", Quantity::Capacitance),
    ("set_max_capacitance", Quantity::Capacitance),
    ("set_min_capacitance", Quantity::Capacitance),
    ("set_input_delay", Quantity::Time),
    ("set_output_delay", Quantity::Time),
    ("set_input_transition", Quantity::Time),
    ("set_max_transition", Quantity::Time),
    ("set_clock_transition", Quantity::Time),
    ("set_clock_uncertainty", Quantity::Time),
    ("set_clock_latency", Quantity::Time),
    ("set_max_delay", Quantity::Time),
    ("set_min_delay", Quantity::Time),
    ("set_max_time_borrow", Quantity::Time),
];

/// The commands that carry no value in a library unit, so the converter copies them as they are.
/// A command that is neither here, in [`UNIT_COMMANDS`] nor `set_driving_cell` is refused: it may
/// carry a unit (`set_units`, `set_min_pulse_width`, `set_voltage`, `set_max_area`, `set_drive`,
/// `set_annotated_transition` and others), and a copy would leave its value in the wrong unit.
const NO_UNIT_COMMANDS: &[&str] = &[
    "set",
    "if",
    "create_clock",
    "create_generated_clock",
    "set_false_path",
    "set_case_analysis",
    "set_clock_groups",
    "set_max_fanout",
    "set_fanout_load",
    "set_multicycle_path",
    "set_disable_timing",
    "set_dont_touch",
    "set_dont_use",
    "set_propagated_clock",
    "set_clock_sense",
    "set_logic_zero",
    "set_logic_one",
    "set_logic_dc",
    "current_design",
];

/// The names of the variables that a `-period` takes.
fn period_variables(sdc: &str) -> Vec<String> {
    let mut vars = Vec::new();
    for l in commands(sdc) {
        let t: Vec<&str> = l.split_whitespace().collect();
        if let Some(i) = t.iter().position(|x| *x == "-period")
            && let Some(v) = t.get(i + 1)
            && number(v).is_none()
        {
            vars.push(v.strip_prefix('$').unwrap_or(v).to_owned());
        }
    }
    vars
}

/// The constraint text with the main clock at `period_ps` and every other clock scaled by the
/// same factor (the ratios between the clocks are the intent of the designer; the technology
/// changes all of them alike). The main clock is the one of the `set clk_period N` line of the
/// corpus files, in ps; the clock names and `-divide_by` of generated clocks stay.
///
/// # Errors
/// A file without an integer `set clk_period`, or the errors of [`with_period`] (`-waveform`, a
/// period that is neither a number nor a variable).
pub(crate) fn scale_periods(sdc: &str, period_ps: u64) -> Result<String> {
    let main = sdc_period(sdc)
        .filter(|p| *p > 0)
        .context("the constraint file has no `set clk_period N` (an integer above 0): the main clock is unknown")?;
    #[allow(
        clippy::cast_precision_loss,
        reason = "periods in ps are far below 2^52"
    )]
    let (main, new) = (main as f64, period_ps as f64);
    // The main clock gets the period exactly; the others keep their ratio to it.
    #[allow(
        clippy::float_cmp,
        reason = "p is the parsed text of the very number `main` is"
    )]
    map_periods(sdc, |p| if p == main { new } else { p * new / main })
}

/// [`with_kit_units`] of the constraint text with the clock periods scaled to `period_ps`
/// ([`scale_periods`], in the ps of the corpus files, so the conversion gives the unit of the
/// kit); `None` keeps the periods of the file.
///
/// # Errors
/// Those of [`scale_periods`] and [`with_kit_units`].
pub(crate) fn kit_sdc(sdc: &str, units: &SdcUnits, period_ps: Option<u64>) -> Result<String> {
    match period_ps {
        Some(ps) => with_kit_units(&scale_periods(sdc, ps)?, units),
        None => with_kit_units(sdc, units),
    }
}

/// The constraint text of the run at the period of the variant that both timers read: the clocks
/// scaled to `period_ps` ([`scale_periods`]), the units of the kit, and the io delays 0.
///
/// # Errors
/// Those of [`kit_sdc`].
pub(crate) fn timed_design_text(sdc: &str, period_ps: u64, units: &SdcUnits) -> Result<String> {
    Ok(with_zero_io_delays(&kit_sdc(sdc, units, Some(period_ps))?))
}

/// The constraint text for a kit. With a reference, the first number of every `set_load` is
/// the load of the reference and `set_driving_cell` names the reference cell and pin. Every other
/// time and capacitance value is converted from the units of the corpus files (ps, fF:
/// [`SOURCE_TIME_NS`], [`SOURCE_CAP_PF`]) to the units of the kit, the clock periods included. A
/// kit with the units of the files and no reference gets the text back as it is. The commands
/// are rewritten whole, so a port list over many lines stays intact.
///
/// # Errors
/// A command that may carry a value in a library unit that is not converted here
/// that is neither in [`NO_UNIT_COMMANDS`] nor in [`UNIT_COMMANDS`] (nor `set_driving_cell`), a
/// `-edge_shift`, a `-waveform`, a command of [`UNIT_COMMANDS`] without a plain numeric value
/// (a `[`, `$` or `expr` before it), a period variable used other than as a `-period` value, an
/// `if` with a unit command in it, or a `set_driving_cell` that is not `-lib_cell` and `-pin`
/// alone while a reference is set.
pub(crate) fn with_kit_units(sdc: &str, units: &SdcUnits) -> Result<String> {
    let time = SOURCE_TIME_NS / units.time_ns;
    let cap = SOURCE_CAP_PF / units.cap_pf;
    #[allow(
        clippy::float_cmp,
        reason = "the units are exact constants of the kits; equal means nothing to convert"
    )]
    if time == 1.0 && cap == 1.0 && units.reference.is_none() {
        return Ok(sdc.to_owned());
    }
    let vars = period_variables(sdc);
    let mut out = String::new();
    for l in &commands(&map_periods(sdc, |p| p * time)?) {
        let name = l.split_whitespace().next().unwrap_or("");
        let known = name.is_empty()
            || name.starts_with('#')
            || name == "set_driving_cell"
            || NO_UNIT_COMMANDS.contains(&name)
            || UNIT_COMMANDS.iter().any(|(c, _)| *c == name);
        if !known {
            bail!(
                "{name} may carry a value in a library unit that the unit conversion does not know"
            );
        }
        if name == "if"
            && l.split_whitespace().any(|w| {
                let w = w.trim_matches(|c| "{}[];".contains(c));
                w == "set_units"
                    || w == "set_driving_cell"
                    || UNIT_COMMANDS.iter().any(|(c, _)| *c == w)
            })
        {
            bail!("an if with a command that has a library unit in it is not converted: {l}");
        }
        let words: Vec<&str> = l.split_whitespace().collect();
        for (i, w) in words.iter().enumerate() {
            let uses = vars
                .iter()
                .any(|v| w.contains(&format!("${v}")) || w.contains(&format!("${{{v}}}")));
            let as_period = i > 0 && words[i - 1] == "-period" && w.starts_with('$');
            if uses && !as_period {
                bail!("the period variable is used other than as a -period value: {l}");
            }
        }
        if name == "create_generated_clock" && l.contains("-edge_shift") {
            bail!("create_generated_clock -edge_shift has times that the conversion does not know");
        }
        if name == "set_driving_cell"
            && let Some(r) = units.reference
        {
            out += &reference_driver(l, r)?;
        } else if let Some((_, q)) = UNIT_COMMANDS.iter().find(|(c, _)| *c == name) {
            let (scale, fixed) = match (q, name, units.reference) {
                (Quantity::Time, _, _) => (time, None),
                (Quantity::Capacitance, "set_load", Some(r)) => (1.0, Some(r.load)),
                (Quantity::Capacitance, _, _) => (cap, None),
            };
            let mut done = false;
            let mut parts: Vec<String> = Vec::new();
            for w in l.split(' ') {
                if !done && (w.contains('[') || w.contains('$') || w.starts_with("expr")) {
                    bail!("{name} has a value that is not a plain number: {l}");
                }
                match number(w) {
                    Some(x) if !done => {
                        done = true;
                        parts.push(fixed.unwrap_or(x * scale).to_string());
                    }
                    _ => parts.push(w.to_owned()),
                }
            }
            if !done {
                bail!("{name} has no numeric value to convert: {l}");
            }
            out += &parts.join(" ");
        } else {
            out += l;
        }
        out.push('\n');
    }
    Ok(out)
}

/// A `set_driving_cell` command with the cell and the pin of the reference.
fn reference_driver(cmd: &str, r: &Reference) -> Result<String> {
    for bad in [
        "-from_pin",
        "-input_transition_rise",
        "-input_transition_fall",
    ] {
        if cmd.contains(bad) {
            bail!("set_driving_cell {bad} is not converted: {cmd}");
        }
    }
    let mut parts: Vec<String> = cmd.split(' ').map(str::to_owned).collect();
    for (opt, value) in [("-lib_cell", &r.driving_cell), ("-pin", &r.driving_pin)] {
        let at = parts
            .iter()
            .position(|w| w == opt)
            .with_context(|| format!("set_driving_cell without {opt}: {cmd}"))?;
        let v = parts[at + 1..]
            .iter()
            .position(|w| !w.is_empty())
            .with_context(|| format!("set_driving_cell {opt} without a value: {cmd}"))?
            + at
            + 1;
        parts[v].clone_from(value);
    }
    Ok(parts.join(" "))
}

/// The constraint text with the value of every `set_input_delay` and `set_output_delay` set to 0.
/// The column is the logic delay of the critical path, so a path from or to a port has no budget
/// of its own, whatever unit the file is written in.
pub(crate) fn with_zero_io_delays(sdc: &str) -> String {
    let mut out = String::new();
    for l in &commands(sdc) {
        let t = l.trim_start();
        if t.starts_with("set_input_delay") || t.starts_with("set_output_delay") {
            let mut done = false;
            let parts: Vec<&str> = l
                .split(' ')
                .map(|w| {
                    if !done && number(w).is_some() {
                        done = true;
                        "0"
                    } else {
                        w
                    }
                })
                .collect();
            out += &parts.join(" ");
        } else {
            out += l;
        }
        out.push('\n');
    }
    out
}

/// The steps that every flow of one timer run starts with: the library, the written netlist, the
/// constraints, the flat view. A run that resumes from the end of them must repeat them exactly.
fn base_steps(
    sclibs: &[PathBuf],
    netlist: &Path,
    sdc: &Path,
) -> Vec<(&'static str, &'static str, serde_json::Value)> {
    use serde_json::json;
    vec![
        (
            "load",
            "lib.load",
            json!({"corner": "tt", "sclib": sclibs.iter().map(|p| p.to_string_lossy()).collect::<Vec<_>>()}),
        ),
        (
            "netlist",
            "io.read_verilog",
            json!({"files": [netlist.to_string_lossy()]}),
        ),
        (
            "constraints",
            "io.read_sdc",
            json!({"files": [sdc.to_string_lossy()]}),
        ),
        ("flatten", "design.flatten", json!({})),
    ]
}

/// What a report of the harness writes.
#[derive(Clone, Copy)]
enum Report {
    /// The summary and the worst path of each check (`paths.txt`, `paths.json`).
    Paths,
    /// The summary, and with `slacks` the worst setup slack of every endpoint; no path is
    /// walked.
    Summary { slacks: bool },
}

fn report_params(out_dir: &str, report: Report) -> serde_json::Value {
    let (paths_files, slacks) = match report {
        Report::Paths => (true, "none"),
        Report::Summary { slacks } => (false, if slacks { "setup" } else { "none" }),
    };
    serde_json::json!({"out_dir": out_dir, "summary": true, "paths_txt": paths_files,
                   "paths_json": paths_files, "points": paths_files, "paths_per_endpoint": 1,
                   "paths": 1, "digits": 4, "fanout": false,
                   "cap": false, "nets": false, "endpoint_slacks": slacks, "slack_bins": []})
}

fn flow_with_report(
    sclibs: &[PathBuf],
    netlist: &Path,
    sdc: &Path,
    out_dir: &str,
    report: Report,
) -> Result<String> {
    use crate::corpus::step_text;
    let mut steps = base_steps(sclibs, netlist, sdc);
    steps.push(("report", "timing.report", report_params(out_dir, report)));
    let mut t = String::new();
    for (path, cmd, params) in steps {
        t += &step_text(path, cmd, &params)?;
        t.push('\n');
    }
    Ok(t)
}

/// The flow of one timer run: the library, the written netlist, the constraints, the flat view,
/// the report to `out_dir` (the summary and the worst setup and hold path).
///
/// # Errors
/// A step that cannot be written.
pub(crate) fn flow_text(
    sclibs: &[PathBuf],
    netlist: &Path,
    sdc: &Path,
    out_dir: &str,
) -> Result<String> {
    flow_with_report(sclibs, netlist, sdc, out_dir, Report::Paths)
}

/// [`flow_text`] for the run at the design period: the report is the summary and, with
/// `endpoint_slacks`, `endpoint_slacks.tsv` (the per-endpoint comparison reads it). No path is
/// walked and no path file is written.
///
/// # Errors
/// A step that cannot be written.
pub(crate) fn flow_text_design(
    sclibs: &[PathBuf],
    netlist: &Path,
    sdc: &Path,
    out_dir: &str,
    endpoint_slacks: bool,
) -> Result<String> {
    flow_with_report(
        sclibs,
        netlist,
        sdc,
        out_dir,
        Report::Summary {
            slacks: endpoint_slacks,
        },
    )
}

/// The step that times one endpoint of the cross column, resumed from the flat view of the run
/// of [`flow_text`] (same first steps, so the checkpoint fits). A run of [`flow_text`] with the
/// constraint file of another period resumes from the step `constraints`, the one after the
/// netlist.
pub(crate) const CROSS_STEP: &str = "cross";

/// The flow that times `endpoint` (an endpoint pin or port of `OpenSTA`) in our timer, after the
/// steps that [`flow_text`] starts with.
///
/// # Errors
/// A step that cannot be written.
pub(crate) fn cross_flow_text(
    sclibs: &[PathBuf],
    netlist: &Path,
    sdc: &Path,
    endpoint: &str,
) -> Result<String> {
    use crate::corpus::step_text;
    use serde_json::json;
    let mut steps = base_steps(sclibs, netlist, sdc);
    steps.push((
        CROSS_STEP,
        "timing.paths",
        json!({"check": "setup", "count": 1, "endpoint": endpoint}),
    ));
    let mut t = String::new();
    for (path, cmd, params) in steps {
        t += &step_text(path, cmd, &params)?;
        t.push('\n');
    }
    Ok(t)
}

fn after<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.lines().find_map(|l| l.trim().strip_prefix(prefix))
}

/// The path delay (ns) from the launch edge of a path of `paths.json` (or of `timing.paths`).
fn delay_ns(path: &serde_json::Value) -> Result<f64> {
    let arrival = path["arrival"].as_f64().context("path without arrival")?
        - path["launch"]["clock_time"].as_f64().unwrap_or(0.0);
    Ok(arrival / 1000.0)
}

/// The first path of a list of `paths.json` (or of `timing.paths`) as a column.
fn path_timing(first: &serde_json::Value) -> Result<PathTiming> {
    Ok(PathTiming {
        path_delay_ns: delay_ns(first)?,
        slack_ns: first["slack"].as_f64().map(|s| s / 1000.0),
        startpoint: first["points"][0]["name"].as_str().map(str::to_owned),
        endpoint: first["endpoint"].as_str().map(str::to_owned),
    })
}

/// The columns from `summary.txt` and `paths.json` of `timing.report`. The setup path is the
/// first one of the list: our timer times no recovery or removal check.
///
/// # Errors
/// A missing line, a missing path, or a path without arrival.
pub(crate) fn parse_mode(summary: &str, paths: &str) -> Result<ModeTiming> {
    let timed = after(summary, "Timed:")
        .and_then(|t| t.trim().strip_prefix("setup "))
        .and_then(|t| t.split(',').next())
        .and_then(|t| t.trim().parse::<u64>().ok())
        .context("no `Timed: setup` line in summary.txt")?;
    let v: serde_json::Value = serde_json::from_str(paths).context("paths.json")?;
    let first = v["setup"].get(0).context("no setup path in paths.json")?;
    Ok(ModeTiming {
        setup_worst: path_timing(first)?,
        setup_endpoints: timed,
        async_worst: None,
        at_design_period: None,
    })
}

/// The setup `(total)` row of the `summary.txt` of the run at the period of the variant (ps in
/// the file).
///
/// # Errors
/// No such row.
pub(crate) fn parse_design_period(summary: &str, period_ns: f64) -> Result<DesignPeriod> {
    let t = crate::ref_designs::parse_summary(summary)
        .context("no `(total) all` rows in the design period summary")?;
    Ok(DesignPeriod {
        period_ns,
        tns_ns: t.setup_tns,
        wns_ns: t.setup_worst,
        violating_endpoints: t
            .setup_violators
            .context("no violators in the design period summary")?,
    })
}

/// The text of a step log of `siliconcraft run --print-output` from its JSON object on (the output of the
/// last step comes as JSON, the diagnostics around it).
///
/// # Errors
/// No line that opens an object.
pub(crate) fn first_json(log: &str) -> Result<&str> {
    let at = if log.starts_with("{\n") {
        0
    } else {
        log.find("\n{\n")
            .map(|i| i + 1)
            .context("no JSON output in the log")?
    };
    Ok(&log[at..])
}

/// The cross column of the worst setup endpoint of `OpenSTA` (`endpoint`, delay `opensta_ns`),
/// from the output of `timing.paths` (JSON) of our timer.
///
/// # Errors
/// Output that is not JSON, has no path, or a path without arrival.
pub(crate) fn cross_in_ours(output: &str, endpoint: &str, opensta_ns: f64) -> Result<CrossPath> {
    let v: serde_json::Value = serde_json::Deserializer::from_str(first_json(output)?)
        .into_iter()
        .next()
        .context("no JSON output")?
        .context("timing.paths output")?;
    let first = v["paths"]
        .get(0)
        .with_context(|| format!("our timer has no setup path to {endpoint}"))?;
    Ok(CrossPath::new(endpoint, opensta_ns, delay_ns(first)?))
}

/// The script of `OpenSTA`: the script of `bench ref-synth --design` and the paths. Inside it:
/// the critical path of each group (`CRITICAL_*`); with `cross_endpoint` the worst setup path to
/// that endpoint (`CROSS_*`); with `design_sdc` the constraint file of the variant's period read
/// over the first one (a clock of the same name takes the new period) and the setup endpoint
/// tables at it (`DESIGN_*`: the worst of each group, then every endpoint with a negative
/// slack).
pub(crate) fn sta_script(
    libs: &[PathBuf],
    netlist: &Path,
    top: &str,
    sdc: &Path,
    cross_endpoint: Option<&str>,
    design_sdc: Option<&Path>,
) -> String {
    let mut s = String::new();
    // The first file is read by the script of `bench ref-synth`; the others go before it.
    for l in libs.iter().skip(1) {
        let _ = writeln!(s, "read_liberty {}", l.display());
    }
    let first = libs.first().map_or(Path::new(""), PathBuf::as_path);
    s += &crate::ref_designs::sta_script(first, netlist, top, sdc);
    s.push_str(
        "puts \"CRITICAL_BEGIN\"\n\
         report_checks -path_delay max -group_path_count 1 -digits 6 -format full\n\
         puts \"CRITICAL_END\"\n",
    );
    if let Some(pin) = cross_endpoint {
        let _ = write!(
            s,
            "puts \"CROSS_BEGIN\"\n\
             set sc_end [get_pins -quiet {{{pin}}}]\n\
             if {{[llength $sc_end] == 0}} {{ set sc_end [get_ports -quiet {{{pin}}}] }}\n\
             if {{[llength $sc_end] == 0}} {{ puts \"CROSS_NOT_FOUND\" }} else {{\n\
             report_checks -path_delay max -to $sc_end -digits 6 -format full }}\n\
             puts \"CROSS_END\"\n"
        );
    }
    if let Some(d) = design_sdc {
        let _ = write!(
            s,
            "read_sdc {}\n\
             puts \"DESIGN_BEGIN\"\n\
             report_checks -path_delay max -group_path_count 1 -digits 6 -format end\n\
             puts \"DESIGN_VIOLATORS\"\n\
             report_checks -path_delay max -group_path_count 1000000 -unique_paths_to_endpoint \
             -slack_max 0 -digits 6 -format end\n\
             puts \"DESIGN_END\"\n\
             puts \"ENDPOINTS_BEGIN\"\n\
             report_checks -path_delay max -group_path_count {ALL_ENDPOINTS} \
             -unique_paths_to_endpoint -digits 6 -format end\n\
             puts \"ENDPOINTS_END\"\n",
            d.display()
        );
    }
    s
}

/// The count of `-group_path_count` for the table of every endpoint (`OpenSTA` takes a count per
/// path group, and the table holds one row per endpoint).
const ALL_ENDPOINTS: u32 = 100_000_000;

/// The text between two markers of an `OpenSTA` output.
fn between<'a>(text: &'a str, begin: &str, end: &str) -> Option<&'a str> {
    text.split(begin).nth(1)?.split(end).next()
}

/// One path of a `report_checks -format full` output of `OpenSTA`.
#[derive(Debug, PartialEq)]
pub(crate) struct StaPath {
    pub(crate) start: Option<String>,
    /// The endpoint pin or port (the last point), else the endpoint name of the header.
    pub(crate) end: Option<String>,
    /// The delay (library unit) from the launch edge.
    pub(crate) delay: f64,
    pub(crate) slack: f64,
    /// A recovery or removal check (path group `asynchronous`).
    pub(crate) asynchronous: bool,
}

/// The paths of a `report_checks -format full` output of `OpenSTA`, in order.
pub(crate) fn sta_paths(block: &str) -> Vec<StaPath> {
    let mut out = Vec::new();
    let (mut start, mut end, mut pin, mut arrival, mut launch) = (None, None, None, None, None);
    let mut asynchronous = false;
    for l in block.lines() {
        let t = l.trim();
        if let Some(x) = t.strip_prefix("Startpoint:") {
            start = x.split_whitespace().next().map(str::to_owned);
            (end, pin, arrival, launch, asynchronous) = (None, None, None, None, false);
        } else if let Some(x) = t.strip_prefix("Endpoint:") {
            end = x.split_whitespace().next().map(str::to_owned);
        } else if t.contains("recovery check")
            || t.contains("removal check")
            || (t.starts_with("Path Group:") && t.ends_with("asynchronous"))
        {
            asynchronous = true;
        } else if launch.is_none() && t.contains("clock ") && t.ends_with("edge)") {
            // `<delay> <time> clock <name> (rise edge)`: the time of the launch edge.
            launch = t.split_whitespace().next().and_then(number);
        } else if t.ends_with("data arrival time") {
            // The first line is the launch side; the required side repeats it negated.
            if arrival.is_none() {
                arrival = t.split_whitespace().next().and_then(number);
            }
        } else if arrival.is_none() && t.ends_with(')') {
            // `<delay> <time> ^ <pin> (<cell>)`: the last such line is the endpoint pin.
            let f: Vec<&str> = t.split_whitespace().collect();
            if f.len() >= 4 && (f[2] == "^" || f[2] == "v") {
                pin = Some(f[3].to_owned());
            }
        } else if t.ends_with("slack (MET)") || t.ends_with("slack (VIOLATED)") {
            let slack = t.split_whitespace().next().and_then(number);
            if let (Some(slack), Some(a)) = (slack, arrival) {
                out.push(StaPath {
                    start: start.clone(),
                    end: pin.clone().or_else(|| end.clone()),
                    delay: a - launch.unwrap_or(0.0),
                    slack,
                    asynchronous,
                });
            }
        }
    }
    out
}

/// The path with the least slack of those that are (or are not) recovery or removal checks.
fn worst(paths: &[StaPath], asynchronous: bool) -> Option<&StaPath> {
    paths
        .iter()
        .filter(|p| p.asynchronous == asynchronous)
        .min_by(|a, b| a.slack.total_cmp(&b.slack))
}

fn sta_path_timing(p: &StaPath, unit_ns: f64) -> PathTiming {
    PathTiming {
        path_delay_ns: p.delay * unit_ns,
        slack_ns: Some(p.slack * unit_ns),
        startpoint: p.start.clone(),
        endpoint: p.end.clone(),
    }
}

/// The endpoints of the setup tables (`report_checks -format end`) before the paths: the
/// different ones that are not in the group `asynchronous` (the recovery and removal checks).
fn setup_endpoints(text: &str) -> u64 {
    let mut pins = BTreeSet::new();
    let mut counted = false;
    for l in text.lines() {
        if l.starts_with("max_delay/setup group") {
            counted = !l.trim_end().ends_with(" asynchronous");
        } else if l.starts_with("min_delay/hold") {
            counted = false;
        } else if counted
            && (l.trim_end().ends_with("(MET)") || l.trim_end().ends_with("(VIOLATED)"))
            && let Some(pin) = l.split_whitespace().next()
        {
            pins.insert(pin);
        }
    }
    pins.len() as u64
}

/// The columns from the output of [`sta_script`]: of the paths between the markers, the setup
/// path with the least slack (`setup_worst`) and the recovery or removal path with the least
/// slack (`async_worst`). `OpenSTA` prints every time in one unit, `unit_ns` ns, the time unit of
/// the Liberty files of the kit the script reads. The kits of this bench have one unit in all
/// their files; the library build converts files with other units, but this parser does not know
/// the unit of the script's output, so a mixed-unit kit needs the caller to pass it.
///
/// # Errors
/// No slack line, no critical path block, or no setup path in it.
pub(crate) fn parse_sta(text: &str, unit_ns: f64) -> Result<ModeTiming> {
    // The numbers are those of the script of `bench ref-synth`: it has to be there.
    crate::ref_designs::parse_sta(text).context("no slack in the OpenSTA output")?;
    let block =
        between(text, "CRITICAL_BEGIN", "CRITICAL_END").context("no critical path block")?;
    let paths = sta_paths(block);
    let setup = worst(&paths, false).context("no timed setup path in the OpenSTA output")?;
    let before = text.split("CRITICAL_BEGIN").next().unwrap_or_default();
    Ok(ModeTiming {
        setup_worst: sta_path_timing(setup, unit_ns),
        setup_endpoints: setup_endpoints(before),
        async_worst: worst(&paths, true).map(|p| sta_path_timing(p, unit_ns)),
        at_design_period: None,
    })
}

/// The cross column of our worst setup endpoint (`endpoint`, delay `ours_ns`), timed by
/// `OpenSTA`: the setup path with the least slack of the `CROSS_*` block.
///
/// # Errors
/// `OpenSTA` does not know the pin, or has no setup path to it.
pub(crate) fn parse_sta_cross(
    text: &str,
    unit_ns: f64,
    endpoint: &str,
    ours_ns: f64,
) -> Result<CrossPath> {
    let block = between(text, "CROSS_BEGIN", "CROSS_END").context("no cross block")?;
    if block.contains("CROSS_NOT_FOUND") {
        bail!("OpenSTA has no pin or port {endpoint}");
    }
    let paths = sta_paths(block);
    let p =
        worst(&paths, false).with_context(|| format!("OpenSTA has no setup path to {endpoint}"))?;
    Ok(CrossPath::new(endpoint, ours_ns, p.delay * unit_ns))
}

/// The setup slacks of the `report_checks -format end` tables of `OpenSTA`: for each endpoint of
/// a group that is not `asynchronous`, its least slack, in library units.
fn table_slacks(text: &str) -> BTreeMap<&str, f64> {
    let mut out: BTreeMap<&str, f64> = BTreeMap::new();
    let mut counted = false;
    for l in text.lines() {
        if l.starts_with("max_delay/setup group") {
            counted = !l.trim_end().ends_with(" asynchronous");
        } else if l.starts_with("min_delay/hold") {
            counted = false;
        } else if counted
            && let t = l.trim_end()
            && (t.ends_with("(MET)") || t.ends_with("(VIOLATED)"))
        {
            let f: Vec<&str> = t.split_whitespace().collect();
            if f.len() >= 3
                && let Some(s) = f[f.len() - 2].parse::<f64>().ok().filter(|x| x.is_finite())
            {
                let e = out.entry(f[0]).or_insert(s);
                *e = e.min(s);
            }
        }
    }
    out
}

/// The numbers at the period of the variant from the output of [`sta_script`]: the worst setup
/// slack of the groups (`DESIGN_BEGIN` to `DESIGN_VIOLATORS`) and the sum and count of the
/// endpoints with a negative slack (to `DESIGN_END`). The recovery and removal checks (group
/// `asynchronous`) are left out, as our timer has none.
///
/// # Errors
/// A missing block or a block without a setup slack.
pub(crate) fn parse_sta_design(text: &str, unit_ns: f64, period_ns: f64) -> Result<DesignPeriod> {
    let block = between(text, "DESIGN_BEGIN", "DESIGN_END").context("no design period block")?;
    let (worst_tables, violators) = block
        .split_once("DESIGN_VIOLATORS")
        .context("no violators block")?;
    let wns = table_slacks(worst_tables)
        .values()
        .copied()
        .min_by(f64::total_cmp)
        .context("no setup slack at the design period")?;
    let neg: Vec<f64> = table_slacks(violators)
        .values()
        .copied()
        .filter(|s| *s < 0.0)
        .collect();
    Ok(DesignPeriod {
        period_ns,
        tns_ns: neg.iter().sum::<f64>() * unit_ns,
        wns_ns: wns * unit_ns,
        violating_endpoints: neg.len() as u64,
    })
}

/// The table of every endpoint (`ENDPOINTS_BEGIN` to `ENDPOINTS_END`) of the output of
/// [`sta_script`].
///
/// # Errors
/// No such block.
pub(crate) fn endpoint_block(text: &str) -> Result<&str> {
    between(text, "ENDPOINTS_BEGIN", "ENDPOINTS_END").context("no endpoint table block")
}

/// The warning lines of an `OpenSTA` output.
pub(crate) fn sta_warnings(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| l.trim_start().starts_with("Warning"))
        .map(str::to_owned)
        .collect()
}

/// The value of `set clk_period N` in an SDC, when it is an integer.
pub(crate) fn sdc_period(sdc: &str) -> Option<u64> {
    sdc.lines().find_map(|l| {
        let mut w = l.split_whitespace();
        (w.next()? == "set" && w.next()? == "clk_period")
            .then(|| w.next()?.parse().ok())
            .flatten()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_period_form_is_replaced() {
        let sdc = "set clk_name c\nset clk_period 1500\n\
                   create_clock -name $clk_name -period $clk_period [get_ports a]\n\
                   create_clock -name x  -period 8000 [get_ports b]\n\
                   set_input_delay 100 -clock c [get_ports d]\n";
        let t = with_period(sdc, 1000.0).unwrap();
        assert!(t.contains("set clk_period 1000\n"), "{t}");
        assert!(t.contains("-name x  -period 1000 [get_ports b]"), "{t}");
        assert!(t.contains("set_input_delay 100 -clock c"), "{t}");
        assert!(t.contains("-period $clk_period"), "{t}");
        assert_eq!(
            with_zero_io_delays(
                "set_input_delay 100 -clock c d\nset_output_delay  2.5 -clock c [x]\nset_load 1.0 q\n"
            ),
            "set_input_delay 0 -clock c d\nset_output_delay  0 -clock c [x]\nset_load 1.0 q\n"
        );
        assert!(with_period("create_clock -period 3 -waveform {0 1} a", 5.0).is_err());
        assert!(with_period("create_clock -name c -period $p a", 5.0).is_err());
    }

    #[test]
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the single-precision value is the point of the test"
    )]
    fn the_period_keeps_opensta_times_exact_to_a_picosecond() {
        // OpenSTA holds times in single precision: the step of a time near the period must
        // stay below the 1 ps that the columns compare. In seconds (the larger step of the
        // two units) it is 116 ps at 1000000 ns and 0.91 ps at 10000 ns.
        let s = (CLOCK_PERIOD * 1e-9) as f32;
        let step_ns = (f64::from(f32::from_bits(s.to_bits() + 1)) - f64::from(s)) * 1e9;
        assert!(step_ns < 1e-3, "{step_ns} ns");
    }

    #[test]
    fn multi_line_commands_are_rewritten_whole() {
        let sdc = "set clk_period 1500\ncreate_clock -name c -period $clk_period [get_ports clk]\n\
                   set_input_delay 100 -clock c [get_ports {\n  a\n  b\n}]\n\
                   # a comment with { brace\n\
                   set_driving_cell -lib_cell INVx1_ASAP7_75t_R -pin Y [get_ports {\n  a\n  b\n}]\n\
                   set_case_analysis 0 [get_ports {\n  a\n  b\n}]\n\
                   set_output_delay 100 -clock c \\\n  [get_ports z]\n";
        assert_eq!(commands(sdc).len(), 7);
        let t = with_zero_io_delays(&with_period(sdc, 1000.0).unwrap());
        assert!(
            t.contains("set_input_delay 0 -clock c [get_ports {\n  a\n  b\n}]"),
            "{t}"
        );
        assert!(
            t.contains("set_output_delay 0 -clock c \\\n  [get_ports z]"),
            "{t}"
        );
        assert!(
            t.contains("set_case_analysis 0 [get_ports {\n  a\n  b\n}]"),
            "{t}"
        );
        // No port name is left on a line of its own, and the copy reads without a diagnostic.
        let (cs, diags) = sc_io::sdc::read(t.as_bytes(), "t.sdc").unwrap();
        assert!(
            diags.iter().all(|d| d.code().as_str() != "SDC0004"),
            "{diags:?}"
        );
        let (all, _) = sc_io::sdc::read(sdc.as_bytes(), "o.sdc").unwrap();
        assert_eq!(cs.len(), all.len(), "{cs:?}");
    }

    #[test]
    fn the_asap7_copy_keeps_the_driving_cells_and_sets_the_period_in_ps() {
        let sdc = "set clk_period 1000\ncreate_clock -name c -period $clk_period [get_ports clk]\n\
                   set_input_delay 100 -clock c [get_ports a]\n\
                   set_driving_cell -lib_cell INVx1_ASAP7_75t_R -pin Y [get_ports a]\n\
                   set_load 1.0 [all_outputs]\n";
        let asap7 = SdcUnits {
            time_ns: 0.001,
            cap_pf: 0.001,
            reference: None,
        };
        let t = timed_text(sdc, CLOCK_PERIOD, &asap7).unwrap();
        assert!(t.contains("set clk_period 10000000\n"), "{t}");
        assert!(
            t.contains("set_driving_cell -lib_cell INVx1_ASAP7_75t_R"),
            "{t}"
        );
        assert!(t.contains("set_input_delay 0 -clock c"), "{t}");
        assert!(t.contains("set_load 1.0 [all_outputs]"), "{t}");
        let r = Reference {
            driving_cell: "inv_1".into(),
            driving_pin: "Y".into(),
            load_rule: LoadRule::FanoutOf {
                input_pin: "A".into(),
                fanout: 4,
            },
            load: 0.0071,
        };
        let hd_units = SdcUnits {
            time_ns: 1.0,
            cap_pf: 1.0,
            reference: Some(&r),
        };
        let hd = timed_text(sdc, CLOCK_PERIOD, &hd_units).unwrap();
        assert!(hd.contains("set clk_period 10000\n"), "{hd}");
        assert!(
            hd.contains("set_driving_cell -lib_cell inv_1 -pin Y [get_ports a]"),
            "{hd}"
        );
        assert!(!hd.contains("INVx1_ASAP7_75t_R"), "{hd}");
        assert!(hd.contains("set_load 0.0071 [all_outputs]"), "{hd}");
        assert!(constraints(&r).contains("4 times the input capacitance of inv_1 pin A"));
    }

    #[test]
    fn the_other_library_units_are_converted_for_a_kit_with_other_units() {
        let sdc = "set clk_period 1000\ncreate_clock -name c -period $clk_period a\n\
                   set_load 1.0 [all_outputs]\n\
                   set_max_capacitance 20 [current_design]\n\
                   set_input_transition -max 20 [get_ports {\n  a\n}]\n\
                   set_clock_uncertainty 50 [get_clocks c]\n\
                   set_false_path -from a\n";
        let units = SdcUnits {
            time_ns: 1.0,
            cap_pf: 1.0,
            reference: None,
        };
        let t = with_kit_units(sdc, &units).unwrap();
        assert!(t.contains("set_load 0.001 [all_outputs]\n"), "{t}");
        assert!(
            t.contains("set_max_capacitance 0.02 [current_design]\n"),
            "{t}"
        );
        assert!(
            t.contains("set_input_transition -max 0.02 [get_ports {\n  a\n}]"),
            "{t}"
        );
        assert!(
            t.contains("set_clock_uncertainty 0.05 [get_clocks c]"),
            "{t}"
        );
        assert!(t.contains("set clk_period 1\n"), "{t}");
        assert!(t.contains("set_false_path -from a\n"), "{t}");
        // A literal period is converted, not replaced.
        let p = with_kit_units("create_clock -name c -period 8000 a\n", &units).unwrap();
        assert_eq!(p, "create_clock -name c -period 8 a\n");
        // The units of the files and no reference: the text as it is.
        let same = SdcUnits {
            time_ns: 0.001,
            cap_pf: 0.001,
            reference: None,
        };
        assert_eq!(with_kit_units(sdc, &same).unwrap(), sdc);
    }

    #[test]
    fn the_kit_constraint_copy_takes_the_period_of_the_variant_in_ps() {
        let sdc = "set clk_period 1000\ncreate_clock -name c -period $clk_period a\n\
                   set_clock_uncertainty 50 [get_clocks c]\n";
        let ns = SdcUnits {
            time_ns: 1.0,
            cap_pf: 1.0,
            reference: None,
        };
        let t = kit_sdc(sdc, &ns, Some(12_500)).unwrap();
        assert!(t.contains("set clk_period 12.5\n"), "{t}");
        assert!(t.contains("set_clock_uncertainty 0.05 "), "{t}");
        // No period: the file's own, converted.
        let t = kit_sdc(sdc, &ns, None).unwrap();
        assert!(t.contains("set clk_period 1\n"), "{t}");
        // The units of the files: written in ps.
        let ps = SdcUnits {
            time_ns: 0.001,
            cap_pf: 0.001,
            reference: None,
        };
        assert!(
            kit_sdc(sdc, &ps, Some(7_000))
                .unwrap()
                .contains("set clk_period 7000\n")
        );
        // A file whose period the copy cannot replace is an error.
        assert!(
            kit_sdc(
                "set clk_period 5\ncreate_clock -waveform {0 1} -period $clk_period a\n",
                &ns,
                Some(1)
            )
            .is_err()
        );
    }

    #[test]
    fn the_other_clocks_keep_their_ratio_to_the_main_clock() {
        let sdc = "set clk_period 500
create_clock -name m -period $clk_period a
\
                   create_clock -name slow -period 8000 b
\
                   create_clock -name same -period $clk_period c
";
        let ns = SdcUnits {
            time_ns: 1.0,
            cap_pf: 1.0,
            reference: None,
        };
        // 500 -> 5000 ps is a factor 10: the 8000 ps clock becomes 80 ns.
        let t = kit_sdc(sdc, &ns, Some(5000)).unwrap();
        assert!(t.contains("set clk_period 5\n"), "{t}");
        assert!(t.contains("-name slow -period 80 b"), "{t}");
        // The harness text keeps the same ratios and zero io delays.
        let d = timed_design_text(sdc, 2000, &ns).unwrap();
        assert!(d.contains("set clk_period 2\n"), "{d}");
        assert!(d.contains("-name slow -period 32 b"), "{d}");
        // The main clock is the `set clk_period` line; a file without one is refused.
        let e = kit_sdc("create_clock -name m -period 500 a\n", &ns, Some(1000)).unwrap_err();
        assert!(e.to_string().contains("no `set clk_period N`"), "{e}");
    }

    #[test]
    fn a_command_with_an_unknown_unit_is_refused() {
        let units = SdcUnits {
            time_ns: 1.0,
            cap_pf: 1.0,
            reference: None,
        };
        let e = with_kit_units("set_max_area 10\n", &units).unwrap_err();
        assert!(format!("{e}").contains("set_max_area"), "{e}");
        for cmd in [
            "set_units -time ps -capacitance fF\n",
            "set_min_pulse_width 5 [get_clocks c]\n",
            "set_voltage 0.7 -object_list x\n",
            "set_annotated_transition 3 x\n",
        ] {
            let e = with_kit_units(cmd, &units).unwrap_err();
            assert!(format!("{e}").contains("may carry"), "{cmd}: {e}");
        }
        // The units of the files and no reference: nothing is read, so nothing is refused.
        let same = SdcUnits {
            time_ns: 0.001,
            cap_pf: 0.001,
            reference: None,
        };
        assert!(with_kit_units("set_units -time ps\n", &same).is_ok());
        // A value that is computed is not a number to scale.
        let e = with_kit_units("set_input_delay [expr 0.2 * 5] -clock c a\n", &units).unwrap_err();
        assert!(format!("{e}").contains("not a plain number"), "{e}");
        let e = with_kit_units(
            "set clk_period 1000\ncreate_clock -period $clk_period a\nset_clock_uncertainty $x 3\n",
            &units,
        )
        .unwrap_err();
        assert!(format!("{e}").contains("not a plain number"), "{e}");
        // A period variable used elsewhere would be scaled twice.
        let e = with_kit_units(
            "set clk_period 1000\ncreate_clock -period $clk_period a\nset_false_path -through $clk_period\n",
            &units,
        )
        .unwrap_err();
        assert!(format!("{e}").contains("period variable"), "{e}");
        let e = with_kit_units("if {1} {\n set_units -time ps\n}\n", &units).unwrap_err();
        assert!(format!("{e}").contains("if with"), "{e}");
        let e = with_kit_units("set_load $x q\n", &units).unwrap_err();
        assert!(format!("{e}").contains("not a plain number"), "{e}");
        assert!(with_kit_units("create_generated_clock -edge_shift 1 2 3\n", &units).is_err());
        let r = Reference {
            driving_cell: "c".into(),
            driving_pin: "Y".into(),
            load_rule: LoadRule::FanoutOf {
                input_pin: "A".into(),
                fanout: 4,
            },
            load: 0.1,
        };
        let with_ref = SdcUnits {
            reference: Some(&r),
            ..units
        };
        let e = with_kit_units(
            "set_driving_cell -lib_cell X -from_pin A -pin Y d\n",
            &with_ref,
        )
        .unwrap_err();
        assert!(format!("{e}").contains("-from_pin"), "{e}");
    }

    #[test]
    fn opensta_reads_every_liberty_file() {
        let libs = [
            PathBuf::from("/a.lib"),
            PathBuf::from("/b.lib"),
            PathBuf::from("/c.lib"),
        ];
        let s = sta_script(
            &libs,
            Path::new("/n.v"),
            "top",
            Path::new("/t.sdc"),
            None,
            None,
        );
        let reads: Vec<&str> = s
            .lines()
            .filter(|l| l.starts_with("read_liberty"))
            .collect();
        assert_eq!(reads.len(), 3, "{s}");
        assert!(s.find("read_liberty /a.lib").unwrap() < s.find("read_verilog").unwrap());
        // No cross endpoint and no design period: only the critical paths.
        assert!(!s.contains("CROSS_") && !s.contains("DESIGN_"), "{s}");
    }

    #[test]
    fn the_script_times_our_endpoint_and_reads_the_design_period_after_the_paths() {
        let s = sta_script(
            &[PathBuf::from("/a.lib")],
            Path::new("/n.v"),
            "top",
            Path::new("/t.sdc"),
            Some("u/r[3]/D"),
            Some(Path::new("/d.sdc")),
        );
        // The bracketed pin is braced, a port is the fallback, and the cross paths come before
        // the second constraint file replaces the periods.
        assert!(s.contains("get_pins -quiet {u/r[3]/D}"), "{s}");
        assert!(s.contains("get_ports -quiet {u/r[3]/D}"), "{s}");
        assert!(s.contains("-to $sc_end"), "{s}");
        let at = |k: &str| s.find(k).unwrap_or_else(|| panic!("{k} in {s}"));
        assert!(at("CRITICAL_END") < at("CROSS_BEGIN"));
        assert!(at("CROSS_END") < at("read_sdc /d.sdc"));
        assert!(at("read_sdc /d.sdc") < at("DESIGN_BEGIN"));
        assert!(at("DESIGN_VIOLATORS") < at("DESIGN_END"));
        assert!(s.contains("-slack_max 0"), "{s}");
        // The table of every endpoint follows, one row per endpoint, with no slack limit.
        assert!(at("DESIGN_END") < at("ENDPOINTS_BEGIN"));
        assert!(at("ENDPOINTS_BEGIN") < at("ENDPOINTS_END"));
        let all = &s[at("ENDPOINTS_BEGIN")..];
        assert!(
            all.contains("-unique_paths_to_endpoint") && !all.contains("-slack_max"),
            "{s}"
        );
        assert_eq!(
            endpoint_block("x\nENDPOINTS_BEGIN\nrows\nENDPOINTS_END\n").unwrap(),
            "\nrows\n"
        );
        assert!(endpoint_block("nothing").is_err());
    }

    #[test]
    fn a_mode_is_read_from_the_report_files() {
        let summary = "Endpoints: 9\nTimed: setup 7, hold 5\n";
        let paths = r#"{"setup":[{"endpoint":"u/q/D","arrival":1234.5,"slack":500.0,"launch":{"clock_time":234.5},"points":[{"name":"clk_i"}]}],"hold":[]}"#;
        let m = parse_mode(summary, paths).unwrap();
        assert!((m.setup_worst.path_delay_ns - 1.0).abs() < 1e-12);
        assert_eq!(m.setup_worst.slack_ns, Some(0.5));
        assert_eq!(m.setup_worst.startpoint.as_deref(), Some("clk_i"));
        assert_eq!(m.setup_worst.endpoint.as_deref(), Some("u/q/D"));
        assert_eq!(m.setup_endpoints, 7);
        assert_eq!(m.async_worst, None);
        assert!(parse_mode("Endpoints: 1\n", paths).is_err());
    }

    /// The tables and the two paths of a real run (cva6, ASAP7, ps): the recovery check of the
    /// group `asynchronous` has the least slack and comes first, the setup check of `clk` second.
    const CVA6: &str = "worst slack max 9865144.0000\nworst slack min 21.5\ntns max 0.0000\nENDPOINTS 5\n\
max_delay/setup group asynchronous\n\nEndpoint  Required  Actual  Slack\n----\n\
ex/asid_reg[0]/SETN (DFFASRHQNx1_ASAP7_75t_R)  9969002.0  103857.9  9865144.0 (MET)\n\
ex/asid_reg[1]/SETN (DFFASRHQNx1_ASAP7_75t_R)  9969002.0  103857.9  9865144.0 (MET)\n\n\
max_delay/setup group clk\n\nEndpoint  Required  Actual  Slack\n----\n\
iss/aes_reg[0]/D (DFFHQNx1_ASAP7_75t_R)  9999728.0  122591.8  9877136.0 (MET)\n\
q_o (output)  10000000.0  4000.0  9996000.0 (MET)\n\
min_delay/hold group clk\n\nEndpoint  Required  Actual  Slack\n----\n\
iss/aes_reg[0]/D (DFFHQNx1_ASAP7_75t_R)  50.0  80.0  30.0 (MET)\n\
CRITICAL_BEGIN\n\
Startpoint: rst_uarch_n_reg (rising edge-triggered flip-flop clocked by clk)\n\
Endpoint: ex/asid_reg[0]\n          (recovery check against rising-edge clock clk)\n\
Path Group: asynchronous\nPath Type: max\n\n    Delay      Time   Description\n----\n\
   0.0000    0.0000   clock clk (rise edge)\n   0.0000    0.0000   clock network delay (ideal)\n\
   0.0000    0.0000 ^ rst_uarch_n_reg/CLK (DFFASRHQNx1_ASAP7_75t_R)\n\
103857.9844 103857.9844 ^ rst_uarch_n_reg/QN (DFFASRHQNx1_ASAP7_75t_R)\n\
   0.0000 103857.9844 ^ ex/asid_reg[0]/SETN (DFFASRHQNx1_ASAP7_75t_R)\n\
          103857.9844   data arrival time\n\n\
10000000.0000 10000000.0000   clock clk (rise edge)\n\
          9969002.0000   data required time\n\
          9969002.0000   data required time\n          -103857.9844   data arrival time\n----\n\
          9865144.0000   slack (MET)\n\n\n\
Startpoint: rst_uarch_n_reg (rising edge-triggered flip-flop clocked by clk)\n\
Endpoint: iss/aes_reg[0]\n          (rising edge-triggered flip-flop clocked by clk)\n\
Path Group: clk\nPath Type: max\n\n    Delay      Time   Description\n----\n\
   0.0000    0.0000   clock clk (rise edge)\n   0.0000    0.0000   clock network delay (ideal)\n\
   0.0000    0.0000 ^ rst_uarch_n_reg/CLK (DFFASRHQNx1_ASAP7_75t_R)\n\
103857.9844 103857.9844 ^ rst_uarch_n_reg/QN (DFFASRHQNx1_ASAP7_75t_R)\n\
16869.2227 120727.2109 v iss/g9583/Y (NOR2x1_ASAP7_75t_R)\n\
   0.0000 122591.8750 v iss/aes_reg[0]/D (DFFHQNx1_ASAP7_75t_R)\n\
          122591.8750   data arrival time\n\n\
10000000.0000 10000000.0000   clock clk (rise edge)\n\
          9999728.0000   data required time\n\
          9999728.0000   data required time\n          -122591.8750   data arrival time\n----\n\
          9877136.0000   slack (MET)\n\n\n\
CRITICAL_END\n";

    #[test]
    fn a_recovery_path_with_the_least_slack_is_not_the_setup_column() {
        let m = parse_sta(CVA6, 0.001).unwrap();
        let s = &m.setup_worst;
        assert_eq!(s.endpoint.as_deref(), Some("iss/aes_reg[0]/D"));
        assert_eq!(s.startpoint.as_deref(), Some("rst_uarch_n_reg"));
        assert!((s.path_delay_ns - 122.591_875).abs() < 1e-9, "{s:?}");
        assert!((s.slack_ns.unwrap() - 9877.136).abs() < 1e-6);
        let a = m.async_worst.as_ref().unwrap();
        assert_eq!(a.endpoint.as_deref(), Some("ex/asid_reg[0]/SETN"));
        assert!((a.path_delay_ns - 103.857_984_4).abs() < 1e-9, "{a:?}");
        assert!((a.slack_ns.unwrap() - 9865.144).abs() < 1e-6);
        // The endpoints of the group `asynchronous` are not setup endpoints: the flop pin and the
        // port of the group `clk`.
        assert_eq!(m.setup_endpoints, 2);
    }

    #[test]
    fn the_opensta_output_gives_the_setup_path_with_the_least_slack() {
        let text = "worst slack max 1.0\nworst slack min 0.5\ntns max 0.0\nENDPOINTS 3\n\
            CRITICAL_BEGIN\nStartpoint: a (input port)\n0.0 0.0 clock c (rise edge)\nEndpoint: b (output port)\n\
            3.0 data arrival time\n-3.0 data arrival time\n9.0 slack (MET)\n\
            Startpoint: c (flop)\n10.0 10.0 clock c (fall edge)\nEndpoint: d (flop)\n15.5 data arrival time\n-15.5 data arrival time\n2.0 slack (MET)\n\
            CRITICAL_END\n";
        let m = parse_sta(text, 1.0).unwrap();
        assert_eq!(m.setup_worst.startpoint.as_deref(), Some("c"));
        // No pin line: the endpoint of the header.
        assert_eq!(m.setup_worst.endpoint.as_deref(), Some("d"));
        assert!((m.setup_worst.path_delay_ns - 5.5).abs() < 1e-12);
        assert_eq!(m.async_worst, None);
        // A library in ps: the same numbers are ps.
        let ps = parse_sta(text, 0.001).unwrap();
        assert!((ps.setup_worst.path_delay_ns - 0.0055).abs() < 1e-15);
        assert!(parse_sta("nothing", 1.0).is_err());
    }

    #[test]
    fn the_cross_delta_is_relative_to_the_timer_that_chose_the_endpoint() {
        // 122.589 against 122.5918: 2.3e-5, within the threshold.
        let c = CrossPath::new("a/D", 122.589, 122.5918);
        assert!((c.delta_ns - 0.0028).abs() < 1e-9);
        assert!((c.delta_relative - 2.284e-5).abs() < 1e-7, "{c:?}");
        assert!(c.agrees);
        assert_eq!(c.path_delay_ns, 122.5918);
        // 1 percent: disagrees; the sign of the delta is kept.
        let d = CrossPath::new("a/D", 100.0, 99.0);
        assert!((d.delta_ns + 1.0).abs() < 1e-12);
        assert!((d.delta_relative - 0.01).abs() < 1e-12);
        assert!(!d.agrees);
        // At the threshold it agrees; just above it does not.
        assert!(CrossPath::new("a", 1000.0, 1001.0).agrees);
        assert!(!CrossPath::new("a", 1000.0, 1001.01).agrees);
        // A zero delay on one side: equal agrees, unequal never does.
        assert!(CrossPath::new("a", 0.0, 0.0).agrees);
        assert!(!CrossPath::new("a", 0.0, 1e-9).agrees);
    }

    #[test]
    fn our_endpoint_is_timed_in_opensta_by_its_setup_path() {
        // The `-to` report of a flop pin: one setup path (the recovery check would be another pin).
        let text = format!(
            "{CVA6}CROSS_BEGIN\nStartpoint: rst_uarch_n_reg (rising edge-triggered flip-flop clocked by clk)\n\
Endpoint: iss/aes_reg[0]\n          (rising edge-triggered flip-flop clocked by clk)\nPath Group: clk\n\
   0.0000    0.0000   clock clk (rise edge)\n\
   0.0000    0.0000 v iss/aes_reg[0]/D (DFFHQNx1_ASAP7_75t_R)\n\
          122591.8750   data arrival time\n\
          9877136.0000   slack (MET)\nCROSS_END\n"
        );
        let c = parse_sta_cross(&text, 0.001, "iss/aes_reg[0]/D", 122.5918).unwrap();
        assert_eq!(c.endpoint, "iss/aes_reg[0]/D");
        assert!((c.path_delay_ns - 122.591_875).abs() < 1e-9);
        assert!(c.agrees, "{c:?}");
        // A pin that OpenSTA does not know.
        let nf = "CROSS_BEGIN\nCROSS_NOT_FOUND\nCROSS_END\n";
        let e = parse_sta_cross(nf, 0.001, "x/D", 1.0).unwrap_err();
        assert!(format!("{e:#}").contains("no pin or port x/D"), "{e:#}");
        let none = "CROSS_BEGIN\nCROSS_END\n";
        let e = parse_sta_cross(none, 0.001, "x/D", 1.0).unwrap_err();
        assert!(format!("{e:#}").contains("no setup path to x/D"), "{e:#}");
    }

    #[test]
    fn our_timer_times_the_endpoint_of_opensta() {
        let out = r#"{"check":"setup","paths":[{"endpoint":"x/D","slack":5.0,"arrival":1500.0,"launch":{"clock_time":500.0},"points":[{"name":"a"}]}]}"#;
        // The log has diagnostics around the object.
        let log = format!(
            "note[TIM0215]: a\n   |\n{}\nwarning: b\n",
            out.replace("{\"check", "{\n\"check")
        );
        let c = cross_in_ours(&log, "x/D", 1.0).unwrap();
        assert!((c.path_delay_ns - 1.0).abs() < 1e-12);
        assert!(c.agrees);
        let c = cross_in_ours(&log, "x/D", 2.0).unwrap();
        assert!((c.delta_ns + 1.0).abs() < 1e-12 && !c.agrees, "{c:?}");
        assert!(cross_in_ours("{\n\"paths\": []}", "x/D", 1.0).is_err());
        assert!(cross_in_ours("nothing", "x/D", 1.0).is_err());
    }

    #[test]
    fn tns_wns_and_violators_are_read_from_both_timers() {
        // Ours: the `(total) all` row of `summary.txt`, in ps.
        let summary = "Endpoints: 4\nTimed: setup 4, hold 4\n\nSetup\nGroup    Class  WNS (ps)  TNS (ps)  Violators\n\
clk      all    -225.3177  -237.4241  2\n(total)  all    -225.3177  -237.4241  2\n\nHold\nGroup Class WNS TNS Violators\n\
(total)  all    21.5  0.0  0\n";
        let d = parse_design_period(summary, 0.3).unwrap();
        assert_eq!(d.period_ns, 0.3);
        assert!((d.wns_ns + 0.225_317_7).abs() < 1e-12);
        assert!((d.tns_ns + 0.237_424_1).abs() < 1e-12);
        assert_eq!(d.violating_endpoints, 2);
        assert!(parse_design_period("Endpoints: 1\n", 1.0).is_err());
        // OpenSTA: the worst slack of each group, then the endpoints with a negative slack.
        // The group `asynchronous` (recovery) is left out, an endpoint in two groups counts once
        // with its worst slack.
        let text = "DESIGN_BEGIN\n\
max_delay/setup group asynchronous\n\nEndpoint Required Actual Slack\n----\n\
f1/RESET_B (dfrtp)  0.5283  0.0000  -9.0000 (VIOLATED)\n\n\
max_delay/setup group clk\n\nEndpoint Required Actual Slack\n----\n\
f2/D (dfrtp)  0.1841  0.4094  -0.2253 (VIOLATED)\n\
DESIGN_VIOLATORS\n\
max_delay/setup group asynchronous\n\nEndpoint Required Actual Slack\n----\n\
f1/RESET_B (dfrtp)  0.5283  0.0000  -9.0000 (VIOLATED)\n\n\
max_delay/setup group clk\n\nEndpoint Required Actual Slack\n----\n\
f2/D (dfrtp)  0.1841  0.4094  -0.2253 (VIOLATED)\n\
q (output)  0.3000  0.3121  -0.0121 (VIOLATED)\n\
max_delay/setup group gated\n\nEndpoint Required Actual Slack\n----\n\
q (output)  0.3000  0.3500  -0.0500 (VIOLATED)\n\
DESIGN_END\n";
        let d = parse_sta_design(text, 1.0, 0.3).unwrap();
        assert!((d.wns_ns + 0.2253).abs() < 1e-12, "{d:?}");
        assert!((d.tns_ns + 0.2753).abs() < 1e-12, "{d:?}");
        assert_eq!(d.violating_endpoints, 2);
        // Units: a library in ps.
        let ps = parse_sta_design(text, 0.001, 0.3).unwrap();
        assert!((ps.tns_ns + 0.000_275_3).abs() < 1e-15);
        // No violators: WNS is the least slack of the groups and TNS is 0.
        let ok = "DESIGN_BEGIN\nmax_delay/setup group clk\n\nEndpoint Required Actual Slack\n----\n\
f2/D (dfrtp)  0.1841  0.1  0.0841 (MET)\nDESIGN_VIOLATORS\nDESIGN_END\n";
        let d = parse_sta_design(ok, 1.0, 1.0).unwrap();
        assert_eq!((d.tns_ns, d.violating_endpoints), (0.0, 0));
        assert!((d.wns_ns - 0.0841).abs() < 1e-12);
        assert!(parse_sta_design("nothing", 1.0, 1.0).is_err());
    }

    #[test]
    fn a_recorded_timer_from_before_setup_worst_still_loads() {
        let old = r#"{"critical_path_ns": 3.5, "startpoint": "a", "endpoint": "b", "timed_endpoints": 9}"#;
        let m: ModeTiming = serde_json::from_str(old).unwrap();
        assert_eq!(m.setup_worst.path_delay_ns, 3.5);
        assert_eq!(m.setup_worst.slack_ns, None);
        assert_eq!(m.setup_worst.startpoint.as_deref(), Some("a"));
        assert_eq!(m.setup_endpoints, 9);
        // It is written in the new form and reads back.
        let again: ModeTiming = serde_json::from_str(&serde_json::to_string(&m).unwrap()).unwrap();
        assert_eq!(again, m);
        // Unknown fields and a mix of the two forms are errors.
        assert!(
            serde_json::from_str::<ModeTiming>(
                r#"{"critical_path_ns": 1, "x": 1, "timed_endpoints": 1}"#
            )
            .is_err()
        );
        assert!(serde_json::from_str::<ModeTiming>(r#"{"critical_path_ns": 1, "timed_endpoints": 1, "setup_worst": {"path_delay_ns": 1, "startpoint": null, "endpoint": null}}"#).is_err());
        assert!(serde_json::from_str::<ModeTiming>(r#"{"critical_path_ns": 1}"#).is_err());
        // A row of a file from before keeps its other fields.
        let row: TimingRow = serde_json::from_str(
            r#"{"clock_period_ns": 1e6, "constraints": "c", "opensta": {"critical_path_ns": 2.0, "startpoint": null, "endpoint": null, "timed_endpoints": 1}}"#,
        )
        .unwrap();
        assert_eq!(row.opensta.unwrap().setup_worst.path_delay_ns, 2.0);
        assert!(row.cross.is_none());
    }

    #[test]
    fn the_design_flow_differs_from_the_first_flow_only_in_the_constraints_and_the_report() {
        let libs = [PathBuf::from("/a.sclib")];
        let a = flow_text(&libs, Path::new("/n.v"), Path::new("/p.sdc"), "r").unwrap();
        let d = flow_text(&libs, Path::new("/n.v"), Path::new("/d.sdc"), "r-design").unwrap();
        let c = cross_flow_text(&libs, Path::new("/n.v"), Path::new("/p.sdc"), "u/r[3]/D").unwrap();
        // The cross flow repeats the steps of the first flow up to the flat view, so it can
        // resume there; the design flow repeats those up to the netlist.
        let upto = |t: &str, step: &str| {
            t.split(&format!("path = \"{step}\""))
                .next()
                .unwrap()
                .to_owned()
        };
        assert_eq!(upto(&a, "constraints"), upto(&d, "constraints"));
        assert_ne!(a, d);
        // The report of the design run walks no path; with the option it writes the endpoint
        // slacks file.
        let many =
            flow_text_design(&libs, Path::new("/n.v"), Path::new("/d.sdc"), "r", true).unwrap();
        let none =
            flow_text_design(&libs, Path::new("/n.v"), Path::new("/d.sdc"), "r", false).unwrap();
        for t in [&many, &none] {
            assert!(
                t.contains("paths_txt = false") && t.contains("paths_json = false"),
                "{t}"
            );
            assert!(t.contains("summary = true"), "{t}");
        }
        assert!(many.contains("endpoint_slacks = \"setup\""), "{many}");
        assert!(none.contains("endpoint_slacks = \"none\""), "{none}");
        assert!(
            d.contains("paths_json = true") && d.contains("endpoint_slacks = \"none\""),
            "{d}"
        );
        assert!(d.contains("/d.sdc") && !d.contains("/p.sdc"));
        assert_eq!(upto(&c, "cross"), upto(&a, "report"));
        assert!(c.contains("timing.paths") && c.contains("u/r[3]/D"), "{c}");
        assert!(
            c.contains("\"check\":\"setup\"") || c.contains("check = \"setup\""),
            "{c}"
        );
    }
}
