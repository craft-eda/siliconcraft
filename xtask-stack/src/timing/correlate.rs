//! The endpoint side of the correlation: the late slacks of `siliconcraft` (from `paths.json` of
//! `timing.report`) and of `OpenSTA` and `OpenROAD` (from their Tcl output), and the scripts
//! that make the tools print them.
//!
//! A correlation endpoint is the data pin of a flip-flop or an output port that `siliconcraft` times; the
//! slack is the late (setup) slack, the worst of rise and fall. `timing.report` with one path
//! per endpoint gives the worst path of every timed endpoint. `OpenSTA` prints
//! `get_property <pin> slack_max` (the worst of rise and fall) for every pin of
//! `sta::endpoints`; endpoints it does not constrain print `INF` and are left out. Names are
//! matched after the escape characters are dropped.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

/// The setup paths of `paths.json`, only the fields used here.
#[derive(Debug, Deserialize)]
struct PathsFile {
    setup: Vec<PathRec>,
    #[serde(default)]
    hold: Vec<PathRec>,
}

#[derive(Debug, Deserialize)]
struct PathRec {
    endpoint: String,
    slack: f64,
    capture: Option<Capture>,
    points: Vec<Point>,
}

#[derive(Debug, Deserialize)]
struct Capture {
    kind: String,
}

/// A point of a path: a pin with its delay and slew.
#[derive(Debug, Clone, Deserialize, PartialEq)]
pub struct Point {
    /// `pin` or `net`.
    pub kind: String,
    /// The pin or net name.
    pub name: String,
    /// The library cell of a cell pin.
    pub cell: Option<String>,
    /// The slew in ps.
    pub slew: Option<f64>,
    /// The delay added at the point in ps.
    pub incr: f64,
    /// The arrival in ps.
    pub at: f64,
}

/// The endpoints of one `siliconcraft` report.
#[derive(Debug, Default)]
pub struct ScEndpoints {
    /// Late slack in ps of each correlation endpoint.
    pub slack: BTreeMap<String, f64>,
    /// The worst path of each correlation endpoint.
    pub path: BTreeMap<String, Vec<Point>>,
    /// The endpoints of other kinds (latch, clock gate) that are left out, with their kind.
    pub other: BTreeMap<String, String>,
    /// Early (hold) slack in ps of each flip-flop data pin and output port with a hold check.
    pub hold: BTreeMap<String, f64>,
}

/// Reads the worst setup path of every endpoint from `paths.json`.
///
/// # Errors
/// A file that cannot be read or parsed, or an endpoint that appears twice.
pub fn sc_endpoints(paths_json: &Path) -> Result<ScEndpoints> {
    let text = std::fs::read_to_string(paths_json)
        .with_context(|| format!("cannot read {}", paths_json.display()))?;
    parse_sc(&text).with_context(|| paths_json.display().to_string())
}

fn parse_sc(text: &str) -> Result<ScEndpoints> {
    let f: PathsFile = serde_json::from_str(text)?;
    let mut out = ScEndpoints::default();
    for p in f.setup {
        let kind = p.capture.map_or_else(|| "none".to_owned(), |c| c.kind);
        if kind == "flop" || kind == "output_port" {
            if out.slack.insert(p.endpoint.clone(), p.slack).is_some() {
                bail!("endpoint {} has two paths", p.endpoint);
            }
            out.path.insert(p.endpoint, p.points);
        } else {
            out.other.insert(p.endpoint, kind);
        }
    }
    for p in f.hold {
        let kind = p.capture.map_or_else(|| "none".to_owned(), |c| c.kind);
        if (kind == "flop" || kind == "output_port")
            && out.hold.insert(p.endpoint.clone(), p.slack).is_some()
        {
            bail!("endpoint {} has two hold paths", p.endpoint);
        }
    }
    Ok(out)
}

/// Drops the escape characters of a name that a tool printed.
pub fn plain(s: &str) -> String {
    super::extract::unescape(s)
}

/// What a Tcl run of `OpenSTA` or `OpenROAD` printed.
#[derive(Debug, Default)]
pub struct ToolOut {
    /// Late slack in ps of every endpoint with a finite slack.
    pub slack: BTreeMap<String, f64>,
    /// The input capacitance in fF of every cell input pin (`PINCAP` lines).
    pub pin_cap: BTreeMap<String, f64>,
    /// The drivers that `report_parasitic_annotation -report_unannotated` lists.
    pub unannotated: Vec<String>,
    /// The count of partially annotated drivers.
    pub partial: Option<u64>,
    /// The `Warning` and `Error` lines.
    pub diagnostics: Vec<String>,
    /// The rows of `report_power`: the group (`Sequential`, `Combinational`, `Clock`, `Macro`,
    /// `Pad` or `Total`) and its internal, switching, leakage and total power in nW.
    pub power: BTreeMap<String, [f64; 4]>,
}

/// The rows of the `report_power` table, by the name `OpenSTA` prints.
const POWER_GROUPS: [&str; 6] = [
    "Sequential",
    "Combinational",
    "Clock",
    "Macro",
    "Pad",
    "Total",
];

/// Reads the output of a script of [`script`]. Times and capacitances are scaled by the
/// `UNITS` line (seconds and farads per library unit).
///
/// # Errors
/// A number that cannot be read, or no `UNITS` line.
#[allow(
    clippy::many_single_char_names,
    reason = "w is a line's words, t and c its units"
)]
pub fn parse_tool(text: &str) -> Result<ToolOut> {
    let mut out = ToolOut::default();
    let (mut t, mut c) = (None, None);
    let mut in_unannotated = false;
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        if w.first()
            .is_some_and(|f| f.starts_with("Warning") || f.starts_with("Error"))
            || line.starts_with("[WARNING") && !line.contains("ORD-2056")
            || line.starts_with("[ERROR")
        {
            out.diagnostics.push(line.to_owned());
        }
        match w.as_slice() {
            ["UNITS", ts, cs, ..] => {
                t = Some(ts.parse::<f64>()? * 1e12);
                c = Some(cs.parse::<f64>()? * 1e15);
            }
            // `report_power` prints watts: group, internal, switching, leakage, total, share.
            [g, i, sw, l, tot, ..] if POWER_GROUPS.contains(g) && i.parse::<f64>().is_ok() => {
                let w = |x: &str| -> Result<f64> {
                    Ok(x.parse::<f64>().with_context(|| format!("bad power {x}"))? * 1e9)
                };
                out.power
                    .insert((*g).to_owned(), [w(i)?, w(sw)?, w(l)?, w(tot)?]);
            }
            ["EP", name, s] => {
                let scale = t.context("EP before UNITS")?;
                if *s != "INF" && *s != "-INF" {
                    let v: f64 = s.parse().with_context(|| format!("bad slack {s}"))?;
                    out.slack
                        .entry(plain(name))
                        .and_modify(|o| *o = o.min(v * scale))
                        .or_insert(v * scale);
                }
            }
            ["PINCAP", name, v] => {
                let scale = c.context("PINCAP before UNITS")?;
                let v: f64 = v.parse().with_context(|| format!("bad capacitance {v}"))?;
                out.pin_cap.insert(plain(name), v * scale);
            }
            ["Found", _, "unannotated", "drivers."] => in_unannotated = true,
            ["Found", n, "partially", "unannotated", "drivers."] => {
                in_unannotated = false;
                out.partial = Some(n.parse()?);
            }
            [name] if in_unannotated => out.unannotated.push(plain(name)),
            _ => in_unannotated = false,
        }
    }
    if t.is_none() {
        bail!("no UNITS line in the output");
    }
    Ok(out)
}

/// What a script reads and does.
pub struct Script<'a> {
    /// The tech LEF and the cell LEF files (`OpenROAD` only).
    pub lefs: &'a [String],
    /// The Liberty file (used when `corners` is empty).
    pub liberty: &'a Path,
    /// The corners, each with its Liberty file. With any, the script defines them
    /// (`define_corners`) and reads each file for its corner. The `EP` slack of an endpoint is
    /// then the worst over the corners.
    pub corners: Vec<(&'a str, &'a Path)>,
    /// With corners: the folder where the script writes the setup and the hold paths of each
    /// corner, one path per endpoint, as JSON (`report_checks -corner`, see [`corner_json`]).
    pub corner_dir: Option<&'a Path>,
    /// The Verilog netlist (`OpenSTA`) or the placed DEF (`OpenROAD`).
    pub design: &'a Path,
    /// The top module (`OpenSTA` only).
    pub top: &'a str,
    /// The SDC file.
    pub sdc: &'a Path,
    /// The SPEF to read (`OpenSTA`).
    pub spef: Option<&'a Path>,
    /// The unit RC of signal and clock nets to estimate with and the SPEF to write
    /// (`OpenROAD`): kOhm and fF per micron, resistance then capacitance, horizontal then
    /// vertical.
    pub estimate: Option<([f64; 4], [f64; 4], &'a Path)>,
    /// Print the input capacitance of every cell input pin.
    pub pin_caps: bool,
    /// Write the worst late path of every endpoint as JSON (`OpenSTA`).
    pub paths_json: Option<&'a Path>,
    /// Report the power (`OpenSTA`): set the activity of the inputs to the defaults of `siliconcraft`
    /// ([`INPUT_ACTIVITY`], [`INPUT_DUTY`]), run `power_pre`, and print `report_power`, which
    /// `parse_tool` reads into [`ToolOut::power`], then run `power_post`.
    pub power: bool,
    /// With `power`: Tcl run after the input defaults and before the endpoints, for example
    /// activities of pins.
    pub power_pre: &'a str,
    /// With `power`: Tcl run after `report_power`, for example a dump of activities.
    pub power_post: &'a str,
}

/// The activity of an input port that has no value of its own, in transitions per cycle of the
/// fastest clock: the default of `power.input_activity`, and the value the reference tool
/// prints as its own default.
pub const INPUT_ACTIVITY: f64 = 0.1;

/// The duty of such an input: the default of `power.input_duty`.
pub const INPUT_DUTY: f64 = 0.5;

/// The density of the fixed activities of the gated power runs and of the judge, in toggles per
/// ns, and their duty.
pub(crate) const FIXED_DENSITY: f64 = 0.01;
pub(crate) const FIXED_DUTY: f64 = 0.5;

/// The Tcl of the input defaults: the activity of an input port without a value of its own.
pub(crate) fn input_activity_tcl() -> String {
    format!("set_power_activity -input -activity {INPUT_ACTIVITY} -duty {INPUT_DUTY}\n")
}

/// The Tcl of the registers run: the output pins of the flops on a net. The pins no net carries
/// are counted (`NOREGNET`): they take the register rule of each tool. `time_unit_ns` is the
/// time unit of the commands of the tool in ns (1 for the library unit of the correlation runs,
/// 0.001 for the judge, which sets `-time ps`): the density is per time unit.
pub(crate) fn registers_tcl(time_unit_ns: f64) -> String {
    let density = (FIXED_DENSITY * time_unit_ns * 1e12).round() / 1e12;
    format!(
        "set sc_regs {{}}\nset sc_nonet 0\n\
         foreach pin [all_registers -edge_triggered -output_pins] {{\n  \
         if {{[get_nets -quiet -of_objects $pin] ne \"\"}} {{ lappend sc_regs $pin }} \
         else {{ incr sc_nonet }}\n}}\n\
         puts \"NOREGNET $sc_nonet\"\n\
         set_power_activity -pins $sc_regs -density {density} -duty {FIXED_DUTY}\n"
    )
}

/// `UNITS <time scale> <capacitance scale> <power scale>`, then an `EP <pin> <slack>` line per endpoint
/// (the late slack of the path end of every endpoint with a timing check or an output delay, `sta::find_timing_paths`; `sta::endpoints` also lists internal pins that a generated clock makes endpoints): the print loop that
/// `parse_tool` reads, at the end of [`script`].
const ENDPOINT_TAIL: &str = "puts \"UNITS [sta::unit_scale time] [sta::unit_scale capacitance]\"\n\
     foreach pe [sta::find_timing_paths -path_delay max -group_path_count 1000000 \
     -endpoint_path_count 1 -unique_paths_to_endpoint] {\n  \
     puts \"EP [get_full_name [$pe pin]] [expr {[$pe slack] / [sta::unit_scale time]}]\"\n}\n";

/// The file where [`script`] writes the paths of `corner` for `side` (`setup` or `hold`).
pub fn corner_json(dir: &Path, corner: &str, side: &str) -> std::path::PathBuf {
    dir.join(format!("sta-{corner}-{side}.json"))
}

/// The slack in ps of every endpoint in the JSON of `report_checks` (seconds). An endpoint in
/// two path groups takes the worse slack.
///
/// # Errors
/// A text that is not that JSON.
pub fn sta_slacks(json: &str) -> Result<BTreeMap<String, f64>> {
    #[derive(Deserialize)]
    struct File {
        checks: Vec<Check>,
    }
    #[derive(Deserialize)]
    struct Check {
        endpoint: String,
        slack: f64,
    }
    let f: File = serde_json::from_str(json).context("OpenSTA path JSON")?;
    let mut out = BTreeMap::new();
    for c in f.checks {
        let v = c.slack * 1e12;
        out.entry(plain(&c.endpoint))
            .and_modify(|o: &mut f64| *o = o.min(v))
            .or_insert(v);
    }
    Ok(out)
}

/// The Tcl script of one run. It prints `UNITS` (seconds and farads per library unit), then
/// an `EP <pin> <slack>` line per endpoint, and with `pin_caps` a `PINCAP <pin> <cap>` line per
/// cell input pin. With `paths_json` it writes the worst late path of every endpoint there
/// (`report_checks -format json`).
pub fn script(s: &Script<'_>) -> String {
    let mut t = String::new();
    for l in s.lefs {
        let _ = writeln!(t, "read_lef {l}");
    }
    if s.corners.is_empty() {
        let _ = writeln!(t, "read_liberty {}", s.liberty.display());
    } else {
        let names: Vec<&str> = s.corners.iter().map(|(n, _)| *n).collect();
        let _ = writeln!(t, "define_corners {}", names.join(" "));
        for (name, lib) in &s.corners {
            let _ = writeln!(t, "read_liberty -corner {name} {}", lib.display());
        }
    }
    if s.lefs.is_empty() {
        let _ = writeln!(
            t,
            "read_verilog {}\nlink_design {}",
            s.design.display(),
            s.top
        );
    } else {
        let _ = writeln!(t, "read_def {}", s.design.display());
    }
    let _ = writeln!(t, "read_sdc {}", s.sdc.display());
    if let Some(spef) = s.spef {
        let _ = writeln!(
            t,
            "read_spef {}\nreport_parasitic_annotation -report_unannotated",
            spef.display()
        );
    }
    if let Some((signal, clock, out)) = s.estimate {
        // kOhm and fF per micron to library units per micron.
        let _ = writeln!(
            t,
            "set rs [expr {{1000.0 / [sta::unit_scale resistance]}}]\n\
             set cs [expr {{1e-15 / [sta::unit_scale capacitance]}}]"
        );
        for (kind, [hr, hc, vr, vc]) in [("-signal", signal), ("-clock", clock)] {
            let _ = writeln!(
                t,
                "set_wire_rc {kind} -h_resistance [expr {{{hr:e} * $rs}}] \
                 -h_capacitance [expr {{{hc:e} * $cs}}] -v_resistance [expr {{{vr:e} * $rs}}] \
                 -v_capacitance [expr {{{vc:e} * $cs}}]"
            );
        }
        let _ = writeln!(
            t,
            "estimate_parasitics -placement -spef_file {}",
            out.display()
        );
    }
    if s.power {
        t.push_str(&input_activity_tcl());
        t.push_str(s.power_pre);
    }
    t.push_str(ENDPOINT_TAIL);
    if let Some(dir) = s.corner_dir {
        for (name, _) in &s.corners {
            for (side, delay) in [("setup", "max"), ("hold", "min")] {
                let _ = writeln!(
                    t,
                    "report_checks -corner {name} -path_delay {delay} -group_path_count 1000000 \
                     -endpoint_path_count 1 -format json -digits 6 > {}",
                    corner_json(dir, name, side).display()
                );
            }
        }
    }
    if let Some(p) = s.paths_json {
        let _ = writeln!(
            t,
            "report_checks -path_delay max -group_path_count 1000000 -endpoint_path_count 1 \
             -format json -digits 6 > {}",
            p.display()
        );
    }
    if s.pin_caps {
        t.push_str(
            "foreach inst [get_cells *] {\n  \
             foreach pin [get_pins -of_objects $inst] {\n    \
             if {[get_property $pin direction] == \"input\"} {\n      \
             set lp [get_lib_pins [get_property $inst ref_name]/[get_property $pin lib_pin_name]]\n      \
             puts \"PINCAP [get_full_name $pin] [get_property $lp capacitance]\"\n    }\n  }\n}\n",
        );
    }
    if s.power {
        t.push_str("report_power -digits 9\n");
        t.push_str(s.power_post);
    }
    t
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_are_path_ends_not_every_endpoint_of_the_search() {
        // The tail prints one `EP` line per path end; the internal pin `_06658_/A` that
        // `sta::endpoints` adds under a generated clock has no path end, so it has no line.
        assert!(
            ENDPOINT_TAIL.contains("sta::find_timing_paths"),
            "{ENDPOINT_TAIL}"
        );
        assert!(!ENDPOINT_TAIL.contains("sta::endpoints"), "{ENDPOINT_TAIL}");
        // A captured run: seconds scaled to the library unit by the tail, two path ends of one
        // pin in two groups keep the worse slack.
        let out = parse_tool("UNITS 1e-09 1e-15\nEP r/D -2.16\nEP r/D -0.5\nEP y 1.21\nEP z INF\n")
            .unwrap();
        assert_eq!(out.slack.len(), 2);
        assert!((out.slack["r/D"] + 2160.0).abs() < 1e-6, "{:?}", out.slack);
        assert!((out.slack["y"] - 1210.0).abs() < 1e-9);
    }

    #[test]
    fn sc_paths_give_flop_and_output_endpoints() {
        let text = r#"{"setup": [
            {"endpoint": "r/D", "slack": -1.5, "capture": {"kind": "flop"}, "points": [
                {"kind": "pin", "name": "q/CLK", "cell": "dff", "fanout": null, "cap": null,
                 "slew": 0.0, "incr": 0.0, "at": 0.0, "edge": "rise"}]},
            {"endpoint": "y", "slack": 3.0, "capture": {"kind": "output_port"}, "points": []},
            {"endpoint": "g/GATE", "slack": 1.0, "capture": {"kind": "clock_gate"}, "points": []}
        ], "hold": []}"#;
        let e = parse_sc(text).unwrap();
        assert_eq!(
            e.slack.into_iter().collect::<Vec<_>>(),
            [("r/D".to_owned(), -1.5), ("y".to_owned(), 3.0)]
        );
        assert_eq!(e.path["r/D"][0].name, "q/CLK");
        assert_eq!(e.other["g/GATE"], "clock_gate");
        let twice = r#"{"setup": [
            {"endpoint": "y", "slack": 3.0, "capture": {"kind": "output_port"}, "points": []},
            {"endpoint": "y", "slack": 4.0, "capture": {"kind": "output_port"}, "points": []}
        ]}"#;
        assert!(parse_sc(twice).is_err());
    }

    #[test]
    fn tool_output_is_scaled_and_unescaped() {
        let text = "Warning 1650: x.spef line 3, net n not found.\n\
                    Found 2 unannotated drivers.\n clk\n u\\[1\\]/GCLK\n\
                    Found 0 partially unannotated drivers.\n\
                    UNITS 1e-09 1e-12\nEP a\\[1\\]/D -0.25\nEP y INF\nPINCAP u/A 0.002\n";
        let o = parse_tool(text).unwrap();
        assert_eq!(o.slack.len(), 1);
        assert!((o.slack["a[1]/D"] + 250.0).abs() < 1e-9);
        assert!((o.pin_cap["u/A"] - 2.0).abs() < 1e-12);
        assert_eq!(o.unannotated, ["clk", "u[1]/GCLK"]);
        assert_eq!(o.partial, Some(0));
        assert_eq!(o.diagnostics.len(), 1);
        assert!(parse_tool("EP a 1\n").is_err());
    }

    /// `script` ends with the exact print loop that `parse_tool` reads.
    #[test]
    fn endpoint_tail_is_the_one_script_uses() {
        let tail = ENDPOINT_TAIL;
        assert!(
            tail.contains("puts \"UNITS [sta::unit_scale time] [sta::unit_scale capacitance]\"\n")
        );
        assert!(tail.contains("foreach pe [sta::find_timing_paths -path_delay max "));
        assert!(tail.contains(
            "puts \"EP [get_full_name [$pe pin]] [expr {[$pe slack] / [sta::unit_scale time]}]\"\n"
        ));
        let base = Script {
            lefs: &[],
            liberty: Path::new("hd.lib"),
            corners: Vec::new(),
            corner_dir: None,
            design: Path::new("n.v"),
            top: "top",
            sdc: Path::new("c.sdc"),
            spef: None,
            estimate: None,
            pin_caps: false,
            paths_json: None,
            power: false,
            power_pre: "",
            power_post: "",
        };
        assert!(script(&base).ends_with(tail));
    }

    #[test]
    fn scripts_read_what_each_tool_needs() {
        let p = Path::new;
        let base = Script {
            lefs: &[],
            liberty: p("hd.lib"),
            corners: Vec::new(),
            corner_dir: None,
            design: p("n.v"),
            top: "top",
            sdc: p("c.sdc"),
            spef: Some(p("d.spef")),
            estimate: None,
            pin_caps: true,
            paths_json: Some(p("p.json")),
            power: false,
            power_pre: "",
            power_post: "",
        };
        let sta = script(&base);
        assert!(sta.starts_with("read_liberty hd.lib\nread_verilog n.v\nlink_design top\nread_sdc c.sdc\nread_spef d.spef\n"), "{sta}");
        assert!(sta.contains("PINCAP"));
        assert!(
            sta.contains("-endpoint_path_count 1 -format json -digits 6 > p.json"),
            "{sta}"
        );
        let lefs = ["t.tlef".to_owned()];
        let or = script(&Script {
            lefs: &lefs,
            design: p("d.def"),
            spef: None,
            estimate: Some(([0.1, 0.2, 0.3, 0.4], [0.5, 0.6, 0.7, 0.8], p("or.spef"))),
            pin_caps: false,
            paths_json: None,
            ..base
        });
        assert!(
            or.starts_with("read_lef t.tlef\nread_liberty hd.lib\nread_def d.def\n"),
            "{or}"
        );
        assert!(or.contains("-h_resistance [expr {1e-1 * $rs}]"), "{or}");
        assert!(or.contains("-v_capacitance [expr {4e-1 * $cs}]"), "{or}");
        assert!(
            or.contains("estimate_parasitics -placement -spef_file or.spef"),
            "{or}"
        );
        assert!(!or.contains("PINCAP") && !or.contains("read_spef"));
        assert!(
            or.contains("set_wire_rc -clock -h_resistance [expr {5e-1 * $rs}]"),
            "{or}"
        );
        assert!(
            or.contains("set_wire_rc -signal -h_resistance [expr {1e-1 * $rs}]"),
            "{or}"
        );
    }

    /// Two corners give `define_corners`, one `read_liberty -corner` per corner instead of the
    /// plain `read_liberty`, and the setup and hold paths of each corner.
    #[test]
    fn two_corners_define_corners_and_read_each_liberty() {
        let p = Path::new;
        let t = script(&Script {
            lefs: &[],
            liberty: p("hd.lib"),
            corners: vec![("ss", p("ss.lib")), ("ff", p("ff.lib"))],
            corner_dir: Some(p("d")),
            design: p("n.v"),
            top: "top",
            sdc: p("c.sdc"),
            spef: None,
            estimate: None,
            pin_caps: false,
            paths_json: None,
            power: false,
            power_pre: "",
            power_post: "",
        });
        assert!(
            t.starts_with(
                "define_corners ss ff\nread_liberty -corner ss ss.lib\n\
                 read_liberty -corner ff ff.lib\nread_verilog n.v\n"
            ),
            "{t}"
        );
        assert!(!t.contains("read_liberty hd.lib"), "{t}");
        assert!(t.contains(ENDPOINT_TAIL), "{t}");
        assert!(
            t.contains(
                "report_checks -corner ff -path_delay min -group_path_count 1000000 \
                 -endpoint_path_count 1 -format json -digits 6 > d/sta-ff-hold.json\n"
            ),
            "{t}"
        );
        assert!(t.contains("-corner ss -path_delay max"), "{t}");
        assert!(t.contains("> d/sta-ss-setup.json\n"), "{t}");
    }

    #[test]
    fn hold_slacks_are_read_from_sc() {
        let text = r#"{"setup": [], "hold": [
            {"endpoint": "r/D", "slack": 0.25, "capture": {"kind": "flop"}, "points": []},
            {"endpoint": "g/GATE", "slack": 1.0, "capture": {"kind": "clock_gate"}, "points": []}
        ]}"#;
        let e = parse_sc(text).unwrap();
        assert_eq!(
            e.hold.into_iter().collect::<Vec<_>>(),
            [("r/D".to_owned(), 0.25)]
        );
    }

    /// The slacks of `report_checks` JSON are in seconds, names are unescaped, and an endpoint
    /// in two groups takes the worse slack.
    #[test]
    fn opensta_path_slacks_are_scaled_and_the_worse_one_counts() {
        let j = r#"{"checks": [
            {"endpoint": "a\\[1\\]/D", "slack": 5.0e-10},
            {"endpoint": "y", "slack": 1.0e-10},
            {"endpoint": "y", "slack": -2.0e-10}
        ]}"#;
        let m = sta_slacks(j).unwrap();
        assert_eq!(m.len(), 2);
        assert!((m["a[1]/D"] - 500.0).abs() < 1e-9);
        assert!((m["y"] + 200.0).abs() < 1e-9);
        assert!(sta_slacks("{}").is_err());
    }

    /// The power script sets the input activity of `siliconcraft`, the constant inputs and prints
    /// `report_power` after the endpoints, and `parse_tool` reads its rows as nW.
    #[test]
    fn the_power_script_and_its_table_are_read() {
        let p = Path::new;
        let t = script(&Script {
            lefs: &[],
            liberty: p("hd.lib"),
            corners: Vec::new(),
            corner_dir: None,
            design: p("n.v"),
            top: "top",
            sdc: p("c.sdc"),
            spef: Some(p("d.spef")),
            estimate: None,
            pin_caps: false,
            paths_json: None,
            power: true,
            power_pre: "set_power_activity -pins $q -density 0.01\n",
            power_post: "puts DUMP\n",
        });
        assert!(
            t.contains(
                "read_spef d.spef\nreport_parasitic_annotation -report_unannotated\n\
                 set_power_activity -input -activity 0.1 -duty 0.5\n\
                 set_power_activity -pins $q -density 0.01\nputs \"UNITS"
            ),
            "{t}"
        );
        assert!(t.ends_with("report_power -digits 9\nputs DUMP\n"), "{t}");
        let text = "UNITS 1e-09 1e-12\n\
            Group  Internal  Switching  Leakage  Total\n\
            Power  Power  Power  Power (Watts)\n\
            Sequential 8.5e-03 2.5e-03 2.5e-08 1.1e-02  22.1%\n\
            Clock 3.8e-03 2.9e-03 3.75e-09 6.7e-03  13.5%\n\
            Total 2.1e-02 2.8e-02 6.1e-08 5.0e-02 100.0%\n\
            42.4%  57.6%  0.0%\n";
        let o = parse_tool(text).unwrap();
        assert_eq!(o.power.len(), 3);
        assert!((o.power["Sequential"][0] - 8.5e6).abs() < 1e-3);
        assert!((o.power["Clock"][2] - 3.75).abs() < 1e-9);
        assert!((o.power["Total"][3] - 5.0e7).abs() < 1e-3);
        // A script without power prints no report and no activity.
        let plain = script(&Script {
            lefs: &[],
            liberty: p("hd.lib"),
            corners: Vec::new(),
            corner_dir: None,
            design: p("n.v"),
            top: "top",
            sdc: p("c.sdc"),
            spef: None,
            estimate: None,
            pin_caps: false,
            paths_json: None,
            power: false,
            power_pre: "set_power_activity -pins $q -density 0.01\n",
            power_post: "puts DUMP\n",
        });
        assert!(
            !plain.contains("power") && !plain.contains("DUMP") && !plain.contains("$q"),
            "{plain}"
        );
    }
}
