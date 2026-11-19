//! The per-term comparison of `bench timing-correlate --parasitics extracted`.
//!
//! `OpenRCX` sums the capacitance of a net from table groups (see `sc_extract::Terms`). A per-net
//! total hides terms that are too high against terms that are too low, so the correlation
//! compares each term. Our terms come from `route.extract` (parameter `terms`). The terms of
//! `OpenRCX` come from runs with a changed rules file: the capacitance of a lookup is linear in
//! the columns of the table it picks, and each lookup picks one table, so a run where only one
//! column of one table group is not zero gives that term of every net. The runs add up to the
//! run of the unchanged file; the sum is printed and checked against [`SUM_TOLERANCE`], and the run
//! fails beyond it. A `Metal` header the classifier does not know is an error, so a rules file of
//! another shape cannot be counted in all nine runs.
//!
//! The error of a term of a net is its difference in fF as a share of the net's total
//! capacitance in the `OpenRCX` SPEF, so the errors of the terms add up to the error of the net
//! and a small term of a small net cannot dominate.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use super::extracted::{Tot, Wire, totals};
use super::stats::{median, quantile};
use super::{Tools, run_tcl};

/// The largest relative difference between the sum of the nine runs and the run of the unchanged
/// rules (0.01 %): the runs add up exactly, up to the digits of the SPEF.
pub(super) const SUM_TOLERANCE: f64 = 1e-4;

/// The terms in the order of the columns of the `terms` file of `route.extract`.
pub(super) const TERMS: [&str; 9] = [
    "over0_fr", "over0_cc", "overn_fr", "overn_cc", "under_fr", "under_cc", "ou_fr", "ou_cc",
    "diag_fr",
];

/// The limits of one term over all nets: median and 99th percentile of the absolute error as a
/// fraction of the capacitance of the net.
#[derive(Debug, Deserialize)]
pub(super) struct TermLimit {
    median_abs: f64,
    p99_abs: f64,
}

/// The limits of one class of nets: relative error of the net capacitance and resistance.
#[derive(Debug, Deserialize)]
pub(super) struct ClassLimit {
    c_median: f64,
    c_p99: f64,
    r_median: f64,
}

/// The column of a table group that a run keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Col {
    Coupling,
    Fringe,
}

/// What a line of a rules file is, for the changed rules files.
#[derive(Debug, PartialEq, Eq)]
enum Header {
    /// A table of a capacitance group.
    Group(&'static str),
    /// A header of another kind: the resistance tables and the summary headers.
    Other,
    /// A `Metal` header of a shape the classifier does not know.
    Unknown,
    /// No header.
    No,
}

fn header_group(line: &str) -> Header {
    let w: Vec<&str> = line.split_whitespace().collect();
    if w.first() != Some(&"Metal") {
        return Header::No;
    }
    match (w.get(2).copied(), w.len()) {
        (Some("OVER"), 6) if w[4] == "UNDER" => Header::Group("ou"),
        (Some("OVER"), 4) if w[3] == "0" => Header::Group("over0"),
        (Some("OVER"), 4) => Header::Group("overn"),
        (Some("UNDER"), 4) => Header::Group("under"),
        (Some("DIAGUNDER"), 4) => Header::Group("diag"),
        // The summary headers of a metal and the resistance tables (`Metal m RESOVER k`).
        (Some("OVER" | "UNDER" | "DIAGUNDER" | "OVERUNDER" | "RESOVER"), 3)
        | (Some("RESOVER"), 4) => Header::Other,
        _ => Header::Unknown,
    }
}

/// The rules text with the coupling and fringe columns of every table zeroed except the column
/// `col` of the tables of `group`. The distance and the resistance stay.
///
/// # Errors
/// A `Metal` header of a shape that is not known: its rows would stay in every run.
fn rules_variant(text: &str, group: &str, col: Col) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut current: Option<&'static str> = None;
    for (n, line) in text.lines().enumerate() {
        let header = header_group(line);
        if header == Header::Unknown {
            bail!(
                "the rules file has a header the term runs do not know (line {}): `{line}`",
                n + 1
            );
        }
        if header != Header::No {
            current = match header {
                Header::Group(g) => Some(g),
                _ => None,
            };
        } else if let Some(g) = current {
            let w: Vec<&str> = line.split_whitespace().collect();
            if w.len() == 4 && w.iter().all(|x| x.parse::<f64>().is_ok()) {
                let keep = |c: Col| g == group && col == c;
                let cc = if keep(Col::Coupling) { w[1] } else { "0" };
                let fr = if keep(Col::Fringe) { w[2] } else { "0" };
                let _ = writeln!(out, "{} {cc} {fr} {}", w[0], w[3]);
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

/// The total capacitance of each net of one `OpenRCX` run: the DEF with the rules file `rules`.
fn openrcx_nets(
    t: &Tools,
    dir: &Path,
    tag: &str,
    def: &Path,
    rules: &Path,
) -> Result<BTreeMap<String, Tot>> {
    let orfs = std::env::var_os("SC_ORFS").context("SC_ORFS is not set (nix develop .#ref)")?;
    let platform = Path::new(&orfs).join("flow/platforms/sky130hd");
    let spef = dir.join(format!("{tag}.spef"));
    let mut tcl = String::new();
    for lef in ["lef/sky130_fd_sc_hd.tlef", "lef/sky130_fd_sc_hd_merged.lef"] {
        let _ = writeln!(tcl, "read_lef {}", platform.join(lef).display());
    }
    let _ = writeln!(tcl, "read_def {}", def.display());
    let _ = writeln!(tcl, "source {}", platform.join("setRC.tcl").display());
    let _ = writeln!(
        tcl,
        "extract_parasitics -ext_model_file {}",
        rules.display()
    );
    let _ = writeln!(tcl, "write_spef {}", spef.display());
    run_tcl(&t.openroad, dir, tag, &tcl)?;
    let nets = totals(&spef)?;
    std::fs::remove_file(&spef).ok();
    Ok(nets)
}

/// The terms of `OpenRCX` per net (fF, in the order of [`TERMS`] from nine
/// runs, and the total capacitance of the run with the unchanged rules.
fn openrcx_terms(
    t: &Tools,
    work: &Path,
    def: &Path,
    rules: &Path,
) -> Result<(BTreeMap<String, [f64; 9]>, f64)> {
    let dir = work.join("terms-openrcx");
    std::fs::create_dir_all(&dir)?;
    let text = std::fs::read_to_string(rules)
        .with_context(|| format!("cannot read {}", rules.display()))?;
    let base = dir.join("base.rules");
    std::fs::write(&base, &text)?;
    let all: f64 = openrcx_nets(t, &dir, "base", def, &base)?
        .values()
        .map(|n| n.c)
        .sum();
    let mut out: BTreeMap<String, [f64; 9]> = BTreeMap::new();
    for (k, term) in TERMS.iter().enumerate() {
        let (group, col) = term.split_once('_').context("a term name")?;
        let col = if col == "cc" {
            Col::Coupling
        } else {
            Col::Fringe
        };
        let file = dir.join(format!("{term}.rules"));
        std::fs::write(&file, rules_variant(&text, group, col)?)?;
        for (name, n) in openrcx_nets(t, &dir, term, def, &file)? {
            out.entry(name).or_insert([0.0; 9])[k] = n.c;
        }
    }
    Ok((out, all))
}

/// The terms of ours from the file `route.extract` wrote, by net name.
fn ours_terms(file: &Path) -> Result<BTreeMap<String, [f64; 9]>> {
    let text =
        std::fs::read_to_string(file).with_context(|| format!("cannot read {}", file.display()))?;
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().unwrap_or_default().split('\t').collect();
    if head.len() != 10 || head[1..] != TERMS {
        bail!(
            "{}: the header is not `net` and the terms {TERMS:?}",
            file.display()
        );
    }
    let mut out = BTreeMap::new();
    for (i, line) in lines.enumerate() {
        let cols: Vec<&str> = line.split('\t').collect();
        if cols.len() != 10 {
            bail!(
                "{} line {}: {} columns, not 10",
                file.display(),
                i + 2,
                cols.len()
            );
        }
        let mut v = [0.0; 9];
        for (slot, c) in v.iter_mut().zip(&cols[1..]) {
            *slot = c
                .parse()
                .with_context(|| format!("{} line {}: `{c}`", file.display(), i + 2))?;
        }
        if out.insert(cols[0].to_owned(), v).is_some() {
            bail!(
                "{} line {}: the net `{}` is listed twice",
                file.display(),
                i + 2,
                cols[0]
            );
        }
    }
    Ok(out)
}

/// The nets of the SPEF of ours that have capacitance and no row in the terms file: a terms file
/// that drops nets would otherwise pass with every listed net matched.
fn without_a_row<'a>(
    ours: &'a BTreeMap<String, super::extracted::Tot>,
    terms: &BTreeMap<String, [f64; 9]>,
) -> Vec<&'a str> {
    ours.iter()
        .filter(|(name, t)| t.c > 0.0 && !terms.contains_key(*name))
        .map(|(name, _)| name.as_str())
        .collect()
}

/// The summary of a list of errors.
struct Stat {
    med: f64,
    p10: f64,
    p90: f64,
    med_abs: f64,
    p99_abs: f64,
}

fn stat(v: &[f64]) -> Stat {
    let abs: Vec<f64> = v.iter().map(|x| x.abs()).collect();
    let q = |x: &[f64], p: f64| quantile(x, p).unwrap_or(f64::NAN);
    Stat {
        med: median(v).unwrap_or(f64::NAN),
        p10: q(v, 0.1),
        p90: q(v, 0.9),
        med_abs: median(&abs).unwrap_or(f64::NAN),
        p99_abs: q(&abs, 0.99),
    }
}

/// The classes of a net: by wire length, by the layer with most wire and by number of vias.
fn classes(w: &Wire) -> Vec<String> {
    let l = w.length();
    let len = match l {
        l if l < 10.0 => "len < 10 um",
        l if l < 50.0 => "len 10-50 um",
        l if l < 200.0 => "len 50-200 um",
        _ => "len >= 200 um",
    };
    let layer = match w.main_layer().as_str() {
        l @ ("li1" | "met1" | "met2" | "met3") => format!("main {l}"),
        _ => "main met4/5".to_owned(),
    };
    let vias = match w.vias {
        0..=2 => "vias <= 2",
        3..=6 => "vias 3-6",
        _ => "vias > 6",
    };
    let mut out = vec![len.to_owned(), layer, vias.to_owned()];
    if w.ndr {
        // Wires that may be wider than the default width: OpenRCX has no width term for them.
        out.push("non-default rule".to_owned());
    }
    out
}

/// What the report needs of the correlation run.
pub(super) struct Inputs<'a> {
    pub t: &'a Tools,
    pub work: &'a Path,
    pub def: &'a Path,
    pub rules: &'a Path,
    pub terms_file: &'a Path,
    pub ours: &'a BTreeMap<String, Tot>,
    pub theirs: &'a BTreeMap<String, Tot>,
    pub wire: &'a BTreeMap<String, Wire>,
    pub term_limits: &'a BTreeMap<String, TermLimit>,
    pub class_limits: &'a BTreeMap<String, ClassLimit>,
    /// The port aliases of the DEF: a net that the design names by its port and the reference
    /// by its net name (see `extracted::port_aliases`).
    pub aliases: &'a BTreeMap<String, String>,
    /// The nets of ours without a match in the comparison, at most.
    pub unmatched_max: u64,
    /// False when knobs are set: nothing is checked.
    pub check: bool,
}

/// One net with all it has: terms of ours and of `OpenRCX`, totals, class.
struct NetRow {
    ours: [f64; 9],
    theirs: [f64; 9],
    ours_c: f64,
    theirs_c: f64,
    ours_r: f64,
    theirs_r: f64,
    classes: Option<Vec<String>>,
}

/// Prints the per-term and per-class tables and returns the limits that are not met.
#[allow(clippy::too_many_lines, reason = "one report")]
pub(super) fn report(i: &Inputs<'_>) -> Result<Vec<String>> {
    let ours_terms = ours_terms(i.terms_file)?;
    let (theirs_terms, base_sum) = openrcx_terms(i.t, i.work, i.def, i.rules)?;
    let theirs_terms = super::extracted::match_port_names(&ours_terms, theirs_terms, i.aliases);
    let mut rows: BTreeMap<&str, NetRow> = BTreeMap::new();
    let mut unmatched: Vec<&str> = Vec::new();
    for (name, o) in &ours_terms {
        let (Some(th), Some(tc), Some(oc)) =
            (theirs_terms.get(name), i.theirs.get(name), i.ours.get(name))
        else {
            unmatched.push(name);
            continue;
        };
        if tc.c <= 0.0 {
            continue;
        }
        let theirs = *th;
        rows.insert(
            name,
            NetRow {
                ours: *o,
                theirs,
                ours_c: oc.c,
                theirs_c: tc.c,
                ours_r: oc.r,
                theirs_r: tc.r,
                classes: i.wire.get(name).map(classes),
            },
        );
    }
    let sum_terms: f64 = theirs_terms.values().flatten().sum();
    let no_row = without_a_row(i.ours, &ours_terms);
    println!(
        "  terms: {} nets compared ({} of ours without a match, {} of the SPEF of ours without a row); OpenRCX terms add up to {sum_terms:.1} fF \
         against {base_sum:.1} fF of the run with the unchanged rules ({:+.3} %)",
        rows.len(),
        unmatched.len(),
        no_row.len(),
        100.0 * (sum_terms - base_sum) / base_sum
    );
    if !no_row.is_empty() {
        println!(
            "  without a row: {}",
            no_row
                .iter()
                .take(5)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    if !unmatched.is_empty() {
        println!(
            "  without a match: {}",
            unmatched
                .iter()
                .take(5)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let sums = |f: &dyn Fn(&NetRow) -> [f64; 9]| -> [f64; 9] {
        let mut s = [0.0; 9];
        for r in rows.values() {
            for (a, b) in s.iter_mut().zip(f(r)) {
                *a += b;
            }
        }
        s
    };
    let (so, st) = (sums(&|r| r.ours), sums(&|r| r.theirs));
    println!("  term sums over the nets (fF): ours / OpenRCX / difference");
    for (k, name) in TERMS.iter().enumerate() {
        println!(
            "    {name:<9} {:10.1} / {:10.1} / {:+10.1} ({:+.1} %)",
            so[k],
            st[k],
            so[k] - st[k],
            if st[k] > 0.0 {
                100.0 * (so[k] - st[k]) / st[k]
            } else {
                f64::NAN
            }
        );
    }
    let table = |label: &str, nets: &[&NetRow]| {
        println!(
            "  -- {label} ({} nets): error of each term as % of the net's OpenRCX C; median signed, p10, p90, p99 abs, median abs, sum diff fF",
            nets.len()
        );
        for (k, name) in TERMS.iter().enumerate() {
            let e: Vec<f64> = nets
                .iter()
                .map(|r| 100.0 * (r.ours[k] - r.theirs[k]) / r.theirs_c)
                .collect();
            let d: f64 = nets.iter().map(|r| r.ours[k] - r.theirs[k]).sum();
            let s = stat(&e);
            println!(
                "     {name:<9} med {:+7.2}  p10 {:+7.2}  p90 {:+7.2}  p99abs {:9.5}  medabs {:9.5}  sum {d:+9.1}",
                s.med, s.p10, s.p90, s.p99_abs, s.med_abs
            );
        }
        let e: Vec<f64> = nets
            .iter()
            .map(|r| 100.0 * (r.ours_c - r.theirs_c) / r.theirs_c)
            .collect();
        let s = stat(&e);
        println!(
            "     {:<9} med {:+7.2}  p10 {:+7.2}  p90 {:+7.2}  p99abs {:9.5}  medabs {:9.5}",
            "NET C", s.med, s.p10, s.p90, s.p99_abs, s.med_abs
        );
        let e: Vec<f64> = nets
            .iter()
            .map(|r| 100.0 * (r.ours_r - r.theirs_r) / r.theirs_r)
            .collect();
        let s = stat(&e);
        println!(
            "     {:<9} med {:+7.2}  p10 {:+7.2}  p90 {:+7.2}  p99abs {:9.5}  medabs {:9.5}",
            "NET R", s.med, s.p10, s.p90, s.p99_abs, s.med_abs
        );
    };
    let all: Vec<&NetRow> = rows.values().collect();
    table("all nets", &all);
    let mut by_class: BTreeMap<String, Vec<&NetRow>> = BTreeMap::new();
    for r in rows.values() {
        for c in r.classes.iter().flatten() {
            by_class.entry(c.clone()).or_default().push(r);
        }
    }
    for (c, nets) in &by_class {
        table(c, nets);
    }

    let mut bad = Vec::new();
    if !i.check {
        return Ok(bad);
    }
    let sum_diff = ((sum_terms - base_sum) / base_sum).abs();
    if sum_diff.is_nan() || sum_diff > SUM_TOLERANCE {
        bad.push(format!(
            "the nine runs of OpenRCX add up to {sum_terms:.1} fF against {base_sum:.1} fF of the unchanged rules: {:.4} %, above {} %",
            100.0 * sum_diff,
            100.0 * SUM_TOLERANCE
        ));
    }
    if (unmatched.len() + no_row.len()) as u64 > i.unmatched_max {
        bad.push(format!(
            "{} nets of ours without a match in the comparison of the terms and {} nets of the SPEF of ours without a row in the terms file, above {} together",
            unmatched.len(),
            no_row.len(),
            i.unmatched_max
        ));
    }
    for name in i.term_limits.keys() {
        if !TERMS.contains(&name.as_str()) {
            bad.push(format!("a limit for the unknown term `{name}`"));
        }
    }
    for (k, name) in TERMS.iter().enumerate() {
        let Some(l) = i.term_limits.get(*name) else {
            bad.push(format!("no term limit for {name}"));
            continue;
        };
        let e: Vec<f64> = all
            .iter()
            .map(|r| ((r.ours[k] - r.theirs[k]) / r.theirs_c).abs())
            .collect();
        let s = stat(&e);
        for (what, v, max) in [
            ("median", s.med_abs, l.median_abs),
            ("p99", s.p99_abs, l.p99_abs),
        ] {
            if v.is_nan() || v > max {
                bad.push(format!(
                    "term {name} {what} absolute error {v:.4} is above {max}"
                ));
            }
        }
    }
    for c in i.class_limits.keys() {
        if !by_class.contains_key(c) {
            bad.push(format!("a limit for the class `{c}`, which no net is in"));
        }
    }
    for (c, nets) in &by_class {
        let Some(l) = i.class_limits.get(c) else {
            bad.push(format!("no class limit for `{c}`"));
            continue;
        };
        let ce: Vec<f64> = nets
            .iter()
            .map(|r| ((r.ours_c - r.theirs_c) / r.theirs_c).abs())
            .collect();
        let re: Vec<f64> = nets
            .iter()
            .filter(|r| r.theirs_r > 0.0)
            .map(|r| ((r.ours_r - r.theirs_r) / r.theirs_r).abs())
            .collect();
        let (cs, rs) = (stat(&ce), stat(&re));
        for (what, v, max) in [
            ("net C median", cs.med_abs, l.c_median),
            ("net C p99", cs.p99_abs, l.c_p99),
            ("net R median", rs.med_abs, l.r_median),
        ] {
            if v.is_nan() || v > max {
                bad.push(format!(
                    "class `{c}` {what} relative error {v:.4} is above {max}"
                ));
            }
        }
    }
    Ok(bad)
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULES: &str = "Extraction Rules for OpenRCX\n\
        Metal 1 OVER\nWIDTH Table 1 entries:  0.17\n\n\
        Metal 1 OVER 0\nDIST count 2 width 0.17\n0.1 0.5 0.7 0.9\n0.2 0.6 0.8 1.1\n\
        Metal 1 UNDER 2\nDIST count 1 width 0.17\n0.1 0.3 0.4 0.5\n\
        Metal 1 OVER 1 UNDER 2\nDIST count 1 width 0.17\n0.1 1 2 3\n\
        Metal 1 RESOVER 0\nDIST count 1 width 0.17\n0 0.31 0 0.0681705\n";

    #[test]
    fn the_headers_name_their_group() {
        assert_eq!(header_group("Metal 1 OVER 0"), Header::Group("over0"));
        assert_eq!(header_group("Metal 3 OVER 2"), Header::Group("overn"));
        assert_eq!(header_group("Metal 3 UNDER 5"), Header::Group("under"));
        assert_eq!(header_group("Metal 3 OVER 1 UNDER 5"), Header::Group("ou"));
        assert_eq!(header_group("Metal 3 DIAGUNDER 5"), Header::Group("diag"));
        for other in [
            "Metal 1 OVER",
            "Metal 1 UNDER",
            "Metal 1 DIAGUNDER",
            "Metal 1 RESOVER 0",
            "Metal 2 OVERUNDER",
        ] {
            assert_eq!(header_group(other), Header::Other, "{other}");
        }
        // A shape of another rules file (a version 2 header, a longer context) is not guessed.
        for unknown in [
            "Metal 3 OVER 1 UNDER 5 EXTRA",
            "Metal 3 OVER 1 OVER 5",
            "Metal 3 DIAGOVER 5",
            "Metal 3 UNDER 2 3",
        ] {
            assert_eq!(header_group(unknown), Header::Unknown, "{unknown}");
        }
        assert_eq!(header_group("0.1 0.5 0.7 0.9"), Header::No);
    }

    #[test]
    fn a_header_the_classifier_does_not_know_is_an_error_naming_its_line() {
        let text =
            format!("{RULES}Metal 2 OVER 1 UNDER 3 EXTRA\nDIST count 1 width 0.17\n0.1 1 2 3\n");
        let e = rules_variant(&text, "over0", Col::Coupling)
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("line 18") && e.contains("OVER 1 UNDER 3 EXTRA"),
            "{e}"
        );
    }

    #[test]
    fn a_variant_keeps_one_column_of_one_group_and_the_distance_and_resistance() {
        let v = rules_variant(RULES, "over0", Col::Coupling).unwrap();
        assert!(v.contains("\n0.1 0.5 0 0.9\n0.2 0.6 0 1.1\n"), "{v}");
        // The other groups lose both columns, the resistance tables are not touched.
        assert!(v.contains("\n0.1 0 0 0.5\n"), "{v}");
        assert!(v.contains("\n0.1 0 0 3\n"), "{v}");
        assert!(v.contains("\n0 0.31 0 0.0681705\n"), "{v}");
        let v = rules_variant(RULES, "ou", Col::Fringe).unwrap();
        assert!(v.contains("\n0.1 0 2 3\n"), "{v}");
        assert!(v.contains("\n0.1 0 0 0.9\n"), "{v}");
    }

    #[test]
    fn the_terms_of_a_net_on_a_port_are_matched_under_the_port_name() {
        let ours = BTreeMap::from([("outputs_o[0]".to_owned(), [1.0; 9])]);
        let theirs = BTreeMap::from([("net7".to_owned(), [2.0; 9])]);
        let aliases = BTreeMap::from([("net7".to_owned(), "outputs_o[0]".to_owned())]);
        let m = crate::timing::extracted::match_port_names(&ours, theirs, &aliases);
        assert_eq!(m["outputs_o[0]"], [2.0; 9]);
        assert!(!m.contains_key("net7"));
    }

    #[test]
    fn a_net_listed_twice_in_the_terms_file_is_an_error_naming_it() {
        let dir = std::env::temp_dir().join(format!("terms-twice-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("twice.tsv");
        let row = "1\t2\t3\t4\t5\t6\t7\t8\t9";
        std::fs::write(
            &f,
            format!(
                "net\t{}\nn1\t{row}\nn2\t{row}\nn1\t{row}\n",
                TERMS.join("\t")
            ),
        )
        .unwrap();
        let e = ours_terms(&f).unwrap_err().to_string();
        assert!(
            e.contains("line 4") && e.contains("`n1`") && e.contains("twice"),
            "{e}"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn the_nets_of_the_spef_without_a_row_are_found() {
        let tot = |c: f64| {
            let mut t = crate::timing::extracted::Tot::default();
            t.c = c;
            t
        };
        let ours = BTreeMap::from([
            ("a".to_owned(), tot(1.0)),
            ("b".to_owned(), tot(2.0)),
            ("empty".to_owned(), tot(0.0)),
        ]);
        let terms = BTreeMap::from([("a".to_owned(), [0.0; 9]), ("extra".to_owned(), [0.0; 9])]);
        assert_eq!(without_a_row(&ours, &terms), ["b"]);
    }

    #[test]
    fn the_terms_file_is_read_by_name_and_a_wrong_header_is_refused() {
        let dir = std::env::temp_dir().join(format!("terms-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.tsv");
        std::fs::write(
            &good,
            format!("net\t{}\nn1\t1\t2\t3\t4\t5\t6\t7\t8\t9\n", TERMS.join("\t")),
        )
        .unwrap();
        let t = ours_terms(&good).unwrap();
        assert_eq!(t["n1"], [1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
        let bad = dir.join("bad.tsv");
        std::fs::write(&bad, "net\tover0_fr\nn1\t1\n").unwrap();
        let e = ours_terms(&bad).unwrap_err().to_string();
        assert!(e.contains("header"), "{e}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
