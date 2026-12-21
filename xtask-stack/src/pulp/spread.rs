//! `cargo xtask bench corpus spread`: the spread of the results of one design over runs that
//! differ in one setting (`--set run.seed=1..N`).
//!
//! The rows of the runs (a folder with a `rows.jsonl`, a `rows.jsonl`, or a recorded result file
//! with a `rows` array) are grouped by design. For each design and each figure the report prints
//! the runs that have it, the smallest and largest value, their difference, the difference in
//! percent of the mean and the sample standard deviation. The figures follow the flow: the
//! wirelength after each placement step, the setup slack of our timer after legalisation, after
//! detailed placement, after `repair_legal` (the start of `timing_legal`) and at the ends of the
//! timing repairs, and the figures of the judge. A figure a run does not have is left out of that
//! figure alone.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// A figure of a row: its name, the path of the value in the row (object keys) and the factor
/// that takes it to the printed unit.
struct Figure {
    name: &'static str,
    path: &'static [&'static str],
    scale: f64,
    digits: usize,
}

const fn figure(
    name: &'static str,
    path: &'static [&'static str],
    scale: f64,
    digits: usize,
) -> Figure {
    Figure {
        name,
        path,
        scale,
        digits,
    }
}

/// The figures in flow order. Slack and wirelength are as the steps print them (ps, dbu); the
/// power is in mW and the area in um2.
const FIGURES: &[Figure] = &[
    figure(
        "hpwl global (dbu)",
        &["outputs", "global", "hpwl_dbu"],
        1.0,
        0,
    ),
    figure(
        "hpwl legalize (dbu)",
        &["outputs", "legalize", "hpwl_dbu"],
        1.0,
        0,
    ),
    figure("hpwl detailed (dbu)", &["hpwl_dbu"], 1.0, 0),
    figure(
        "hpwl repair_legal (dbu)",
        &["hpwl_after_repair_dbu"],
        1.0,
        0,
    ),
    figure(
        "wns timing_gp start (ps)",
        &["outputs", "timing_gp", "start", "setup_wns_ps"],
        1.0,
        1,
    ),
    figure(
        "tns timing_gp start (ps)",
        &["outputs", "timing_gp", "start", "setup_tns_ps"],
        1.0,
        0,
    ),
    figure(
        "wns timing_gp end (ps)",
        &["outputs", "timing_gp", "end", "setup_wns_ps"],
        1.0,
        1,
    ),
    figure(
        "tns timing_gp end (ps)",
        &["outputs", "timing_gp", "end", "setup_tns_ps"],
        1.0,
        0,
    ),
    figure(
        "wns timing_gp restructure end (ps)",
        &["outputs", "timing_gp", "restructure", "end", "wns_ps"],
        1.0,
        1,
    ),
    figure(
        "tns timing_gp restructure end (ps)",
        &["outputs", "timing_gp", "restructure", "end", "tns_ps"],
        1.0,
        0,
    ),
    figure(
        "wns after legalize (ps)",
        &["outputs", "detailed", "timing", "wns_ps"],
        1.0,
        1,
    ),
    figure(
        "tns after legalize (ps)",
        &["outputs", "detailed", "timing", "tns_ps"],
        1.0,
        0,
    ),
    figure(
        "wns after detailed (ps)",
        &["outputs", "detailed", "timing_after", "wns_ps"],
        1.0,
        1,
    ),
    figure(
        "tns after detailed (ps)",
        &["outputs", "detailed", "timing_after", "tns_ps"],
        1.0,
        0,
    ),
    figure(
        "wns after repair_legal (ps)",
        &["outputs", "timing_legal", "start", "setup_wns_ps"],
        1.0,
        1,
    ),
    figure(
        "tns after repair_legal (ps)",
        &["outputs", "timing_legal", "start", "setup_tns_ps"],
        1.0,
        0,
    ),
    figure(
        "wns timing_legal end (ps)",
        &["outputs", "timing_legal", "end", "setup_wns_ps"],
        1.0,
        1,
    ),
    figure(
        "tns timing_legal end (ps)",
        &["outputs", "timing_legal", "end", "setup_tns_ps"],
        1.0,
        0,
    ),
    figure("judged wns (ps)", &["outputs", "front", "wns_ps"], 1.0, 1),
    figure("judged tns (ps)", &["outputs", "front", "tns_ps"], 1.0, 0),
    figure(
        "judged power (mW)",
        &["outputs", "front", "power_w"],
        1e3,
        3,
    ),
    figure(
        "judged area (um2)",
        &["outputs", "front", "area_um2"],
        1.0,
        1,
    ),
];

/// The rows of one input: a folder with `rows.jsonl`, a `rows.jsonl`, or a result file.
fn read_rows(path: &Path) -> Result<Vec<Value>> {
    let file = if path.is_dir() {
        path.join("rows.jsonl")
    } else {
        path.to_path_buf()
    };
    let text = std::fs::read_to_string(&file)
        .with_context(|| format!("cannot read {}", file.display()))?;
    if file.extension().is_some_and(|e| e == "json") {
        let v: Value = serde_json::from_str(&text)
            .with_context(|| format!("{} is not JSON", file.display()))?;
        let Some(rows) = v.get("rows").and_then(Value::as_array) else {
            bail!("{} has no `rows` array", file.display());
        };
        return Ok(rows.clone());
    }
    text.lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| {
            serde_json::from_str(l)
                .with_context(|| format!("{} line {} is not JSON", file.display(), i + 1))
        })
        .collect()
}

/// The values of one figure, in the order of the rows.
fn values(rows: &[&Value], f: &Figure) -> Vec<f64> {
    rows.iter()
        .filter_map(|r| {
            let mut v = *r;
            for k in f.path {
                v = v.get(*k)?;
            }
            v.as_f64().map(|x| x * f.scale)
        })
        .collect()
}

/// The mean, the smallest and the largest value and the sample standard deviation (0 for one).
fn stats(v: &[f64]) -> (f64, f64, f64, f64) {
    #[allow(clippy::cast_precision_loss, reason = "a count of runs")]
    let n = v.len() as f64;
    let mean = v.iter().sum::<f64>() / n;
    let min = v.iter().copied().fold(f64::INFINITY, f64::min);
    let max = v.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let sd = if v.len() > 1 {
        (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt()
    } else {
        0.0
    };
    (mean, min, max, sd)
}

/// The report of the rows of several runs.
pub(crate) fn report(rows: &[Value]) -> String {
    let mut by_design: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
    let mut skipped = 0usize;
    for r in rows {
        let ok = r.get("status").and_then(Value::as_str) == Some("ok");
        match r.get("design_id").and_then(Value::as_str) {
            Some(d) if ok => by_design.entry(d).or_default().push(r),
            _ => skipped += 1,
        }
    }
    let mut out = String::new();
    for (design, rs) in &by_design {
        let _ = writeln!(out, "{design} ({} runs)", rs.len());
        let _ = writeln!(
            out,
            "  {:<30} {:>3} {:>16} {:>16} {:>14} {:>8} {:>12}",
            "figure", "n", "min", "max", "max-min", "range %", "sd"
        );
        for f in FIGURES {
            let v = values(rs, f);
            if v.is_empty() {
                continue;
            }
            let (mean, min, max, sd) = stats(&v);
            let d = f.digits;
            let pct = if mean == 0.0 {
                0.0
            } else {
                100.0 * (max - min) / mean.abs()
            };
            let _ = writeln!(
                out,
                "  {:<30} {:>3} {min:>16.d$} {max:>16.d$} {:>14.d$} {pct:>8.2} {sd:>12.d$}",
                f.name,
                v.len(),
                max - min,
            );
        }
    }
    if skipped > 0 {
        let _ = writeln!(
            out,
            "{skipped} rows are not ok or have no design and are left out"
        );
    }
    out
}

/// Prints the spread report of the runs in `inputs`.
///
/// # Errors
/// An input that cannot be read, and no input.
pub(crate) fn run(inputs: &[PathBuf]) -> Result<()> {
    if inputs.is_empty() {
        bail!("name at least one run folder, `rows.jsonl` or result file");
    }
    let mut rows = Vec::new();
    for p in inputs {
        rows.extend(read_rows(p)?);
    }
    print!("{}", report(&rows));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn row(design: &str, wns: f64, hpwl: f64) -> Value {
        json!({
            "design_id": design, "status": "ok", "hpwl_dbu": hpwl,
            "outputs": {
                "detailed": {"timing": {"wns_ps": wns - 100.0, "tns_ps": -5.0},
                             "timing_after": {"wns_ps": wns, "tns_ps": -4.0}},
                "front": {"wns_ps": wns / 2.0, "power_w": 0.003}
            }
        })
    }

    #[test]
    fn the_report_gives_range_percent_and_sd_per_design_and_figure() {
        let rows = vec![
            row("pulp/a", -100.0, 1000.0),
            row("pulp/a", -300.0, 1100.0),
            row("pulp/b", -50.0, 10.0),
            json!({"design_id": "pulp/a", "status": "failed"}),
        ];
        let t = report(&rows);
        // Two runs of `a`: values -100 and -300, range 200, mean -200 (100 %), sd 141.4.
        let line = t
            .lines()
            .find(|l| l.contains("wns after detailed"))
            .unwrap_or_default();
        assert!(line.contains("-300.0") && line.contains("-100.0"), "{t}");
        assert!(line.contains("200.0") && line.contains("100.00"), "{t}");
        assert!(line.contains("141.4"), "{t}");
        // After legalize is 100 ps worse in both runs: the same range.
        assert!(t.contains("wns after legalize"), "{t}");
        // Power in mW; a figure no row has is not printed.
        let p = t
            .lines()
            .find(|l| l.contains("judged power"))
            .unwrap_or_default();
        assert!(p.contains("3.000"), "{t}");
        assert!(!t.contains("timing_gp"), "{t}");
        assert!(
            t.contains("pulp/a (2 runs)") && t.contains("pulp/b (1 runs)"),
            "{t}"
        );
        assert!(t.contains("1 rows are not ok"), "{t}");
    }

    #[test]
    fn a_folder_a_rows_file_and_a_result_file_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let r = row("pulp/a", -1.0, 5.0);
        std::fs::write(dir.path().join("rows.jsonl"), format!("{r}\n\n{r}\n")).unwrap();
        assert_eq!(read_rows(dir.path()).unwrap().len(), 2);
        assert_eq!(read_rows(&dir.path().join("rows.jsonl")).unwrap().len(), 2);
        let res = dir.path().join("r.json");
        std::fs::write(&res, json!({"rows": [r]}).to_string()).unwrap();
        assert_eq!(read_rows(&res).unwrap().len(), 1);
        std::fs::write(&res, "{}").unwrap();
        assert!(
            read_rows(&res)
                .unwrap_err()
                .to_string()
                .contains("no `rows`")
        );
        assert!(run(&[]).is_err());
    }
}
