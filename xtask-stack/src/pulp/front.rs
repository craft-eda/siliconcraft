//! The front of the corpus: achieved period, front area, one judge for both flows, the
//! hypervolume of a front, the search of the minimum period and the stored front.
//!
//! The judge reads a DEF with `OpenROAD`, estimates the placement parasitics with the platform
//! RC and times it with `OpenSTA` under the constraint text of the run (ideal clocks), so both
//! flows are timed by the same tool on the same text. The achieved period of a design at a
//! target period T is `T x max over setup paths p of (1 - slack_p / window_p)`, where
//! `window_p` is the launch-to-capture separation of the path: for one clock and full-cycle
//! paths it is `T - WNS`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::synth_area::LibCells;

/// The stored fronts live in a folder of this prefix (plus the kit) below `bench/results/corpus`.
pub(crate) const STORE_PREFIX: &str = "front-";

/// The reference point factor of the hypervolume: 1.1 times the largest target of both flows and
/// 1.1 times the largest area of both flows.
pub(crate) const REFERENCE_FACTOR: f64 = 1.1;

/// The most runs of the search of a minimum period before its bisection converges (the step down
/// from the relaxed period needs up to 9 on the corpus, the bisection 3 to 4).
pub(crate) const MAX_SEARCH_RUNS: usize = 16;

/// The most runs of the search for the best achieved period after the minimum converged.
pub(crate) const BEST_EXTRA_RUNS: usize = 4;

/// An extra run of the best-period search that gains less than this share of the best achieved
/// period so far ends the search (the tolerance of the bisection of the minimum).
pub(crate) const BEST_GAIN: f64 = 0.01;

// ---------------------------------------------------------------------------------------
// Achieved period

/// One setup path: its endpoint, its launch and capture edge, its slack and its window, in ps.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PathSlack {
    pub endpoint: String,
    /// Launch and capture edge, each `<clock> <rise|fall>`.
    pub launch_capture: (String, String),
    pub slack_ps: f64,
    pub window_ps: f64,
}

/// The achieved period of a design timed at `period_ps`: the largest over the paths of
/// `T - slack x T / window`. A path with a window that is not above 0 or a slack that is not
/// finite is not a constrained path. `None` when no path is constrained: the design has no
/// constrained endpoint (never 0 and never T).
pub(crate) fn achieved_period_ps(period_ps: f64, paths: &[PathSlack]) -> Option<f64> {
    paths
        .iter()
        .filter(|p| p.window_ps > 0.0 && p.slack_ps.is_finite() && p.window_ps.is_finite())
        .map(|p| period_ps - p.slack_ps * period_ps / p.window_ps)
        .reduce(f64::max)
}

/// The setup figures of a design timed at `period_ps`: the worst slack (clipped at 0), the total
/// negative slack and the number of violating endpoints, from the worst path per endpoint. A
/// slack is scaled like the achieved period: `slack x T / window`, the slack of a full-cycle path
/// of the same period.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct SetupFigures {
    /// The worst slack in ps, at most 0.
    pub wns_ps: f64,
    /// The sum over the endpoints of their negative worst slack in ps, at most 0.
    pub tns_ps: f64,
    /// The endpoints with a negative worst slack.
    pub violators: u64,
}

/// The [`SetupFigures`] of `paths`; a path that is not constrained (see [`achieved_period_ps`])
/// is no path. `None` when no path is constrained.
pub(crate) fn setup_figures(period_ps: f64, paths: &[PathSlack]) -> Option<SetupFigures> {
    let mut worst: std::collections::BTreeMap<&str, f64> = std::collections::BTreeMap::new();
    for p in paths
        .iter()
        .filter(|p| p.window_ps > 0.0 && p.slack_ps.is_finite() && p.window_ps.is_finite())
    {
        let s = p.slack_ps * period_ps / p.window_ps;
        let e = worst.entry(p.endpoint.as_str()).or_insert(s);
        if s < *e {
            *e = s;
        }
    }
    if worst.is_empty() {
        return None;
    }
    let wns = worst
        .values()
        .copied()
        .fold(f64::INFINITY, f64::min)
        .min(0.0);
    let neg = worst.values().filter(|s| **s < 0.0);
    Some(SetupFigures {
        wns_ps: wns,
        tns_ps: neg.clone().sum(),
        violators: neg.count() as u64,
    })
}

/// The setup paths of the text of `report_checks -path_delay max -format full` (times in ps,
/// `set_cmd_units -time ps`): the worst path per endpoint and edge pair. A recovery or removal
/// check is not an endpoint and is dropped. The window of a path is the time of the first clock
/// edge line after `data arrival time` minus the time of the first clock edge line of the
/// path.
///
/// # Errors
/// A path block that has an endpoint and no slack, or no launch or capture edge.
pub(crate) fn parse_paths(report: &str) -> Result<Vec<PathSlack>> {
    let mut worst: BTreeMap<(String, String, String), PathSlack> = BTreeMap::new();
    for block in report.split("Startpoint:").skip(1) {
        let Some(endpoint) = block.lines().find_map(|l| {
            l.trim()
                .strip_prefix("Endpoint:")
                .and_then(|r| r.split_whitespace().next())
        }) else {
            continue;
        };
        if block.contains("recovery time") || block.contains("removal time") {
            continue;
        }
        let mut launch: Option<(String, f64)> = None;
        let mut capture: Option<(String, f64)> = None;
        let mut slack = None;
        let mut after_arrival = false;
        for l in block.lines() {
            let t = l.trim();
            if t.contains("data arrival time") {
                after_arrival = true;
            }
            if let Some(e) = edge_line(t) {
                if after_arrival {
                    capture.get_or_insert(e);
                } else {
                    launch.get_or_insert(e);
                }
            }
            if let Some(s) = slack_line(t) {
                slack = Some(s);
            }
        }
        let slack = slack.with_context(|| format!("the path to {endpoint} has no slack line"))?;
        let launch =
            launch.with_context(|| format!("the path to {endpoint} has no launch clock edge"))?;
        let capture =
            capture.with_context(|| format!("the path to {endpoint} has no capture clock edge"))?;
        let p = PathSlack {
            endpoint: endpoint.to_owned(),
            launch_capture: (launch.0.clone(), capture.0.clone()),
            slack_ps: slack,
            window_ps: capture.1 - launch.1,
        };
        let key = (endpoint.to_owned(), launch.0, capture.0);
        match worst.get(&key) {
            Some(q) if q.slack_ps <= p.slack_ps => {}
            _ => {
                worst.insert(key, p);
            }
        }
    }
    Ok(worst.into_values().collect())
}

/// `   10.00   10.00   clock clk (rise edge)`: the edge (`clk rise`) and its time.
fn edge_line(t: &str) -> Option<(String, f64)> {
    let w: Vec<&str> = t.split_whitespace().collect();
    let [_, time, "clock", clk, edge, ..] = w.as_slice() else {
        return None;
    };
    let edge = edge.strip_prefix('(')?;
    if w.get(5).copied() != Some("edge)") {
        return None;
    }
    Some((format!("{clk} {edge}"), time.parse().ok()?))
}

/// `   -0.30   slack (VIOLATED)`.
fn slack_line(t: &str) -> Option<f64> {
    let w: Vec<&str> = t.split_whitespace().collect();
    let [v, "slack", s] = w.as_slice() else {
        return None;
    };
    (s.starts_with('(')).then_some(())?;
    v.parse().ok()
}

// ---------------------------------------------------------------------------------------
// Area

/// One instance of a DEF with the Liberty area of its cell.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct InstArea {
    pub name: String,
    pub area_um2: f64,
    /// The cell has at least one output pin; taps, fillers and decoupling cells have none.
    pub has_output: bool,
}

/// The cells of a Liberty text that have an output pin (a pin group with `direction : output`).
pub(crate) fn liberty_output_cells(lib: &str, out: &mut BTreeSet<String>) {
    let mut current: Option<String> = None;
    for l in lib.lines() {
        let t = l.trim();
        if t.strip_prefix("cell")
            .is_some_and(|r| r.trim_start().starts_with('('))
        {
            current = t
                .split_once('(')
                .and_then(|(_, r)| r.split(')').next())
                .map(|n| n.trim().trim_matches('"').to_owned());
            continue;
        }
        if let Some(rest) = t.strip_prefix("direction")
            && let Some(v) = rest.trim_start().strip_prefix(':')
            && v.trim().trim_end_matches(';').trim().trim_matches('"') == "output"
            && let Some(c) = &current
        {
            out.insert(c.clone());
        }
    }
}

/// The cells with an output pin of the Liberty files.
pub(crate) fn liberty_files_outputs(files: &[PathBuf]) -> Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for f in files {
        let text =
            std::fs::read_to_string(f).with_context(|| format!("cannot read {}", f.display()))?;
        liberty_output_cells(&text, &mut out);
    }
    Ok(out)
}

/// The instances of the `COMPONENTS` section of a DEF text with the area of their cell. A master
/// without a Liberty cell has no area and no output.
///
/// # Errors
/// No `COMPONENTS` section, or a statement that is not `- name master ...`.
pub(crate) fn def_instances(
    def: &str,
    libs: &LibCells,
    outputs: &BTreeSet<String>,
) -> Result<Vec<InstArea>> {
    let start = def
        .lines()
        .position(|l| l.trim_start().starts_with("COMPONENTS "))
        .context("the DEF has no COMPONENTS")?;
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
        bail!("the DEF has no END COMPONENTS");
    }
    let mut out = Vec::new();
    for stmt in text.split(';') {
        let w: Vec<&str> = stmt.split_whitespace().collect();
        if w.is_empty() {
            continue;
        }
        let ["-", name, master, ..] = w.as_slice() else {
            bail!(
                "a COMPONENTS statement that is not `- name master`: {}",
                w.join(" ")
            );
        };
        out.push(InstArea {
            name: (*name).to_owned(),
            area_um2: libs.get(*master).map_or(0.0, |c| c.area),
            has_output: outputs.contains(*master),
        });
    }
    Ok(out)
}

/// The front area: the Liberty area of the instances with an output pin, without the `excluded`
/// names (clock-tree cells and, on the ORFS side, the hold buffers of its CTS stage).
pub(crate) fn front_area_um2(insts: &[InstArea], excluded: &BTreeSet<String>) -> f64 {
    insts
        .iter()
        .filter(|i| i.has_output && !excluded.contains(&i.name))
        .map(|i| i.area_um2)
        .sum()
}

// ---------------------------------------------------------------------------------------
// The judge

/// One point of a front: a flow at one target period.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct FrontPoint {
    /// The target period of the run, in ps.
    pub period_ps: u64,
    /// The achieved period in ps; absent when no endpoint is constrained.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub achieved_ps: Option<f64>,
    pub area_um2: f64,
    /// The overflow of the global route at the measuring point, in um of demand over capacity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overflow: Option<f64>,
}

/// What the judge read from one DEF.
#[derive(Debug, Clone, Default)]
pub(crate) struct Judged {
    pub paths: Vec<PathSlack>,
    /// The instances that drive a net of the clock network and are combinational cells.
    pub clock_cells: BTreeSet<String>,
    /// The hold buffers (`hold<N>` instances) of the CTS stage repair of the other flow.
    pub hold_buffers: BTreeSet<String>,
    /// The counts of the max slew, max capacitance and max fanout violations, as the timer of the
    /// judge counts them; absent when the judge did not print them.
    pub drv: Option<[u64; 3]>,
    /// The total power in W of the judge's `report_power`; absent when it did not print it.
    pub power_w: Option<f64>,
    /// The messages of the Tcl `catch` around the counts and the power report, in print order.
    pub notes: Vec<String>,
    /// The register and latch pins no clock reaches (`check_setup -no_clock`); 0 when the judge
    /// printed no such line or no clock is defined.
    pub unclocked_pins: u64,
}

/// What the power of the judge assumes: it is a stated setting, not a measured activity.
pub(crate) const POWER_ACTIVITY: &str = "report_power of the judge's timer on the placed DEF: no activity file; the input ports take the input defaults (0.1 transitions per cycle, duty 0.5), the output of every flop takes density 0.01 per ns (0.00001 per ps) and duty 0.5 (set_power_activity), so no activity is propagated through registers, and the rest is propagated through the combinational cells; ideal clocks, placement parasitics";

/// The time unit of the commands of the judge (`set_cmd_units -time ps`) in ns.
const JUDGE_TIME_UNIT_NS: f64 = 0.001;

/// The files the judge reads.
pub(crate) struct Judge {
    pub openroad: PathBuf,
    pub files: crate::pulp::openroad::OrFiles,
}

const MARK_CLK: &str = "SC_FRONT_CLK ";
const MARK_HOLD: &str = "SC_FRONT_HOLD ";
/// The line of the clock section per clock: name, register clock pins, smallest, median and
/// largest latency and the worst slew, in ps. A clock with no register clock pin has the name and
/// the count 0 only.
const MARK_CLK_LAT: &str = "SC_CLOCK_LAT ";
const MARK_SKEW_BEGIN: &str = "SC_CLOCK_SKEW_BEGIN";
const MARK_SKEW_END: &str = "SC_CLOCK_SKEW_END";
const MARK_CLOCKS: &str = "SC_FRONT_CLOCKS ";
/// The line the judge prints for each generated clock of the constraints: its name and the
/// number of pins it is defined on.
const MARK_GENCLK: &str = "SC_FRONT_GENCLK ";
/// The line `check_setup -no_clock` of `OpenSTA` prints for register and latch clock pins that
/// no clock reaches: `Warning: There are 12 unclocked register/latch pins.`
const UNCLOCKED_TEXT: &str = "unclocked register/latch pin";
/// The line the judge prints for the design-rule violation counts: slew, capacitance, fanout.
const MARK_DRV: &str = "SC_FRONT_DRV ";
/// The message of a failed count or power report.
const MARK_DRV_ERR: &str = "SC_FRONT_DRV_ERR ";
const MARK_POWER_ERR: &str = "SC_FRONT_POWER_ERR ";
const MARK_POWER_BEGIN: &str = "SC_FRONT_POWER_BEGIN";
const MARK_POWER_END: &str = "SC_FRONT_POWER_END";
const MARK_BEGIN: &str = "SC_FRONT_PATHS_BEGIN";
const MARK_END: &str = "SC_FRONT_PATHS_END";

/// The Tcl that prints the clock-network cells and the hold buffers of the design: for each
/// instance with an output on a net of the clock network, `SC_FRONT_CLK <name> <master>`, and
/// for each `hold<N>` instance, `SC_FRONT_HOLD <name>`.
const CLOCK_CELLS_TCL: &str = r#"proc sc_key {n} { return [string map [list "\\" ""] $n] }
set clknets [dict create]
foreach n [sta::find_all_clk_nets] { dict set clknets [sc_key [$n getName]] 1 }
foreach inst [[ord::get_db_block] getInsts] {
  set name [$inst getName]
  if {[regexp {^hold[0-9]+$} $name]} { puts "SC_FRONT_HOLD $name" }
  foreach it [$inst getITerms] {
    if {![$it isOutputSignal]} { continue }
    set n [$it getNet]
    if {$n ne "NULL" && [dict exists $clknets [sc_key [$n getName]]]} {
      puts "SC_FRONT_CLK $name [[$inst getMaster] getName]"
      break
    }
  }
}
"#;

impl Judge {
    /// The Tcl of the judge: the files, the constraint text `sdc` at its own period, ideal
    /// clocks, the placement parasitics, the clock-network cells, the hold buffers and the setup
    /// paths. Recovery and removal checks are off: they are not endpoints.
    pub(crate) fn script(&self, def: &Path, sdc: &Path, generated: &[String]) -> String {
        let mut t = crate::pulp::openroad::or_read(&self.files, def, sdc);
        // The calculator is pinned, so a new default of OpenSTA cannot move the judge: `bench
        // timing-correlate --stages` checks that the default is this one.
        let _ = writeln!(
            t,
            "set_delay_calculator {}",
            crate::timing::stage_bench::JUDGE_CALCULATOR
        );
        t.push_str(
            "set sta_recovery_removal_checks_enabled 0\n\
             set_cmd_units -time ps\n\
             estimate_parasitics -placement\n\
             puts \"SC_FRONT_CLOCKS [llength [all_clocks]]\"\n\
             if {[llength [all_clocks]] > 0} { check_setup -no_clock }\n",
        );
        t.push_str(CLOCK_CELLS_TCL);
        // The source pins of each generated clock of the constraints: a clock that sits on no pin
        // or on several is not the clock the constraint file means.
        for c in generated {
            let _ = writeln!(
                t,
                "set n 0\ncatch {{ set n [llength [get_property [get_clocks {c}] sources]] }}\nputs \"{MARK_GENCLK}{c} $n\""
            );
        }
        // The activity is set, not propagated through the registers (that propagation does not
        // converge and moves the total with one register of the netlist).
        let power_setup = format!(
            "{}{}",
            crate::timing::correlate::input_activity_tcl(),
            crate::timing::correlate::registers_tcl(JUDGE_TIME_UNIT_NS)
        );
        // The violation counts, the violating pins of the slew and capacitance limits and the power of the placed design, with the same parasitics.
        let _ = writeln!(
            t,
            "if {{[catch {{ puts \"{MARK_DRV}[sta::max_slew_violation_count] [sta::max_capacitance_violation_count] [sta::max_fanout_violation_count]\" }} msg]}} {{ puts \"{MARK_DRV_ERR}$msg\" }}\n\
             if {{[catch {{ report_check_types -max_slew -max_capacitance -violators -digits 3 }} msg]}} {{ puts \"{MARK_DRV_ERR}$msg\" }}\n\
             puts \"{MARK_POWER_BEGIN}\"\n\
             if {{[catch {{ {power_setup} report_power }} msg]}} {{ puts \"{MARK_POWER_ERR}$msg\" }}\n\
             puts \"{MARK_POWER_END}\""
        );
        let _ = writeln!(t, "puts \"{MARK_BEGIN}\"");
        // One query per (launch clock, launch edge, capture clock, capture edge): the worst
        // path per endpoint of that pair, so no count of paths of another pair can push it out.
        t.push_str(
            r"foreach launch [all_clocks] {
  foreach capture [all_clocks] {
    foreach le {rise fall} {
      foreach ce {rise fall} {
        report_checks -path_delay max -${le}_from $launch -${ce}_to $capture -group_path_count 100000000 -endpoint_path_count 1 -format full -digits 3
      }
    }
  }
}
",
        );
        let _ = writeln!(t, "puts \"{MARK_END}\"");
        t
    }

    /// The Tcl of the clock section of the judge, for a DEF that has a clock tree: the files, the
    /// constraint text, every clock that has a source propagated, the placement parasitics, the
    /// clock-network cells, and per clock the latency (`arrival_max_rise` at the register clock
    /// pins: smallest, median, largest) and the worst slew at those pins. The latency of a pin is
    /// its arrival less the time of the source edge it follows: the rise edge of the waveform, or
    /// the fall edge for a pin behind an inversion (its fall arrival comes before its rise
    /// arrival). A clock with no register clock pin prints its count 0 and nothing else;
    /// a property or a report that fails fails the judge. `report_clock_skew` follows, between
    /// its own markers.
    pub(crate) fn clock_script(&self, def: &Path, sdc: &Path) -> String {
        let mut t = crate::pulp::openroad::or_read(&self.files, def, sdc);
        let _ = writeln!(
            t,
            "set_delay_calculator {}",
            crate::timing::stage_bench::JUDGE_CALCULATOR
        );
        t.push_str(
            "set sta_recovery_removal_checks_enabled 0\n\
             set_cmd_units -time ps\n\
             foreach clk [all_clocks] {\n  \
               if {[llength [get_property $clk sources]] > 0} { set_propagated_clock $clk }\n}\n\
             estimate_parasitics -placement\n",
        );
        t.push_str(CLOCK_CELLS_TCL);
        let _ = write!(
            t,
            r#"foreach clk [all_clocks] {{
  if {{[llength [get_property $clk sources]] == 0}} {{ continue }}
  set pins [all_registers -clock $clk -edge_triggered -clock_pins]
  if {{[llength $pins] == 0}} {{ puts "{MARK_CLK_LAT}[get_name $clk] 0"; continue }}
  if {{![$clk waveform_valid]}} {{ error "the clock [get_name $clk] has register clock pins and no waveform" }}
  set wf [$clk waveform]
  set rise [expr {{[lindex $wf 0] * 1e12}}]
  set fall [expr {{[lindex $wf 1] * 1e12}}]
  set arr {{}}
  set slew ""
  foreach pin $pins {{
    set r [get_property $pin arrival_max_rise]
    set f [get_property $pin arrival_max_fall]
    if {{$r eq "" || $f eq ""}} {{ continue }}
    if {{($f - $r) * ($fall - $rise) >= 0}} {{
      lappend arr [expr {{$r - $rise}}]
    }} else {{
      lappend arr [expr {{$r - $fall}}]
    }}
    set s [get_property $pin slew_max]
    if {{$s ne "" && ($slew eq "" || $s > $slew)}} {{ set slew $s }}
  }}
  if {{[llength $arr] == 0 || $slew eq ""}} {{ error "the clock [get_name $clk] has no arrival or slew at its register clock pins" }}
  set arr [lsort -real $arr]
  set n [llength $arr]
  puts "{MARK_CLK_LAT}[get_name $clk] $n [lindex $arr 0] [lindex $arr [expr {{($n - 1) / 2}}]] [lindex $arr end] $slew"
}}
puts "{MARK_SKEW_BEGIN}"
report_clock_skew -setup
puts "{MARK_SKEW_END}"
"#
        );
        t
    }

    /// Judges `def` under `sdc` in `work`.
    ///
    /// With `gate_unclocked`, unclocked register pins fail the judge; without it they are counted
    /// in `Judged::unclocked_pins` (a run of both flows from one netlist and one constraint file).
    ///
    /// # Errors
    /// The tool fails, or its report cannot be read.
    pub(crate) fn run(
        &self,
        work: &Path,
        def: &Path,
        sdc: &Path,
        libs: &LibCells,
        gate_unclocked: bool,
    ) -> Result<Judged> {
        let text = std::fs::read_to_string(sdc)
            .with_context(|| format!("cannot read {}", sdc.display()))?;
        let generated = generated_clocks(&text)?;
        let (_, log) = crate::pulp::openroad::openroad(
            &self.openroad,
            work,
            "front-judge",
            &self.script(def, sdc, &generated),
        )?;
        check_generated(&log, &generated)?;
        parse_judge_output_with(&log, libs, gate_unclocked)
    }
}

/// The names of the generated clocks that the constraint text creates (`create_generated_clock
/// -name N`, the name made of letters, digits and underscores). A command continues on the next
/// line after a backslash.
///
/// # Errors
/// A `create_generated_clock` without a name of that form: the judge cannot read back its pins.
pub(crate) fn generated_clocks(sdc: &str) -> Result<Vec<String>> {
    let joined = sdc.replace("\\\n", " ");
    let mut out = Vec::new();
    for l in joined.lines() {
        let mut w = l.split_whitespace();
        if w.next() != Some("create_generated_clock") {
            continue;
        }
        let mut prev = "";
        let mut found = false;
        for t in w {
            if prev == "-name" && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                out.push(t.to_owned());
                found = true;
            }
            prev = t;
        }
        if !found {
            bail!("a create_generated_clock without a plain `-name` in the constraints: `{l}`");
        }
    }
    Ok(out)
}

/// Requires that each generated clock in `expected` is defined on exactly one pin, as the judge
/// read back (`SC_FRONT_GENCLK name count`).
///
/// # Errors
/// A clock with another count, or one the log does not report.
pub(crate) fn check_generated(log: &str, expected: &[String]) -> Result<()> {
    for name in expected {
        let n = log
            .lines()
            .filter_map(|l| l.strip_prefix(MARK_GENCLK))
            .filter_map(|r| r.split_once(' '))
            .find(|(c, _)| c == name)
            .map(|(_, n)| n.trim().parse::<u64>());
        match n {
            Some(Ok(1)) => {}
            Some(Ok(n)) => bail!(
                "the generated clock {name} is defined on {n} pins, not 1: its pin pattern in the constraint file (bench/corpus/sdc.toml) does not match one pin of this netlist"
            ),
            _ => bail!("the judge did not report the pins of the generated clock {name}"),
        }
    }
    Ok(())
}

/// [`parse_judge_output_with`] that refuses unclocked pins.
#[cfg(test)]
pub(crate) fn parse_judge_output(log: &str, libs: &LibCells) -> Result<Judged> {
    parse_judge_output_with(log, libs, true)
}

/// The judge's output: the markers and the path text between them. Without `gate_unclocked` the
/// unclocked pins are counted, not an error.
pub(crate) fn parse_judge_output_with(
    log: &str,
    libs: &LibCells,
    gate_unclocked: bool,
) -> Result<Judged> {
    let mut j = Judged::default();
    let mut inside = false;
    let mut paths = String::new();
    let mut ended = false;
    let mut power = false;
    let mut clocks: Option<u64> = None;
    let mut unclocked = 0u64;
    for l in log.lines() {
        if let Some(n) = unclocked_pins(l) {
            unclocked = n;
        } else if let Some(r) = l.strip_prefix(MARK_CLOCKS) {
            clocks = Some(
                r.trim()
                    .parse()
                    .with_context(|| format!("the judge printed `{l}`"))?,
            );
        } else if l == MARK_POWER_BEGIN {
            power = true;
        } else if l == MARK_POWER_END {
            power = false;
        } else if power {
            if let Some(m) = l.strip_prefix(MARK_POWER_ERR) {
                j.notes.push(format!("report_power failed: {}", m.trim()));
            } else if let Some(w) = total_power_w(l) {
                j.power_w = Some(w);
            }
        } else if let Some(m) = l.strip_prefix(MARK_DRV_ERR) {
            j.notes
                .push(format!("the violation counts failed: {}", m.trim()));
        } else if let Some(r) = l.strip_prefix(MARK_DRV) {
            let n: Vec<u64> = r
                .split_whitespace()
                .filter_map(|t| t.parse().ok())
                .collect();
            if let [a, b, c] = n[..] {
                j.drv = Some([a, b, c]);
            } else {
                bail!("the judge printed `{l}`");
            }
        } else if l == MARK_BEGIN {
            inside = true;
        } else if l == MARK_END {
            inside = false;
            ended = true;
        } else if inside {
            paths += l;
            paths.push('\n');
        } else if let Some(r) = l.strip_prefix(MARK_CLK) {
            let mut w = r.split_whitespace();
            let (Some(name), Some(master)) = (w.next(), w.next()) else {
                bail!("the judge printed `{l}`");
            };
            // A flop, latch or clock gate of the design is not a clock-tree cell.
            if libs
                .get(master)
                .is_some_and(|c| c.kind == crate::synth_area::CellKind::Other)
            {
                j.clock_cells.insert(name.to_owned());
            }
        } else if let Some(r) = l.strip_prefix(MARK_HOLD) {
            j.hold_buffers.insert(r.trim().to_owned());
        }
    }
    if !ended {
        bail!("the judge's output has no path report (the tool stopped early)");
    }
    // A clock that reaches no register clock pin leaves paths untimed, and the achieved
    // period would be read from the paths that remain.
    if let Some(c) = clocks
        && c > 0
        && unclocked > 0
    {
        j.unclocked_pins = unclocked;
        if gate_unclocked {
            bail!(
                "the judge found {unclocked} unclocked register/latch pins while the constraints define {c} clock(s): the paths of those registers are not timed (a constant on a clock gate enable, a clock not reaching the pins)"
            );
        }
    }
    j.paths = parse_paths(&paths)?;
    Ok(j)
}

/// The figures of one clock of a DEF with a clock tree, in ps.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ClockLatency {
    pub name: String,
    /// Register clock pins.
    pub sinks: u64,
    /// The latencies and the slew; absent for a clock with no register clock pin.
    pub min_ps: Option<f64>,
    pub median_ps: Option<f64>,
    pub max_ps: Option<f64>,
    pub worst_slew_ps: Option<f64>,
    /// The setup skew of `report_clock_skew`; absent when the report has no line for the clock.
    pub skew_ps: Option<f64>,
}

/// What the clock section of the judge read.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct ClockJudged {
    pub clocks: Vec<ClockLatency>,
    /// The instances that drive a net of the clock network and are combinational cells.
    pub clock_cells: BTreeSet<String>,
}

/// The skew lines of `report_clock_skew`: `Clock <name>` opens a clock, `<value> setup skew`
/// gives its skew.
fn parse_skews(text: &str) -> BTreeMap<String, f64> {
    let mut out = BTreeMap::new();
    let mut clock: Option<String> = None;
    for l in text.lines() {
        let l = l.trim();
        if let Some(n) = l.strip_prefix("Clock ") {
            clock = Some(n.trim().to_owned());
        } else if let Some(v) = l.strip_suffix("setup skew")
            && let (Some(c), Ok(v)) = (&clock, v.trim().parse::<f64>())
        {
            out.insert(c.clone(), v);
        }
    }
    out
}

/// Reads the output of [`Judge::clock_script`].
///
/// # Errors
/// A line of the section that does not read.
pub(crate) fn parse_clock_output(log: &str, libs: &LibCells) -> Result<ClockJudged> {
    let mut j = ClockJudged::default();
    let mut report = String::new();
    let mut inside = false;
    for l in log.lines() {
        if l == MARK_SKEW_BEGIN {
            inside = true;
        } else if l == MARK_SKEW_END {
            inside = false;
        } else if inside {
            report += l;
            report.push('\n');
        } else if let Some(r) = l.strip_prefix(MARK_CLK_LAT) {
            let w: Vec<&str> = r.split_whitespace().collect();
            let num = |t: &str| -> Result<Option<f64>> {
                Ok(Some(
                    t.parse()
                        .with_context(|| format!("the judge printed `{l}`"))?,
                ))
            };
            let sinks = |t: &str| -> Result<u64> {
                t.parse()
                    .with_context(|| format!("the judge printed `{l}`"))
            };
            let c = match w[..] {
                [name, "0"] => ClockLatency {
                    name: name.to_owned(),
                    sinks: 0,
                    min_ps: None,
                    median_ps: None,
                    max_ps: None,
                    worst_slew_ps: None,
                    skew_ps: None,
                },
                [name, n, lo, mid, top, slew] if sinks(n)? > 0 => ClockLatency {
                    name: name.to_owned(),
                    sinks: sinks(n)?,
                    min_ps: num(lo)?,
                    median_ps: num(mid)?,
                    max_ps: num(top)?,
                    worst_slew_ps: num(slew)?,
                    skew_ps: None,
                },
                _ => bail!("the judge printed `{l}`"),
            };
            j.clocks.push(c);
        } else if let Some(r) = l.strip_prefix(MARK_CLK) {
            let mut w = r.split_whitespace();
            let (Some(name), Some(master)) = (w.next(), w.next()) else {
                bail!("the judge printed `{l}`");
            };
            if libs
                .get(master)
                .is_some_and(|c| c.kind == crate::synth_area::CellKind::Other)
            {
                j.clock_cells.insert(name.to_owned());
            }
        }
    }
    let skews = parse_skews(&report);
    for c in &mut j.clocks {
        c.skew_ps = skews.get(&c.name).copied();
    }
    Ok(j)
}

/// The total power in W of the `Total` line of the table of `report_power`: the four columns are
/// internal, switching, leakage and total power, then the share.
fn total_power_w(l: &str) -> Option<f64> {
    let mut w = l.split_whitespace();
    if w.next()? != "Total" {
        return None;
    }
    let n: Vec<f64> = w.filter_map(|t| t.parse().ok()).collect();
    (n.len() >= 4).then(|| n[3])
}

/// The count of a `check_setup -no_clock` line (`There are 3 unclocked register/latch pins.`).
fn unclocked_pins(l: &str) -> Option<u64> {
    let (head, _) = l.split_once(UNCLOCKED_TEXT)?;
    head.trim_end().rsplit(' ').next()?.parse().ok()
}

// ---------------------------------------------------------------------------------------
// Dominance and hypervolume (both axes are minimised: period, area)

/// The hypervolume of `points` (period, area) against `reference`: the area of the union of
/// the boxes from each point to the reference. A dominated point adds nothing, and a point at
/// or beyond the reference on either axis adds nothing (the box is empty), as in the standard
/// definition.
///
/// # Errors
/// A point that is not finite.
pub(crate) fn hypervolume(points: &[(f64, f64)], reference: (f64, f64)) -> Result<f64> {
    for (i, p) in points.iter().enumerate() {
        if !(p.0.is_finite() && p.1.is_finite()) {
            bail!("front point {i} is not finite");
        }
    }
    let mut sorted: Vec<(f64, f64)> = points
        .iter()
        .copied()
        .filter(|p| p.0 < reference.0 && p.1 < reference.1)
        .collect();
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    let mut top = reference.1;
    let mut v = 0.0;
    for (x, y) in sorted {
        if y < top {
            v += (reference.0 - x) * (top - y);
            top = y;
        }
    }
    Ok(v)
}

/// The hypervolume of a front of [`FrontPoint`]s.
///
/// # Errors
/// A point without an achieved period (named by its index and target).
pub(crate) fn front_hypervolume(points: &[FrontPoint], reference: (f64, f64)) -> Result<f64> {
    let mut xy = Vec::new();
    for (i, p) in points.iter().enumerate() {
        let Some(x) = p.achieved_ps else {
            bail!(
                "front point {i} (target {} ps) has no achieved period: the front is refused, not computed without it",
                p.period_ps
            );
        };
        xy.push((x, p.area_um2));
    }
    hypervolume(&xy, reference)
}

/// Whether `p` (period, area) is dominated by a point of `front`: not above it on either axis
/// and below it on one.
pub(crate) fn dominated(p: (f64, f64), front: &[(f64, f64)]) -> bool {
    front
        .iter()
        .any(|q| q.0 <= p.0 && q.1 <= p.1 && (q.0 < p.0 || q.1 < p.1))
}

/// The non-dominated points of `front`, by period.
pub(crate) fn staircase(front: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut s: Vec<(f64, f64)> = front
        .iter()
        .copied()
        .filter(|p| !dominated(*p, front))
        .collect();
    s.sort_by(|a, b| a.0.total_cmp(&b.0));
    s.dedup();
    s
}

/// The area of the front at `period`, by linear interpolation between its non-dominated points;
/// `None` outside the periods the front reaches.
#[allow(
    clippy::float_cmp,
    reason = "equal periods are the same stored number, not a computed one"
)]
pub(crate) fn area_at_period(front: &[(f64, f64)], period: f64) -> Option<f64> {
    let s = staircase(front);
    let (first, last) = (s.first()?, s.last()?);
    if period < first.0 || period > last.0 {
        return None;
    }
    s.windows(2)
        .find(|w| period >= w[0].0 && period <= w[1].0)
        .map(|w| {
            if w[1].0 == w[0].0 {
                w[0].1.min(w[1].1)
            } else {
                w[0].1 + (w[1].1 - w[0].1) * (period - w[0].0) / (w[1].0 - w[0].0)
            }
        })
        .or_else(|| (s.len() == 1).then_some(s[0].1))
}

/// The smallest period at which the front reaches `area`, by linear interpolation; `None`
/// outside the areas the front reaches.
pub(crate) fn period_at_area(front: &[(f64, f64)], area: f64) -> Option<f64> {
    let s = staircase(front);
    let lo = s.iter().map(|p| p.1).reduce(f64::min)?;
    let hi = s.iter().map(|p| p.1).reduce(f64::max)?;
    if area < lo || area > hi {
        return None;
    }
    if let Some(p) = s.iter().find(|p| p.1 <= area) {
        let at = s.iter().position(|q| q == p)?;
        if at == 0 {
            return Some(p.0);
        }
        let (a, b) = (s[at - 1], s[at]);
        return Some(a.0 + (a.1 - area) / (a.1 - b.1) * (b.0 - a.0));
    }
    None
}

/// [`area_at_period`], extended past the slow end of the front: a period slower than every point
/// is served by the slowest point (the smallest area), which meets it. `None` only for a period
/// faster than the fastest point.
pub(crate) fn area_at_period_reach(front: &[(f64, f64)], period: f64) -> Option<f64> {
    let s = staircase(front);
    let last = s.last()?;
    if period >= last.0 {
        return Some(last.1);
    }
    area_at_period(front, period)
}

/// [`period_at_area`], extended past the large end of the front: an area above every point is
/// served by the fastest point. `None` only for an area below the smallest point.
pub(crate) fn period_at_area_reach(front: &[(f64, f64)], area: f64) -> Option<f64> {
    let s = staircase(front);
    let first = s.first()?;
    let hi = s.iter().map(|p| p.1).reduce(f64::max)?;
    if area >= hi {
        return Some(first.0);
    }
    period_at_area(front, area)
}

/// The overflow guard: a point counts only when its overflow is known and no more than the
/// control's. A point or a control without an overflow does not count.
pub(crate) fn overflow_ok(point: &FrontPoint, control: &FrontPoint) -> bool {
    match (point.overflow, control.overflow) {
        (Some(p), Some(c)) => p <= c + 1e-9,
        _ => false,
    }
}

// ---------------------------------------------------------------------------------------
// The search of the minimum period

/// The factor of one step of the search.
const STEP: f64 = 0.9;

/// The next target of the search of the minimum period, from the runs so far as
/// `(target ps, met)` in order: start at the relaxed period and step down by 0.9 until the first
/// miss, then bisect between the smallest met target and the largest missed target below it
/// until they are within 1 % of the met one. `None`: done, or the start was missed (the relaxed
/// period is at or above the minimum of the flow, so a miss at the start has no next target). The cap of runs is the caller's ([`MAX_SEARCH_RUNS`]).
pub(crate) fn next_search_target(history: &[(u64, bool)]) -> Option<u64> {
    if history.is_empty() {
        return None;
    }
    let met = history.iter().filter(|h| h.1).map(|h| h.0).min();
    let met = met?;
    let missed = history
        .iter()
        .filter(|h| !h.1 && h.0 < met)
        .map(|h| h.0)
        .max();
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_precision_loss,
        reason = "a period in ps is far below 2^52"
    )]
    match missed {
        None => Some((met as f64 * STEP).round() as u64),
        Some(m) if (met - m) as f64 <= 0.01 * met as f64 => None,
        Some(m) => Some(u64::midpoint(met, m)),
    }
}

/// The target of the next run in the search for the best achieved period: `STEP` times the best
/// achieved period so far, rounded. The flow is not monotone in the target: a target below the
/// first miss can still give a smaller achieved period, so the search asks for less than it has
/// reached.
pub(crate) fn best_probe_target(best_achieved_ps: f64) -> u64 {
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a period in ps is far below 2^52"
    )]
    let t = (best_achieved_ps * STEP).round() as u64;
    t
}

/// The smallest target the flow met in `history`.
pub(crate) fn min_met(history: &[(u64, bool)]) -> Option<u64> {
    history.iter().filter(|h| h.1).map(|h| h.0).min()
}

/// The pairs (met target, missed target) where a target below a missed one was met: the flow
/// is not monotone there.
pub(crate) fn non_monotone(history: &[(u64, bool)]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    for m in history.iter().filter(|h| h.1) {
        for x in history.iter().filter(|h| !h.1 && h.0 > m.0) {
            out.push((m.0, x.0));
        }
    }
    out
}

/// The text of the periods table with the minimum period of `variant` set: `key` is
/// `sky130_min_ps` or `orfs_min_ps`, its source `key_source`. Replaces an existing pair.
///
/// # Errors
/// The variant has no entry, or the source has a quote or a line break.
pub(crate) fn set_min_period(
    text: &str,
    variant: &str,
    key: &str,
    ps: u64,
    source: &str,
) -> Result<String> {
    let source_key = if key == "sky130_min_ps" {
        "min_source"
    } else {
        "orfs_min_source"
    };
    set_period_pair(text, variant, key, source_key, ps, source)
}

/// The text of the periods table with the best achieved period of `variant` set: `key` is
/// `sky130_best_ps` or `orfs_best_ps`, with its source next to it. Replaces an existing pair.
///
/// # Errors
/// The variant has no entry, or the source has a quote or a line break.
pub(crate) fn set_best_period(
    text: &str,
    variant: &str,
    key: &str,
    ps: u64,
    source: &str,
) -> Result<String> {
    let source_key = if key == "sky130_best_ps" {
        "best_source"
    } else {
        "orfs_best_source"
    };
    set_period_pair(text, variant, key, source_key, ps, source)
}

/// The text of the periods table with the pair `key`, `source_key` of `variant` set.
fn set_period_pair(
    text: &str,
    variant: &str,
    key: &str,
    source_key: &str,
    ps: u64,
    source: &str,
) -> Result<String> {
    if source.contains(['"', '\n', '\\']) {
        bail!("a source of a period has no quote, backslash or line break");
    }
    let mut kept: Vec<String> = Vec::new();
    let mut in_entry = false;
    let mut found = false;
    let mut last = None;
    for l in text.lines() {
        let t = l.trim();
        if t == "[[period]]" {
            in_entry = false;
        }
        if t == format!("variant = \"{variant}\"") {
            in_entry = true;
            found = true;
        }
        if in_entry
            && (t.starts_with(&format!("{key} ")) || t.starts_with(&format!("{source_key} ")))
        {
            continue;
        }
        kept.push(l.to_owned());
        if in_entry && !t.is_empty() {
            last = Some(kept.len() - 1);
        }
    }
    let Some(at) = last.filter(|_| found) else {
        bail!("rtl-bench-periods.toml has no entry for {variant}");
    };
    kept.insert(at + 1, format!("{key} = {ps}\n{source_key} = \"{source}\""));
    Ok(kept.join("\n") + "\n")
}

// ---------------------------------------------------------------------------------------
// The stored front

/// One stored front of a design: the points of both flows, the reference point and the
/// hypervolumes. Written below `bench/results/corpus/front-<kit>/`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StoredFront {
    pub design: String,
    pub kit: String,
    pub commit: String,
    pub reference: (f64, f64),
    pub ours: Vec<FrontPoint>,
    pub orfs: Vec<FrontPoint>,
    pub ours_hypervolume: f64,
    pub orfs_hypervolume: f64,
}

impl StoredFront {
    /// Builds the record: the reference point is 1.1 times the largest target of the points of
    /// both flows (the targets of each flow lie on either side of the relaxed period) and 1.1
    /// times the largest area of both flows. A point beyond it counts 0.
    ///
    /// # Errors
    /// A front with a missing point, or no ORFS point at the relaxed period.
    pub(crate) fn new(
        design: &str,
        kit: &str,
        commit: &str,
        relaxed_ps: u64,
        ours: Vec<FrontPoint>,
        orfs: Vec<FrontPoint>,
    ) -> Result<StoredFront> {
        orfs.iter()
            .find(|p| p.period_ps == relaxed_ps)
            .with_context(|| format!("{design}: the ORFS front has no point at {relaxed_ps} ps"))?;
        let largest_area = ours
            .iter()
            .chain(&orfs)
            .map(|p| p.area_um2)
            .fold(0.0, f64::max);
        let largest = ours
            .iter()
            .chain(&orfs)
            .map(|p| p.period_ps)
            .max()
            .unwrap_or(relaxed_ps);
        #[allow(clippy::cast_precision_loss, reason = "a period in ps")]
        let reference = (
            REFERENCE_FACTOR * largest as f64,
            REFERENCE_FACTOR * largest_area,
        );
        Ok(StoredFront {
            design: design.to_owned(),
            kit: kit.to_owned(),
            commit: commit.to_owned(),
            reference,
            ours_hypervolume: front_hypervolume(&ours, reference)
                .with_context(|| format!("{design}: our front"))?,
            orfs_hypervolume: front_hypervolume(&orfs, reference)
                .with_context(|| format!("{design}: the ORFS front"))?,
            ours,
            orfs,
        })
    }

    /// The points as (achieved period, area).
    fn xy(points: &[FrontPoint]) -> Vec<(f64, f64)> {
        points
            .iter()
            .filter_map(|p| Some((p.achieved_ps?, p.area_um2)))
            .collect()
    }

    /// The text of `--front-summary` for this design, with the minimum periods of both flows
    /// from the stored searches.
    pub(crate) fn summary(&self, ours_min: Option<u64>, orfs_min: Option<u64>) -> String {
        let mut s = format!("{} ({})\n", self.design, self.kit);
        for (name, pts) in [("ours", &self.ours), ("orfs", &self.orfs)] {
            for p in pts {
                let _ = writeln!(
                    s,
                    "  {name} target {} ps: achieved {} ps, area {:.1} um2, overflow {}",
                    p.period_ps,
                    p.achieved_ps.map_or("-".to_owned(), |x| format!("{x:.1}")),
                    p.area_um2,
                    p.overflow.map_or("-".to_owned(), |x| format!("{x:.1}")),
                );
            }
        }
        let ratio = if self.orfs_hypervolume > 0.0 {
            self.ours_hypervolume / self.orfs_hypervolume
        } else {
            f64::NAN
        };
        let _ = writeln!(s, "  hypervolume ours / orfs: {ratio:.4}");
        let (o, r) = (Self::xy(&self.ours), Self::xy(&self.orfs));
        let at = |p: Option<f64>| p.map_or("-".to_owned(), |x| format!("{x:.1}"));
        // The areas and periods at the best point of the ORFS front on the other axis.
        if let Some(rp) = r.iter().map(|p| p.0).reduce(f64::max) {
            let _ = writeln!(
                s,
                "  area at the ORFS period {rp:.1} ps: ours {} orfs {}",
                at(area_at_period(&o, rp)),
                at(area_at_period(&r, rp))
            );
        }
        if let Some(ra) = r.iter().map(|p| p.1).reduce(f64::min) {
            let _ = writeln!(
                s,
                "  period at the ORFS area {ra:.1} um2: ours {} orfs {}",
                at(period_at_area(&o, ra)),
                at(period_at_area(&r, ra))
            );
        }
        let _ = writeln!(
            s,
            "  minimum period from the stored searches: ours {} ps, orfs {} ps",
            ours_min.map_or("-".to_owned(), |x| x.to_string()),
            orfs_min.map_or("-".to_owned(), |x| x.to_string()),
        );
        s
    }

    /// Which of our points count against `control`, the front stored before (the landing rule):
    /// a point counts when its overflow is known and no more than that of the point of the same
    /// target in the control, and it is not dominated by a point of the control front.
    pub(crate) fn counting(&self, control: &StoredFront) -> Vec<bool> {
        let front = Self::xy(&control.ours);
        self.ours
            .iter()
            .map(|p| {
                let same = control.ours.iter().find(|c| c.period_ps == p.period_ps);
                let not_dominated = p
                    .achieved_ps
                    .is_some_and(|x| !dominated((x, p.area_um2), &front));
                not_dominated && same.is_some_and(|c| overflow_ok(p, c))
            })
            .collect()
    }

    /// The file name below the store: `<stamp>-<design>.json`.
    pub(crate) fn file_name(&self, stamp: &str) -> String {
        format!("{stamp}-{}.json", self.design)
    }
}

/// Checks a stored front file (`corpus/front-<kit>/<stamp>-<design>.json`, the part of the
/// path inside `corpus`): it parses, its name is its stamp and design, and its kit is the
/// folder's.
///
/// # Errors
/// The file does not read or does not match its name.
pub(crate) fn validate(inside: &Path, text: &str) -> Result<()> {
    let parts: Vec<&str> = inside.iter().filter_map(|p| p.to_str()).collect();
    let [folder, name] = parts.as_slice() else {
        bail!("a stored front lives in {STORE_PREFIX}<kit>/<stamp>-<design>.json");
    };
    let kit = folder
        .strip_prefix(STORE_PREFIX)
        .context("not a front folder")?;
    let f: StoredFront = serde_json::from_str(text).context("not a stored front")?;
    if f.kit != kit {
        bail!("the kit {} is not the folder's {kit}", f.kit);
    }
    if name.get(17..) != Some(&format!("{}.json", f.design)[..]) {
        bail!("the file name is not <stamp>-{}.json", f.design);
    }
    front_hypervolume(&f.ours, f.reference)?;
    front_hypervolume(&f.orfs, f.reference)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(endpoint: &str, slack: f64, window: f64) -> PathSlack {
        PathSlack {
            endpoint: endpoint.to_owned(),
            launch_capture: ("clk rise".into(), "clk rise".into()),
            slack_ps: slack,
            window_ps: window,
        }
    }

    #[test]
    fn the_setup_figures_count_the_worst_path_of_each_endpoint_once() {
        // Endpoint a: worst -40 (the other path -10 is not counted again); b meets; c is a half
        // cycle path whose slack of -10 over a window of 5000 is -20 at the period.
        let paths = [
            p("a", -10.0, 10000.0),
            p("a", -40.0, 10000.0),
            p("b", 300.0, 10000.0),
            p("c", -10.0, 5000.0),
        ];
        let f = setup_figures(10000.0, &paths).unwrap();
        assert_eq!(f.wns_ps, -40.0);
        assert_eq!(f.tns_ps, -60.0);
        assert_eq!(f.violators, 2);
        // A design that meets has 0, not a positive slack.
        let f = setup_figures(10000.0, &[p("a", 25.0, 10000.0)]).unwrap();
        assert_eq!((f.wns_ps, f.tns_ps, f.violators), (0.0, 0.0, 0));
        assert_eq!(setup_figures(10000.0, &[p("a", 1.0, 0.0)]), None);
    }

    #[test]
    fn the_judge_output_has_the_violation_counts_and_the_total_power() {
        let libs = LibCells::new();
        let log = "SC_FRONT_DRV 3 0 12\nSC_FRONT_POWER_BEGIN\nGroup Internal Switching Leakage Total\n\
                   Sequential 1.0e-03 2.0e-03 3.0e-09 3.0e-03 50.0%\n\
                   Total 1.0e-03 2.0e-03 3.0e-09 3.5e-03 100.0%\nSC_FRONT_POWER_END\n\
                   SC_FRONT_PATHS_BEGIN\nSC_FRONT_PATHS_END\n";
        let j = parse_judge_output(log, &libs).unwrap();
        assert_eq!(j.drv, Some([3, 0, 12]));
        assert_eq!(j.power_w, Some(3.5e-3));
        let j = parse_judge_output("SC_FRONT_PATHS_BEGIN\nSC_FRONT_PATHS_END\n", &libs).unwrap();
        assert_eq!((j.drv, j.power_w), (None, None));
        let bad = "SC_FRONT_DRV 3 0\nSC_FRONT_PATHS_BEGIN\nSC_FRONT_PATHS_END\n";
        assert!(parse_judge_output(bad, &libs).is_err());
    }

    #[test]
    fn a_failed_count_or_power_report_leaves_its_message_in_the_notes() {
        let libs = LibCells::new();
        let log = "SC_FRONT_DRV_ERR invalid command name \"sta::x\"\nSC_FRONT_POWER_BEGIN\n\
                   SC_FRONT_POWER_ERR no liberty power\nSC_FRONT_POWER_END\n\
                   SC_FRONT_PATHS_BEGIN\nSC_FRONT_PATHS_END\n";
        let j = parse_judge_output(log, &libs).unwrap();
        assert_eq!((j.drv, j.power_w), (None, None));
        assert_eq!(
            j.notes,
            [
                "the violation counts failed: invalid command name \"sta::x\"",
                "report_power failed: no liberty power"
            ]
        );
    }

    #[test]
    fn full_cycle_paths_give_period_minus_worst_slack() {
        let x = achieved_period_ps(10000.0, &[p("a", 500.0, 10000.0), p("b", -300.0, 10000.0)]);
        assert_eq!(x, Some(10300.0));
    }

    #[test]
    fn a_half_cycle_path_counts_twice() {
        assert_eq!(
            achieved_period_ps(10000.0, &[p("a", -100.0, 5000.0)]),
            Some(10200.0)
        );
    }

    #[test]
    fn one_endpoint_with_a_half_and_a_full_cycle_path_takes_the_larger() {
        let x = achieved_period_ps(10000.0, &[p("e", -100.0, 5000.0), p("e", -150.0, 10000.0)]);
        assert_eq!(x, Some(10200.0));
    }

    #[test]
    fn a_slow_clock_path_uses_its_own_window() {
        assert_eq!(
            achieved_period_ps(500.0, &[p("a", 4000.0, 8000.0)]),
            Some(250.0)
        );
        assert_eq!(
            achieved_period_ps(500.0, &[p("a", -100.0, 8000.0)]),
            Some(506.25)
        );
    }

    #[test]
    fn no_constrained_path_gives_no_period() {
        assert_eq!(achieved_period_ps(10000.0, &[]), None);
        // A path with no window is not constrained either.
        assert_eq!(achieved_period_ps(10000.0, &[p("a", 1.0, 0.0)]), None);
    }

    const REPORT: &str = "\
Startpoint: r1 (rising edge-triggered flip-flop clocked by clk)
Endpoint: r2 (rising edge-triggered flip-flop clocked by clk)
Path Group: clk
Path Type: max

   Delay    Time   Description
---------------------------------------------------------
   0.000    0.000   clock clk (rise edge)
   0.000    0.000   clock network delay (ideal)
 800.000  800.000 ^ r1/Q (dfxtp_1)
          800.000   data arrival time

 10000.000 10000.000   clock clk (rise edge)
   0.000  10000.000   clock network delay (ideal)
 -100.000  9900.000   library setup time
          9900.000   data required time
---------------------------------------------------------
          9900.000   data required time
         -800.000   data arrival time
---------------------------------------------------------
          9100.000   slack (MET)


Startpoint: r1 (rising edge-triggered flip-flop clocked by clk)
Endpoint: r2 (rising edge-triggered flip-flop clocked by clk)
Path Group: clk
Path Type: max

   0.000    0.000   clock clk (rise edge)
 1900.000 1900.000 v r1/Q (dfxtp_1)
          1900.000   data arrival time

 10000.000 10000.000   clock clk (rise edge)
 -100.000  9900.000   library setup time
          9900.000   data required time
---------------------------------------------------------
          8000.000   slack (MET)


Startpoint: g (latch)
Endpoint: l1 (latch)
Path Group: clk
Path Type: max

   0.000    0.000   clock clk (fall edge)
 700.000  700.000 ^ g/Q (dlxtp_1)
          700.000   data arrival time

 5000.000 5000.000   clock clk (rise edge)
 -100.000  4900.000   library setup time
          4900.000   data required time
---------------------------------------------------------
          -150.000   slack (VIOLATED)


Startpoint: rst (input port clocked by clk)
Endpoint: r2 (recovery check against rising-edge clock clk)
Path Group: **async_default**
Path Type: max

   0.000    0.000   clock clk (rise edge)
          100.000   data arrival time

 10000.000 10000.000   clock clk (rise edge)
 -100.000  9900.000   library recovery time
          9900.000   data required time
---------------------------------------------------------
          9000.000   slack (MET)
";

    #[test]
    fn parse_paths_keeps_the_worst_path_per_endpoint_and_edge_pair_and_drops_recovery_checks() {
        let paths = parse_paths(REPORT).unwrap();
        // r2: the worst of two paths of one edge pair (8000 not 9100); l1: a fall to rise pair;
        // the recovery check is not an endpoint.
        assert_eq!(paths.len(), 2, "{paths:?}");
        let l1 = paths.iter().find(|p| p.endpoint == "l1").unwrap();
        assert_eq!(
            l1.launch_capture,
            ("clk fall".to_owned(), "clk rise".to_owned())
        );
        assert_eq!((l1.slack_ps, l1.window_ps), (-150.0, 5000.0));
        let r2 = paths.iter().find(|p| p.endpoint == "r2").unwrap();
        assert_eq!((r2.slack_ps, r2.window_ps), (8000.0, 10000.0));
        // x = T - WNS-like: the latch path decides.
        assert_eq!(achieved_period_ps(10000.0, &paths), Some(10300.0));
        // A block with no slack is an error, not a dropped path.
        let e = parse_paths("Startpoint: a\nEndpoint: b\n").unwrap_err();
        assert!(e.to_string().contains("has no slack line"), "{e}");
    }

    fn lib_cell(area: f64) -> crate::synth_area::LibCell {
        crate::synth_area::LibCell {
            class: "",
            area,
            kind: crate::synth_area::CellKind::Other,
        }
    }

    #[test]
    fn cells_without_an_output_and_excluded_names_have_no_area() {
        let mut libs = LibCells::new();
        libs.insert("buf".into(), lib_cell(4.0));
        libs.insert("tap".into(), lib_cell(1.0));
        let mut outs = BTreeSet::new();
        liberty_output_cells(
            "cell (\"buf\") {\n area : 4;\n pin (X) {\n direction : \"output\";\n }\n}\n\
             cell (\"tap\") {\n area : 1;\n}\n",
            &mut outs,
        );
        assert_eq!(outs.iter().collect::<Vec<_>>(), ["buf"]);
        let def = "COMPONENTS 4 ;\n - u1 buf + PLACED ( 0 0 ) N ;\n - u2 buf + PLACED ( 0 0 ) N ;\n \
                   - t1 tap + FIXED ( 0 0 ) N ;\n - x1 unknown + PLACED ( 0 0 ) N ;\nEND COMPONENTS\n";
        let insts = def_instances(def, &libs, &outs).unwrap();
        assert_eq!(insts.len(), 4);
        assert_eq!(front_area_um2(&insts, &BTreeSet::new()), 8.0);
        let ex: BTreeSet<String> = ["u2".to_owned()].into();
        assert_eq!(front_area_um2(&insts, &ex), 4.0);
        assert!(def_instances("COMPONENTS 1 ;\n - u1 buf ;\n", &libs, &outs).is_err());
    }

    #[test]
    fn the_judge_output_gives_clock_cells_hold_buffers_and_paths() {
        let mut libs = LibCells::new();
        libs.insert("clkbuf".into(), lib_cell(4.0));
        libs.insert(
            "dff".into(),
            crate::synth_area::LibCell {
                class: "",
                area: 20.0,
                kind: crate::synth_area::CellKind::Flop,
            },
        );
        let log = format!(
            "noise\nSC_FRONT_CLK clkbuf_0 clkbuf\nSC_FRONT_CLK r1 dff\nSC_FRONT_HOLD hold3\n\
             SC_FRONT_PATHS_BEGIN\n{REPORT}SC_FRONT_PATHS_END\n"
        );
        let j = parse_judge_output(&log, &libs).unwrap();
        assert_eq!(j.clock_cells.iter().collect::<Vec<_>>(), ["clkbuf_0"]);
        assert_eq!(j.hold_buffers.iter().collect::<Vec<_>>(), ["hold3"]);
        assert_eq!(j.paths.len(), 2);
        // A tool that stopped before the report is an error, not an empty front.
        assert!(parse_judge_output("SC_FRONT_PATHS_BEGIN\n", &libs).is_err());
    }

    #[test]
    fn unclocked_register_pins_fail_the_judge_when_clocks_are_defined() {
        let libs = LibCells::new();
        let body = format!("SC_FRONT_PATHS_BEGIN\n{REPORT}SC_FRONT_PATHS_END\n");
        let bad = format!(
            "SC_FRONT_CLOCKS 1\nWarning: There are 37 unclocked register/latch pins.\n{body}"
        );
        let err = parse_judge_output(&bad, &libs).unwrap_err().to_string();
        assert!(err.contains("37 unclocked"), "{err}");
        let one = bad.replace("are 37", "is 1").replace("pins", "pin");
        assert!(parse_judge_output(&one, &libs).is_err());
        // No clock defined: nothing to be unclocked from.
        let none = bad.replace("CLOCKS 1", "CLOCKS 0");
        assert!(parse_judge_output(&none, &libs).is_ok());
        // A run from our folder counts them: no error, the count in the result.
        let j = parse_judge_output_with(&bad, &libs, false).unwrap();
        assert_eq!(j.unclocked_pins, 37);
        assert_eq!(
            parse_judge_output_with(&none, &libs, false)
                .unwrap()
                .unclocked_pins,
            0
        );
        // Clocked everywhere: no warning line.
        let good = format!("SC_FRONT_CLOCKS 1\n{body}");
        assert!(parse_judge_output(&good, &libs).is_ok());
    }

    /// The report text of one path of `slack` with its clock edges; `launch` and `capture` are
    /// the times of the two edge lines.
    fn path_text(end: &str, launch: (&str, f64), capture: (&str, f64), slack: f64) -> String {
        format!(
            "Startpoint: s (rising edge-triggered flip-flop)\nEndpoint: {end} (latch)\nPath Type: max\n\n\
             {:.3} {:.3}   clock clk ({} edge)\n  500.000  500.000 ^ s/Q (dfxtp_1)\n          500.000   data arrival time\n\n\
             {:.3} {:.3}   clock clk ({} edge)\n -100.000  {:.3}   library setup time\n\
             ---------------------------------------------------------\n          {slack:.3}   slack ({})\n\n",
            launch.1,
            launch.1,
            launch.0,
            capture.1,
            capture.1,
            capture.0,
            capture.1 - 100.0,
            if slack < 0.0 { "VIOLATED" } else { "MET" },
        )
    }

    #[test]
    fn a_half_cycle_path_is_found_behind_twenty_worse_full_cycle_paths_of_another_pair() {
        // One report per pair, as the judge asks for them: the pair of a full-cycle path and
        // the pair of a half-cycle path hold their own worst path whatever the other has.
        let mut full = String::new();
        for k in 0..20 {
            full += &path_text(
                "l1",
                ("rise", 0.0),
                ("rise", 10000.0),
                -150.0 + f64::from(k),
            );
        }
        let half = path_text("l1", ("fall", 0.0), ("rise", 5000.0), -100.0);
        let paths = parse_paths(&format!("{full}{half}")).unwrap();
        assert_eq!(paths.len(), 2, "{paths:?}");
        // The full-cycle pair is -150 / 10000: x 10150. The half-cycle pair is -100 / 5000: x 10200.
        assert_eq!(achieved_period_ps(10000.0, &paths), Some(10200.0));
    }

    #[test]
    fn a_slow_clock_path_with_positive_slack_still_sets_the_period_it_needs() {
        // A path of a 16x slower clock: window 160000 ps, slack +50000 ps, so it needs
        // T x (1 - 50000 / 160000) = 6875 ps at T 10000; the full-cycle path needs 9500.
        let slow = path_text("q", ("rise", 0.0), ("rise", 160_000.0), 50000.0);
        let full = path_text("r", ("rise", 0.0), ("rise", 10000.0), 500.0);
        let paths = parse_paths(&format!("{slow}{full}")).unwrap();
        assert_eq!(achieved_period_ps(10000.0, &paths), Some(9500.0));
        assert_eq!(achieved_period_ps(10000.0, &paths[..1]), Some(6875.0));
    }

    #[test]
    fn the_judge_sets_the_activity_of_inputs_and_registers_before_the_power_report() {
        let j = Judge {
            openroad: PathBuf::from("/x/openroad"),
            files: crate::pulp::openroad::OrFiles {
                lefs: vec![],
                libertys: vec![],
                set_rc: PathBuf::from("/x/setRC.tcl"),
            },
        };
        let s = j.script(Path::new("/x/a.def"), Path::new("/x/a.sdc"), &[]);
        let input = s.find("set_power_activity -input -activity 0.1 -duty 0.5");
        let regs = s.find("set_power_activity -pins $sc_regs -density 0.00001 -duty 0.5");
        let report = s.find("report_power }");
        assert!(input.is_some() && regs.is_some() && report.is_some(), "{s}");
        assert!(input < report && regs < report, "{s}");
        assert!(
            s.contains("all_registers -edge_triggered -output_pins"),
            "{s}"
        );
        // The commands take ps: 0.01 per ns is 1e-5 per ps.
        assert!(s.contains("-density 0.00001 -duty 0.5"), "{s}");
    }

    #[test]
    fn the_judge_asks_for_the_worst_path_of_every_clock_edge_pair_exactly() {
        let j = Judge {
            openroad: PathBuf::from("/x/openroad"),
            files: crate::pulp::openroad::OrFiles {
                lefs: vec![],
                libertys: vec![],
                set_rc: PathBuf::from("/x/setRC.tcl"),
            },
        };
        let s = j.script(Path::new("/x/a.def"), Path::new("/x/a.sdc"), &[]);
        // One query per (launch clock, launch edge, capture clock, capture edge), each with the
        // worst path per endpoint: no count that another pair could exhaust.
        assert!(s.contains("foreach launch [all_clocks]"), "{s}");
        assert!(s.contains("foreach capture [all_clocks]"), "{s}");
        assert!(s.contains("-${le}_from $launch -${ce}_to $capture"), "{s}");
        assert!(s.contains("-endpoint_path_count 1"), "{s}");
        assert!(!s.contains("-endpoint_path_count 16"), "{s}");
        // The unclocked check runs only when the constraints define a clock.
        assert!(
            s.contains("if {[llength [all_clocks]] > 0} { check_setup -no_clock }"),
            "{s}"
        );
    }

    #[test]
    fn the_judge_reads_back_the_source_pins_of_each_generated_clock() {
        let sdc = "create_clock -name clk -period 5 p\n\
                   create_generated_clock -name clk_slow -source [get_ports a] -divide_by 8 \\\n  [get_pins -of_objects [get_nets -hierarchical *clk_slow] -filter \"name == Q\"]\n";
        let names = generated_clocks(sdc).unwrap();
        assert_eq!(names, ["clk_slow"]);
        let j = Judge {
            openroad: PathBuf::from("/x/openroad"),
            files: crate::pulp::openroad::OrFiles {
                lefs: vec![],
                libertys: vec![],
                set_rc: PathBuf::from("/x/setRC.tcl"),
            },
        };
        let s = j.script(Path::new("/x/a.def"), Path::new("/x/a.sdc"), &names);
        assert!(
            s.contains("get_property [get_clocks clk_slow] sources"),
            "{s}"
        );
        assert!(check_generated("SC_FRONT_GENCLK clk_slow 1\n", &names).is_ok());
        for bad in [
            "SC_FRONT_GENCLK clk_slow 0\n",
            "SC_FRONT_GENCLK clk_slow 2\n",
            "nothing\n",
        ] {
            let e = check_generated(bad, &names).unwrap_err().to_string();
            assert!(e.contains("clk_slow"), "{e}");
        }
        assert_eq!(
            generated_clocks("create_clock -name c -period 1 p\n")
                .unwrap()
                .len(),
            0
        );
        // The name on the continuation line is found; a clock with no name is an error.
        let split = "create_generated_clock -source [get_ports a] \\\n  -name g2 [get_pins x/Q]\n";
        assert_eq!(generated_clocks(split).unwrap(), ["g2"]);
        let e = generated_clocks("create_generated_clock -source a [get_pins x/Q]\n")
            .unwrap_err()
            .to_string();
        assert!(e.contains("-name"), "{e}");
    }

    #[test]
    fn hypervolume_of_one_point() {
        assert_eq!(hypervolume(&[(8.0, 2.0)], (10.0, 4.0)).unwrap(), 4.0);
    }

    #[test]
    fn hypervolume_of_a_staircase_counts_each_area_once() {
        assert_eq!(
            hypervolume(&[(6.0, 3.0), (8.0, 2.0)], (10.0, 4.0)).unwrap(),
            6.0
        );
    }

    #[test]
    fn dominated_points_add_nothing() {
        assert_eq!(
            hypervolume(&[(6.0, 3.0), (8.0, 2.0), (9.0, 3.0)], (10.0, 4.0)).unwrap(),
            6.0
        );
        assert!(dominated((9.0, 3.0), &[(6.0, 3.0), (8.0, 2.0)]));
    }

    fn fp(period: u64, achieved: Option<f64>, area: f64) -> FrontPoint {
        FrontPoint {
            period_ps: period,
            achieved_ps: achieved,
            area_um2: area,
            overflow: Some(0.0),
        }
    }

    #[test]
    fn a_front_with_a_missing_point_is_refused() {
        let e = front_hypervolume(&[fp(10, Some(8.0), 2.0), fp(9, None, 3.0)], (10.0, 4.0))
            .unwrap_err()
            .to_string();
        assert!(e.contains("front point 1 (target 9 ps)"), "{e}");
    }

    #[test]
    fn a_point_at_or_beyond_the_reference_counts_zero() {
        let r = (10.0, 4.0);
        let inside = hypervolume(&[(6.0, 2.0)], r).unwrap();
        assert!((inside - 8.0).abs() < 1e-9);
        // Beyond on the period axis, beyond on the area axis, and on the reference line.
        for p in [(11.0, 2.0), (6.0, 5.0), (10.0, 2.0), (6.0, 4.0)] {
            assert_eq!(hypervolume(&[p], r).unwrap(), 0.0, "{p:?}");
            assert_eq!(hypervolume(&[(6.0, 2.0), p], r).unwrap(), inside, "{p:?}");
        }
        assert!(hypervolume(&[(f64::NAN, 2.0)], r).is_err());
    }

    #[test]
    fn dominance_is_strict_in_one_axis() {
        assert!(!dominated((6.0, 3.0), &[(6.0, 3.0)]));
        assert!(dominated((6.0, 3.0), &[(6.0, 2.0)]));
        assert!(dominated((6.0, 3.0), &[(5.0, 3.0)]));
        assert!(!dominated((6.0, 3.0), &[(5.0, 4.0)]));
    }

    #[test]
    fn area_at_period_interpolates_and_is_none_outside() {
        let f = [(6.0, 3.0), (8.0, 2.0)];
        assert_eq!(area_at_period(&f, 7.0), Some(2.5));
        assert_eq!(area_at_period(&f, 5.0), None);
        assert_eq!(area_at_period(&f, 9.0), None);
        assert_eq!(period_at_area(&f, 2.5), Some(7.0));
        assert_eq!(period_at_area(&f, 1.0), None);
        assert_eq!(period_at_area(&f, 3.5), None);
        assert_eq!(period_at_area(&f, 3.0), Some(6.0));
    }

    #[test]
    fn a_point_with_more_overflow_than_the_control_does_not_count() {
        let mut a = fp(10, Some(8.0), 2.0);
        let b = fp(10, Some(8.0), 2.0);
        a.overflow = Some(1.0);
        assert!(!overflow_ok(&a, &b));
        a.overflow = Some(0.0);
        assert!(overflow_ok(&a, &b));
        a.overflow = None;
        assert!(!overflow_ok(&a, &b));
    }

    #[test]
    fn the_min_period_search_steps_down_then_bisects() {
        assert_eq!(next_search_target(&[(13000, true)]), Some(11700));
        assert_eq!(
            next_search_target(&[(13000, true), (11700, true), (10530, false)]),
            Some(11115)
        );
        assert_eq!(next_search_target(&[(11200, true), (11100, false)]), None);
        // A missed start has no next target: the search ends with no minimum.
        assert_eq!(next_search_target(&[(13000, false)]), None);
        assert_eq!(next_search_target(&[]), None);
        // The cap is not a convergence: a history of MAX_SEARCH_RUNS runs that has not converged
        // still has a next target, and the caller decides.
        let long: Vec<(u64, bool)> = (0..MAX_SEARCH_RUNS as u64)
            .map(|i| (20000 - i, true))
            .collect();
        assert!(next_search_target(&long).is_some());
        let mut done = vec![(13000, true), (11700, true), (10530, false), (11115, true)];
        done.extend([(10822, true), (10676, true), (10603, true)]);
        assert_eq!(next_search_target(&done), None);
        assert_eq!(
            min_met(&[(13000, true), (11700, true), (10530, false)]),
            Some(11700)
        );
        assert_eq!(min_met(&[(13000, false)]), None);
    }

    #[test]
    fn a_met_target_below_a_missed_one_is_reported_as_non_monotone() {
        let h = [(13000, true), (11700, false), (10530, true)];
        assert_eq!(non_monotone(&h), [(10530, 11700)]);
        assert_eq!(
            non_monotone(&[(13000, true), (11700, false)]),
            Vec::<(u64, u64)>::new()
        );
        // The search goes on from the smallest met target.
        assert_eq!(min_met(&h), Some(10530));
    }

    #[test]
    fn the_min_period_is_written_into_the_periods_table() {
        let t = "[[period]]\nvariant = \"a.x\"\nperiod_ps = { sky130 = 8000 }\nsource = \"v0\"\n\n\
                 [[period]]\nvariant = \"b.y\"\nperiod_ps = { sky130 = 9000 }\nsource = \"v1\"\n";
        let n = set_min_period(t, "a.x", "sky130_min_ps", 7000, "run 1").unwrap();
        assert!(
            n.contains("source = \"v0\"\nsky130_min_ps = 7000\nmin_source = \"run 1\"\n\n"),
            "{n}"
        );
        let p = crate::pulp::rtl_bench::Periods::parse(&n).unwrap();
        assert_eq!(p.period[0].sky130_min_ps, Some(7000));
        assert_eq!(p.period[1].sky130_min_ps, None);
        // A second search replaces the pair.
        let n2 = set_min_period(&n, "a.x", "sky130_min_ps", 6500, "run 2").unwrap();
        assert_eq!(n2.matches("sky130_min_ps").count(), 1, "{n2}");
        assert!(n2.contains("sky130_min_ps = 6500"));
        // The last entry of the file takes it too.
        let n3 = set_min_period(&n2, "b.y", "orfs_min_ps", 8000, "run 3").unwrap();
        assert!(n3.ends_with("orfs_min_source = \"run 3\"\n"), "{n3}");
        crate::pulp::rtl_bench::Periods::parse(&n3).unwrap();
        assert!(set_min_period(t, "c.z", "sky130_min_ps", 1, "x").is_err());
    }

    #[test]
    fn points_count_against_the_control_front_only_with_no_more_overflow() {
        let mk = |ours: Vec<FrontPoint>| {
            StoredFront::new(
                "a.x",
                "sky130",
                "abc",
                13000,
                ours,
                vec![
                    fp(13000, Some(12500.0), 100.0),
                    fp(10000, Some(11000.0), 110.0),
                ],
            )
            .unwrap()
        };
        let control = mk(vec![
            fp(13000, Some(12000.0), 90.0),
            fp(10000, Some(10400.0), 100.0),
        ]);
        let mut worse = fp(10000, Some(10300.0), 99.0);
        worse.overflow = Some(5.0);
        // The first point is the control's own (not dominated, equal overflow); the second beats
        // its control but has more overflow.
        let new = mk(vec![fp(13000, Some(12000.0), 90.0), worse]);
        assert_eq!(new.counting(&control), [true, false]);
        // A dominated point does not count.
        let dom = mk(vec![
            fp(13000, Some(12100.0), 95.0),
            fp(10000, Some(10400.0), 100.0),
        ]);
        assert_eq!(dom.counting(&control), [false, true]);
    }

    #[test]
    fn the_reference_period_is_above_the_largest_target_of_both_flows() {
        // Our flow misses its relaxed target: its targets reach above 13000.
        let ours = vec![
            fp(13000, Some(14000.0), 90.0),
            fp(15000, Some(14900.0), 80.0),
            fp(20000, Some(30000.0), 70.0),
        ];
        let orfs = vec![
            fp(13000, Some(12500.0), 100.0),
            fp(9000, Some(9500.0), 120.0),
        ];
        let s = StoredFront::new("a.x", "sky130", "abc", 13000, ours, orfs).unwrap();
        assert!((s.reference.0 - 22000.0).abs() < 1e-6, "{:?}", s.reference);
        // The area axis is 1.1 x the largest area of both flows (120 at the ORFS fast point,
        // above 1.1 x its 100 at the relaxed period); that point still counts.
        assert!((s.reference.1 - 132.0).abs() < 1e-6, "{:?}", s.reference);
        let fast = front_hypervolume(&s.orfs, s.reference).unwrap();
        let slow = front_hypervolume(&s.orfs[..1], s.reference).unwrap();
        assert!(fast > slow, "{fast} {slow}");
        // The point at 30000 ps is beyond the reference and counts 0.
        let without = front_hypervolume(&s.ours[..2], s.reference).unwrap();
        assert!(s.ours_hypervolume > 0.0);
        assert!((s.ours_hypervolume - without).abs() < 1e-9);
    }

    #[test]
    fn a_stored_front_is_checked_and_summarised() {
        let ours = vec![
            fp(13000, Some(12000.0), 90.0),
            fp(10000, Some(10400.0), 100.0),
        ];
        let orfs = vec![
            fp(13000, Some(12500.0), 100.0),
            fp(10000, Some(11000.0), 110.0),
        ];
        let s = StoredFront::new("a.x", "sky130", "abc", 13000, ours, orfs).unwrap();
        assert!((s.reference.0 - 14300.0).abs() < 1e-6);
        assert!((s.reference.1 - 121.0).abs() < 1e-6);
        assert!(s.ours_hypervolume > s.orfs_hypervolume);
        let text = serde_json::to_string(&s).unwrap();
        let name = s.file_name("20261117T000000Z");
        validate(Path::new(&format!("front-sky130/{name}")), &text).unwrap();
        assert!(validate(Path::new(&format!("front-asap7/{name}")), &text).is_err());
        assert!(validate(Path::new("front-sky130/x-a.x.json"), &text).is_err());
        let sum = s.summary(Some(10000), None);
        assert!(sum.contains("hypervolume ours / orfs"), "{sum}");
        assert!(sum.contains("ours 10000 ps, orfs - ps"), "{sum}");
        // A front with a missing point is refused.
        let bad = vec![fp(13000, None, 90.0)];
        assert!(StoredFront::new("a.x", "sky130", "abc", 13000, bad, s.orfs.clone()).is_err());
    }

    fn clock_judge() -> Judge {
        Judge {
            openroad: PathBuf::from("/x/openroad"),
            files: crate::pulp::openroad::OrFiles {
                lefs: vec![],
                libertys: vec![],
                set_rc: PathBuf::from("/x/setRC.tcl"),
            },
        }
    }

    /// The clock section propagates every clock with a source before the parasitics are
    /// estimated, reads the latency at the register clock pins and asks for the skew report; the
    /// path report of the plain script is not in it.
    #[test]
    fn the_clock_script_propagates_and_reports_latency_slew_and_skew() {
        let s = clock_judge().clock_script(Path::new("/x/a.def"), Path::new("/x/a.sdc"));
        let prop = s.find("set_propagated_clock $clk").expect(&s);
        let est = s.find("estimate_parasitics -placement").expect(&s);
        let lat = s.find("arrival_max_rise").expect(&s);
        let skew = s.find("report_clock_skew -setup").expect(&s);
        assert!(prop < est && est < lat && lat < skew, "{s}");
        assert!(s.contains("get_property $pin slew_max"), "{s}");
        assert!(s.contains("proc sc_key"), "{s}");
        assert!(!s.contains("report_checks"), "{s}");
        // A failing property or report fails the judge: nothing in the section is caught.
        let section = &s[s
            .find("foreach clk [all_clocks] {\n  if {[llength [get_property $clk sources]] == 0}")
            .expect(&s)..];
        assert!(!section.contains("catch"), "{section}");
        // The latency is the arrival less the time of the source edge: the rise edge, or the
        // fall edge for a pin behind an inversion (a register on the falling edge of the source).
        assert!(section.contains("[$clk waveform]"), "{section}");
        assert!(section.contains("$r - $rise"), "{section}");
        assert!(section.contains("$r - $fall"), "{section}");
        // The edge follows the polarity: the same direction of both transitions with the source
        // edges (non-inverted) counts from the rise, the opposite from the fall. Swapping the
        // condition or the branches fails here.
        assert!(
            section.contains(
                "if {($f - $r) * ($fall - $rise) >= 0} {\n      lappend arr [expr {$r - $rise}]\n    } else {\n      lappend arr [expr {$r - $fall}]\n    }"
            ),
            "{section}"
        );
        // A clock with no register clock pin prints its count and nothing else.
        assert!(
            section.contains("SC_CLOCK_LAT [get_name $clk] 0\""),
            "{section}"
        );
    }

    #[test]
    fn the_clock_section_is_read_per_clock() {
        let mut libs = LibCells::new();
        libs.insert("clkbuf".into(), lib_cell(10.0));
        let log = "SC_FRONT_CLK b1 clkbuf\nSC_FRONT_CLK b2 clkbuf\n\
                   SC_CLOCK_LAT clk 120 41.5 55 70.25 33.5\n\
                   SC_CLOCK_LAT other 0\n\
                   SC_CLOCK_SKEW_BEGIN\nClock clk\n   0.10 source latency a/CLK ^\n\
                   -0.02 target latency b/CLK ^\n   0.00 CRPR\n--------\n   28.75 setup skew\n\
                   SC_CLOCK_SKEW_END\n";
        let j = parse_clock_output(log, &libs).unwrap();
        assert_eq!(j.clock_cells.len(), 2);
        assert_eq!(j.clocks.len(), 2);
        let c = &j.clocks[0];
        assert_eq!(
            (
                c.name.as_str(),
                c.sinks,
                c.min_ps,
                c.median_ps,
                c.max_ps,
                c.worst_slew_ps
            ),
            ("clk", 120, Some(41.5), Some(55.0), Some(70.25), Some(33.5))
        );
        assert_eq!(c.skew_ps, Some(28.75));
        assert_eq!(j.clocks[1].skew_ps, None);
        // A clock with no register clock pin has no figure, not zeros.
        let o = &j.clocks[1];
        assert_eq!(
            (
                o.name.as_str(),
                o.sinks,
                o.min_ps,
                o.median_ps,
                o.max_ps,
                o.worst_slew_ps
            ),
            ("other", 0, None, None, None, None)
        );
        assert!(parse_clock_output("SC_CLOCK_LAT clk 1 2\n", &libs).is_err());
        // Zeros for a clock with sinks, or a count with no figures, are not read as a clock.
        assert!(parse_clock_output("SC_CLOCK_LAT clk 0 0 0 0 0\n", &libs).is_err());
        assert!(parse_clock_output("SC_CLOCK_LAT clk 5\n", &libs).is_err());
    }
}
