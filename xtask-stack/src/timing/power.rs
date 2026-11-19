//! The power correlation (`bench timing-correlate --power`): the power of `sc` on the routed
//! reference run of `ibex.minimal` against `report_power` of `OpenSTA` on the same netlist and
//! constraints.
//!
//! `sc` runs `bench/flows/timing-correlate-extracted.toml`: it reads the netlist and the routed
//! DEF, stores its extracted networks (`route.extract`) and runs `power.report` with the
//! networks only (`timing.wire = none`), the input defaults of the power knobs, and the test
//! enable of the clock gates at the constant 0. `OpenSTA` reads the same netlist and
//! constraints with `set_power_activity -input` at the same defaults and `set_case_analysis 0`
//! on the same ports. It runs twice: with our SPEF (the networks `sc` timed: the power
//! analysis alone) and with the `OpenRCX` SPEF of the reference run (the extraction on top).
//! The groups are the five of `OpenSTA`: `Sequential`, `Combinational`, `Clock`, `Macro` and
//! `Pad`; the power of each is leakage, internal and switching.
//!
//! The limits (`[[power]]` of `bench/reference/timing.toml`) are on the relative difference
//! `(sc - OpenSTA) / OpenSTA` of each part of each group and of the total, `OpenSTA` with our
//! SPEF.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::correlate::{INPUT_ACTIVITY, INPUT_DUTY, Script, ToolOut, parse_tool, script};
use super::extracted::{DESIGN, LIMITS, TOP, setup};
use super::{Tools, run_tcl};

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

/// The limits of one design.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Limits {
    name: String,
    /// The input ports that take the constant 0 on both sides.
    zero_inputs: Vec<String>,
    /// The total power, at most.
    total_rel: f64,
    /// By the group key of [`GROUPS`].
    groups: BTreeMap<String, GroupLimits>,
}

#[derive(Debug, Deserialize)]
struct LimitsFile {
    #[serde(default)]
    power: Vec<Limits>,
}

/// The power of `sc` by group (`total` too): internal, switching, leakage and total in nW, in
/// the order of the rows of `OpenSTA`, from the metrics of the run.
fn ours(work: &Path) -> Result<BTreeMap<String, [f64; 4]>> {
    let rows = crate::place::ispd::metrics(&work.join("run"))?;
    let get = |name: &str| -> Result<f64> {
        rows.iter()
            .rev()
            .find(|r| r.0 == name)
            .map(|r| r.2)
            .with_context(|| format!("no metric {name} in the run"))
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

/// The failures of `diff` against `l`.
fn check(diff: &[(String, String, f64)], l: &Limits) -> Vec<String> {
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
                "{group} {part}: relative difference {v:+.4} is beyond {max}"
            ));
        }
    }
    bad
}

/// Runs the power correlation for the routed reference run.
///
/// # Errors
/// A tool that fails, a warning of `OpenSTA` other than the black boxes of the filler and tap
/// cells, or a difference beyond the limits.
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
    let (work, plain) = setup(t, names, "--power")?;
    let ours = ours(&work)?;
    let liberty = t.hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib");
    let netlist = plain.join("netlist.v");
    let sdc = plain.join("flow.sdc");
    let mut theirs: Vec<(&str, ToolOut)> = Vec::new();
    for (label, tag, spef) in [
        (
            "OpenSTA with our SPEF",
            "sta-power-ours",
            work.join("out/ours.spef"),
        ),
        (
            "OpenSTA with the OpenRCX SPEF",
            "sta-power-openrcx",
            plain.join("routed-openrcx.spef"),
        ),
    ] {
        let o = parse_tool(&run_tcl(
            &t.sta,
            &work,
            tag,
            &script(&Script {
                lefs: &[],
                liberty: &liberty,
                corners: Vec::new(),
                corner_dir: None,
                design: &netlist,
                top: TOP,
                sdc: &sdc,
                spef: Some(&spef),
                estimate: None,
                pin_caps: false,
                paths_json: None,
                power: true,
                zero_inputs: &l.zero_inputs,
            }),
        )?)?;
        // Warning 198 names the filler and tap cells that have no Liberty cell: `OpenSTA`
        // makes black boxes of them, and they have no power.
        let other: Vec<&str> = o
            .diagnostics
            .iter()
            .map(String::as_str)
            .filter(|d| !d.starts_with("Warning 198:"))
            .collect();
        if !other.is_empty() {
            bail!(
                "{label} printed {} warnings or errors:\n{}",
                other.len(),
                other
                    .iter()
                    .take(10)
                    .copied()
                    .collect::<Vec<_>>()
                    .join("\n")
            );
        }
        theirs.push((label, o));
    }
    println!(
        "  inputs: activity {INPUT_ACTIVITY} per cycle of the fastest clock, duty {INPUT_DUTY}, \
         constant 0 on {}",
        l.zero_inputs.join(", ")
    );
    for (label, o) in &theirs {
        print_table(label, &ours, o);
    }
    if !t.set.is_empty() {
        println!("  limits not checked: knobs set ({})", t.set.join(", "));
        return Ok(());
    }
    let diff = differences(&ours, &theirs[0].1)?;
    let bad = check(&diff, l);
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

    #[test]
    fn a_zero_row_agrees_only_with_a_zero_row() {
        assert_eq!(rel(0.0, 0.0), 0.0);
        assert!(rel(1.0, 0.0).is_infinite());
        assert!((rel(1.1, 1.0) - 0.1).abs() < 1e-12);
    }

    /// The difference is `(ours - theirs) / theirs` per part of each group and for the total,
    /// and the check takes the absolute value against the limit of that part.
    #[test]
    fn differences_are_checked_per_part_and_group() {
        let d = differences(&all(110.0), &tool(100.0)).unwrap();
        assert_eq!(d.len(), 16);
        assert!(d.iter().all(|(_, _, v)| (v - 0.1).abs() < 1e-12));
        let g = || GroupLimits {
            leakage_rel: 0.2,
            internal_rel: 0.2,
            switching_rel: 0.05,
        };
        let l = Limits {
            name: "x".to_owned(),
            zero_inputs: Vec::new(),
            total_rel: 0.2,
            groups: GROUPS.iter().map(|k| (k.0.to_owned(), g())).collect(),
        };
        let bad = check(&d, &l);
        assert_eq!(bad.len(), 5, "{bad:?}");
        assert!(bad[0].starts_with("clock_network switching: relative difference +0.1000"));
        // A negative difference counts by its size.
        let d = differences(&all(60.0), &tool(100.0)).unwrap();
        assert_eq!(check(&d, &l).len(), 16);
    }
}
