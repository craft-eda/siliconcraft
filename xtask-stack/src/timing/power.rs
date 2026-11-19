//! The power correlation (`bench timing-correlate --power`): the power of `sc` on the routed
//! reference run of `ibex.minimal` against `report_power` of `OpenSTA` on the same netlist and
//! constraints.
//!
//! `sc` runs `bench/flows/timing-correlate-extracted.toml` with two more steps written here. It
//! reads the netlist and the routed DEF, stores its extracted networks (`route.extract`,
//! `timing.wire = none`) and runs `power.report` three times, and `OpenSTA` reads the same
//! netlist and constraints with our SPEF and reports the same three runs:
//!
//! - **uniform** (gate): every net takes one density and one duty, with no propagation. `sc`
//!   takes the `uniform` argument of `power.report`, `OpenSTA` `set_power_activity -global`.
//!   This checks the power of the cells (library tables, slews, loads, conditions, groups)
//!   alone.
//! - **registers** (gate): the output of every flop takes one density and one duty, the inputs
//!   take the input defaults and the rest is propagated. `sc` gives the nets in `activity`,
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
//! (`set_case_analysis 0`), which `sc` reads as a constant; `OpenSTA` ignores the test pin in its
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
use super::power_regs::{Class, Cone, Flop, Registers, ours_rule, reference_rule};
use super::stats::quantile;
use super::{Tools, run_tcl};

/// The density of the fixed activities of the two gated runs, in toggles per ns, and their
/// duty.
const FIXED_DENSITY: f64 = 0.01;
const FIXED_DUTY: f64 = 0.5;

/// The `nets_out` file of the registers run, relative to the work folder.
const NETS_REGISTERS: &str = "out/nets_registers.tsv";

/// `OpenSTA` prints the activity of a pin as a density per second; ours is per ns.
const STA_DENSITY_TO_NS: f64 = 1e-9;

/// How far a register output may be from its own tool's rule, as a ratio.
const RULE_TOLERANCE: f64 = 0.05;

/// The groups: the key of the metrics of `sc` and of the limits, and the row `OpenSTA` prints,
/// in report order.
const GROUPS: [(&str, &str); 5] = [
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
}

#[derive(Debug, Deserialize)]
struct LimitsFile {
    #[serde(default)]
    power: Vec<Limits>,
}

/// The power of `sc` by group (`total` too): internal, switching, leakage and total in nW, in
/// the order of the rows of `OpenSTA`, from the `n`-th `power.report` of the run (0 is the
/// default run).
fn ours(work: &Path, n: usize) -> Result<BTreeMap<String, [f64; 4]>> {
    let rows = crate::place::ispd::metrics(&work.join("run"))?;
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
fn rel(ours: f64, theirs: f64) -> f64 {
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

/// The nets of a `nets_out` file of `sc`: activity and source by net name.
#[derive(Debug, Default)]
struct Nets {
    acts: BTreeMap<String, Act>,
    source: BTreeMap<String, String>,
}

/// Reads a `nets_out` file of `sc`.
fn read_nets(path: &Path) -> Result<Nets> {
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
#[derive(Debug, Default)]
struct StaActs {
    nets: BTreeMap<String, Act>,
    outputs: BTreeSet<String>,
    /// The `ALL` lines: the activity and the library cell of every driver, by net name.
    drivers: BTreeMap<String, (Act, String)>,
}

/// Reads the `ACT <net> <pin> <direction> <density> <duty> <origin>` lines and the
/// `ALL <net> <cell> <density> <duty> <origin>` lines of a run.
fn parse_acts(text: &str) -> Result<StaActs> {
    let mut out = StaActs::default();
    for l in text.lines() {
        let w: Vec<&str> = l.split_whitespace().collect();
        if let ["ALL", net, cell, d, p, ..] = w.as_slice() {
            let d: f64 = d.parse().with_context(|| format!("bad activity {l}"))?;
            let p: f64 = p.parse().with_context(|| format!("bad activity {l}"))?;
            out.drivers
                .insert(plain(net), ((d * STA_DENSITY_TO_NS, p), (*cell).to_owned()));
        }
        if let ["ACT", net, _pin, dir, d, p, ..] = w.as_slice() {
            let net = plain(net);
            let d: f64 = d.parse().with_context(|| format!("bad activity {l}"))?;
            let p: f64 = p.parse().with_context(|| format!("bad activity {l}"))?;
            if *dir == "output" {
                out.outputs.insert(net.clone());
            }
            out.nets.insert(net, (d * STA_DENSITY_TO_NS, p));
        }
    }
    Ok(out)
}

/// The Tcl that dumps the activity of every pin of every flop (`ACT` lines).
const DUMP_ACTS: &str = "foreach inst [all_registers -edge_triggered -cells] {\n  \
    foreach pin [get_pins -of_objects $inst] {\n    \
    if {[catch {set dir [get_property $pin direction]}]} { continue }\n    \
    if {$dir ne \"input\" && $dir ne \"output\"} { continue }\n    \
    set net [get_nets -quiet -of_objects $pin]\n    \
    if {$net eq \"\"} { continue }\n    \
    puts \"ACT [get_full_name $net] [get_full_name $pin] $dir [get_property $pin activity]\"\n  }\n}\n";

/// The Tcl that dumps the activity of every output pin on a net (`ALL` lines).
const DUMP_ALL: &str = "foreach inst [get_cells *] {\n  \
    foreach pin [get_pins -of_objects $inst] {\n    \
    catch {\n      \
    if {[get_property $pin direction] eq \"output\"} {\n        \
    set net [get_nets -quiet -of_objects $pin]\n        \
    if {$net ne \"\"} {\n          \
    puts \"ALL [get_full_name $net] [get_property $inst ref_name] [get_property $pin activity]\"\n        }\n      }\n    }\n  }\n}\n";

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

/// The Tcl of the registers run: the output pins of the flops on a net.
fn registers_tcl() -> String {
    format!(
        "set sc_regs {{}}\n\
         foreach pin [all_registers -edge_triggered -output_pins] {{\n  \
         if {{[get_nets -quiet -of_objects $pin] ne \"\"}} {{ lappend sc_regs $pin }}\n}}\n\
         set_power_activity -pins $sc_regs -density {FIXED_DENSITY} -duty {FIXED_DUTY}\n"
    )
}

/// The two steps appended to the flow: the uniform run and the registers run.
fn extra_steps(outs: &[String]) -> Result<String> {
    let knobs = |t: &mut toml::Table| {
        let mut k = toml::Table::new();
        k.insert("timing.delay_calc".into(), "correlate".into());
        k.insert("timing.wire".into(), "none".into());
        t.insert("knobs".into(), toml::Value::Table(k));
    };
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

    let mut doc = toml::Table::new();
    doc.insert(
        "step".into(),
        toml::Value::Array(vec![toml::Value::Table(uniform), toml::Value::Table(regs)]),
    );
    toml::to_string(&doc).context("cannot write the steps of the flow")
}

/// Writes the flow of the run: the flow of the default run and the two steps after it.
fn write_flow(t: &Tools, work: &Path, outs: &[String]) -> Result<PathBuf> {
    let base = std::fs::read_to_string(t.root.join(FLOW))
        .with_context(|| format!("cannot read {FLOW}"))?;
    let path = work.join("flow.toml");
    std::fs::write(&path, format!("{base}\n{}", extra_steps(outs)?))?;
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
    // Warning 198 names the filler and tap cells that have no Liberty cell: `OpenSTA` makes
    // black boxes of them, and they have no power.
    let other: Vec<&str> = o
        .diagnostics
        .iter()
        .map(String::as_str)
        .filter(|d| !d.starts_with("Warning 198:"))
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
         2ab/(a+b) x clock/2 = {:.6}, bound = {:.6}; rule = {:.6}; reported {reported:.6}; \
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
        r.bound,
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
        if dd > dc / 2.0 {
            "data faster than half the clock, so 2 p (1 - p) x clock density:"
        } else {
            "data density passed through:"
        },
    );
    Ok((ratio_o, ratio_s))
}

/// A flop of `class` that the rule check can use: its cone, nets and activities in both tools
/// are there and not zero (the first such flop, in instance order).
fn usable(f: &Flop, class: Class, ours: &BTreeMap<String, Act>, sta: &StaActs) -> bool {
    let (Some(q), Some(data)) = (f.q.as_deref(), f.data.as_deref()) else {
        return false;
    };
    f.class == class
        && f.cone.is_some()
        && f.clock.is_some()
        && ours.get(q).is_some_and(|a| a.0 > 0.0)
        && sta.nets.get(q).is_some_and(|a| a.0 > 0.0)
        && sta.nets.get(data).is_some_and(|a| a.0 > 0.0)
}

/// How the densities of the nets that `sc` propagated differ from the reference tool's, in the
/// registers run (the registers are fixed, so the difference comes from the propagation
/// through the cells).
fn print_propagation(ours: &Nets, sta: &StaActs) {
    let mut n = 0_u64;
    let mut differ: Vec<(&str, f64, f64, &str)> = Vec::new();
    let (mut sum_o, mut sum_s) = (0.0, 0.0);
    for (net, a) in &ours.acts {
        if ours.source.get(net).map(String::as_str) != Some("propagated") {
            continue;
        }
        let Some((s, cell)) = sta.drivers.get(net) else {
            continue;
        };
        n += 1;
        sum_o += a.0;
        sum_s += s.0;
        if (a.0 - s.0).abs() > 1e-3 * a.0.max(s.0).max(1e-9) {
            differ.push((net, a.0, s.0, cell));
        }
    }
    let higher = differ.iter().filter(|d| d.1 > d.2).count();
    let (do_, ds): (f64, f64) = differ
        .iter()
        .fold((0.0, 0.0), |a, d| (a.0 + d.1, a.1 + d.2));
    println!(
        "    propagated nets: {n}; density sum sc {sum_o:.3}, OpenSTA {sum_s:.3} toggles per ns; \
         {} nets differ by more than 0.1 % ({higher} of them higher in sc; their sum sc \
         {do_:.3}, OpenSTA {ds:.3})",
        differ.len()
    );
    differ.sort_by(|a, b| (b.1 - b.2).total_cmp(&(a.1 - a.2)).then(a.0.cmp(b.0)));
    for (net, o, s, cell) in differ.iter().take(3) {
        println!(
            "      largest: {} ({cell}) sc {o:.4}, OpenSTA {s:.4}",
            short(net)
        );
    }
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

/// Runs the power correlation for the routed reference run.
///
/// # Errors
/// A tool that fails, a warning of `OpenSTA` other than the black boxes of the filler and tap
/// cells, a rule that a tool does not follow, or a difference beyond the limits.
#[allow(
    clippy::too_many_lines,
    reason = "one report: the runs, then the tables, then the checks"
)]
pub(super) fn run(t: &Tools, names: &[String]) -> Result<()> {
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
    let (work, plain_dir) = setup_with(t, names, "--power", |work, plain_dir| {
        let libs = super::design::sky130()?;
        let regs = Registers::load(&plain_dir.join("netlist.v"), TOP, &libs)?;
        let outs: Vec<String> = regs.outs.iter().map(|o| o.net.clone()).collect();
        let flow = write_flow(t, work, &outs)?;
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
    let fixed_acts = parse_acts(&fixed_text)?;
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
    println!(
        "    tie cells (conb): {} instances, switching {tie_switching:.1} nW in OpenSTA and 0 in sc \
         (a constant does not toggle); the combinational switching of sc minus OpenSTA is \
         {gap:.1} nW",
        ties.len()
    );
    println!("  --- registers run: every register output {FIXED_DENSITY} toggles per ns (gate)");
    print_table("OpenSTA with our SPEF", &ours_regs, &fixed);
    print_propagation(&nets_regs, &fixed_acts);
    if !t.set.is_empty() {
        println!("  limits not checked: knobs set ({})", t.set.join(", "));
        return Ok(());
    }
    let mut bad: Vec<String> = Vec::new();
    for (what, o, s, lim) in [
        ("uniform", &ours_uniform, &uniform, &l.uniform),
        ("registers", &ours_regs, &fixed, &l.registers),
    ] {
        for b in check(&differences(o, s)?, lim) {
            bad.push(format!("{what} run: {b}"));
        }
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
            groups: GROUPS.iter().map(|k| (k.0.to_owned(), g())).collect(),
        }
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
        let s = extra_steps(&["a\"b".to_owned(), "c".to_owned()]).unwrap();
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
}
