//! The timing columns of `bench corpus synth`: the critical path of the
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
//! The columns are the path with the worst setup slack, its delay from the launch edge (the time
//! of the launch edge itself is not counted), start and end (pin names of our timer,
//! instance or port names of `OpenSTA`) and the number of endpoints with a setup slack. WNS, TNS
//! and violators belong to the flows that set a period.

use std::collections::BTreeMap;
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

/// What the delay of the critical path includes, recorded in every row of a sky130 sweep.
pub(crate) const CONSTRAINTS: &str = "clock periods set to the recorded period, io delays 0, \
set_driving_cell lines removed (the ASAP7 cells are not in the sky130 library)";

/// What the delay of the critical path includes, recorded in every row of an ASAP7 sweep.
pub(crate) const CONSTRAINTS_KEPT_DRIVERS: &str = "clock periods set to the recorded period, \
io delays 0, the rest of the constraint file as written (set_driving_cell and set_load in the \
ps and fF of the library)";

/// The constraint text that both timers read: every clock period set to [`CLOCK_PERIOD`]
/// (written in the time unit of the library, `unit_ns` ns), the io delays set to 0 for both
/// kits (the column is the logic delay, so a port path has no budget of its own), and the
/// `set_driving_cell` commands removed unless the kit has their cell.
///
/// # Errors
/// The errors of [`with_period`].
pub(crate) fn timed_text(sdc: &str, unit_ns: f64, keep_drivers: bool) -> Result<String> {
    let t = with_zero_io_delays(&with_period(sdc, CLOCK_PERIOD / unit_ns)?);
    Ok(if keep_drivers {
        t
    } else {
        without_driving_cells(&t)
    })
}

/// The columns of one timer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ModeTiming {
    /// The delay (ns) from the launch edge to the endpoint of the path with the worst setup slack.
    pub critical_path_ns: f64,
    pub startpoint: Option<String>,
    pub endpoint: Option<String>,
    /// The endpoints with a setup slack.
    pub timed_endpoints: u64,
}

/// The timing columns of a row. A timer that did not run or failed has no entry (not measured).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct TimingRow {
    pub clock_period_ns: f64,
    pub constraints: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimate: Option<ModeTiming>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlate: Option<ModeTiming>,
    /// Absent when `SC_OPENSTA` is not set or the run failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opensta: Option<ModeTiming>,
    /// The warning lines of `OpenSTA`, recorded and not fatal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub opensta_warnings: Vec<String>,
    /// The outcome of each timing step that ran, by step name (`timing_estimate`, ...). Absent:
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

impl TimingRow {
    /// The first timing step that did not end well, in step order, with its outcome.
    pub(crate) fn first_failure(&self) -> Option<(&str, &TimingOutcome)> {
        let order = [
            "timing",
            "timing_estimate",
            "timing_correlate",
            "timing_opensta",
        ];
        order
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
        if t.len() == 3 && t[0] == "set" && vars.contains(&t[1]) && number(t[2]).is_some() {
            set.push(t[1]);
            line = format!("set {} {period}", t[1]);
        } else if let Some(i) = t.iter().position(|x| *x == "-period")
            && t.get(i + 1).is_some_and(|v| number(v).is_some())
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
            let new = period.to_string();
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

/// The constraint text with the value of every `set_input_delay` and `set_output_delay` set to 0.
/// The corpus files are written in ps and are read in the ns of the library, so their delays
/// would dominate every path from or to a port.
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

/// The constraint text without its `set_driving_cell` lines. Both timers refuse a library
/// cell that the library does not have (the ASAP7 cells of the corpus files are not in sky130:
/// `TIM0205` for ours), so neither times a driving cell.
pub(crate) fn without_driving_cells(sdc: &str) -> String {
    let mut out = String::new();
    for l in &commands(sdc) {
        if l.trim_start().starts_with("set_driving_cell") {
            continue;
        }
        out += l;
        out.push('\n');
    }
    out
}

/// The flow of one timer run: the library, the written netlist, the constraints, the flat view.
pub(crate) fn flow_text(
    sclibs: &[PathBuf],
    netlist: &Path,
    sdc: &Path,
    out_dir: &str,
) -> Result<String> {
    use crate::corpus::step_text;
    use serde_json::json;
    let mut t = String::new();
    for (path, cmd, params) in [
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
        (
            "report",
            "timing.report",
            json!({"out_dir": out_dir, "paths": 1, "digits": 4, "fanout": false, "cap": false,
                   "nets": false, "slack_bins": []}),
        ),
    ] {
        t += &step_text(path, cmd, &params)?;
        t.push('\n');
    }
    Ok(t)
}

fn after<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.lines().find_map(|l| l.trim().strip_prefix(prefix))
}

/// The columns from `summary.txt` and `paths.json` of `timing.report`.
pub(crate) fn parse_mode(summary: &str, paths: &str) -> Result<ModeTiming> {
    let timed = after(summary, "Timed:")
        .and_then(|t| t.trim().strip_prefix("setup "))
        .and_then(|t| t.split(',').next())
        .and_then(|t| t.trim().parse::<u64>().ok())
        .context("no `Timed: setup` line in summary.txt")?;
    let v: serde_json::Value = serde_json::from_str(paths).context("paths.json")?;
    let first = v["setup"].get(0).context("no setup path in paths.json")?;
    // The delay from the launch edge: a path launched on the falling edge does not add the half
    // period.
    let arrival = first["arrival"].as_f64().context("path without arrival")?
        - first["launch"]["clock_time"].as_f64().unwrap_or(0.0);
    Ok(ModeTiming {
        critical_path_ns: arrival / 1000.0,
        startpoint: first["points"][0]["name"].as_str().map(str::to_owned),
        endpoint: first["endpoint"].as_str().map(str::to_owned),
        timed_endpoints: timed,
    })
}

/// The script of `OpenSTA`: the script of `bench ref-synth --design` and the critical path.
pub(crate) fn sta_script(libs: &[PathBuf], netlist: &Path, top: &str, sdc: &Path) -> String {
    let mut s = String::new();
    // The first file is read by the script of `bench ref-synth`; the others go before it.
    for l in libs.iter().skip(1) {
        let _ = writeln!(s, "read_liberty {}", l.display());
    }
    let first = libs.first().map_or(Path::new(""), PathBuf::as_path);
    s += &crate::ref_designs::sta_script(first, netlist, top, sdc);
    s.push_str(
        "puts \"CRITICAL_BEGIN\"\n\
         report_checks -path_delay max -group_path_count 1 -digits 4 -format full\n\
         puts \"CRITICAL_END\"\n",
    );
    s
}

/// The columns from the output of [`sta_script`]: of the paths between the markers, the one with
/// the least slack. `OpenSTA` prints times in the time unit of the Liberty files, `unit_ns` ns
/// (the files of a kit have one unit, `LB0074`).
pub(crate) fn parse_sta(text: &str, unit_ns: f64) -> Result<ModeTiming> {
    let base = crate::ref_designs::parse_sta(text).context("no slack in the OpenSTA output")?;
    let block = text
        .split("CRITICAL_BEGIN")
        .nth(1)
        .and_then(|t| t.split("CRITICAL_END").next())
        .context("no critical path block")?;
    let (mut start, mut end, mut arrival, mut launch) = (None, None, None, None);
    let mut best: Option<(f64, Option<String>, Option<String>, f64)> = None;
    for l in block.lines() {
        let t = l.trim();
        if let Some(x) = t.strip_prefix("Startpoint:") {
            start = x.split_whitespace().next().map(str::to_owned);
            arrival = None;
            launch = None;
        } else if let Some(x) = t.strip_prefix("Endpoint:") {
            end = x.split_whitespace().next().map(str::to_owned);
        } else if launch.is_none() && t.contains("clock ") && t.ends_with("edge)") {
            // `<delay> <time> clock <name> (rise edge)`: the time of the launch edge.
            launch = t.split_whitespace().next().and_then(number);
        } else if t.ends_with("data arrival time") {
            // The first line is the launch side; the required side repeats it negated.
            if arrival.is_none() {
                arrival = t.split_whitespace().next().and_then(number);
            }
        } else if t.ends_with("slack (MET)") || t.ends_with("slack (VIOLATED)") {
            let slack = t.split_whitespace().next().and_then(number);
            if let (Some(s), Some(a)) = (slack, arrival)
                && best.as_ref().is_none_or(|b| s < b.0)
            {
                best = Some((s, start.clone(), end.clone(), a - launch.unwrap_or(0.0)));
            }
        }
    }
    let (_, startpoint, endpoint, arrival) = best.context("no timed path in the OpenSTA output")?;
    Ok(ModeTiming {
        critical_path_ns: arrival * unit_ns,
        startpoint,
        endpoint,
        timed_endpoints: base.counts.timed_setup,
    })
}

/// The warning lines of an `OpenSTA` output.
pub(crate) fn sta_warnings(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| l.trim_start().starts_with("Warning"))
        .map(str::to_owned)
        .collect()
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
        assert_eq!(
            without_driving_cells("a\nset_driving_cell -lib_cell X \\\n  -pin Y d\nb\n"),
            "a\nb\n"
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
        let t = without_driving_cells(&with_zero_io_delays(&with_period(sdc, 1000.0).unwrap()));
        assert!(!t.contains("set_driving_cell"), "{t}");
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
        assert_eq!(cs.len() + 1, all.len(), "{cs:?}");
    }

    #[test]
    fn the_asap7_copy_keeps_the_driving_cells_and_sets_the_period_in_ps() {
        let sdc = "set clk_period 1000\ncreate_clock -name c -period $clk_period [get_ports clk]\n\
                   set_input_delay 100 -clock c [get_ports a]\n\
                   set_driving_cell -lib_cell INVx1_ASAP7_75t_R -pin Y [get_ports a]\n\
                   set_load 1.0 [all_outputs]\n";
        let t = timed_text(sdc, 0.001, true).unwrap();
        assert!(t.contains("set clk_period 10000000\n"), "{t}");
        assert!(
            t.contains("set_driving_cell -lib_cell INVx1_ASAP7_75t_R"),
            "{t}"
        );
        assert!(t.contains("set_input_delay 0 -clock c"), "{t}");
        assert!(t.contains("set_load 1.0 [all_outputs]"), "{t}");
        let hd = timed_text(sdc, 1.0, false).unwrap();
        assert!(hd.contains("set clk_period 10000\n"), "{hd}");
        assert!(!hd.contains("set_driving_cell"), "{hd}");
    }

    #[test]
    fn opensta_reads_every_liberty_file() {
        let libs = [
            PathBuf::from("/a.lib"),
            PathBuf::from("/b.lib"),
            PathBuf::from("/c.lib"),
        ];
        let s = sta_script(&libs, Path::new("/n.v"), "top", Path::new("/t.sdc"));
        let reads: Vec<&str> = s
            .lines()
            .filter(|l| l.starts_with("read_liberty"))
            .collect();
        assert_eq!(reads.len(), 3, "{s}");
        assert!(s.find("read_liberty /a.lib").unwrap() < s.find("read_verilog").unwrap());
    }

    #[test]
    fn a_mode_is_read_from_the_report_files() {
        let summary = "Endpoints: 9\nTimed: setup 7, hold 5\n";
        let paths = r#"{"setup":[{"endpoint":"u/q/D","arrival":1234.5,"launch":{"clock_time":234.5},"points":[{"name":"clk_i"}]}],"hold":[]}"#;
        let m = parse_mode(summary, paths).unwrap();
        assert!((m.critical_path_ns - 1.0).abs() < 1e-12);
        assert_eq!(m.startpoint.as_deref(), Some("clk_i"));
        assert_eq!(m.endpoint.as_deref(), Some("u/q/D"));
        assert_eq!(m.timed_endpoints, 7);
        assert!(parse_mode("Endpoints: 1\n", paths).is_err());
    }

    #[test]
    fn the_opensta_output_gives_the_path_with_the_least_slack() {
        let text = "worst slack max 1.0\nworst slack min 0.5\ntns max 0.0\nENDPOINTS 3\n\
            CRITICAL_BEGIN\nStartpoint: a (input port)\n0.0 0.0 clock c (rise edge)\nEndpoint: b (output port)\n\
            3.0 data arrival time\n-3.0 data arrival time\n9.0 slack (MET)\n\
            Startpoint: c (flop)\n10.0 10.0 clock c (fall edge)\nEndpoint: d (flop)\n15.5 data arrival time\n-15.5 data arrival time\n2.0 slack (MET)\n\
            CRITICAL_END\n";
        let m = parse_sta(text, 1.0).unwrap();
        assert_eq!(m.startpoint.as_deref(), Some("c"));
        assert_eq!(m.endpoint.as_deref(), Some("d"));
        assert!((m.critical_path_ns - 5.5).abs() < 1e-12);
        // A library in ps: the same numbers are ps.
        let ps = parse_sta(text, 0.001).unwrap();
        assert!((ps.critical_path_ns - 0.0055).abs() < 1e-15);
        assert!(parse_sta("nothing", 1.0).is_err());
    }
}
