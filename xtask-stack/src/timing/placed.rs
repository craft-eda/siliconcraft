//! `cargo xtask bench timing-correlate --placed DIR`: the timer of `siliconcraft` against the judge on the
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
    let out = cmd.output().context("siliconcraft run")?;
    if !out.status.success() {
        bail!(
            "siliconcraft run failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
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

/// What the stage `datapath` said about one region (its `report` entry), as far as the table
/// uses it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Estimate {
    pub(crate) status: String,
    pub(crate) skip: Option<String>,
    pub(crate) chosen: Option<String>,
    /// The slack of the chosen candidate at the times of the trial map, in ps.
    pub(crate) slack_ps: Option<f64>,
    /// The spread of the arrival at the operands and of the required time at the results.
    pub(crate) arrival_spread_ps: Option<f64>,
    pub(crate) required_spread_ps: Option<f64>,
}

/// The estimates by region name from the output of the stage `datapath` (`datapath.output.json`).
pub(crate) fn parse_estimates(json: &str) -> Result<BTreeMap<String, Estimate>> {
    let v: serde_json::Value = serde_json::from_str(json).context("datapath output")?;
    let rows = v
        .get("report")
        .and_then(|r| r.as_array())
        .context("the datapath output has no `report`")?;
    let mut out = BTreeMap::new();
    for r in rows {
        let text = |k: &str| r.get(k).and_then(|x| x.as_str()).map(str::to_owned);
        let chosen = text("chosen");
        let slack_ps = r
            .get("candidates")
            .and_then(|c| c.as_array())
            .and_then(|c| {
                c.iter()
                    .find(|x| x.get("arch").and_then(|a| a.as_str()) == chosen.as_deref())
            })
            .and_then(|x| x.get("slack_ps"))
            .and_then(serde_json::Value::as_f64);
        let spread = |k: &str| {
            r.get(k)
                .and_then(|p| p.get("spread"))
                .and_then(serde_json::Value::as_f64)
        };
        let name = text("region").context("a report entry has no region")?;
        out.insert(
            name,
            Estimate {
                status: text("status").unwrap_or_default(),
                skip: text("skip"),
                chosen,
                slack_ps,
                arrival_spread_ps: spread("operand_arrival"),
                required_spread_ps: spread("result_required"),
            },
        );
    }
    Ok(out)
}

fn fmt(v: Option<f64>) -> String {
    v.map_or_else(|| "-".to_owned(), |x| format!("{x:.1}"))
}

/// The table of the regions: the estimate of the stage `datapath` against the placed readout.
pub(crate) fn render_regions(
    rows: &[sc_cmd_timing::regions::RegionRow],
    est: &BTreeMap<String, Estimate>,
) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "region\twidth\tstatus\tskip\tarch\tcells\tarea_um2\test_slack_ps\tplaced_slack_min_ps\tplaced_slack_max_ps\test_arrival_spread_ps\tplaced_arrival_spread_ps\test_required_spread_ps"
    );
    for r in rows {
        let e = est.get(&r.region);
        let _ = writeln!(
            out,
            "{}\t{}\t{}\t{}\t{}\t{}\t{:.1}\t{}\t{}\t{}\t{}\t{}\t{}",
            r.region,
            r.width,
            e.map_or("-", |e| e.status.as_str()),
            e.and_then(|e| e.skip.as_deref()).unwrap_or("-"),
            e.and_then(|e| e.chosen.as_deref()).unwrap_or("-"),
            r.cells,
            r.area_um2,
            fmt(e.and_then(|e| e.slack_ps)),
            fmt(r.result_slack.as_ref().map(|s| s.min)),
            fmt(r.result_slack.as_ref().map(|s| s.max)),
            fmt(e.and_then(|e| e.arrival_spread_ps)),
            fmt(r
                .operand_arrival
                .as_ref()
                .map(sc_cmd_timing::regions::Spread::spread)),
            fmt(e.and_then(|e| e.required_spread_ps)),
        );
    }
    out
}

/// The output of the stage `datapath` of the run in `dir` (`<sweep>/<variant>/front-at-<ps>`): the
/// `outputs.datapath` of the row of the sweep file that `bench corpus pnr` wrote
/// (`target/bench/corpus/pulp/<target>/<sweep>.json`, the same stamp and target as the sweep
/// folder), else a `datapath.output.json` in the run folder.
fn find_datapath(root: &Path, dir: &Path) -> Option<String> {
    if let Ok(t) = std::fs::read_to_string(dir.join("datapath.output.json")) {
        return Some(t);
    }
    let variant = dir.parent()?.file_name()?.to_str()?;
    let sweep = dir.parent()?.parent()?.file_name()?.to_str()?;
    let target = sweep.split_once('-')?.1;
    let ps: f64 = dir
        .file_name()?
        .to_str()?
        .strip_prefix("front-at-")?
        .parse()
        .ok()?;
    let file = root
        .join("target/bench/corpus/pulp")
        .join(target)
        .join(format!("{sweep}.json"));
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(file).ok()?).ok()?;
    let rows = v.get("rows")?.as_array()?;
    let row = rows.iter().find(|r| {
        r.get("design_id")
            .and_then(|x| x.as_str())
            .is_some_and(|id| id.rsplit('/').next() == Some(variant))
            && r.get("clock_period_ps")
                .and_then(serde_json::Value::as_f64)
                .is_none_or(|p| (p - ps).abs() < 0.5)
    })?;
    Some(row.get("outputs")?.get("datapath")?.to_string())
}

/// `--regions`: the datapath regions of the final netlist of the run in `dir`, timed on the
/// placed Steiner wires, next to what the stage `datapath` estimated.
///
/// # Errors
/// A file of the run is missing or the timer fails.
pub(crate) fn run_regions(root: &Path, dir: &Path) -> Result<()> {
    let dir = std::fs::canonicalize(dir).with_context(|| dir.display().to_string())?;
    let sets = timer_sets(
        &std::fs::read_to_string(dir.join("sets.txt"))
            .with_context(|| format!("{}/sets.txt", dir.display()))?,
    );
    let ckpt = std::fs::read_dir(&dir)?
        .filter_map(Result::ok)
        .map(|e| e.path().join("run-front_grt/checkpoints/front_grt.sckpt"))
        .find(|p| p.is_file())
        .with_context(|| format!("no front_grt checkpoint under {}", dir.display()))?;
    let scratch = tempfile::tempdir()?;
    let rows = sc_cmd_timing::regions::read(&sc_app::harness_host(), &ckpt, scratch.path(), &sets)
        .map_err(|d| anyhow::anyhow!("{}: {}", d.code().as_str(), d.message))?;
    let est = if let Some(text) = find_datapath(root, &dir) {
        parse_estimates(&text)?
    } else {
        eprintln!(
            "note: no output of the stage `datapath` for {}; no estimate columns",
            dir.display()
        );
        BTreeMap::new()
    };
    print!("{}", render_regions(&rows, &est));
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
    fn the_region_table_joins_the_estimate_and_the_placed_readout_by_name() {
        use sc_cmd_timing::regions::{RegionRow, Spread};
        let est = parse_estimates(
            r#"{"report":[{"region":"top.add0","status":"chosen","skip":null,"chosen":"sklansky",
            "candidates":[{"arch":"ripple","slack_ps":-50.0,"area_um2":10.0},
                          {"arch":"sklansky","slack_ps":12.5,"area_um2":20.0}],
            "operand_arrival":{"min":0.0,"max":30.0,"spread":30.0},
            "result_required":{"min":400.0,"max":410.0,"spread":10.0}},
            {"region":"top.add1","status":"skipped","skip":"operands","chosen":null,"candidates":[]}]}"#,
        )
        .unwrap();
        assert_eq!(est["top.add0"].slack_ps, Some(12.5));
        assert_eq!(est["top.add1"].skip.as_deref(), Some("operands"));
        let row = |name: &str, cells, slack: Option<Spread>| RegionRow {
            region: name.to_owned(),
            kind: "add".to_owned(),
            width: 16,
            arch: 2,
            cells,
            area_um2: 123.46,
            operand_arrival: Some(Spread {
                min: 5.0,
                max: 25.0,
            }),
            result_slack: slack,
            unread: 0,
        };
        let t = render_regions(
            &[
                row(
                    "top.add0",
                    40,
                    Some(Spread {
                        min: -3.0,
                        max: 9.0,
                    }),
                ),
                row("top.add1", 7, None),
            ],
            &est,
        );
        let lines: Vec<Vec<&str>> = t.lines().map(|l| l.split('\t').collect()).collect();
        assert_eq!(
            lines[1],
            [
                "top.add0", "16", "chosen", "-", "sklansky", "40", "123.5", "12.5", "-3.0", "9.0",
                "30.0", "20.0", "10.0"
            ]
        );
        assert_eq!(lines[2][2..5], ["skipped", "operands", "-"]);
        assert_eq!(lines[2][8], "-");
        assert!(parse_estimates("{}").is_err());
    }

    #[test]
    fn the_estimate_is_found_in_the_row_of_the_sweep_file_of_the_run() {
        let root = tempfile::tempdir().unwrap();
        let sweep = "20260101T000000Z-sc-frontat-sky130";
        let run = root
            .path()
            .join("out/corpus/pulp")
            .join(sweep)
            .join("v.1/front-at-8000");
        std::fs::create_dir_all(&run).unwrap();
        let dir = root
            .path()
            .join("target/bench/corpus/pulp/sc-frontat-sky130");
        std::fs::create_dir_all(&dir).unwrap();
        let row = |ps: u32, marker: &str| {
            format!(
                r#"{{"design_id":"pulp/v.1","clock_period_ps":{ps},"outputs":{{"datapath":{{"report":[],"m":"{marker}"}}}}}}"#
            )
        };
        std::fs::write(
            dir.join(format!("{sweep}.json")),
            format!(
                r#"{{"rows":[{},{}]}}"#,
                row(9000, "other"),
                row(8000, "this")
            ),
        )
        .unwrap();
        let got = find_datapath(root.path(), &run).unwrap();
        assert!(got.contains(r#""m":"this""#), "{got}");
        assert!(find_datapath(root.path(), &run.with_file_name("front-at-7000")).is_none());
        std::fs::write(run.join("datapath.output.json"), r#"{"report":[]}"#).unwrap();
        assert_eq!(
            find_datapath(root.path(), &run).unwrap(),
            r#"{"report":[]}"#
        );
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
