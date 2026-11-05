//! The per-endpoint slack comparison of our timer and `OpenSTA` at the period of the variant.
//!
//! Our side is `endpoint_slacks.tsv` of `timing.report` (`endpoint_slacks = "setup"`: the worst setup
//! slack of every timed endpoint); `OpenSTA`'s side is the table of
//! `report_checks -path_delay max -group_path_count N -unique_paths_to_endpoint -format end`
//! (published commands of `OpenSTA`, one row per endpoint and path group). The endpoints are
//! matched by name. The check of an `OpenSTA` row is taken from its path group: the group
//! `asynchronous` holds the recovery checks, every other group (a clock, `**default**`, ...)
//! setup and output checks. This is the rule of the design period columns (`table_slacks`), so
//! the TNS here equals theirs. Our timer times setup checks only, so only the `setup` rows are
//! compared; the others are counted.
//!
//! The comparison is exact up to [`TOLERANCE_NS`]. The result is bounded: counts, the sums that
//! split the TNS difference by cause, and the worst [`LISTED`] endpoints. The full table goes to
//! a file in the log folder of the row.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// The absolute slack difference (ns) above which a matched endpoint differs (a proposal of
/// ours, not a published figure): 1 ps, above the rounding of the report and the single
/// precision of `OpenSTA` at the periods of the corpus.
pub(crate) const TOLERANCE_NS: f64 = 1e-3;

/// The number of endpoints listed in the row.
pub(crate) const LISTED: usize = 10;

/// The file in the log folder with every endpoint.
pub(crate) const FILE: &str = "endpoint-slacks.tsv";

/// The kind of check of an `OpenSTA` row, from its path group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Check {
    Setup,
    Recovery,
}

impl Check {
    fn of_group(group: &str) -> Self {
        if group == "asynchronous" {
            Self::Recovery
        } else {
            Self::Setup
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Setup => "setup",
            Self::Recovery => "recovery",
        }
    }
}

/// How an endpoint compares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Class {
    Match,
    Differs,
    OnlyOurs,
    OnlyOpensta,
}

impl Class {
    fn name(self) -> &'static str {
        match self {
            Self::Match => "match",
            Self::Differs => "differs",
            Self::OnlyOurs => "only_ours",
            Self::OnlyOpensta => "only_opensta",
        }
    }
}

/// One listed endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EndpointDiff {
    pub endpoint: String,
    pub class: Class,
    /// The check of the `OpenSTA` row; `setup` for an endpoint only we time.
    pub check: Check,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ours_ns: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opensta_ns: Option<f64>,
    /// Ours minus `OpenSTA`'s; absent when one side has no slack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delta_ns: Option<f64>,
}

/// The comparison of the setup slacks of the two timers, endpoint by endpoint.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EndpointCompare {
    /// The slack difference above which a matched endpoint differs.
    pub tolerance_ns: f64,
    /// The endpoints with a setup slack in our timer.
    pub ours_endpoints: u64,
    /// The endpoints with a setup row in `OpenSTA`.
    pub opensta_endpoints: u64,
    pub matched: u64,
    pub only_ours: u64,
    pub only_opensta: u64,
    /// Matched endpoints whose slacks differ by more than the tolerance.
    pub differing: u64,
    /// `OpenSTA` rows of another check than setup (our timer has none), by check.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub opensta_other_checks: BTreeMap<String, u64>,
    /// The sum (ns) of the negative setup slacks of our timer over its endpoints.
    pub tns_ours_ns: f64,
    /// The same for the setup rows of `OpenSTA`.
    pub tns_opensta_ns: f64,
    /// The part of `tns_ours_ns` from endpoints `OpenSTA` has no setup row for.
    pub tns_only_ours_ns: f64,
    /// The part of `tns_opensta_ns` from endpoints we have no slack for.
    pub tns_only_opensta_ns: f64,
    /// Ours minus `OpenSTA`'s over the matched endpoints. `tns_ours_ns - tns_opensta_ns` is
    /// `tns_only_ours_ns - tns_only_opensta_ns + tns_matched_delta_ns`.
    pub tns_matched_delta_ns: f64,
    /// The endpoints with the largest part of the TNS difference, then of the slack difference.
    pub worst: Vec<EndpointDiff>,
    /// The file (in the log folder of the row) with every endpoint.
    pub file: String,
}

/// `-0.0` written as `0.0`.
fn z(x: f64) -> f64 {
    if x == 0.0 { 0.0 } else { x }
}

/// The header line of `endpoint_slacks.tsv` of `timing.report`.
const SLACKS_HEADER: &str = "endpoint\tsetup_slack_ps";

/// The setup slacks (ns) of our timer by endpoint, from `endpoint_slacks.tsv` of `timing.report`
/// (name, a tab, the slack in ps; one line each, read one at a time): the least slack of the
/// lines of a name. A slack that is not finite is left out, as an endpoint with none.
///
/// # Errors
/// A first line other than the header, or a line without a tab or with a slack that is not a
/// number.
pub(crate) fn parse_ours(lines: impl std::io::BufRead) -> Result<BTreeMap<String, f64>> {
    let mut out: BTreeMap<String, f64> = BTreeMap::new();
    for (i, line) in lines.lines().enumerate() {
        let line = line.context("endpoint_slacks.tsv")?;
        if i == 0 {
            anyhow::ensure!(
                line == SLACKS_HEADER,
                "endpoint_slacks.tsv starts with `{line}`, not the header"
            );
            continue;
        }
        let (name, slack) = line
            .split_once('\t')
            .with_context(|| format!("endpoint_slacks.tsv line {}: no tab", i + 1))?;
        let s: f64 = slack
            .parse()
            .with_context(|| format!("endpoint_slacks.tsv line {}: slack `{slack}`", i + 1))?;
        if s.is_finite() {
            let e = out.entry(name.to_owned()).or_insert(s / 1000.0);
            *e = e.min(s / 1000.0);
        }
    }
    for v in out.values_mut() {
        *v = z(*v);
    }
    Ok(out)
}

/// The rows of the `report_checks -format end` tables of `OpenSTA` (setup, `max_delay`): for
/// each endpoint and check, the least slack, in ns (`unit_ns` is the time unit of the library).
pub(crate) fn parse_opensta(text: &str, unit_ns: f64) -> BTreeMap<String, BTreeMap<Check, f64>> {
    let mut out: BTreeMap<String, BTreeMap<Check, f64>> = BTreeMap::new();
    let mut check: Option<Check> = None;
    for l in text.lines() {
        if let Some(g) = l.strip_prefix("max_delay/setup group ") {
            check = Some(Check::of_group(g.trim()));
        } else if l.starts_with("min_delay/hold") {
            check = None;
        } else if let Some(c) = check
            && let t = l.trim_end()
            && (t.ends_with("(MET)") || t.ends_with("(VIOLATED)"))
        {
            let f: Vec<&str> = t.split_whitespace().collect();
            if f.len() >= 3
                && let Some(s) = f[f.len() - 2].parse::<f64>().ok().filter(|x| x.is_finite())
            {
                let e = out
                    .entry(super::super::timing::correlate::plain(f[0]))
                    .or_default()
                    .entry(c)
                    .or_insert(z(s * unit_ns));
                *e = e.min(z(s * unit_ns));
            }
        }
    }
    out
}

fn neg(x: f64) -> f64 {
    x.min(0.0)
}

/// The part of the TNS difference that one endpoint carries (ours minus `OpenSTA`'s).
fn tns_part(d: &EndpointDiff) -> f64 {
    match (d.ours_ns, d.opensta_ns) {
        (Some(o), Some(s)) => neg(o) - neg(s),
        (Some(o), None) => neg(o),
        (None, Some(s)) => -neg(s),
        (None, None) => 0.0,
    }
}

/// Compares the two sides. Returns the bounded result and every endpoint (for [`table`]).
#[allow(clippy::cast_possible_truncation, reason = "a usize count fits u64")]
pub(crate) fn compare(
    ours: &BTreeMap<String, f64>,
    sta: &BTreeMap<String, BTreeMap<Check, f64>>,
    tolerance_ns: f64,
) -> (EndpointCompare, Vec<EndpointDiff>) {
    let mut all: Vec<EndpointDiff> = Vec::new();
    let mut other: BTreeMap<String, u64> = BTreeMap::new();
    let mut c = EndpointCompare {
        tolerance_ns,
        ours_endpoints: ours.len() as u64,
        opensta_endpoints: 0,
        matched: 0,
        only_ours: 0,
        only_opensta: 0,
        differing: 0,
        opensta_other_checks: BTreeMap::new(),
        tns_ours_ns: 0.0,
        tns_opensta_ns: 0.0,
        tns_only_ours_ns: 0.0,
        tns_only_opensta_ns: 0.0,
        tns_matched_delta_ns: 0.0,
        worst: Vec::new(),
        file: FILE.to_owned(),
    };
    // A row of another check is listed, never compared.
    for (pin, checks) in sta {
        for (k, v) in checks.iter().filter(|(k, _)| **k != Check::Setup) {
            *other.entry(k.name().to_owned()).or_default() += 1;
            all.push(EndpointDiff {
                endpoint: pin.clone(),
                class: Class::OnlyOpensta,
                check: *k,
                ours_ns: None,
                opensta_ns: Some(*v),
                delta_ns: None,
            });
        }
    }
    let mut keys: Vec<&String> = ours.keys().collect();
    keys.extend(
        sta.iter()
            .filter(|(p, c)| c.contains_key(&Check::Setup) && !ours.contains_key(*p))
            .map(|(p, _)| p),
    );
    keys.sort();
    for pin in keys {
        let o = ours.get(pin).copied();
        let s = sta.get(pin).and_then(|c| c.get(&Check::Setup)).copied();
        if s.is_some() {
            c.opensta_endpoints += 1;
        }
        let (class, delta) = match (o, s) {
            (Some(o), Some(s)) => {
                c.matched += 1;
                c.tns_ours_ns += neg(o);
                c.tns_opensta_ns += neg(s);
                c.tns_matched_delta_ns += neg(o) - neg(s);
                if (o - s).abs() > tolerance_ns {
                    c.differing += 1;
                    (Class::Differs, Some(o - s))
                } else {
                    (Class::Match, Some(o - s))
                }
            }
            (Some(o), None) => {
                c.only_ours += 1;
                c.tns_ours_ns += neg(o);
                c.tns_only_ours_ns += neg(o);
                (Class::OnlyOurs, None)
            }
            (None, Some(s)) => {
                c.only_opensta += 1;
                c.tns_opensta_ns += neg(s);
                c.tns_only_opensta_ns += neg(s);
                (Class::OnlyOpensta, None)
            }
            (None, None) => continue,
        };
        all.push(EndpointDiff {
            endpoint: pin.clone(),
            class,
            check: Check::Setup,
            ours_ns: o,
            opensta_ns: s,
            delta_ns: delta,
        });
    }
    c.opensta_other_checks = other;
    let mut worst: Vec<&EndpointDiff> = all
        .iter()
        .filter(|d| d.class != Class::Match && d.check == Check::Setup)
        .collect();
    let key = |d: &EndpointDiff| (tns_part(d).abs(), d.delta_ns.map_or(0.0, f64::abs));
    worst.sort_by(|a, b| {
        let (ka, kb) = (key(a), key(b));
        kb.0.total_cmp(&ka.0)
            .then(kb.1.total_cmp(&ka.1))
            .then(a.endpoint.cmp(&b.endpoint))
    });
    c.worst = worst.into_iter().take(LISTED).cloned().collect();
    (c, all)
}

/// The tab separated table of every endpoint: endpoint, check, class, slack of ours and of
/// `OpenSTA` in ns (empty when the side has none), and the difference.
pub(crate) fn table(all: &[EndpointDiff]) -> String {
    let mut s = String::from("endpoint\tcheck\tclass\tours_ns\topensta_ns\tdelta_ns\n");
    let f = |x: Option<f64>| x.map_or(String::new(), |v| format!("{v}"));
    for d in all {
        let _ = writeln!(
            s,
            "{}\t{}\t{}\t{}\t{}\t{}",
            d.endpoint,
            d.check.name(),
            d.class.name(),
            f(d.ours_ns),
            f(d.opensta_ns),
            f(d.delta_ns)
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    const STA: &str = "ENDPOINTS_BEGIN\n\
max_delay/setup group asynchronous\n\nEndpoint Required Actual Slack\n----\n\
f1/RESET_B (dfrtp)  0.5  0.1  -9.0 (VIOLATED)\n\n\
max_delay/setup group clk\n\nEndpoint Required Actual Slack\n----\n\
f2/D (dfrtp)  0.1841  0.4094  -0.2253 (VIOLATED)\n\
f3/D (dfrtp)  0.30  0.10  0.2 (MET)\n\
q (output)  0.3  0.3121  -0.0121 (VIOLATED)\n\
f5/D (dfrtp)  0.3  0.31  -0.01 (VIOLATED)\n\
min_delay/hold group clk\n\nEndpoint Required Actual Slack\n----\n\
f2/D (dfrtp)  0.0  0.1  0.1 (MET)\n\
ENDPOINTS_END\n";

    fn ours() -> BTreeMap<String, f64> {
        // f2 agrees (two paths, the least slack counts), f3 differs by 1 ns, q agrees within the
        // tolerance, f4 is only here.
        parse_ours(
            "endpoint\tsetup_slack_ps\nf2/D\t-225.3\nf2/D\t-100\nf3/D\t-800\nq\t-12.1004\nf4/D\t-50\n"
                .as_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn the_sides_are_read_and_the_checks_come_from_the_groups() {
        let o = ours();
        assert_eq!(o.len(), 4);
        assert!((o["f2/D"] + 0.2253).abs() < 1e-12);
        let s = parse_opensta(STA, 1.0);
        assert_eq!(s["f1/RESET_B"][&Check::Recovery], -9.0);
        assert_eq!(s["f2/D"][&Check::Setup], -0.2253);
        // The hold table is not read.
        assert_eq!(s["f2/D"].len(), 1);
        // A library in ps.
        let p = parse_opensta(
            "max_delay/setup group clk\nf/D (x)  1  2  250.0 (MET)\n",
            0.001,
        );
        assert!((p["f/D"][&Check::Setup] - 0.25).abs() < 1e-12);
        // An endpoint in two setup groups keeps its least slack; escapes are dropped; -0 is 0.
        let g = parse_opensta(
            "max_delay/setup group clk\nq_reg\\[3\\]/D (x)  1  2  1.0 (MET)\n\
             max_delay/setup group **default**\nq_reg[3]/D (x)  1  2  -0.5 (VIOLATED)\nz/D (x) 1 2 -0.0 (MET)\n",
            1.0,
        );
        assert_eq!(g["q_reg[3]/D"][&Check::Setup], -0.5);
        assert!(g["z/D"][&Check::Setup].is_sign_positive());
        // A non-finite slack is no slack; -0 is 0.
        let odd =
            parse_ours("endpoint\tsetup_slack_ps\na\tinf\nb\t-0\nc\tNaN\n".as_bytes()).unwrap();
        assert_eq!(odd.len(), 1);
        assert!(odd["b"].is_sign_positive());
    }

    #[test]
    fn an_endpoint_in_one_side_only_and_a_differing_one_are_counted() {
        let (c, all) = compare(&ours(), &parse_opensta(STA, 1.0), TOLERANCE_NS);
        assert_eq!((c.ours_endpoints, c.opensta_endpoints), (4, 4));
        // f2, f3, q matched; f4 only ours; f5 only OpenSTA.
        assert_eq!((c.matched, c.only_ours, c.only_opensta), (3, 1, 1));
        // f3 differs by 1.0 ns; q by 4e-7 ns, within the tolerance.
        assert_eq!(c.differing, 1);
        assert_eq!(c.opensta_other_checks["recovery"], 1);
        assert!((c.tns_only_ours_ns + 0.05).abs() < 1e-12);
        assert!((c.tns_only_opensta_ns + 0.01).abs() < 1e-12);
        let gap = c.tns_ours_ns - c.tns_opensta_ns;
        let sum = c.tns_only_ours_ns - c.tns_only_opensta_ns + c.tns_matched_delta_ns;
        assert!((gap - sum).abs() < 1e-12, "{gap} {sum}");
        assert!((c.tns_matched_delta_ns + 0.8).abs() < 1e-6, "{c:?}");
        // The worst first: f3 (0.8), then f4 (0.05), then f5 (0.01).
        let names: Vec<&str> = c.worst.iter().map(|d| d.endpoint.as_str()).collect();
        assert_eq!(names, ["f3/D", "f4/D", "f5/D"]);
        assert_eq!(c.worst[1].class, Class::OnlyOurs);
        assert_eq!(c.worst[2].class, Class::OnlyOpensta);
        let t = table(&all);
        assert!(t.contains("f4/D\tsetup\tonly_ours\t-0.05\t\t\n"), "{t}");
        assert!(
            t.contains("f1/RESET_B\trecovery\tonly_opensta\t\t-9\t\n"),
            "{t}"
        );
    }

    #[test]
    fn equal_sides_have_no_difference() {
        let o = parse_ours("endpoint\tsetup_slack_ps\na/D\t-5\nb\t7\n".as_bytes()).unwrap();
        let s = parse_opensta(
            "max_delay/setup group clk\na/D (x)  1  2  -0.005 (VIOLATED)\nb (output)  1  2  0.007 (MET)\n",
            1.0,
        );
        let (c, all) = compare(&o, &s, TOLERANCE_NS);
        assert_eq!(
            (c.matched, c.only_ours, c.only_opensta, c.differing),
            (2, 0, 0, 0)
        );
        assert!(c.worst.is_empty() && c.opensta_other_checks.is_empty());
        assert!((c.tns_ours_ns - c.tns_opensta_ns).abs() < 1e-15);
        assert_eq!(all.len(), 2);
        // Not the file: no header, no tab, no number.
        for bad in [
            "nothing\n",
            "endpoint\tsetup_slack_ps\nx 1\n",
            "endpoint\tsetup_slack_ps\nx\tone\n",
        ] {
            assert!(parse_ours(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_list_is_bounded() {
        let mut o = BTreeMap::new();
        for i in 0..40 {
            o.insert(format!("e{i:02}/D"), -f64::from(i));
        }
        let (c, all) = compare(&o, &BTreeMap::new(), TOLERANCE_NS);
        assert_eq!(c.only_ours, 40);
        assert_eq!(c.worst.len(), LISTED);
        assert_eq!(c.worst[0].endpoint, "e39/D");
        assert_eq!(all.len(), 40);
    }
}
