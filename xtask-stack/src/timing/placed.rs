//! `cargo xtask bench timing-correlate --placed DIR`: the timer of `sc` against the judge on the
//! final placed netlist of one `bench corpus pnr --front-at` run.
//!
//! `DIR` is the folder of one run (`<sweep>/<variant>/front-at-<ps>`). Our side is the
//! checkpoint of the step `front_grt`, read by `timing.report` with the timer knobs of the
//! repair steps (`correlate`, Steiner wires, the kit RC of `sets.txt`). The judge is `OpenROAD`
//! on `front.def` as the front judge reads it (`front-judge.tcl` up to the parasitics estimate).
//! Both give the worst setup slack of every endpoint; the numbers are the worst slack of each,
//! the offset (ours minus the judge's) over all endpoints and over the worst 20 of each side,
//! and the rank correlation of the endpoints whose slack is near the critical range.
//!
//! The comparison is of one netlist at one point, so a figure of another point of the flow
//! (a repair step's own end figure) is not comparable with it.
//!
//! With `--bound` the sizing model of `sc-size` is then compared with the timer and the judge
//! (`bound.rs`) on the final netlist, and with the timer on the netlist of `repair` when the run
//! kept it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};

use super::stats::{Matched, match_by_name, median, quantile, spearman};

/// Endpoints with a slack below this (ps) on either side are the critical set of the rank
/// correlation: the rest are far from the question and rank by noise.
pub(crate) const NEAR_PS: f64 = 1000.0;
/// The size of the worst lists.
const WORST: usize = 20;
/// The marks that frame the endpoint listing in the judge's log.
pub(crate) const END_BEGIN: &str = "SC_END_BEGIN";
pub(crate) const END_END: &str = "SC_END_END";

/// The worst setup slack of each endpoint of `endpoint_slacks.tsv` (`timing.report`).
///
/// # Errors
/// A line that is not `endpoint<TAB>slack`.
pub(crate) fn parse_ours(tsv: &str) -> Result<BTreeMap<String, f64>> {
    let mut out = BTreeMap::new();
    for l in tsv.lines().skip(1).filter(|l| !l.is_empty()) {
        let (e, v) = l
            .split_once('\t')
            .with_context(|| format!("endpoint_slacks.tsv: no slack on `{l}`"))?;
        let v: f64 = v
            .trim()
            .parse()
            .with_context(|| format!("endpoint_slacks.tsv: bad slack on `{l}`"))?;
        out.insert(e.to_owned(), v);
    }
    Ok(out)
}

/// The slack of each endpoint in the `report_checks -format end` listing between the marks. A row
/// is the endpoint, its cell in parentheses, the required time, the actual time, the slack and
/// the verdict in parentheses.
///
/// # Errors
/// No marks, or a row without a slack.
pub(crate) fn parse_judge(log: &str) -> Result<BTreeMap<String, f64>> {
    let mut on = false;
    let mut seen = false;
    let mut out = BTreeMap::new();
    for l in log.lines() {
        if l.contains(END_BEGIN) {
            on = true;
            seen = true;
            continue;
        }
        if l.contains(END_END) {
            on = false;
        }
        let t: Vec<&str> = l.split_whitespace().collect();
        if !on || t.len() < 6 || !(t[t.len() - 1] == "(MET)" || t[t.len() - 1] == "(VIOLATED)") {
            continue;
        }
        let v: f64 = t[t.len() - 2]
            .parse()
            .with_context(|| format!("judge listing: bad slack on `{l}`"))?;
        out.insert(t[0].to_owned(), v);
    }
    if !seen {
        bail!("judge log has no `{END_BEGIN}` mark");
    }
    Ok(out)
}

/// The comparison of two slack lists.
#[derive(Debug, PartialEq)]
pub(crate) struct Comparison {
    pub matched: usize,
    pub only_ours: usize,
    pub only_judge: usize,
    pub wns_ours: f64,
    pub wns_judge: f64,
    /// Ours minus the judge's: 5th percentile, median, 95th percentile.
    pub offset: (f64, f64, f64),
    /// The offset of the 20 endpoints the judge has worst, and the 20 ours has worst.
    pub worst_judge: Vec<f64>,
    pub worst_ours: Vec<f64>,
    /// Spearman's rho over the endpoints below [`NEAR_PS`] on either side, and their count.
    pub rho_near: Option<f64>,
    pub near: usize,
}

type Pair = (String, f64, f64);

/// Compares the lists.
pub(crate) fn compare(ours: &BTreeMap<String, f64>, judge: &BTreeMap<String, f64>) -> Comparison {
    let m: Matched = match_by_name(ours, judge);
    let diffs: Vec<f64> = m.pairs.iter().map(|(_, a, b)| a - b).collect();
    let q = |p: f64| quantile(&diffs, p).unwrap_or(f64::NAN);
    let min = |f: fn(&Pair) -> f64| m.pairs.iter().map(f).fold(f64::INFINITY, f64::min);
    let worst = |key: fn(&Pair) -> f64| {
        let mut v: Vec<&Pair> = m.pairs.iter().collect();
        v.sort_by(|x, y| key(x).total_cmp(&key(y)).then_with(|| x.0.cmp(&y.0)));
        v.iter()
            .take(WORST)
            .map(|p| p.1 - p.2)
            .collect::<Vec<f64>>()
    };
    let (na, nb): (Vec<f64>, Vec<f64>) = m
        .pairs
        .iter()
        .filter(|(_, a, b)| a.min(*b) < NEAR_PS)
        .map(|(_, a, b)| (*a, *b))
        .unzip();
    Comparison {
        matched: m.pairs.len(),
        only_ours: m.only_a.len(),
        only_judge: m.only_b.len(),
        wns_ours: min(|p| p.1),
        wns_judge: min(|p| p.2),
        offset: (q(0.05), median(&diffs).unwrap_or(f64::NAN), q(0.95)),
        worst_judge: worst(|p| p.2),
        worst_ours: worst(|p| p.1),
        rho_near: spearman(&na, &nb),
        near: na.len(),
    }
}

/// The table of a comparison.
pub(crate) fn render(c: &Comparison) -> String {
    let mut s = String::new();
    let _ = writeln!(
        s,
        "endpoints: {} matched, {} only ours, {} only the judge",
        c.matched, c.only_ours, c.only_judge
    );
    let _ = writeln!(
        s,
        "worst slack (ps): ours {:.1}, judge {:.1}, ours minus judge {:.1}",
        c.wns_ours,
        c.wns_judge,
        c.wns_ours - c.wns_judge
    );
    let _ = writeln!(
        s,
        "ours minus judge over all endpoints (ps): p5 {:.1}, median {:.1}, p95 {:.1}",
        c.offset.0, c.offset.1, c.offset.2
    );
    let f = |v: &[f64]| {
        v.iter()
            .map(|x| format!("{x:.1}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let _ = writeln!(
        s,
        "offset of the {WORST} worst by the judge: {}",
        f(&c.worst_judge)
    );
    let _ = writeln!(
        s,
        "offset of the {WORST} worst by ours: {}",
        f(&c.worst_ours)
    );
    let rho = c
        .rho_near
        .map_or_else(|| "none".to_owned(), |r| format!("{r:.3}"));
    let _ = writeln!(
        s,
        "Spearman rho over {} endpoints below {NEAR_PS} ps: {rho}",
        c.near
    );
    s
}

/// The Tcl of the judge: the front judge's own header of the run (`front-judge.tcl`: the files,
/// the constraints, the pinned calculator, the placement parasitics) and the listing of the
/// worst setup path of every endpoint.
///
/// # Errors
/// The script of the run has no parasitics estimate.
pub(crate) fn judge_script(front_judge_tcl: &str) -> Result<String> {
    let mut out = String::new();
    let mut found = false;
    for l in front_judge_tcl.lines() {
        out.push_str(l);
        out.push('\n');
        if l.starts_with("estimate_parasitics -placement") {
            found = true;
            break;
        }
    }
    if !found {
        bail!("front-judge.tcl has no `estimate_parasitics -placement` line");
    }
    let _ = writeln!(out, "puts \"{END_BEGIN}\"");
    out.push_str(
        "report_checks -path_delay max -group_path_count 1000000 -endpoint_path_count 1 -digits 3 -format end\n",
    );
    let _ = writeln!(out, "puts \"{END_END}\"");
    Ok(out)
}

/// The `--set` arguments of the timer: `correlate`, the Steiner wire and the wire RC that the run
/// gave its steps (`sets.txt`, one `--set` line and one `NAME=VALUE` line each).
pub(crate) fn timer_sets(sets_txt: &str) -> Vec<String> {
    let mut v = vec![
        "timing.delay_calc=correlate".to_owned(),
        "timing.wire=steiner".to_owned(),
    ];
    let mut lines = sets_txt.lines();
    while let Some(l) = lines.next() {
        if l == "--set"
            && let Some(kv) = lines.next()
            && kv.starts_with("wire.")
        {
            v.push(kv.to_owned());
        }
    }
    v
}

/// Times the final netlist of the run in `dir` with both timers and prints the comparison.
///
/// # Errors
/// A file of the run is missing, or a tool fails.
pub(crate) fn run(root: &Path, dir: &Path, bound: bool) -> Result<()> {
    let dir = std::fs::canonicalize(dir).with_context(|| dir.display().to_string())?;
    let read = |n: &str| {
        std::fs::read_to_string(dir.join(n)).with_context(|| format!("{}/{n}", dir.display()))
    };
    let judge_tcl = judge_script(&read("front-judge.tcl")?)?;
    let sets = timer_sets(&read("sets.txt")?);
    let ckpt = std::fs::read_dir(&dir)?
        .filter_map(Result::ok)
        .map(|e| e.path().join("run-front_grt/checkpoints/front_grt.sckpt"))
        .find(|p| p.is_file())
        .with_context(|| format!("no front_grt checkpoint under {}", dir.display()))?;
    let work = dir.join("placed-compare");
    std::fs::remove_dir_all(&work).ok();
    std::fs::create_dir_all(&work)?;
    let report = work.join("ours");
    let flow = work.join("ours.tcl");
    std::fs::write(
        &flow,
        format!(
            "checkpoint.load {{{}}}\ntiming.report -out_dir {} -paths 0 -digits 3 -fanout false -cap false -nets false -summary true -paths_txt false -paths_json false -points false -paths_per_endpoint 1 -endpoint_slacks setup -slack_bins {{0 100 300}}\n",
            ckpt.display(),
            report.display()
        ),
    )?;
    let sc = crate::ref_designs::sc_binary(root)?;
    let mut cmd = Command::new(sc);
    cmd.arg("run")
        .arg(&flow)
        .args(["--color", "never", "--run-dir"])
        .arg(work.join("run-ours"));
    for s in &sets {
        cmd.arg("--set").arg(s);
    }
    let out = cmd.output().context("sc run")?;
    if !out.status.success() {
        bail!("sc run failed:\n{}", String::from_utf8_lossy(&out.stderr));
    }
    std::fs::remove_dir_all(work.join("run-ours")).ok();
    let ours = parse_ours(&std::fs::read_to_string(
        report.join("endpoint_slacks.tsv"),
    )?)?;
    let openroad = crate::reference::binary("OpenROAD", "SC_OPENROAD", "bin/openroad")?;
    let (_, log) = crate::route_detailed::openroad(&openroad, &work, "judge", &judge_tcl)?;
    let judge = parse_judge(&log)?;
    print!("{}", render(&compare(&ours, &judge)));
    if bound {
        let reader = super::bound::reader_sets(&read("sets.txt")?, sets.clone());
        let scratch = work.join("bound-scratch");
        super::bound::report("front_grt", &ckpt, &scratch, &reader, Some(&judge))?;
        let repair = std::fs::read_dir(&dir)?
            .filter_map(Result::ok)
            .map(|e| e.path().join("run-repair/checkpoints/repair.sckpt"))
            .find(|p| p.is_file());
        match repair {
            Some(r) => super::bound::report("repair", &r, &scratch, &reader, None)?,
            None => println!(
                "no repair checkpoint: run `bench corpus pnr --front-at` with `--keep-steps uniquify,remap,repair` to bound that netlist too"
            ),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(v: &[(&str, f64)]) -> BTreeMap<String, f64> {
        v.iter().map(|(k, x)| ((*k).to_owned(), *x)).collect()
    }

    #[test]
    fn ours_is_read_from_the_tsv_and_a_bad_line_is_an_error() {
        let m = parse_ours("endpoint\tsetup_slack_ps\na/D\t-12.5\nout[3]\t100\n").unwrap();
        assert_eq!(m, map(&[("a/D", -12.5), ("out[3]", 100.0)]));
        let e = parse_ours("endpoint\tsetup_slack_ps\na/D\n").unwrap_err();
        assert!(e.to_string().contains("a/D"), "{e}");
    }

    #[test]
    fn the_judge_listing_gives_the_slack_of_pins_and_ports_between_the_marks() {
        let log = "noise -5 slack (VIOLATED)\nSC_END_BEGIN\nmax_delay/setup group clk\n\
                   Endpoint   Required Actual Slack\n-----\n\
                   top/r_reg[1]/D (sky130_fd_sc_hd__dfrtp_1) 7902.9 8029.0 -126.145 (VIOLATED)\n\
                   outputs_o[2] (output) 9000.0 5000.0 4000.000 (MET)\nSC_END_END\nafter 1 (MET)\n";
        let m = parse_judge(log).unwrap();
        assert_eq!(
            m,
            map(&[("top/r_reg[1]/D", -126.145), ("outputs_o[2]", 4000.0)])
        );
        assert!(parse_judge("no marks").is_err());
    }

    #[test]
    fn the_judge_script_stops_at_the_estimate_and_lists_every_endpoint() {
        let t = "read_def x\nestimate_parasitics -placement\nputs \"SC_FRONT_PATHS_BEGIN\"\nreport_checks big\n";
        let s = judge_script(t).unwrap();
        assert!(
            s.contains("estimate_parasitics -placement\nputs \"SC_END_BEGIN\""),
            "{s}"
        );
        assert!(!s.contains("SC_FRONT_PATHS_BEGIN") && !s.contains("report_checks big"));
        assert!(s.contains("-format end") && s.trim_end().ends_with("\"SC_END_END\""));
        assert!(judge_script("read_def x\n").is_err());
    }

    #[test]
    fn the_timer_gets_the_wire_rc_of_the_run_and_nothing_else_of_its_sets() {
        let sets = "--set\nsynth.dont_use=[\"a\"]\n--set\nwire.signal_r_kohm_per_um=0.001\n--set\nplace.global.target_density=0.6\n--set\nwire.clock_c_ff_per_um=0.2\n";
        assert_eq!(
            timer_sets(sets),
            vec![
                "timing.delay_calc=correlate",
                "timing.wire=steiner",
                "wire.signal_r_kohm_per_um=0.001",
                "wire.clock_c_ff_per_um=0.2"
            ]
        );
    }

    #[test]
    fn the_offset_the_worst_lists_and_the_counts_are_computed_by_name() {
        // Four endpoints: ours is 10 ps below the judge on all, plus one name on one side each.
        let ours = map(&[
            ("a", -100.0),
            ("b", -50.0),
            ("c", 20.0),
            ("d", 3000.0),
            ("x", 1.0),
        ]);
        let judge = map(&[
            ("a", -90.0),
            ("b", -40.0),
            ("c", 30.0),
            ("d", 3010.0),
            ("y", 1.0),
        ]);
        let c = compare(&ours, &judge);
        assert_eq!((c.matched, c.only_ours, c.only_judge), (4, 1, 1));
        assert_eq!((c.wns_ours, c.wns_judge), (-100.0, -90.0));
        assert_eq!(c.offset, (-10.0, -10.0, -10.0));
        assert_eq!(c.worst_judge, vec![-10.0; 4]);
        assert_eq!(c.worst_ours, vec![-10.0; 4]);
        // Three endpoints are near (below 1000 ps on either side); the ranks agree.
        assert_eq!(c.near, 3);
        assert!((c.rho_near.unwrap() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn a_reordering_lowers_the_rank_correlation_and_the_worst_list_follows_the_judge() {
        let ours = map(&[("a", 0.0), ("b", 10.0), ("c", 20.0)]);
        let judge = map(&[("a", 20.0), ("b", 10.0), ("c", 0.0)]);
        let c = compare(&ours, &judge);
        assert!((c.rho_near.unwrap() + 1.0).abs() < 1e-12);
        // The judge's worst is c (0): ours is 20 there; then b (10), then a (20).
        assert_eq!(c.worst_judge, vec![20.0, 0.0, -20.0]);
        assert_eq!(c.worst_ours, vec![-20.0, 0.0, 20.0]);
        assert_eq!((c.wns_ours, c.wns_judge), (0.0, 0.0));
    }

    #[test]
    fn the_table_names_every_figure() {
        let ours = map(&[("a", -10.0), ("b", 5.0)]);
        let judge = map(&[("a", 0.0), ("b", 0.0)]);
        let t = render(&compare(&ours, &judge));
        assert!(t.contains("worst slack (ps): ours -10.0, judge 0.0, ours minus judge -10.0"));
        assert!(t.contains("Spearman rho over 2 endpoints"));
    }
}
