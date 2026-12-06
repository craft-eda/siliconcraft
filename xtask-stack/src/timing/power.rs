//! The power correlation (`bench timing-correlate --power`): the power of `siliconcraft` on the routed
//! reference run of `ibex.minimal` against `report_power` of `OpenSTA` on the same netlist and
//! constraints.
//!
//! `siliconcraft` runs `bench/flows/timing-correlate-extracted.toml` with two more steps written here. It
//! reads the netlist and the routed DEF, stores its extracted networks (`route.extract`,
//! `timing.wire = none`) and runs `power.report` three times, and `OpenSTA` reads the same
//! netlist and constraints with our SPEF and reports the same three runs:
//!
//! - **uniform** (gate): every net takes one density and one duty, with no propagation. `siliconcraft`
//!   takes the `uniform` argument of `power.report`, `OpenSTA` `set_power_activity -global`.
//!   This checks the power of the cells (library tables, slews, loads, conditions, groups)
//!   alone.
//! - **registers** (gate): the output of every flop takes one density and one duty, the inputs
//!   take the input defaults and the rest is propagated. `siliconcraft` gives the nets in `activity`,
//!   `OpenSTA` `set_power_activity -pins`. This adds the propagation through the combinational
//!   cells.
//! - **default** (report only): the input defaults of both tools, everything propagated. This is
//!   the vectorless estimate. The run prints the signed differences, a table of the density of
//!   the register outputs by class and the rule of each tool evaluated by hand on one register
//!   file flop and one plain flop.
//!
//! The groups are the five of `OpenSTA`: `Sequential`, `Combinational`, `Clock`, `Macro` and
//! `Pad`; the power of each is leakage, internal and switching. The test enable of the clock
//! gate is named in one place, the constraints of the reference run
//! (`set_case_analysis 0`), which `siliconcraft` reads as a constant; `OpenSTA` ignores the test pin in its
//! clock gate rule.
//!
//! The limits (`[[power]]` of `bench/reference/timing.toml`) are on the relative difference
//! `(sc - OpenSTA) / OpenSTA` of each part of each group and of the total of the two gated runs,
//! `OpenSTA` with our SPEF.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::correlate::{INPUT_ACTIVITY, INPUT_DUTY, Script, ToolOut, parse_tool, plain, script};
use super::extracted::{DESIGN, FLOW, LIMITS, TOP, setup_with};
use super::power_regs::{Class, Cone, Driver, Flop, Registers, ours_rule, reference_rule};
use super::power_saif;
use super::power_sim::{self, Plan};
use super::power_sim_report::{self as sim_report, Side, Sim};
use super::stats::quantile;
use super::{Tools, run_sc_in, run_tcl};

/// The density of the fixed activities of the two gated runs, in toggles per ns, and their
/// duty.
const FIXED_DENSITY: f64 = 0.01;
const FIXED_DUTY: f64 = 0.5;

/// The `nets_out` file of the registers run, relative to the work folder.
const NETS_REGISTERS: &str = "out/nets_registers.tsv";

/// `OpenSTA` prints the activity of a pin as a density per second; ours is per ns.
const STA_DENSITY_TO_NS: f64 = 1e-9;

/// The largest half width of the interval of the mean of a register class, relative to the
/// mean.
const REGISTER_INTERVAL: f64 = 0.05;

/// The per-flop values of the register rule on the simulated leaves, relative to the work
/// folder.
const REGISTER_RULE_TSV: &str = "out/register_rule.tsv";

/// How far a register output may be from its own tool's rule, as a ratio.
const RULE_TOLERANCE: f64 = 0.05;

/// The groups: the key of the metrics of `siliconcraft` and of the limits, and the row `OpenSTA` prints,
/// in report order.
pub(super) const GROUPS: [(&str, &str); 5] = [
    ("clock_network", "Clock"),
    ("registers", "Sequential"),
    ("combinational", "Combinational"),
    ("macros", "Macro"),
    ("io", "Pad"),
];

/// The parts: the name in the metrics and in the limits, and the position in the row of
/// `OpenSTA` (internal, switching, leakage, total).
const PARTS: [(&str, usize); 3] = [("leakage", 2), ("internal", 0), ("switching", 1)];

/// The limits of the relative difference of the parts of one group, at most (absolute value).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[allow(
    clippy::struct_field_names,
    reason = "the names are the keys of the limits file"
)]
struct GroupLimits {
    leakage_rel: f64,
    internal_rel: f64,
    switching_rel: f64,
}

/// The limits of one gated run.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunLimits {
    /// The total power, at most.
    total_rel: f64,
    /// The uniform run only: the combinational switching of `siliconcraft` minus that of the reference
    /// tool without its tie cells, relative to the reference tool, at most.
    #[serde(default)]
    tie_rest_rel: Option<f64>,
    /// By the group key of [`GROUPS`].
    groups: BTreeMap<String, GroupLimits>,
}

/// The limits of one design.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    name: String,
    uniform: RunLimits,
    registers: RunLimits,
    /// The bands of `--simulate`, by quantity name (see `power_sim_report::check_bands`).
    #[serde(default)]
    simulate: BTreeMap<String, f64>,
    /// The values of the SAIF check, by name: `count/...` the counts of the read report (exact),
    /// `class/<class>/rel_density` and `rel_prob` the relative difference of a class mean of the
    /// file against the counts, `power/<group>/<part>` the same for the power (bands as
    /// `simulate`).
    #[serde(default)]
    saif: BTreeMap<String, f64>,
}

#[derive(Debug, Deserialize)]
struct LimitsFile {
    #[serde(default)]
    power: Vec<Limits>,
}

/// The power of `siliconcraft` by group (`total` too): internal, switching, leakage and total in nW, in
/// the order of the rows of `OpenSTA`, from the `n`-th `power.report` of the run (0 is the
/// default run).
fn ours(work: &Path, n: usize) -> Result<BTreeMap<String, [f64; 4]>> {
    ours_in(&work.join("run"), n)
}

/// The power of the `n`-th `power.report` of the run folder `run`.
pub(super) fn ours_in(run: &Path, n: usize) -> Result<BTreeMap<String, [f64; 4]>> {
    let rows = crate::place::ispd::metrics(run)?;
    let get = |name: &str| -> Result<f64> {
        rows.iter()
            .filter(|r| r.0 == name)
            .nth(n)
            .map(|r| r.2)
            .with_context(|| format!("run {n} of power.report wrote no metric {name}"))
    };
    let mut out = BTreeMap::new();
    for key in GROUPS.iter().map(|g| g.0).chain(["total"]) {
        let mut row = [0.0; 4];
        for (i, part) in ["internal", "switching", "leakage", "total"]
            .into_iter()
            .enumerate()
        {
            row[i] = get(&format!("power.{key}.{part}_nw"))?;
        }
        out.insert(key.to_owned(), row);
    }
    Ok(out)
}

/// The relative difference of `ours` against `theirs`; 0 when both are 0.
pub(super) fn rel(ours: f64, theirs: f64) -> f64 {
    if theirs == 0.0 {
        if ours == 0.0 { 0.0 } else { f64::INFINITY }
    } else {
        (ours - theirs) / theirs
    }
}

/// Prints the table of `ours` against `theirs`.
fn print_table(title: &str, ours: &BTreeMap<String, [f64; 4]>, theirs: &ToolOut) {
    println!("  {title} (nW; sc / OpenSTA / relative difference):");
    let rows = GROUPS.iter().copied().chain([("total", "Total")]);
    for (key, name) in rows {
        let (Some(o), Some(t)) = (ours.get(key), theirs.power.get(name)) else {
            println!("    {key:<14} missing");
            continue;
        };
        let cell = |i: usize| format!("{:14.2} {:14.2} {:+10.6}", o[i], t[i], rel(o[i], t[i]));
        println!(
            "    {key:<14} leakage {}  internal {}  switching {}  total {}",
            cell(2),
            cell(0),
            cell(1),
            cell(3)
        );
    }
}

/// The relative differences of `ours` against `theirs` as `(group, part, value)`: leakage,
/// internal and switching of each group, then the total.
fn differences(
    ours: &BTreeMap<String, [f64; 4]>,
    theirs: &ToolOut,
) -> Result<Vec<(String, String, f64)>> {
    let mut out = Vec::new();
    for (key, name) in GROUPS {
        let o = ours.get(key).context("no row of sc")?;
        let t = theirs
            .power
            .get(name)
            .with_context(|| format!("OpenSTA printed no {name} row"))?;
        for (part, i) in PARTS {
            out.push((key.to_owned(), part.to_owned(), rel(o[i], t[i])));
        }
    }
    let o = ours.get("total").context("no total of sc")?;
    let t = theirs
        .power
        .get("Total")
        .context("OpenSTA printed no Total row")?;
    out.push(("total".to_owned(), "total".to_owned(), rel(o[3], t[3])));
    Ok(out)
}

/// The failures of `diff` against `l`: a difference beyond the limit of its part on either
/// side, or not a number.
fn check(diff: &[(String, String, f64)], l: &RunLimits) -> Vec<String> {
    let mut bad = Vec::new();
    for (group, part, v) in diff {
        let max = if group == "total" {
            l.total_rel
        } else if let Some(g) = l.groups.get(group) {
            match part.as_str() {
                "leakage" => g.leakage_rel,
                "internal" => g.internal_rel,
                _ => g.switching_rel,
            }
        } else {
            bad.push(format!("no limits for the group `{group}`"));
            continue;
        };
        if v.is_nan() || v.abs() > max {
            bad.push(format!(
                "{group} {part}: relative difference {v:+.6} is beyond {max} on the {} side",
                if *v < 0.0 { "low" } else { "high" }
            ));
        }
    }
    bad
}

/// The activity of one net: density in toggles per ns, probability.
type Act = (f64, f64);

/// The nets of a `nets_out` file of `siliconcraft`: activity and source by net name.
#[derive(Debug, Default)]
pub(super) struct Nets {
    pub(super) acts: BTreeMap<String, Act>,
    pub(super) source: BTreeMap<String, String>,
}

/// Reads a `nets_out` file of `siliconcraft`.
pub(super) fn read_nets(path: &Path) -> Result<Nets> {
    let text =
        std::fs::read_to_string(path).with_context(|| format!("cannot read {}", path.display()))?;
    let mut out = Nets::default();
    for l in text.lines() {
        let f: Vec<&str> = l.split('\t').collect();
        let [name, d, p, source] = f.as_slice() else {
            bail!("bad line in {}: {l}", path.display());
        };
        out.acts.insert(
            (*name).to_owned(),
            (
                d.parse().with_context(|| format!("bad density {d}"))?,
                p.parse().with_context(|| format!("bad probability {p}"))?,
            ),
        );
        out.source.insert((*name).to_owned(), (*source).to_owned());
    }
    Ok(out)
}

/// What `OpenSTA` printed for the nets of the registers: by net name, the activity (density in
/// toggles per ns, duty) and, for an output pin, its pin name.
/// The activity, the library cell and the slews of a driver pin.
type PinActs = (Act, String, Option<(f64, f64)>);

#[derive(Debug, Default)]
struct StaActs {
    nets: BTreeMap<String, Act>,
    outputs: BTreeSet<String>,
    /// The minimum rise and fall slew in ns of the driver of a net (the `ALL` lines).
    slews: BTreeMap<String, (f64, f64)>,
    /// The `ALL` lines: the activity and the library cell of every driver, by net name.
    drivers: BTreeMap<String, (Act, String)>,
    /// The same by the name of the driver pin (`<instance>/<pin>`), with the slews.
    by_pin: BTreeMap<String, PinActs>,
}

/// Reads the `ACT <net> <pin> <direction> <density> <duty> <origin>` lines and the
/// `ALL <net> <cell> <pin> <density> <duty> <origin> [<min rise slew> <min fall slew>]` lines of a
/// run (the slews are two numbers, or both left out when the tool has none for the pin). Every
/// line that starts with `ACT` or `ALL` must read; the other lines of the output are the tables
/// of the tool and are not read here.
///
/// # Errors
/// An `ACT` or `ALL` line that does not read.
fn parse_acts(text: &str) -> Result<StaActs> {
    let mut out = StaActs::default();
    for l in text.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        let num = |x: &str| -> Result<f64> {
            x.parse()
                .with_context(|| format!("bad number `{x}` in `{l}`"))
        };
        match w.as_slice() {
            ["ALL", net, cell, pin, d, p, _origin, rest @ ..]
                if rest.is_empty() || rest.len() == 2 =>
            {
                let (d, p) = (num(d)?, num(p)?);
                let act = (d * STA_DENSITY_TO_NS, p);
                out.drivers.insert(plain(net), (act, (*cell).to_owned()));
                let slews = if let [sr, sf] = rest {
                    let s = (num(sr)?, num(sf)?);
                    out.slews.insert(plain(net), s);
                    Some(s)
                } else {
                    None
                };
                out.by_pin
                    .insert(plain(pin), (act, (*cell).to_owned(), slews));
            }
            ["ACT", net, _pin, dir, d, p, ..] => {
                let net = plain(net);
                let (d, p) = (num(d)?, num(p)?);
                if *dir == "output" {
                    out.outputs.insert(net.clone());
                }
                out.nets.insert(net, (d * STA_DENSITY_TO_NS, p));
            }
            [tag, ..] if *tag == "ALL" || *tag == "ACT" || *tag == "ALLERR" => {
                bail!("a line of the activity dump of OpenSTA does not read: `{l}`");
            }
            _ => {}
        }
    }
    Ok(out)
}

/// What [`match_drivers`] found.
#[derive(Debug, Default, PartialEq, Eq)]
struct DriverMatch {
    /// The nets that the reference tool names differently from the netlist reader and that are
    /// matched by their driver pin.
    by_pin: usize,
    /// The nets with a cell driver that the dump has no value for, by either name.
    missing: Vec<String>,
}

/// Gives every net that a cell drives its `ALL` line. The reference tool names some nets
/// differently from the netlist reader (a port that an `assign` ties to a net takes the name of
/// the net there and of the port here), but it names the driver pin the same: such a net takes
/// the line of its driver pin. A net with a cell driver that neither name finds is `missing`.
fn match_drivers(regs: &Registers, sta: &mut StaActs) -> DriverMatch {
    let mut out = DriverMatch::default();
    for n in &regs.nets {
        let Some(pin) = &n.driver_pin else {
            continue;
        };
        if sta.drivers.contains_key(&n.name) {
            continue;
        }
        if let Some((act, cell, slews)) = sta.by_pin.get(pin).cloned() {
            sta.drivers.insert(n.name.clone(), (act, cell));
            if let Some(s) = slews {
                sta.slews.insert(n.name.clone(), s);
            }
            out.by_pin += 1;
        } else {
            out.missing.push(n.name.clone());
        }
    }
    out
}

/// The failure for the nets of `m` that the reference tool has no value for, naming the first.
fn unmatched_failure(run: &str, m: &DriverMatch) -> Option<String> {
    (!m.missing.is_empty()).then(|| {
        format!(
            "{run}: OpenSTA has no value for {} nets that a cell drives, first: {}",
            m.missing.len(),
            m.missing
                .iter()
                .take(5)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(", ")
        )
    })
}

/// The Tcl that dumps the activity of every pin of every flop (`ACT` lines).
const DUMP_ACTS: &str = "foreach inst [all_registers -edge_triggered -cells] {\n  \
    foreach pin [get_pins -of_objects $inst] {\n    \
    if {[catch {set dir [get_property $pin direction]}]} { continue }\n    \
    if {$dir ne \"input\" && $dir ne \"output\"} { continue }\n    \
    set net [get_nets -quiet -of_objects $pin]\n    \
    if {$net eq \"\"} { continue }\n    \
    puts \"ACT [get_full_name $net] [get_full_name $pin] $dir [get_property $pin activity]\"\n  }\n}\n";

/// The Tcl that dumps the activity of every output pin on a net (`ALL` lines). An output pin on no
/// net gives a `NONET <pin>` line (the tool returns the string `NULL` for its net) and a pin that
/// cannot be read an `ALLERR <pin> <message>` line, never nothing.
pub(super) const DUMP_ALL: &str = r#"foreach inst [get_cells *] {
  foreach pin [get_pins -of_objects $inst] {
    if {[catch {
      if {[get_property $pin direction] eq "output"} {
        set net [get_nets -quiet -of_objects $pin]
        if {$net eq "" || $net eq "NULL"} {
          puts "NONET [get_full_name $pin]"
        } else {
          puts "ALL [get_full_name $net] [get_property $inst ref_name] [get_full_name $pin] [get_property $pin activity] [get_property $pin slew_min_rise] [get_property $pin slew_min_fall]"
        }
      }
    } msg]} {
      puts "ALLERR [get_full_name $pin] [string map {"\n" " "} $msg]"
    }
  }
}
"#;

/// The Tcl that dumps the activity of every input port of the top module (`PORT` lines): the
/// output pins of cells (`ALL`) do not include them. A port that cannot be read gives an
/// `ALLERR` line.
pub(super) const DUMP_PORTS: &str = r#"foreach port [get_ports *] {
  if {[catch {
    if {[get_property $port direction] eq "input"} {
      puts "PORT [get_full_name $port] [get_property $port activity]"
    }
  } msg]} {
    puts "ALLERR [get_full_name $port] [string map {"\n" " "} $msg]"
  }
}
"#;

/// The Tcl that reports the power of the tie cells (`conb`) of the reference tool.
const TIE_POWER: &str =
    "report_power -instances [get_cells -filter \"ref_name =~ *conb*\" *] -digits 9\n";

/// The rows of a `report_power -instances` table: internal, switching, leakage and total in nW
/// of each instance. A row is four numbers and a name.
#[allow(clippy::many_single_char_names, reason = "the four numbers of a row")]
fn parse_instances(text: &str) -> Vec<[f64; 4]> {
    text.lines()
        .filter_map(|l| {
            let w: Vec<&str> = l.split_whitespace().collect();
            let [a, b, c, d, name] = w.as_slice() else {
                return None;
            };
            if name.parse::<f64>().is_ok() {
                return None;
            }
            let n = |x: &str| x.parse::<f64>().ok().map(|v| v * 1e9);
            Some([n(a)?, n(b)?, n(c)?, n(d)?])
        })
        .collect()
}

/// The Tcl of the uniform run: the activity of every net but the clock network.
fn uniform_tcl() -> String {
    format!("set_power_activity -global -density {FIXED_DENSITY} -duty {FIXED_DUTY}\n")
}

/// The Tcl of the registers run: the output pins of the flops on a net. The pins no net carries
/// are counted (`NOREGNET`): they take the register rule of each tool.
fn registers_tcl() -> String {
    format!(
        "set sc_regs {{}}\nset sc_nonet 0\n\
         foreach pin [all_registers -edge_triggered -output_pins] {{\n  \
         if {{[get_nets -quiet -of_objects $pin] ne \"\"}} {{ lappend sc_regs $pin }} \
         else {{ incr sc_nonet }}\n}}\n\
         puts \"NOREGNET $sc_nonet\"\n\
         set_power_activity -pins $sc_regs -density {FIXED_DENSITY} -duty {FIXED_DUTY}\n"
    )
}

/// The activity list of `power.report`.
pub(super) fn activity_list(acts: &[(String, f64, f64)]) -> toml::Value {
    toml::Value::Array(
        acts.iter()
            .map(|(n, d, p)| {
                let mut e = toml::Table::new();
                e.insert("net".into(), n.clone().into());
                e.insert("density".into(), (*d).into());
                e.insert("prob".into(), (*p).into());
                toml::Value::Table(e)
            })
            .collect(),
    )
}

/// The steps of `--simulate`: the activities of the held inputs and of the simulated nets.
#[derive(Debug)]
struct SimSteps {
    /// The held inputs (name, density per ns, probability): the run of the propagation with
    /// the assumptions of the simulation.
    held: Vec<(String, f64, f64)>,
    /// The activity of every net by the simulation.
    all: Vec<(String, f64, f64)>,
    /// The SAIF file of the simulation of the other tool.
    saif: PathBuf,
    /// The VCD and the FST file of the same simulation, from two more runs of that tool.
    vcd: PathBuf,
    fst: PathBuf,
    /// The length of the window of the files in ticks (ps): the counted cycles times the period.
    ticks: u64,
}

/// The file of the activity of every net of the held run, relative to the work folder.
const NETS_HELD: &str = "out/nets_held.tsv";

/// The files of the SAIF run, relative to the work folder: the class of every entry and net
/// (`io.read_saif`), and the activity of every net as `power.report` took it.
const SAIF_LIST: &str = "out/saif_list.tsv";
const NETS_SAIF: &str = "out/nets_saif.tsv";
/// The same for the VCD and the FST file (`io.read_waveform`).
const VCD_LIST: &str = "out/vcd_list.tsv";
const NETS_VCD: &str = "out/nets_vcd.tsv";
const FST_LIST: &str = "out/fst_list.tsv";
const NETS_FST: &str = "out/nets_fst.tsv";
/// The VCD read over its first tick alone: a net that is 1 there has probability 1.
const VCD_START_LIST: &str = "out/vcd_start_list.tsv";
/// The activity of every net of the corrected run (see [`corrected_run`]), and its folders.
const NETS_CORRECTED: &str = "out/nets_corrected.tsv";
const CORRECTED_RUN: &str = "run_corrected";
const CORRECTED_LOG: &str = "sc_corrected.log";

/// The knobs of the power steps: the delay calculation of the correlation and the stored
/// networks only.
pub(super) fn power_knobs(t: &mut toml::Table) {
    let mut k = toml::Table::new();
    k.insert("timing.delay_calc".into(), "correlate".into());
    k.insert("timing.wire".into(), "none".into());
    t.insert("knobs".into(), toml::Value::Table(k));
}

/// The steps appended to the flow: the uniform run, the registers run and, with `--simulate`,
/// the held run (the propagation with the held inputs) and the simulated run (the activity of
/// every net from the simulation).
#[allow(
    clippy::too_many_lines,
    reason = "one table of the steps of the flow, in order"
)]
fn extra_steps(outs: &[String], sim: Option<&SimSteps>) -> Result<String> {
    let knobs = power_knobs;
    let mut uniform = toml::Table::new();
    uniform.insert("path".into(), "power_uniform".into());
    uniform.insert("command".into(), "power.report".into());
    let mut p = toml::Table::new();
    p.insert("per_instance".into(), false.into());
    let mut u = toml::Table::new();
    u.insert("density".into(), FIXED_DENSITY.into());
    u.insert("prob".into(), FIXED_DUTY.into());
    p.insert("uniform".into(), toml::Value::Table(u));
    uniform.insert("params".into(), toml::Value::Table(p));
    knobs(&mut uniform);

    let mut regs = toml::Table::new();
    regs.insert("path".into(), "power_registers".into());
    regs.insert("command".into(), "power.report".into());
    let mut p = toml::Table::new();
    p.insert("per_instance".into(), false.into());
    p.insert("nets_out".into(), NETS_REGISTERS.into());
    let list: Vec<toml::Value> = outs
        .iter()
        .map(|n| {
            let mut e = toml::Table::new();
            e.insert("net".into(), n.clone().into());
            e.insert("density".into(), FIXED_DENSITY.into());
            e.insert("prob".into(), FIXED_DUTY.into());
            toml::Value::Table(e)
        })
        .collect();
    p.insert("activity".into(), toml::Value::Array(list));
    regs.insert("params".into(), toml::Value::Table(p));
    knobs(&mut regs);

    let mut steps = vec![toml::Value::Table(uniform), toml::Value::Table(regs)];
    if let Some(sim) = sim {
        for (path, acts, nets_out) in [
            ("power_held", &sim.held, Some(NETS_HELD)),
            ("power_simulated", &sim.all, None),
        ] {
            let mut t = toml::Table::new();
            t.insert("path".into(), path.into());
            t.insert("command".into(), "power.report".into());
            let mut p = toml::Table::new();
            p.insert("per_instance".into(), false.into());
            if let Some(f) = nets_out {
                p.insert("nets_out".into(), f.into());
            }
            p.insert("activity".into(), activity_list(acts));
            t.insert("params".into(), toml::Value::Table(p));
            knobs(&mut t);
            steps.push(toml::Value::Table(t));
        }
        // The SAIF of the simulation of the other tool, read back, and the power from it. The
        // read comes last: the annotation it stores stays for the steps after it.
        let mut read = toml::Table::new();
        read.insert("path".into(), "saif_read".into());
        read.insert("command".into(), "io.read_saif".into());
        let mut p = toml::Table::new();
        p.insert("path".into(), sim.saif.display().to_string().into());
        p.insert("scope".into(), power_saif::SCOPE.into());
        p.insert("list_out".into(), SAIF_LIST.into());
        read.insert("params".into(), toml::Value::Table(p));
        steps.push(toml::Value::Table(read));
        let mut t = toml::Table::new();
        t.insert("path".into(), "power_saif".into());
        t.insert("command".into(), "power.report".into());
        let mut p = toml::Table::new();
        p.insert("per_instance".into(), false.into());
        p.insert("nets_out".into(), NETS_SAIF.into());
        t.insert("params".into(), toml::Value::Table(p));
        knobs(&mut t);
        steps.push(toml::Value::Table(t));
        // The VCD and the FST of the same simulation, read from tick 0 to the end of the window
        // (the file opens at the sample before the first counted cycle), and the power from each.
        // Each read replaces the annotation of the one before.
        for (tag, file, list, nets_out) in [
            ("vcd", &sim.vcd, VCD_LIST, NETS_VCD),
            ("fst", &sim.fst, FST_LIST, NETS_FST),
        ] {
            let mut read = toml::Table::new();
            read.insert("path".into(), format!("{tag}_read").into());
            read.insert("command".into(), "io.read_waveform".into());
            let mut p = toml::Table::new();
            p.insert("path".into(), file.display().to_string().into());
            p.insert("scope".into(), power_saif::SCOPE.into());
            p.insert("begin".into(), 0_i64.into());
            p.insert("end".into(), i64::try_from(sim.ticks)?.into());
            p.insert("list_out".into(), list.into());
            read.insert("params".into(), toml::Value::Table(p));
            steps.push(toml::Value::Table(read));
            let mut t = toml::Table::new();
            t.insert("path".into(), format!("power_{tag}").into());
            t.insert("command".into(), "power.report".into());
            let mut p = toml::Table::new();
            p.insert("per_instance".into(), false.into());
            p.insert("nets_out".into(), nets_out.into());
            t.insert("params".into(), toml::Value::Table(p));
            knobs(&mut t);
            steps.push(toml::Value::Table(t));
        }
        // The value of every net at the first dump: the VCD over its first tick.
        let mut read = toml::Table::new();
        read.insert("path".into(), "vcd_start_read".into());
        read.insert("command".into(), "io.read_waveform".into());
        let mut p = toml::Table::new();
        p.insert("path".into(), sim.vcd.display().to_string().into());
        p.insert("scope".into(), power_saif::SCOPE.into());
        p.insert("begin".into(), 0_i64.into());
        p.insert("end".into(), 1_i64.into());
        p.insert("list_out".into(), VCD_START_LIST.into());
        read.insert("params".into(), toml::Value::Table(p));
        steps.push(toml::Value::Table(read));
    }
    let mut doc = toml::Table::new();
    doc.insert("step".into(), toml::Value::Array(steps));
    toml::to_string(&doc).context("cannot write the steps of the flow")
}

/// Writes the flow of the run: the flow of the default run and the two steps after it.
fn write_flow(t: &Tools, work: &Path, outs: &[String], sim: Option<&SimSteps>) -> Result<PathBuf> {
    let base = std::fs::read_to_string(t.root.join(FLOW))
        .with_context(|| format!("cannot read {FLOW}"))?;
    let path = work.join("flow.toml");
    std::fs::write(&path, format!("{base}\n{}", extra_steps(outs, sim)?))?;
    Ok(path)
}

/// One run of `OpenSTA` on the reference netlist.
fn sta_run(
    t: &Tools,
    work: &Path,
    plain_dir: &Path,
    tag: &str,
    spef: &Path,
    pre: &str,
    post: &str,
) -> Result<(ToolOut, String)> {
    let (o, text) = sta_run_raw(t, work, plain_dir, tag, spef, pre, post)?;
    // Warning 198 names the filler and tap cells that have no Liberty cell: `OpenSTA` makes
    // black boxes of them, and they have no power. Warning 2402 says that its propagation of the
    // activity through the registers stopped after 50 passes: the value it reports is that of
    // the last pass, the comparison is made with it.
    let other: Vec<&str> = o
        .diagnostics
        .iter()
        .map(String::as_str)
        .filter(|d| !d.starts_with("Warning 198:") && !d.starts_with("Warning 2402:"))
        .collect();
    if !other.is_empty() {
        bail!(
            "OpenSTA ({tag}) printed {} warnings or errors:\n{}",
            other.len(),
            other
                .iter()
                .take(10)
                .copied()
                .collect::<Vec<_>>()
                .join("\n")
        );
    }
    Ok((o, text))
}

/// [`sta_run`] without the check of the warnings: the caller counts and names them.
pub(super) fn sta_run_raw(
    t: &Tools,
    work: &Path,
    plain_dir: &Path,
    tag: &str,
    spef: &Path,
    pre: &str,
    post: &str,
) -> Result<(ToolOut, String)> {
    let liberty = t.hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    let text = run_tcl(
        &t.sta,
        work,
        tag,
        &script(&Script {
            lefs: &[],
            liberty: &liberty,
            corners: Vec::new(),
            corner_dir: None,
            design: &plain_dir.join("netlist.v"),
            top: TOP,
            sdc: &plain_dir.join("flow.sdc"),
            spef: Some(spef),
            estimate: None,
            pin_caps: false,
            paths_json: None,
            power: true,
            power_pre: pre,
            power_post: post,
        }),
    )?;
    let o = parse_tool(&text)?;
    Ok((o, text))
}

fn mean(v: &[f64]) -> f64 {
    #[allow(clippy::cast_precision_loss, reason = "a count of nets")]
    let n = v.len().max(1) as f64;
    v.iter().sum::<f64>() / n
}

/// Prints the density of the register outputs by class, for both tools.
fn print_classes(regs: &Registers, ours: &BTreeMap<String, Act>, sta: &StaActs) -> Result<()> {
    println!(
        "  density of the register outputs by class, default run (toggles per ns; mean, p50, \
         p90):"
    );
    println!(
        "    {:<20} {:>6}   {:>26}   {:>26}",
        "class", "count", "sc", "OpenSTA"
    );
    for class in Class::ALL {
        let nets: Vec<&str> = regs
            .outs
            .iter()
            .filter(|o| o.class == class)
            .map(|o| o.net.as_str())
            .collect();
        if nets.is_empty() {
            continue;
        }
        let get = |m: &BTreeMap<String, Act>, who: &str| -> Result<Vec<f64>> {
            nets.iter()
                .map(|n| {
                    m.get(*n)
                        .map(|a| a.0)
                        .with_context(|| format!("{who} has no activity for the net {n}"))
                })
                .collect()
        };
        let o = get(ours, "sc")?;
        let s = get(&sta.nets, "OpenSTA")?;
        let stat = |v: &[f64]| {
            format!(
                "{:8.5} {:8.5} {:8.5}",
                mean(v),
                quantile(v, 0.5).unwrap_or(0.0),
                quantile(v, 0.9).unwrap_or(0.0)
            )
        };
        println!(
            "    {:<20} {:>6}   {}   {}",
            class.name(),
            nets.len(),
            stat(&o),
            stat(&s)
        );
    }
    let by_name = regs
        .flops
        .iter()
        .filter(|f| f.name.contains("rf_reg_q_reg"))
        .count();
    let by_both = regs
        .flops
        .iter()
        .filter(|f| f.name.contains("rf_reg_q_reg") && f.class == Class::RegisterFile)
        .count();
    println!(
        "    cross-check by name (not used to classify): {by_name} flops are named rf_reg_q_reg, \
         {by_both} of them are register file flops by structure"
    );
    let all: Vec<f64> = regs.outs.iter().map(|o| ours[&o.net].0).collect();
    let all_s: Vec<f64> = regs.outs.iter().map(|o| sta.nets[&o.net].0).collect();
    println!(
        "    {:<20} {:>6}   {:8.5} {:>17}   {:8.5}",
        "all",
        regs.outs.len(),
        mean(&all),
        "",
        mean(&all_s)
    );
    Ok(())
}

/// The two rules on one flop, each from the inputs its own tool reported. Returns the ratios of
/// reported to rule, ours then the reference tool's.
fn rule_check(flop: &Flop, ours: &BTreeMap<String, Act>, sta: &StaActs) -> Result<(f64, f64)> {
    let cone: &Cone = flop.cone.as_ref().context("flop without a cone")?;
    let q = flop.q.as_deref().context("flop without an output net")?;
    let clock = flop.clock.as_deref().context("flop without a clock net")?;
    let data = flop.data.as_deref().context("flop without a data net")?;
    println!(
        "  rules on one {} flop `{}` ({}), output net `{q}`:",
        flop.class.name(),
        flop.name,
        flop.cell
    );
    let get = |m: &BTreeMap<String, Act>, n: &str, who: &str| -> Result<Act> {
        m.get(n)
            .copied()
            .with_context(|| format!("{who} has no activity for the net {n}"))
    };
    // Ours: the closed form over the leaves of the next-state function.
    let leaf: Vec<Act> = cone
        .leaves
        .iter()
        .map(|n| get(ours, n, "sc"))
        .collect::<Result<_>>()?;
    let d_clk = get(ours, clock, "sc")?.0;
    let p: Vec<f64> = leaf.iter().map(|a| a.1).collect();
    let d: Vec<f64> = leaf.iter().map(|a| a.0).collect();
    let r = ours_rule(cone, &p, &d, d_clk).context("the register never changes")?;
    let reported = get(ours, q, "sc")?.0;
    let ratio_o = reported / r.density;
    println!(
        "    sc:      leaves {}; clock density {d_clk:.5}; a = {:.5}, b = {:.5}, p = {:.5}; closed form \
         2ab/(a+b) x clock/2 = {:.6}, change rule = {:.6}; rule = {:.6}; reported {reported:.6}; \
         reported / rule = {ratio_o:.4}",
        cone.leaves
            .iter()
            .zip(&leaf)
            .map(|(n, a)| format!("[{} d {:.5} p {:.3}]", short(n), a.0, a.1))
            .collect::<Vec<_>>()
            .join(" "),
        r.a,
        r.b,
        r.prob,
        r.closed,
        r.change,
        r.density
    );
    // The reference tool: the density and duty of the data net and the clock density.
    let (dd, dp) = get(&sta.nets, data, "OpenSTA")?;
    let dc = get(&sta.nets, clock, "OpenSTA")?.0;
    let rule = reference_rule(dd, dp, dc);
    let reported = get(&sta.nets, q, "OpenSTA")?.0;
    let ratio_s = reported / rule;
    println!(
        "    OpenSTA: data `{}` density {dd:.5} duty {dp:.3}; clock density {dc:.5}; {} \
         rule = {rule:.6}; reported {reported:.6}; reported / rule = {ratio_s:.4}",
        short(data),
        if dd > dp.min(1.0 - dp) * dc {
            "data faster than min(p, 1 - p) x clock density, so that:"
        } else {
            "data density passed through:"
        },
    );
    Ok((ratio_o, ratio_s))
}

/// A flop of `class` that the rule check can use: its cone, nets and activities in both tools
/// are there and not zero, and its next-state function reads one pin (the reference tool takes
/// the density of the whole function, which for one pin is the density of that net; the first
/// such flop, in instance order).
fn usable(f: &Flop, class: Class, ours: &BTreeMap<String, Act>, sta: &StaActs) -> bool {
    let (Some(q), Some(data)) = (f.q.as_deref(), f.data.as_deref()) else {
        return false;
    };
    f.class == class
        && f.data_pins == 1
        && f.cone.is_some()
        && f.clock.is_some()
        && ours.get(q).is_some_and(|a| a.0 > 0.0)
        && sta.nets.get(q).is_some_and(|a| a.0 > 0.0)
        && sta.nets.get(data).is_some_and(|a| a.0 > 0.0)
}

/// The sums of one set of nets in [`print_propagation`].
#[derive(Default, Clone, Copy)]
struct Acc {
    n: u32,
    ours: f64,
    sta: f64,
    higher: u32,
    lower: u32,
    low_ours: f64,
    low_sta: f64,
}

/// How the densities of the nets that `siliconcraft` propagated differ from the reference tool's, in the
/// registers run (the registers are fixed, so the difference comes from the propagation
/// through the cells). The reference tool limits the density of a net to one over the average
/// of the minimum rise and fall slew at its driver (`Power.cc`, 740 to 744), and gives the
/// output of a tie cell the input default, so the nets are split into four sets, in this
/// order: the constants of `siliconcraft` (source `constant`), the nets at the cap, the nets in the fan-out
/// of a net at the cap (through the cells and the next-state functions), and the rest.
#[allow(
    clippy::too_many_lines,
    reason = "the slews, the sets and the table of one comparison, in order"
)]
fn print_propagation(regs: &Registers, ours: &Nets, sta: &StaActs) {
    const SETS: [&str; 4] = [
        "constants of sc",
        "at the cap",
        "behind a net at the cap, through cells",
        "the rest",
    ];
    let index: BTreeMap<&str, usize> = regs
        .nets
        .iter()
        .enumerate()
        .map(|(i, n)| (n.name.as_str(), i))
        .collect();
    // The cap of a net in toggles per ns, where the reference tool printed a slew.
    let cap = |name: &str| -> Option<f64> {
        let (r, f) = sta.slews.get(name)?;
        let avg = (r + f) / 2.0;
        (avg > 0.0).then(|| 1.0 / avg)
    };
    let mut capped = vec![false; regs.nets.len()];
    let (mut n_slews, mut n_prop) = (0_u32, 0_u32);
    let mut slew_min = f64::INFINITY;
    for (i, n) in regs.nets.iter().enumerate() {
        if ours.source.get(&n.name).map(String::as_str) != Some("propagated") {
            continue;
        }
        let (Some(c), Some((s, _))) = (cap(&n.name), sta.drivers.get(&n.name)) else {
            continue;
        };
        n_slews += 1;
        slew_min = slew_min.min(1.0 / c);
        capped[i] = s.0 >= c * (1.0 - 1e-4);
    }
    for (net, a) in &ours.acts {
        if ours.source.get(net).map(String::as_str) == Some("propagated") && a.0 >= 0.0 {
            n_prop += 1;
        }
    }
    // The fan-out of the nets at the cap.
    let mut readers: Vec<Vec<usize>> = vec![Vec::new(); regs.nets.len()];
    for (i, n) in regs.nets.iter().enumerate() {
        // The registers are fixed in this run, so the cap passes through cells only.
        if n.driver != Driver::Comb {
            continue;
        }
        for &r in &n.reads {
            readers[r].push(i);
        }
    }
    let mut behind = vec![false; regs.nets.len()];
    let mut stack: Vec<usize> = (0..capped.len()).filter(|&i| capped[i]).collect();
    while let Some(i) = stack.pop() {
        for &j in &readers[i] {
            if !behind[j] {
                behind[j] = true;
                stack.push(j);
            }
        }
    }
    let n_capped = capped.iter().filter(|&&c| c).count();
    println!(
        "    reference tool: {n_slews} of {n_prop} propagated nets have a minimum slew (smallest \
         average {slew_min:.4} ns); {n_capped} of them sit at the cap (density within 0.01 % of \
         one over the average minimum slew)"
    );
    // Per set: nets, density sums, nets lower and higher in sc, the sums over the lower ones.
    let mut acc = [Acc::default(); 4];
    let mut lower_rest: Vec<(f64, &str, f64, f64, &str)> = Vec::new();
    for (net, a) in &ours.acts {
        if !matches!(
            ours.source.get(net).map(String::as_str),
            Some("propagated" | "constant")
        ) {
            continue;
        }
        let Some((s, _)) = sta.drivers.get(net) else {
            continue;
        };
        let i = index.get(net.as_str()).copied();
        let set = if ours.source.get(net).map(String::as_str) == Some("constant") {
            0
        } else if i.is_some_and(|i| capped[i]) {
            1
        } else if i.is_some_and(|i| behind[i]) {
            2
        } else {
            3
        };
        let x = &mut acc[set];
        x.n += 1;
        x.ours += a.0;
        x.sta += s.0;
        if (a.0 - s.0).abs() > 1e-3 * a.0.max(s.0).max(1e-9) {
            if a.0 > s.0 {
                x.higher += 1;
            } else {
                x.lower += 1;
                x.low_ours += a.0;
                x.low_sta += s.0;
                if set == 3
                    && let Some((_, cell)) = sta.drivers.get(net)
                {
                    lower_rest.push((s.0 - a.0, net.as_str(), a.0, s.0, cell.as_str()));
                }
            }
        }
    }
    println!(
        "    propagated nets by set (nets; density sum of sc and of the reference tool in toggles \
         per ns; nets that differ by more than 0.1 % and are higher, lower in sc; the sums over \
         the lower ones):"
    );
    for (name, x) in SETS.iter().zip(&acc) {
        println!(
            "      {name:<24} {:>6} nets  sc {:10.3}  OpenSTA {:10.3}  higher {:>5}  lower {:>5}  \
             lower: sc {:8.3} OpenSTA {:8.3}",
            x.n, x.ours, x.sta, x.higher, x.lower, x.low_ours, x.low_sta
        );
    }
    lower_rest.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(b.1)));
    for (_, net, o, s, cell) in lower_rest.iter().take(3) {
        println!(
            "      lower in the rest, largest: {} ({cell}) sc {o:.4}, OpenSTA {s:.4}",
            short(net)
        );
    }
    let total_o: f64 = acc.iter().map(|x| x.ours).sum();
    let total_s: f64 = acc.iter().map(|x| x.sta).sum();
    println!(
        "      all                      density sum sc {total_o:.3}, OpenSTA {total_s:.3} \
         ({:+.2} %)",
        100.0 * (total_o - total_s) / total_s
    );
}

/// The last 40 characters of a net name.
fn short(n: &str) -> String {
    let c: Vec<char> = n.chars().collect();
    if c.len() <= 40 {
        n.to_owned()
    } else {
        format!("...{}", c[c.len() - 40..].iter().collect::<String>())
    }
}

/// The input that is held low in the first cycles of the simulation and high after.
const RESET: &str = "rst_ni";

/// The inputs held at a constant in the simulation, and on both tools' side: the test enable
/// of the clock gates.
const HELD: [(&str, bool); 1] = [("test_en_i", false)];

/// The plan of the simulation: the change probability of an input is the input default.
const PLAN: Plan = Plan {
    seed: power_sim::SEED,
    q: INPUT_ACTIVITY,
    warmup: 20_000,
    batches: 10,
    batch_cycles: 8000,
    reset: power_sim::RESET_CYCLES,
};

/// The clock port and the period in ns of the first `create_clock` of the constraints.
fn read_clock(sdc: &str) -> Result<(String, f64)> {
    let line = sdc
        .lines()
        .find(|l| l.trim_start().starts_with("create_clock"))
        .context("the constraints have no create_clock")?;
    let w: Vec<&str> = line.split_whitespace().collect();
    let period: f64 = w
        .iter()
        .position(|x| *x == "-period")
        .and_then(|i| w.get(i + 1))
        .and_then(|x| x.parse().ok())
        .with_context(|| format!("no period in `{line}`"))?;
    let port = line
        .split_once("get_ports")
        .and_then(|(_, r)| r.split(['{', '}', ']']).nth(1))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .with_context(|| format!("no port in `{line}`"))?;
    Ok((port.to_owned(), period))
}

/// The held inputs as the activities of both tools take them: density 0, and the probability
/// of the held value (the reset is high after its first cycles).
fn held_activities() -> Vec<(String, f64, f64)> {
    let mut v: Vec<(String, f64, f64)> = vec![(RESET.to_owned(), 0.0, 1.0)];
    v.extend(
        HELD.iter()
            .map(|(n, val)| ((*n).to_owned(), 0.0, if *val { 1.0 } else { 0.0 })),
    );
    v
}

/// The Tcl of the held run of `OpenSTA`: the same held inputs.
fn held_tcl() -> String {
    use std::fmt::Write as _;
    let mut t = String::new();
    for (n, d, p) in held_activities() {
        let _ = writeln!(
            t,
            "set_power_activity -input_ports [get_ports {{{n}}}] -density {d} -duty {p}"
        );
    }
    t
}

/// What the simulation of one run produced.
struct SimRun {
    sim: Sim,
    timing: power_sim::Timing,
    steps: SimSteps,
    inputs: Vec<String>,
    clock: String,
    /// The counts of the simulation, and the positions in `Registers::nets` of the nets they
    /// count by their changes and by their rising edges.
    counts: power_sim::Counts,
    data_idx: Vec<usize>,
    clock_idx: Vec<usize>,
    /// The clock period in ps.
    period_ps: u64,
    /// The simulation of the other tool: the time it took, and its SAIF file.
    saif_timing: power_saif::Timing,
    /// The runs that wrote the VCD and the FST.
    trace_timing: [power_saif::Timing; 2],
}

/// Simulates the netlist of `plain_dir` with the inputs drawn as the propagation assumes.
#[allow(
    clippy::too_many_lines,
    reason = "the two simulators of one run, one after the other"
)]
fn simulate(work: &Path, plain_dir: &Path, regs: &Registers) -> Result<SimRun> {
    let var = |v: &str| {
        std::env::var_os(v)
            .map(PathBuf::from)
            .with_context(|| format!("{v} is not set (run inside `nix develop .#ref`)"))
    };
    let (iverilog, models) = (var("SC_IVERILOG")?, var("SC_SKY130_MODELS")?);
    let verilator = var("SC_VERILATOR")?;
    let sdc =
        std::fs::read_to_string(plain_dir.join("flow.sdc")).context("cannot read flow.sdc")?;
    let (clock, period) = read_clock(&sdc)?;
    let inputs = power_sim::input_bits(&regs.ports, &clock, RESET, &HELD)?;
    let data_idx: Vec<usize> = (0..regs.nets.len())
        .filter(|&i| !regs.nets[i].clock)
        .collect();
    let clock_idx: Vec<usize> = (0..regs.nets.len())
        .filter(|&i| regs.nets[i].clock)
        .collect();
    let data: Vec<&super::power_regs::NetInfo> = data_idx.iter().map(|&i| &regs.nets[i]).collect();
    let clocks: Vec<&super::power_regs::NetInfo> =
        clock_idx.iter().map(|&i| &regs.nets[i]).collect();
    let (files, include) =
        power_sim::model_files(&models, &regs.masters, &work.join("sim/models"))?;
    let spec = power_sim::Spec {
        top: TOP,
        clock: &clock,
        inputs: &inputs,
        data: &data,
        clocks: &clocks,
        plan: &PLAN,
    };
    let held_bits = inputs
        .iter()
        .filter(|b| b.role != power_sim::Role::Random)
        .count();
    println!(
        "  simulation: {} input bits ({} random, {held_bits} held or reset), {} nets counted by \
         their changes and {} clock nets by their rising edges",
        inputs.len(),
        inputs.len() - held_bits,
        data.len(),
        clocks.len()
    );
    let (counts, timing) = power_sim::run(
        &work.join("sim"),
        &iverilog,
        &plain_dir.join("netlist.v"),
        &files,
        &include,
        &spec,
        &power_sim::stimulus(&inputs, &PLAN),
    )?;
    if counts.unknown.0 > 0 {
        let first: Vec<&str> = counts
            .unknown
            .1
            .iter()
            .map(|&k| data[k].name.as_str())
            .collect();
        bail!(
            "{} nets are still unknown after the warm-up of {} cycles, for example {first:?}",
            counts.unknown.0,
            PLAN.warmup
        );
    }
    let sim = Sim::new(
        PLAN,
        period,
        regs.nets.len(),
        &data_idx,
        &clock_idx,
        &counts,
    )?;
    // The same netlist, models, stimulus and window under the other simulator, which writes a
    // SAIF file.
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "a clock period of a few ns in ps"
    )]
    let period_ps = (period * 1000.0).round() as u64;
    // Verilator writes one kind of trace for each translation, so the SAIF file, the VCD and the
    // FST are three runs of the same sources, models, stimulus and dump times.
    let stimulus = power_sim::stimulus(&inputs, &PLAN);
    let mut written = Vec::new();
    for trace in [
        power_saif::Trace::Saif,
        power_saif::Trace::Vcd,
        power_saif::Trace::Fst,
    ] {
        written.push(power_saif::run(
            &work.join(trace.dir()),
            &verilator,
            &plain_dir.join("netlist.v"),
            &files,
            &include,
            &spec,
            &stimulus,
            period_ps,
            sc_kernel::pool::threads().min(16),
            trace,
        )?);
    }
    let [(saif, saif_timing), (vcd, vcd_timing), (fst, fst_timing)]: [(PathBuf, power_saif::Timing);
        3] = written
        .try_into()
        .map_err(|_| anyhow::anyhow!("three Verilator runs"))?;
    let steps = SimSteps {
        held: held_activities(),
        all: sim.activity(&regs.nets),
        saif,
        vcd,
        fst,
        ticks: u64::from(PLAN.counted()) * period_ps,
    };
    Ok(SimRun {
        sim,
        timing,
        steps,
        inputs: inputs.iter().map(|b| b.name.clone()).collect(),
        clock,
        counts,
        data_idx,
        clock_idx,
        period_ps,
        saif_timing,
        trace_timing: [vcd_timing, fst_timing],
    })
}

/// The per-net values of a tool by net, per cycle: density, probability.
fn per_net(
    regs: &Registers,
    period: f64,
    get: impl Fn(&str) -> Option<Act>,
) -> (Vec<Option<f64>>, Vec<Option<f64>>) {
    let mut d = Vec::with_capacity(regs.nets.len());
    let mut p = Vec::with_capacity(regs.nets.len());
    for n in &regs.nets {
        let a = get(&n.name);
        d.push(a.map(|x| x.0 * period));
        p.push(a.map(|x| x.1));
    }
    (d, p)
}

/// The class of every net, by the position in `Registers::nets`.
fn net_classes(regs: &Registers, sr: &SimRun) -> Vec<usize> {
    let reg_class: std::collections::HashMap<&str, Class> = regs
        .outs
        .iter()
        .map(|o| (o.net.as_str(), o.class))
        .collect();
    let input_names: BTreeSet<&str> = sr
        .inputs
        .iter()
        .map(String::as_str)
        .chain([sr.clock.as_str()])
        .collect();
    regs.nets
        .iter()
        .map(|n| sim_report::class_of(n, &reg_class, input_names.contains(n.name.as_str())))
        .collect()
}

/// What the report of `--simulate` found: the measured values for the bands, and the failures
/// that do not depend on the bands (a register class with a wide interval, a net a tool has no
/// value for).
struct SimOutcome {
    measured: sim_report::Measured,
    failures: Vec<String>,
}

/// The report of `--simulate`: the setup, the classes, the power by group and the measured
/// values.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "one report of one run"
)]
#[allow(
    clippy::many_single_char_names,
    reason = "p is the plan, od, op, sd, sp the activities"
)]
fn report_simulation(
    work: &Path,
    regs: &Registers,
    sr: &SimRun,
    ours_held: &BTreeMap<String, [f64; 4]>,
    ours_sim: &BTreeMap<String, [f64; 4]>,
    held: &ToolOut,
    held_text: &str,
) -> Result<SimOutcome> {
    let sim = &sr.sim;
    let p = &sim.plan;
    println!("  --- simulation: random inputs as the propagation assumes (report, gated by bands)");
    println!(
        "  setup: iverilog, zero delay, seed {}, change probability {} per cycle at the active \
         edge, duty 0.5, clock period {} ns; warm-up {} cycles (reset for the first {}), {} \
         counted cycles in {} batches of {}; compile {:.1} s, simulation {:.1} s",
        p.seed,
        p.q,
        sim.period,
        p.warmup,
        p.reset,
        p.counted(),
        p.batches,
        p.batch_cycles,
        sr.timing.compile.as_secs_f64(),
        sr.timing.simulate.as_secs_f64()
    );
    println!(
        "  held inputs, the same in the simulation, in sc (activity) and in OpenSTA \
         (set_power_activity -input_ports): {}",
        held_activities()
            .iter()
            .map(|(n, _, pr)| format!(
                "{n} = {}",
                if (*pr - 1.0).abs() < f64::EPSILON {
                    "1 (low for the first cycles)"
                } else {
                    "0"
                }
            ))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let nets_held = read_nets(&work.join(NETS_HELD))?;
    let mut sta = parse_acts(held_text)?;
    let matched = match_drivers(regs, &mut sta);
    println!(
        "  OpenSTA names {} nets differently from the netlist reader (a port that an assign ties \
         to a net); they are matched by their driver pin",
        matched.by_pin
    );
    let (od, op) = per_net(regs, sim.period, |n| nets_held.acts.get(n).copied());
    let (sd, sp) = per_net(regs, sim.period, |n| sta.drivers.get(n).map(|x| x.0));
    let class = net_classes(regs, sr);
    // The structural clock network against the nets that sc gives the source `clock`.
    let (mut only_ours, mut only_struct) = (0_u32, 0_u32);
    for n in &regs.nets {
        let ours_clock = nets_held.source.get(&n.name).map(String::as_str) == Some("clock");
        match (ours_clock, n.clock) {
            (true, false) => only_ours += 1,
            (false, true) => only_struct += 1,
            _ => {}
        }
    }
    println!(
        "  clock network: {} nets by structure; {only_ours} nets are clock for sc only and \
         {only_struct} by structure only",
        regs.nets.iter().filter(|n| n.clock).count()
    );
    let sides = [
        Side {
            name: "sc",
            density: &od,
            prob: &op,
            expected: &vec![true; regs.nets.len()],
        },
        Side {
            name: "OpenSTA",
            density: &sd,
            prob: &sp,
            // `OpenSTA` dumps the pins of cells: a net that a cell drives is in its dump.
            expected: &regs
                .nets
                .iter()
                .map(|n| n.driver != Driver::None)
                .collect::<Vec<_>>(),
        },
    ];
    let net_names: Vec<&str> = regs.nets.iter().map(|n| n.name.as_str()).collect();
    let sim_report::Report {
        mut measured,
        cis,
        unmatched,
    } = sim_report::report(sim, &class, &sides, &net_names, p.counted())?;
    sim_report::stationarity(sim, &class);
    sim_report::batch_independence(sim, &class);
    sim_report::simultaneity(sim, &regs.nets, &od);
    sim_report::register_rule(
        sim,
        &regs.nets,
        &regs.flops,
        &od,
        &op,
        Some(&work.join(REGISTER_RULE_TSV)),
    )?;
    sim_report::never_changing(sim, &regs.nets, &regs.flops);
    let mut failures = unmatched;
    for (name, ci) in &cis {
        let is_register = [Class::RegisterFile, Class::Enable, Class::Plain]
            .iter()
            .any(|c| name.starts_with(c.name()));
        if is_register && *ci > REGISTER_INTERVAL {
            failures.push(format!(
                "{name}: the interval is {:.1} % of the mean, above {:.0} %: more cycles are \
                 needed",
                ci * 100.0,
                REGISTER_INTERVAL * 100.0
            ));
        }
    }
    println!(
        "  power by group, nW (propagated sc / simulated activity in sc / OpenSTA propagated):"
    );
    for (key, name) in GROUPS.iter().copied().chain([("total", "Total")]) {
        let (Some(o), Some(s), Some(t)) =
            (ours_held.get(key), ours_sim.get(key), held.power.get(name))
        else {
            bail!("a power row of {key} is missing");
        };
        for (part, i) in [
            ("leakage", 2),
            ("internal", 0),
            ("switching", 1),
            ("total", 3),
        ] {
            if key != "total" && part == "total" {
                continue;
            }
            if key == "total" && part != "total" {
                continue;
            }
            let (a, b) = (rel(o[i], s[i]), rel(t[i], s[i]));
            println!(
                "    {key:<14} {part:<9} {:14.2} {:14.2} {:14.2}   sc vs sim {a:+9.4}   OpenSTA vs sim {b:+9.4}",
                o[i], s[i], t[i]
            );
            measured.insert(format!("power/{key}/{part}"), a);
            measured.insert(format!("power/{key}/{part}_sta"), b);
        }
    }
    Ok(SimOutcome { measured, failures })
}

/// What the SAIF check found: the relative differences of the power by group, and the failures
/// that do not depend on the bounds.
struct SaifOutcome {
    measured: BTreeMap<String, f64>,
    failures: Vec<String>,
}

/// The classes of entries that are expected in the file of the simulation, in report order;
/// every other class is a failure.
const EXPECTED_ENTRY_CLASSES: [&str; 11] = [
    "matched:name",
    "matched:divider",
    "matched:escape",
    "matched:bus_bit",
    "matched:port",
    "outside_scope",
    "cell_internal",
    "input_pin",
    "pin_no_net",
    "duplicate_same",
    "no_net",
];

/// The report of the SAIF check: the setup, how every entry and net of the file matched, the
/// comparison with the counts net by net, and the power by group.
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "one report: the setup, the match, the nets, the power; sizes are far below 2^52"
)]
fn report_saif(
    work: &Path,
    regs: &Registers,
    sr: &SimRun,
    ours_sim: &BTreeMap<String, [f64; 4]>,
    ours_saif: &BTreeMap<String, [f64; 4]>,
) -> Result<SaifOutcome> {
    let mut failures: Vec<String> = Vec::new();
    let vl = &sr.saif_timing;
    let plan = &sr.sim.plan;
    let kb = |k: u64| {
        if k == 0 {
            "n/a".to_owned()
        } else {
            format!("{:.2} GiB", k as f64 / 1_048_576.0)
        }
    };
    println!(
        "  --- SAIF: Verilator writes the file, io.read_saif reads it back (report, gated by bounds)"
    );
    println!(
        "  setup: {}, flags `{}`, models and stimulus of the counts path, 2-state, no --timing; \
         the file opens at the sample before the first counted cycle and closes at the last, \
         {} cycles of {} ps; scope {}",
        vl.version,
        power_saif::flags(power_saif::Trace::Saif).join(" "),
        plan.counted(),
        sr.period_ps,
        power_saif::SCOPE
    );
    println!(
        "  cost: translate {:.1} s (peak {}), C++ build {:.1} s (peak {}), simulation {:.1} s \
         (peak {}), file {:.1} MiB; counts path: simulation {:.1} s",
        vl.translate.as_secs_f64(),
        kb(vl.peak_kb[0]),
        vl.build.as_secs_f64(),
        kb(vl.peak_kb[1]),
        vl.simulate.as_secs_f64(),
        kb(vl.peak_kb[2]),
        vl.bytes as f64 / 1_048_576.0,
        sr.timing.simulate.as_secs_f64()
    );
    let list = power_saif::parse_list(
        &std::fs::read_to_string(work.join(SAIF_LIST))
            .context("cannot read the list of io.read_saif")?,
    )?;
    let entries: u64 = list.entries.values().map(|e| e.0).sum();
    let mut measured: BTreeMap<String, f64> = BTreeMap::new();
    for (class, (n, _)) in &list.entries {
        measured.insert(format!("count/entry/{class}"), *n as f64);
    }
    for (class, n) in &list.nets {
        measured.insert(format!("count/nets/{class}"), *n as f64);
    }
    println!(
        "  match of the entries of the file (io.read_saif, every entry in one class): {entries} entries"
    );
    let mut classes: Vec<&String> = list.entries.keys().collect();
    classes.sort_by_key(|class| {
        EXPECTED_ENTRY_CLASSES
            .iter()
            .position(|e| e == &class.as_str())
            .unwrap_or(usize::MAX)
    });
    for class in classes {
        let (n, first) = &list.entries[class];
        println!(
            "    {class:<16} {n:>8}  {}; first: {}",
            power_saif::entry_reason(class),
            first.join(", ")
        );
        if !EXPECTED_ENTRY_CLASSES.contains(&class.as_str()) {
            failures.push(format!(
                "SAIF: {n} entries of the class `{class}` ({}), first: {}",
                power_saif::entry_reason(class),
                first.join(", ")
            ));
        }
    }
    // The root scope of the model and the testbench hold the clock and the input vector of the
    // testbench each, and nothing else.
    let want_outside = 2 * (1 + sr.inputs.len()) as u64;
    let got_outside = list.entries.get("outside_scope").map_or(0, |e| e.0);
    println!(
        "    outside_scope expected from the testbench: its clock and {} input bits in two scopes \
         (TOP and {}), {want_outside}",
        sr.inputs.len(),
        power_saif::TB_MODULE
    );
    if got_outside != want_outside {
        failures.push(format!(
            "SAIF: {got_outside} entries outside the scope, the testbench explains {want_outside}"
        ));
    }
    let annotated = list.nets.get("annotated").copied().unwrap_or(0);
    let no_entry = list.nets.get("no_entry").copied().unwrap_or(0);
    let accounted: u64 = list.nets.values().sum();
    let names: std::collections::HashSet<&str> =
        regs.nets.iter().map(|n| n.name.as_str()).collect();
    let netlist = std::fs::read_to_string(work.join("reference/netlist.v"))
        .context("cannot read the netlist")?;
    let (lines, bad) = power_saif::explain_unmatched(&list, &names, &netlist);
    for line in lines {
        println!("    {line}");
    }
    failures.extend(bad);
    let extra = list
        .no_entry
        .iter()
        .filter(|n| !names.contains(n.as_str()))
        .count() as u64;
    println!(
        "  match of the nets of the design: {accounted} nets, {annotated} annotated, {no_entry} \
         with no entry ({extra} of them not in the netlist file); every net class of the list: \
         {:?}",
        list.nets
    );
    if accounted != regs.nets.len() as u64 + extra {
        failures.push(format!(
            "SAIF: the nets of the list ({accounted}) are not the nets of the netlist ({}) and the \
             nets the flow adds ({extra})",
            regs.nets.len()
        ));
    }
    // Every class of nets other than these two is a class the Verilator file cannot give: a net
    // with an entry that is not used, one joined across a boundary, one that shares a name, a
    // supply net. None is expected, and a gated run counts each exactly.

    let nets_saif = read_nets(&work.join(NETS_SAIF))?;
    let mut sources: BTreeMap<&str, u64> = BTreeMap::new();
    for src in nets_saif.source.values() {
        *sources.entry(src.as_str()).or_default() += 1;
    }
    println!("  activity source of the nets in power.report: {sources:?}");
    let classes = net_classes(regs, sr);
    let class_names = sim_report::class_names();
    let cmp = power_saif::compare(
        &regs.nets,
        &classes,
        &power_saif::race_free(&regs.nets),
        &sr.data_idx,
        &sr.clock_idx,
        &sr.counts,
        plan,
        &list,
        sr.period_ps,
        true,
    );
    let (lines, bad) = power_saif::describe(&cmp, &class_names);
    for line in lines {
        println!("  {line}");
    }
    failures.extend(bad);
    // The nets that differ from the prediction, by class, and the race-free nets: exact counts.
    for (ci, name) in class_names.iter().enumerate() {
        measured.insert(
            format!("count/unexplained/{name}"),
            cmp.unexplained_by_class.get(&ci).copied().unwrap_or(0) as f64,
        );
    }
    measured.insert("count/race_free/nets".to_owned(), cmp.race_free as f64);
    measured.insert(
        "count/race_free/unexplained".to_owned(),
        cmp.race_free_unexplained.len() as f64,
    );
    // The class means of the file against the counts. The per-net values differ downstream of
    // the flops (the model of the sequential primitives races in Verilator), so the check is
    // by class.
    let period_ns = sr.period_ps as f64 / 1000.0;
    println!(
        "  class means per cycle, counts / SAIF (relative difference), density and probability:"
    );
    for (ci, name) in class_names.iter().enumerate() {
        let (mut n, mut sums) = (0_u32, [0.0_f64; 4]);
        for (i, net) in regs.nets.iter().enumerate() {
            let Some(&(d, p)) = list.annotated.get(&net.name) else {
                continue;
            };
            if classes[i] != ci {
                continue;
            }
            n += 1;
            sums[0] += sr.sim.nets[i].d;
            sums[1] += d * period_ns;
            sums[2] += sr.sim.nets[i].p;
            sums[3] += p;
        }
        if n == 0 {
            continue;
        }
        // The tie cells never change in the counts, so their density has no relative difference
        // (each net is checked exactly as a race-free net instead). Any other class with no
        // change in the counts is a failure: its density cannot be checked.
        let rd = if name == SAIF_NO_DENSITY_CLASS {
            None
        } else if sums[0] > 0.0 {
            Some(rel(sums[1], sums[0]))
        } else {
            failures.push(format!(
                "SAIF: the class `{name}` has no change in the counts: its density has no relative \
                 difference"
            ));
            None
        };
        let rp = rel(sums[3], sums[2]);
        println!(
            "    {name:<24} {n:>6} nets  density {:.5} / {:.5} ({})  probability {:.5} / {:.5} \
             ({rp:+.3e})",
            sums[0] / f64::from(n),
            sums[1] / f64::from(n),
            rd.map_or("not compared".to_owned(), |r| format!("{r:+.3e}")),
            sums[2] / f64::from(n),
            sums[3] / f64::from(n)
        );
        if let Some(rd) = rd {
            measured.insert(format!("class/{name}/rel_density"), rd);
        }
        measured.insert(format!("class/{name}/rel_prob"), rp);
    }
    println!(
        "  power by group, nW (simulated activity from the counts / from the SAIF), relative \
         difference of the SAIF:"
    );
    for (key, _) in GROUPS.iter().copied().chain([("total", "Total")]) {
        let (Some(counts), Some(saif)) = (ours_sim.get(key), ours_saif.get(key)) else {
            bail!("a power row of {key} is missing");
        };
        for (part, i) in [
            ("leakage", 2),
            ("internal", 0),
            ("switching", 1),
            ("total", 3),
        ] {
            if (key != "total" && part == "total") || (key == "total" && part != "total") {
                continue;
            }
            let diff = rel(saif[i], counts[i]);
            println!(
                "    {key:<14} {part:<9} {:14.2} {:14.2}   {diff:+10.3e}",
                counts[i], saif[i]
            );
            measured.insert(format!("power/{key}/{part}"), diff);
        }
    }
    Ok(SaifOutcome { measured, failures })
}

/// What the corrected run gives: the power by group, the activity of every net, and how many
/// nets were given the value of the SAIF file.
struct Corrected {
    power: BTreeMap<String, [f64; 4]>,
    nets: Nets,
    overridden: usize,
}

/// A second run of the flow that proves the VCD and the SAIF file of one simulation give the same
/// power except through one named correction.
///
/// The SAIF writer of Verilator counts a net that is 1 at the first dump as one change from 0,
/// which a VCD has no change for. The run reads the VCD again, and gives the nets that are 1 at
/// the first dump (and annotated) the density and probability of the SAIF run (`activity`
/// replaces the annotated values). If the correction is the only difference of the two reads,
/// every net of the design, the annotated and the propagated ones, has the activity of the SAIF
/// run bit for bit, and so has the power. The values the run overrides are read from the files of
/// the first run; that the SAIF density of each of them is the VCD density with one more toggle
/// is checked apart (`compare_nets`).
///
/// The flow is the base flow plus two steps, in a run folder of its own.
fn corrected_run(t: &Tools, work: &Path, sr: &SimRun) -> Result<Corrected> {
    let start = power_saif::parse_list(
        &std::fs::read_to_string(work.join(VCD_START_LIST))
            .with_context(|| format!("cannot read {VCD_START_LIST}"))?,
    )?;
    let one = power_saif::starts_at_one(&start);
    let saif = read_nets(&work.join(NETS_SAIF))?;
    let overrides: Vec<(String, f64, f64)> = saif
        .acts
        .iter()
        .filter(|(n, _)| one.contains(*n) && saif.source.get(*n).is_some_and(|s| s == "annotated"))
        .map(|(n, &(d, p))| (n.clone(), d, p))
        .collect();
    let mut read = toml::Table::new();
    read.insert("path".into(), "vcd_read".into());
    read.insert("command".into(), "io.read_waveform".into());
    let mut p = toml::Table::new();
    p.insert("path".into(), sr.steps.vcd.display().to_string().into());
    p.insert("scope".into(), power_saif::SCOPE.into());
    p.insert("begin".into(), 0_i64.into());
    p.insert("end".into(), i64::try_from(sr.steps.ticks)?.into());
    read.insert("params".into(), toml::Value::Table(p));
    let mut power = toml::Table::new();
    power.insert("path".into(), "power_corrected".into());
    power.insert("command".into(), "power.report".into());
    let mut p = toml::Table::new();
    p.insert("per_instance".into(), false.into());
    p.insert("nets_out".into(), NETS_CORRECTED.into());
    p.insert("activity".into(), activity_list(&overrides));
    power.insert("params".into(), toml::Value::Table(p));
    power_knobs(&mut power);
    let mut doc = toml::Table::new();
    doc.insert(
        "step".into(),
        toml::Value::Array(vec![toml::Value::Table(read), toml::Value::Table(power)]),
    );
    let base = std::fs::read_to_string(t.root.join(FLOW))
        .with_context(|| format!("cannot read {FLOW}"))?;
    let flow = work.join("flow_corrected.toml");
    std::fs::write(
        &flow,
        format!(
            "{base}\n{}",
            toml::to_string(&doc).context("cannot write the steps of the corrected run")?
        ),
    )?;
    run_sc_in(t, work, &flow, CORRECTED_RUN, CORRECTED_LOG)?;
    // The base flow has one `power.report` (index 0), the corrected run is the next.
    Ok(Corrected {
        power: ours_in(&work.join(CORRECTED_RUN), 1)?,
        nets: read_nets(&work.join(NETS_CORRECTED))?,
        overridden: overrides.len(),
    })
}

/// The report of the VCD and the FST of the same Verilator simulation, read with
/// `io.read_waveform`: the cost of the runs, the match, the comparison net by net with each other
/// and with the SAIF file, the comparison with the counts, and the power.
///
/// - VCD and FST must give the same line for every net, exactly.
/// - The VCD must give the time at 1, the time at X or Z and the `TC` of the SAIF file, net by net,
///   exactly, with one named class: the SAIF writer counts a net that is 1 at the first dump as
///   one change from 0 (`TC` one more), a VCD does not.
/// - Against the counts, the nets counted by their changes must have exactly `changes` for `TC`
///   (no start change), which the race-free nets and the clock nets must meet and the others are
///   counted by class (the sequential cells race in Verilator); the class means of the SAIF
///   check cover the same values.
/// - The activity of every net of the design as `power.report` took it (the `nets_out` files)
///   is the same in the VCD run and the FST run bit for bit, and the same in the VCD run and the
///   SAIF run bit for bit on the annotated nets except on the nets that are 1 at the first
///   dump, whose SAIF density is the VCD density with exactly one more toggle.
/// - The power from the FST equals the power from the VCD exactly. The power from the VCD is not
///   the power from the SAIF file: the correction above changes the density of the nets that start at 1. That
///   this is the only difference is proved by the corrected run (`corrected_run`): the VCD read
///   with the SAIF value given to those nets has the activity of every net, and the power by
///   group, of the SAIF run bit for bit. The relative difference of the uncorrected power is
///   reported and kept in a band (`trace_power`) as the size of the correction.
#[allow(
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    reason = "one report: the runs, the match, the nets, the power"
)]
fn report_traces(
    work: &Path,
    regs: &Registers,
    sr: &SimRun,
    ours_saif: &BTreeMap<String, [f64; 4]>,
    ours_vcd: &BTreeMap<String, [f64; 4]>,
    ours_fst: &BTreeMap<String, [f64; 4]>,
    corrected: &Corrected,
) -> Result<SaifOutcome> {
    let mut failures: Vec<String> = Vec::new();
    let mut measured: BTreeMap<String, f64> = BTreeMap::new();
    let read = |f: &str| -> Result<power_saif::List> {
        power_saif::parse_list(
            &std::fs::read_to_string(work.join(f))
                .with_context(|| format!("cannot read the list {f}"))?,
        )
    };
    let (saif, vcd, fst) = (read(SAIF_LIST)?, read(VCD_LIST)?, read(FST_LIST)?);
    let start = read(VCD_START_LIST)?;
    println!(
        "  --- VCD and FST: the same Verilator simulation written as a VCD (--trace) and an FST \
         (--trace-fst), each in a run of its own, because Verilator allows one trace kind for each \
         translation; read with io.read_waveform from tick 0 to {} ticks (ps), scope {}",
        sr.steps.ticks,
        power_saif::SCOPE
    );
    for (name, t) in ["VCD", "FST"].iter().zip(&sr.trace_timing) {
        println!(
            "  {name} run: translate {:.1} s, C++ build {:.1} s, simulation {:.1} s (peak {:.2} GiB), file {:.1} MiB",
            t.translate.as_secs_f64(),
            t.build.as_secs_f64(),
            t.simulate.as_secs_f64(),
            t.peak_kb[2] as f64 / 1_048_576.0,
            t.bytes as f64 / 1_048_576.0
        );
    }
    for (name, l) in [("VCD", &vcd), ("FST", &fst)] {
        let entries: u64 = l.entries.values().map(|e| e.0).sum();
        println!("  match of the signal bits of the {name} (every bit in one class): {entries}");
        for (class, (n, first)) in &l.entries {
            println!("    {class:<16} {n:>8}  first: {}", first.join(", "));
        }
        println!("    nets by class: {:?}", l.nets);
        for (class, (n, _)) in &l.entries {
            measured.insert(
                format!("count/{}/entry/{class}", name.to_lowercase()),
                *n as f64,
            );
        }
        for (class, n) in &l.nets {
            measured.insert(
                format!("count/{}/nets/{class}", name.to_lowercase()),
                *n as f64,
            );
        }
        // Every class of signal bits must be one the SAIF run has, and the nets with activity
        // must be the nets of the SAIF file.
        for (class, (n, first)) in &l.entries {
            if !EXPECTED_ENTRY_CLASSES.contains(&class.as_str()) {
                failures.push(format!(
                    "{name}: {n} signal bits of the class `{class}`, first: {}",
                    first.join(", ")
                ));
            }
        }
        if l.raw.len() != saif.raw.len() {
            failures.push(format!(
                "{name}: {} nets have activity, the SAIF file gives {}",
                l.raw.len(),
                saif.raw.len()
            ));
        }
    }
    let cmp = power_saif::compare_traces(
        &regs.nets,
        &sr.data_idx,
        &sr.counts,
        &saif,
        &vcd,
        &fst,
        &start,
        sr.steps.ticks,
    );
    let (lines, bad) = power_saif::describe_traces(&cmp);
    for l in lines {
        println!("  {l}");
    }
    failures.extend(bad);
    measured.insert("count/trace/vcd_fst_equal".into(), cmp.vcd_fst_equal as f64);
    measured.insert("count/trace/saif_tc_equal".into(), cmp.tc_equal as f64);
    measured.insert("count/trace/saif_tc_plus1".into(), cmp.tc_plus1 as f64);
    measured.insert(
        "count/trace/saif_times_equal".into(),
        cmp.times_equal as f64,
    );
    measured.insert("count/trace/start_differs".into(), cmp.start_differs as f64);
    // The activity of every net as `power.report` took it: the three runs, bit for bit.
    let nets_of = |f: &str| read_nets(&work.join(f));
    let (n_saif, n_vcd, n_fst) = (nets_of(NETS_SAIF)?, nets_of(NETS_VCD)?, nets_of(NETS_FST)?);
    let nc = power_saif::compare_nets(
        &n_saif,
        &n_vcd,
        &n_fst,
        &power_saif::starts_at_one(&start),
        sr.steps.ticks,
    );
    let (lines, bad) = power_saif::describe_nets(&nc);
    for l in lines {
        println!("  {l}");
    }
    failures.extend(bad);
    for (k, v) in [
        ("nets_vcd_fst_equal", nc.fst_vcd_equal),
        ("nets_annotated_equal", nc.annotated_equal),
        ("nets_annotated_tc_plus1", nc.annotated_tc_plus1),
        ("nets_other_equal", nc.other_equal),
        ("nets_other_differ", nc.other_differ.len() as u64),
    ] {
        measured.insert(format!("count/trace/{k}"), v as f64);
    }
    // The corrected run: every net, bit for bit, against the SAIF run.
    let mut differ: Vec<String> = Vec::new();
    for (name, s) in &n_saif.acts {
        match corrected.nets.acts.get(name) {
            Some(c) if c.0.to_bits() == s.0.to_bits() && c.1.to_bits() == s.1.to_bits() => {}
            Some(c) => differ.push(format!("{name}: SAIF {s:?}, corrected {c:?}")),
            None => differ.push(format!("{name}: no activity in the corrected run")),
        }
    }
    println!(
        "  corrected run (the VCD read with the SAIF value on the {} annotated nets that are 1 \
         at the first dump): {} of {} nets have the activity of the SAIF run bit for bit, {} \
         differ",
        corrected.overridden,
        n_saif.acts.len() - differ.len(),
        n_saif.acts.len(),
        differ.len()
    );
    if !differ.is_empty() {
        failures.push(format!(
            "the corrected run differs from the SAIF run on {} nets, first:\n      {}",
            differ.len(),
            differ
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("\n      ")
        ));
    }
    measured.insert(
        "count/trace/corrected_nets_differ".into(),
        differ.len() as f64,
    );
    let mut power_differ = 0_u64;
    // The VCD against the counts: `TC` is the changes, no start change.
    let classes = net_classes(regs, sr);
    let class_names = sim_report::class_names();
    let vs = power_saif::compare(
        &regs.nets,
        &classes,
        &power_saif::race_free(&regs.nets),
        &sr.data_idx,
        &sr.clock_idx,
        &sr.counts,
        &sr.sim.plan,
        &vcd,
        sr.period_ps,
        false,
    );
    println!(
        "  VCD against the counts, net by net (TC is the changes of the counts, T1 as for the SAIF \
         file): {} nets counted by their changes, {} differ (by class; the sequential cells race \
         in Verilator); race-free nets {} of which {} differ (gated, none allowed); {} clock nets, \
         {} differ (gated)",
        sr.data_idx.len(),
        vs.unexplained.len(),
        vs.race_free,
        vs.race_free_unexplained.len(),
        vs.clocks,
        vs.clock_unexplained.len()
    );
    for (ci, name) in class_names.iter().enumerate() {
        measured.insert(
            format!("count/vcd_unexplained/{name}"),
            vs.unexplained_by_class.get(&ci).copied().unwrap_or(0) as f64,
        );
    }
    measured.insert(
        "count/vcd_race_free_unexplained".into(),
        vs.race_free_unexplained.len() as f64,
    );
    if !vs.missing.is_empty() {
        failures.push(format!("VCD: {} nets have no activity", vs.missing.len()));
    }
    if !vs.race_free_unexplained.is_empty() {
        failures.push(format!(
            "VCD: {} race-free nets differ from the counts, first: {}",
            vs.race_free_unexplained.len(),
            vs.race_free_unexplained
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    if !vs.clock_unexplained.is_empty() {
        failures.push(format!(
            "VCD: {} clock nets differ from the counts, first: {}",
            vs.clock_unexplained.len(),
            vs.clock_unexplained
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    println!(
        "  power by group, nW: FST against VCD (exact), VCD against the SAIF file (the nets that \
         are 1 at the first dump have one change less):"
    );
    for (key, _) in GROUPS.iter().copied().chain([("total", "Total")]) {
        let (Some(v), Some(f), Some(s)) =
            (ours_vcd.get(key), ours_fst.get(key), ours_saif.get(key))
        else {
            bail!("a power row of {key} is missing");
        };
        for (part, i) in [
            ("leakage", 2),
            ("internal", 0),
            ("switching", 1),
            ("total", 3),
        ] {
            if (key != "total" && part == "total") || (key == "total" && part != "total") {
                continue;
            }
            let diff = rel(s[i], v[i]);
            println!(
                "    {key:<14} {part:<9} VCD {:14.2} FST {:14.2} SAIF {:14.2}   FST/VCD {:+.1e} SAIF/VCD {diff:+10.3e}",
                v[i],
                f[i],
                s[i],
                rel(f[i], v[i])
            );
            if f[i].to_bits() != v[i].to_bits() {
                failures.push(format!(
                    "the power {key} {part} from the FST ({}) is not the one from the VCD ({})",
                    f[i], v[i]
                ));
            }
            let c = corrected.power.get(key).map_or(f64::NAN, |c| c[i]);
            if c.to_bits() != s[i].to_bits() {
                power_differ += 1;
                failures.push(format!(
                    "the power {key} {part} of the corrected run ({c}) is not the one of the SAIF run ({})",
                    s[i]
                ));
            }
            measured.insert(format!("trace_power/{key}/{part}"), diff);
        }
    }
    println!(
        "  corrected run: {power_differ} of the power values differ from the SAIF run (bit for bit)"
    );
    measured.insert(
        "count/trace/corrected_power_differ".into(),
        power_differ as f64,
    );
    Ok(SaifOutcome { measured, failures })
}

/// The class whose density is not compared as a relative difference: the tie cells never change
/// in the counts.
const SAIF_NO_DENSITY_CLASS: &str = "tie cells";

/// The band of a value of `[power.saif]` that is not a count: `|v - m| <= max(SAIF_REL |m|,
/// SAIF_FLOOR)`. The two runs are of one netlist, one set of models, one stimulus and one pinned
/// Verilator, and they give the same file and the same output to every printed digit, so the
/// band holds no run-to-run noise: the relative part and the floor are above the six digits
/// that the entries keep and far below a 1 % error of the power or of a class mean (0.01 in
/// these quantities, 100 times the floor). The floors of `[power.simulate]` (0.02 and 0.01) are
/// for a comparison with statistical intervals and do not apply.
const SAIF_REL: f64 = 0.05;
/// See [`SAIF_REL`].
const SAIF_FLOOR: f64 = 1e-4;

/// The values of the SAIF check outside their entries in `limits`, a value without an entry and
/// an entry that was not measured. The counts of the read report (`count/`) are exact; the
/// others have the band of [`SAIF_REL`] and [`SAIF_FLOOR`].
fn check_saif(measured: &BTreeMap<String, f64>, limits: &BTreeMap<String, f64>) -> Vec<String> {
    let mut bad = Vec::new();
    for (k, v) in measured {
        let Some(m) = limits.get(k) else {
            bad.push(format!("{k}: measured {v:+.5e} has no entry"));
            continue;
        };
        let tol = if k.starts_with("count/") {
            0.0
        } else {
            (SAIF_REL * m.abs()).max(SAIF_FLOOR)
        };
        if v.is_nan() || (v - m).abs() > tol {
            bad.push(format!(
                "{k}: {v:+.5e} is outside {m:+.5e} +- {tol:.5e} on the {} side",
                if *v < *m { "low" } else { "high" }
            ));
        }
    }
    for k in limits.keys() {
        if !measured.contains_key(k) {
            bad.push(format!("{k}: an entry that the run did not measure"));
        }
    }
    bad
}

/// Runs the power correlation for the routed reference run.
///
/// # Errors
/// A tool that fails, a warning of `OpenSTA` other than the black boxes of the filler and tap
/// cells, a rule that a tool does not follow, or a difference beyond the limits.
#[allow(
    clippy::too_many_lines,
    reason = "one report: the runs, then the tables, then the checks"
)]
pub(super) fn run(t: &Tools, names: &[String], simulate_too: bool) -> Result<()> {
    let limits: LimitsFile = toml::from_str(
        &std::fs::read_to_string(t.root.join(LIMITS))
            .with_context(|| format!("cannot read {LIMITS}"))?,
    )
    .with_context(|| format!("bad {LIMITS}"))?;
    let l = limits
        .power
        .iter()
        .find(|l| l.name == DESIGN)
        .with_context(|| format!("no [[power]] entry for {DESIGN} in {LIMITS}"))?;
    let mut found: Option<Registers> = None;
    let mut simulated: Option<SimRun> = None;
    let (work, plain_dir) = setup_with(t, names, "--power", |work, plain_dir| {
        let libs = super::design::sky130()?;
        let regs = Registers::load(&plain_dir.join("netlist.v"), TOP, &libs)?;
        let outs: Vec<String> = regs.outs.iter().map(|o| o.net.clone()).collect();
        if simulate_too {
            simulated = Some(simulate(work, plain_dir, &regs)?);
        }
        let flow = write_flow(t, work, &outs, simulated.as_ref().map(|s| &s.steps))?;
        found = Some(regs);
        Ok(flow)
    })?;
    let regs = found.context("no registers")?;
    let ours_default = ours(&work, 0)?;
    let ours_uniform = ours(&work, 1)?;
    let ours_regs = ours(&work, 2)?;
    let nets = read_nets(&work.join("out/nets.tsv"))?;
    let nets_regs = read_nets(&work.join(NETS_REGISTERS))?;
    let our_spef = work.join("out/ours.spef");
    let openrcx = plain_dir.join("routed-openrcx.spef");
    let (default, default_text) = sta_run(
        t,
        &work,
        &plain_dir,
        "sta-power-default",
        &our_spef,
        "",
        DUMP_ACTS,
    )?;
    let (rcx, _) = sta_run(t, &work, &plain_dir, "sta-power-openrcx", &openrcx, "", "")?;
    let (uniform, uniform_text) = sta_run(
        t,
        &work,
        &plain_dir,
        "sta-power_uniform",
        &our_spef,
        &uniform_tcl(),
        TIE_POWER,
    )?;
    let (fixed, fixed_text) = sta_run(
        t,
        &work,
        &plain_dir,
        "sta-power_registers",
        &our_spef,
        &registers_tcl(),
        &format!("{DUMP_ACTS}{DUMP_ALL}"),
    )?;
    let sta = parse_acts(&default_text)?;
    // Both tools name the same register outputs.
    let ours_outs: BTreeSet<&str> = regs.outs.iter().map(|o| o.net.as_str()).collect();
    let sta_outs: BTreeSet<&str> = sta.outputs.iter().map(String::as_str).collect();
    if ours_outs != sta_outs {
        let a: Vec<&&str> = ours_outs.difference(&sta_outs).take(5).collect();
        let b: Vec<&&str> = sta_outs.difference(&ours_outs).take(5).collect();
        bail!(
            "the register outputs differ: {} by structure, {} in OpenSTA; only by structure \
             {a:?}, only in OpenSTA {b:?}",
            ours_outs.len(),
            sta_outs.len()
        );
    }
    // OpenSTA took the fixed activity on the registers of the second gated run.
    let mut fixed_acts = parse_acts(&fixed_text)?;
    let fixed_match = match_drivers(&regs, &mut fixed_acts);
    for o in &regs.outs {
        let a = fixed_acts
            .nets
            .get(&o.net)
            .copied()
            .unwrap_or((f64::NAN, 0.0));
        if !((a.0 - FIXED_DENSITY).abs() <= 1e-6 * FIXED_DENSITY && a.1 == FIXED_DUTY) {
            bail!(
                "OpenSTA did not take the fixed activity on {}: density {} duty {}",
                o.net,
                a.0,
                a.1
            );
        }
    }
    println!(
        "  inputs: activity {INPUT_ACTIVITY} per cycle of the fastest clock, duty {INPUT_DUTY}; \
         fixed activity {FIXED_DENSITY} toggles per ns, duty {FIXED_DUTY}; {} register output \
         nets",
        regs.outs.len()
    );
    println!("  --- default run: the vectorless estimate (report only)");
    print_table("OpenSTA with our SPEF", &ours_default, &default);
    print_table("OpenSTA with the OpenRCX SPEF", &ours_default, &rcx);
    print_classes(&regs, &nets.acts, &sta)?;
    let mut ratios = Vec::new();
    for class in [Class::RegisterFile, Class::Plain] {
        let flop = regs
            .flops
            .iter()
            .find(|f| usable(f, class, &nets.acts, &sta))
            .with_context(|| format!("no flop of the class {}", class.name()))?;
        ratios.push((flop.name.clone(), rule_check(flop, &nets.acts, &sta)?));
    }
    println!("  --- uniform run: every net {FIXED_DENSITY} toggles per ns (gate)");
    print_table("OpenSTA with our SPEF", &ours_uniform, &uniform);
    let ties = parse_instances(&uniform_text);
    let tie_switching: f64 = ties.iter().map(|r| r[1]).sum();
    let gap = ours_uniform["combinational"][1] - uniform.power["Combinational"][1];
    let tie_rest = (ours_uniform["combinational"][1]
        - (uniform.power["Combinational"][1] - tie_switching))
        / uniform.power["Combinational"][1];
    println!(
        "    tie cells (conb): {} instances, switching {tie_switching:.1} nW in OpenSTA and 0 in sc \
         (a constant does not toggle); the combinational switching of sc minus OpenSTA is \
         {gap:.1} nW; the remainder (sc - (OpenSTA - tie)) / OpenSTA is {tie_rest:+.2e}",
        ties.len()
    );
    println!("  --- registers run: every register output {FIXED_DENSITY} toggles per ns (gate)");
    print_table("OpenSTA with our SPEF", &ours_regs, &fixed);
    let sta_nonet: Option<usize> = fixed_text
        .lines()
        .find_map(|l| l.strip_prefix("NOREGNET "))
        .and_then(|n| n.trim().parse().ok());
    println!(
        "    register output pins on no net, which take the register rule of each tool: {} in \
         sc, {} in OpenSTA",
        regs.unconnected_outs,
        sta_nonet.map_or("unknown".to_owned(), |n| n.to_string())
    );
    println!(
        "    OpenSTA names {} nets differently from the netlist reader; they are matched by their \
         driver pin",
        fixed_match.by_pin
    );
    print_propagation(&regs, &nets_regs, &fixed_acts);
    let mut sim_outcome = None;
    let mut saif_outcome = None;
    if let Some(sr) = &simulated {
        let (held, held_text) = sta_run(
            t,
            &work,
            &plain_dir,
            "sta-power-held",
            &our_spef,
            &held_tcl(),
            DUMP_ALL,
        )?;
        sim_outcome = Some(report_simulation(
            &work,
            &regs,
            sr,
            &ours(&work, 3)?,
            &ours(&work, 4)?,
            &held,
            &held_text,
        )?);
        let ours_saif = ours(&work, 5)?;
        let mut o = report_saif(&work, &regs, sr, &ours(&work, 4)?, &ours_saif)?;
        let corrected = corrected_run(t, &work, sr)?;
        let traces = report_traces(
            &work,
            &regs,
            sr,
            &ours_saif,
            &ours(&work, 6)?,
            &ours(&work, 7)?,
            &corrected,
        )?;
        o.measured.extend(traces.measured);
        o.failures.extend(traces.failures);
        saif_outcome = Some(o);
    }
    if !t.set.is_empty() {
        println!("  limits not checked: knobs set ({})", t.set.join(", "));
        return Ok(());
    }
    let mut bad: Vec<String> = Vec::new();
    bad.extend(unmatched_failure("registers run", &fixed_match));
    for (what, o, s, lim) in [
        ("uniform", &ours_uniform, &uniform, &l.uniform),
        ("registers", &ours_regs, &fixed, &l.registers),
    ] {
        for b in check(&differences(o, s)?, lim) {
            bad.push(format!("{what} run: {b}"));
        }
    }
    match l.uniform.tie_rest_rel {
        Some(max) if tie_rest.abs() > max => bad.push(format!(
            "uniform run: the combinational switching without the tie cells differs by \
             {tie_rest:+.2e}, beyond {max}"
        )),
        Some(_) => {}
        None => bad.push("uniform run: no tie_rest_rel limit".to_owned()),
    }
    for (name, (o, s)) in &ratios {
        if (o - 1.0).abs() > RULE_TOLERANCE {
            bad.push(format!(
                "sc does not follow its rule on {name}: reported / rule = {o:.4}"
            ));
        }
        if (s - 1.0).abs() > RULE_TOLERANCE {
            bad.push(format!(
                "OpenSTA does not follow its rule on {name}: reported / rule = {s:.4}"
            ));
        }
    }
    if let Some(o) = &sim_outcome {
        for f in &o.failures {
            bad.push(format!("simulation: {f}"));
        }
        let m = &o.measured;
        let b = sim_report::check_bands(m, &l.simulate);
        if !b.is_empty() {
            println!("  measured values of the simulation, as limits:");
            println!("  [power.simulate]");
            for (k, v) in m {
                println!("  \"{k}\" = {v:.5}");
            }
        }
        for b in b {
            bad.push(format!("simulation: {b}"));
        }
    }
    if let Some(o) = &saif_outcome {
        for f in &o.failures {
            bad.push(format!("simulation: {f}"));
        }
        let b = check_saif(&o.measured, &l.saif);
        if !b.is_empty() {
            println!("  measured values of the SAIF check, as entries:");
            println!("  [power.saif]");
            for (k, v) in &o.measured {
                if k.starts_with("count/") {
                    println!("  \"{k}\" = {v}");
                } else {
                    println!("  \"{k}\" = {v:.5e}");
                }
            }
        }
        for b in b {
            bad.push(format!("simulation: SAIF {b}"));
        }
    }
    for b in &bad {
        println!("  FAIL {b}");
    }
    if !bad.is_empty() {
        bail!("beyond the limits of {LIMITS}: {} (power)", l.name);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(v: f64) -> ToolOut {
        ToolOut {
            power: [
                "Clock",
                "Sequential",
                "Combinational",
                "Macro",
                "Pad",
                "Total",
            ]
            .iter()
            .map(|g| ((*g).to_owned(), [v; 4]))
            .collect(),
            ..ToolOut::default()
        }
    }

    fn all(v: f64) -> BTreeMap<String, [f64; 4]> {
        GROUPS
            .iter()
            .map(|g| g.0)
            .chain(["total"])
            .map(|k| (k.to_owned(), [v; 4]))
            .collect()
    }

    fn run_limits(rel: f64) -> RunLimits {
        let g = || GroupLimits {
            leakage_rel: rel,
            internal_rel: rel,
            switching_rel: rel / 4.0,
        };
        RunLimits {
            total_rel: rel,
            tie_rest_rel: None,
            groups: GROUPS.iter().map(|k| (k.0.to_owned(), g())).collect(),
        }
    }

    fn saif_values(total: f64, class: f64) -> (BTreeMap<String, f64>, BTreeMap<String, f64>) {
        let limits: BTreeMap<String, f64> = [
            ("power/total/total", 4.65e-4),
            ("class/register file/rel_density", 1.8e-2),
            ("class/tie cells/rel_prob", 0.0),
            ("count/entry/no_net", 134.0),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), *v))
        .collect();
        let mut measured = limits.clone();
        measured.insert("power/total/total".to_owned(), total);
        measured.insert("class/register file/rel_density".to_owned(), class);
        (measured, limits)
    }

    #[test]
    fn the_saif_bands_hold_the_measured_values_and_fail_a_one_percent_error() {
        let (m, l) = saif_values(4.65e-4, 1.8e-2);
        assert_eq!(check_saif(&m, &l), Vec::<String>::new());
        // The run-to-run noise is nil, so a change in the last printed digits still passes.
        let (m, l) = saif_values(4.65e-4 + 1e-9, 1.8e-2 - 1e-7);
        assert_eq!(check_saif(&m, &l), Vec::<String>::new());
        // 1 % of the power, in both directions, and 1 % of a class density.
        for d in [0.01, -0.01] {
            let (m, l) = saif_values(4.65e-4 + d, 1.8e-2);
            let bad = check_saif(&m, &l);
            assert_eq!(bad.len(), 1, "{bad:?}");
            assert!(bad[0].starts_with("power/total/total: "), "{bad:?}");
            let (m, l) = saif_values(4.65e-4, 1.8e-2 + d);
            let bad = check_saif(&m, &l);
            assert_eq!(bad.len(), 1, "{bad:?}");
            assert!(
                bad[0].contains("class/register file/rel_density"),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_saif_count_is_exact_and_a_missing_or_extra_key_fails() {
        let (mut m, l) = saif_values(4.65e-4, 1.8e-2);
        m.insert("count/entry/no_net".to_owned(), 135.0);
        let bad = check_saif(&m, &l);
        assert_eq!(bad.len(), 1, "{bad:?}");
        assert!(
            bad[0].contains("count/entry/no_net: +1.35000e2 is outside"),
            "{bad:?}"
        );
        let (mut m, l) = saif_values(4.65e-4, 1.8e-2);
        m.remove("class/tie cells/rel_prob");
        m.insert("class/new/rel_prob".to_owned(), 0.0);
        let bad = check_saif(&m, &l);
        assert_eq!(bad.len(), 2, "{bad:?}");
    }

    #[test]
    fn a_zero_row_agrees_only_with_a_zero_row() {
        assert_eq!(rel(0.0, 0.0), 0.0);
        assert!(rel(1.0, 0.0).is_infinite());
        assert!((rel(1.1, 1.0) - 0.1).abs() < 1e-12);
    }

    /// The difference is `(ours - theirs) / theirs` per part of each group and for the total,
    /// and the check fails on either side of the limit of that part, with the side named.
    #[test]
    fn differences_are_checked_per_part_and_group_on_both_sides() {
        let d = differences(&all(110.0), &tool(100.0)).unwrap();
        assert_eq!(d.len(), 16);
        assert!(d.iter().all(|(_, _, v)| (v - 0.1).abs() < 1e-12));
        let l = run_limits(0.2);
        let bad = check(&d, &l);
        assert_eq!(bad.len(), 5, "{bad:?}");
        assert!(
            bad[0].starts_with("clock_network switching: relative difference +0.100000"),
            "{}",
            bad[0]
        );
        assert!(bad[0].ends_with("high side"), "{}", bad[0]);
        // A difference below the limit on the low side fails too: a result that is too low
        // does not pass because it is "less than".
        let d = differences(&all(90.0), &tool(100.0)).unwrap();
        let bad = check(&d, &l);
        assert_eq!(bad.len(), 5, "{bad:?}");
        assert!(bad[0].ends_with("low side"), "{}", bad[0]);
        // Within the limits on both sides passes.
        assert_eq!(
            check(&differences(&all(100.5), &tool(100.0)).unwrap(), &l),
            Vec::<String>::new()
        );
        assert_eq!(
            check(&differences(&all(99.5), &tool(100.0)).unwrap(), &l),
            Vec::<String>::new()
        );
    }

    /// The activity lines of a run give the density in toggles per ns and name the outputs.
    #[test]
    fn the_activity_lines_are_read_in_toggles_per_ns() {
        let text = "ACT n\\[1\\] u/Q output 1e7 0.5 propagated\n\
                    ACT n2 u/D input 2.5e6 0.25 propagated\nother line\n";
        let a = parse_acts(text).unwrap();
        assert!((a.nets["n[1]"].0 - 0.01).abs() < 1e-15);
        assert_eq!(a.nets["n2"].1, 0.25);
        assert_eq!(a.outputs.iter().collect::<Vec<_>>(), ["n[1]"]);
    }

    /// The steps written after the flow name the run, the uniform activity and every register
    /// output.
    #[test]
    fn the_extra_steps_hold_the_uniform_run_and_the_register_nets() {
        let s = extra_steps(&["a\"b".to_owned(), "c".to_owned()], None).unwrap();
        let v: toml::Table = toml::from_str(&s).unwrap();
        let steps = v["step"].as_array().unwrap();
        assert_eq!(steps[0]["path"].as_str(), Some("power_uniform"));
        assert_eq!(
            steps[0]["params"]["uniform"]["density"].as_float(),
            Some(0.01)
        );
        assert_eq!(steps[1]["path"].as_str(), Some("power_registers"));
        let act = steps[1]["params"]["activity"].as_array().unwrap();
        assert_eq!(act.len(), 2);
        assert_eq!(act[0]["net"].as_str(), Some("a\"b"));
        assert_eq!(steps[1]["knobs"]["timing.wire"].as_str(), Some("none"));
    }

    /// The rows of an instance report are four powers in watts and a name, in nW; the rows of
    /// the group table and the headers are not.
    #[test]
    fn the_instance_rows_are_read_in_nw() {
        let text = "                Internal       Switching         Leakage           Total\n\
            Group  Internal  Switching  Leakage  Total\n\
            Total 2.1e-02 2.8e-02 6.1e-08 5.0e-02 100.0%\n\
            ------\n\
            0.000000000e+00 1.6e-07 3.24e-12 1.6e-07 u\\/tie_1\n\
            0.0 2.0e-07 0.0 2.0e-07 tie_2\n";
        let r = parse_instances(text);
        assert_eq!(r.len(), 2);
        assert!((r[0][1] - 160.0).abs() < 1e-9 && (r[1][1] - 200.0).abs() < 1e-9);
        assert!((r[0][2] - 3.24e-3).abs() < 1e-12);
    }

    #[test]
    fn the_tcl_of_the_two_runs_sets_the_same_activity() {
        assert_eq!(
            uniform_tcl(),
            "set_power_activity -global -density 0.01 -duty 0.5\n"
        );
        let r = registers_tcl();
        assert!(r.contains("all_registers -edge_triggered -output_pins"));
        assert!(r.ends_with("set_power_activity -pins $sc_regs -density 0.01 -duty 0.5\n"));
    }

    #[test]
    fn the_registers_tcl_counts_the_output_pins_no_net_carries() {
        let r = registers_tcl();
        assert!(r.contains("else { incr sc_nonet }"), "{r}");
        assert!(r.contains("puts \"NOREGNET $sc_nonet\""), "{r}");
    }

    #[test]
    fn the_all_lines_carry_the_minimum_slews_of_the_driver() {
        let a = parse_acts(
            "ALL n1 sky130_fd_sc_hd__nand2_1 u1/Y 1.5e8 0.25 propagated 0.034851 0.030116\n\
             ALL n2 sky130_fd_sc_hd__inv_1 u2/Y 0 0.5 default 0.1 0.2\n",
        )
        .unwrap();
        assert_eq!(a.slews["n1"], (0.034_851, 0.030_116));
        assert_eq!(a.slews["n2"], (0.1, 0.2));
        assert!((a.drivers["n1"].0.0 - 0.15).abs() < 1e-12);
        assert!((a.drivers["n1"].0.1 - 0.25).abs() < 1e-12);
        // A line without the slews (the properties are empty) is an ALL line without slews.
        let a = parse_acts("ALL n3 inv u3/Y 1 0.5 default\n").unwrap();
        assert_eq!(a.drivers.len(), 1);
        assert!(a.slews.is_empty());
    }

    /// A line of the activity dump that does not read fails the run, naming the line.
    #[test]
    fn an_activity_line_that_does_not_read_is_an_error() {
        for (text, what) in [
            ("ALL n4 inv u/Y 1 0.5 default 0.3\n", "one slew"),
            ("ALL n5 inv\n", "too short"),
            ("ALL n5 inv 1 0.5 default\n", "no pin"),
            (
                "ALL n6 inv u/Y x 0.5 default\n",
                "a density that is no number",
            ),
            ("ACT n7 u/Q output 1e7\n", "too short"),
            (
                "ALLERR u/Y can not read the pin\n",
                "a pin the dump cannot read",
            ),
            (
                "ACT n8 u/Q output 1e7 nan! propagated\n",
                "a duty that is no number",
            ),
        ] {
            let e = parse_acts(text).unwrap_err();
            let msg = format!("{e:#}");
            assert!(
                msg.contains("does not read") || msg.contains("bad number"),
                "{what}: {msg}"
            );
            assert!(msg.contains(text.trim_end()), "{what}: {msg}");
        }
        // Other lines of the output (the tables) are not read.
        assert!(parse_acts("Group  Internal\nALLOW nothing\n").is_ok());
    }

    #[test]
    fn a_flop_that_reads_two_pins_is_not_used_for_the_reference_rule() {
        let flop = |pins: usize| Flop {
            name: "f".to_owned(),
            cell: "c".to_owned(),
            class: Class::Plain,
            q: Some("q".to_owned()),
            clock: Some("clk".to_owned()),
            data: Some("d".to_owned()),
            data_pins: pins,
            cone: Some(Cone {
                leaves: vec!["d".to_owned()],
                next: vec![false, false, true, true],
            }),
        };
        let a: BTreeMap<String, Act> = [("q", (0.1, 0.5)), ("d", (0.1, 0.5))]
            .into_iter()
            .map(|(n, a)| (n.to_owned(), a))
            .collect();
        let sta = StaActs {
            nets: a.clone(),
            ..StaActs::default()
        };
        assert!(usable(&flop(1), Class::Plain, &a, &sta));
        assert!(!usable(&flop(2), Class::Plain, &a, &sta));
    }

    fn info(name: &str, pin: Option<&str>) -> super::super::power_regs::NetInfo {
        super::super::power_regs::NetInfo {
            name: name.to_owned(),
            base: name.to_owned(),
            bit: None,
            driver: if pin.is_some() {
                Driver::Tie
            } else {
                Driver::None
            },
            clock: false,
            reads: Vec::new(),
            function: None,
            depth: 0,
            driver_pin: pin.map(str::to_owned),
        }
    }

    /// A net that the reference tool names differently takes the line of its driver pin, a net
    /// that neither name finds is named as missing, and a port no cell drives is not asked for.
    #[test]
    fn a_net_with_another_name_in_the_reference_tool_is_matched_by_its_driver_pin() {
        let regs = Registers {
            flops: Vec::new(),
            outs: Vec::new(),
            nets: vec![
                info("same", Some("u1/Y")),
                info("outputs_o[3]", Some("tie_3/HI")),
                info("lost", Some("u9/Y")),
                info("in", None),
            ],
            ports: Vec::new(),
            masters: Vec::new(),
            unconnected_outs: 0,
        };
        let mut sta = parse_acts(
            "ALL same inv u1/Y 1e7 0.5 propagated 0.1 0.2\n\
             ALL net70 conb u/tie_3/HI 7e6 0.25 input 0 0\n",
        )
        .unwrap();
        // The pin of the second line has an instance that the reader names `tie_3`: the names
        // differ, so the pin is not found and the net is missing.
        let m = match_drivers(&regs, &mut sta);
        assert_eq!(m.by_pin, 0);
        assert_eq!(m.missing, ["outputs_o[3]", "lost"]);
        let f = unmatched_failure("registers run", &m).unwrap();
        assert_eq!(
            f,
            "registers run: OpenSTA has no value for 2 nets that a cell drives, first: \
             outputs_o[3], lost"
        );
        let mut sta = parse_acts(
            "ALL same inv u1/Y 1e7 0.5 propagated 0.1 0.2\n\
             ALL net70 conb tie_3/HI 7e6 0.25 input 0 0\n",
        )
        .unwrap();
        let m = match_drivers(&regs, &mut sta);
        assert_eq!(m.by_pin, 1);
        assert_eq!(m.missing, ["lost"]);
        assert!((sta.drivers["outputs_o[3]"].0.0 - 0.007).abs() < 1e-12);
        assert_eq!(sta.slews["outputs_o[3]"], (0.0, 0.0));
        assert!(unmatched_failure("x", &DriverMatch::default()).is_none());
    }

    #[test]
    fn the_all_dump_names_the_driver_pin() {
        assert!(
            DUMP_ALL.contains("ref_name] [get_full_name $pin] [get_property $pin activity]"),
            "{DUMP_ALL}"
        );
    }
}
