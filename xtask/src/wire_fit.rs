//! `cargo xtask wire-fit`: the table of the capacitance per um of signal wires by Steiner
//! length (`crates/sc-timing/data/wire_c_<kit>.json`, read by `sc_timing::wire::c_table`),
//! fitted to the extraction of routed runs.
//!
//! Each run is a folder with three tab-separated tables of one routed design, by net name:
//! `st_stats.tsv` (the Steiner estimate: `net`, `cap_ff`), `ex_stats.tsv` (the extraction of
//! the routed design: `net`, `cap_ff`) and `nets.tsv` (`net`, `clock`). The Steiner length of a
//! net is its estimated capacitance over the unit capacitance the estimate used. Only data nets
//! (`clock` 0) are binned; a net missing from a table is left out. Per bin the rate is the sum of
//! the extracted capacitance over the sum of the Steiner length, pooled over the runs, and the
//! anchor is the length-weighted mean Steiner length. Every row keeps the numbers of each run it
//! was pooled from, with the design and the commit of the run.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Args;
use serde_json::{Value, json};

/// The default bin edges in um: the bins of the design page.
const EDGES: [f64; 4] = [10.0, 30.0, 100.0, 300.0];

/// The options of the command.
#[derive(Args, Debug)]
pub struct Options {
    /// A routed run, `design:commit:folder`; give it once per run.
    #[arg(long = "run", required = true, value_name = "DESIGN:COMMIT:FOLDER")]
    pub runs: Vec<String>,
    /// The capacitance per um of the Steiner estimate of the runs, in fF (it turns the
    /// estimated capacitance of a net into its Steiner length).
    #[arg(long)]
    pub steiner_c_ff_per_um: f64,
    /// The kit: a library whose name starts with this text uses the table.
    #[arg(long)]
    pub library: String,
    /// How the nets were routed and extracted, recorded in the table.
    #[arg(long)]
    pub extraction: String,
    /// The bin edges in um, comma separated, increasing.
    #[arg(long, value_delimiter = ',', default_values_t = EDGES)]
    pub edges: Vec<f64>,
    /// The table to write.
    #[arg(long)]
    pub out: PathBuf,
}

/// The data nets of one run: Steiner length in um and extracted capacitance in fF.
#[derive(Debug, PartialEq)]
pub struct Run {
    /// The design.
    pub design: String,
    /// The commit of the flow that made it.
    pub commit: String,
    /// `(Steiner length, extracted capacitance)` per data net, in table order.
    pub nets: Vec<(f64, f64)>,
}

/// The value of the column `col` of each row of a tab-separated table, by net name.
fn column<'a>(text: &'a str, col: &str, what: &str) -> Result<BTreeMap<String, &'a str>> {
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().unwrap_or("").split('\t').collect();
    let at = |name: &str| {
        head.iter()
            .position(|h| *h == name)
            .with_context(|| format!("{what}: no column `{name}`"))
    };
    let (net, c) = (at("net")?, at(col)?);
    let mut map = BTreeMap::new();
    for (i, line) in lines.enumerate() {
        let f: Vec<&str> = line.split('\t').collect();
        let (Some(n), Some(v)) = (f.get(net), f.get(c)) else {
            bail!("{what}: line {} has too few columns", i + 2);
        };
        map.insert(n.replace('\\', ""), *v);
    }
    Ok(map)
}

/// The data nets of a run from the text of its three tables.
///
/// # Errors
/// A missing column or a value that is not a number.
pub fn read_run(
    design: &str,
    commit: &str,
    steiner: &str,
    extracted: &str,
    nets: &str,
    steiner_c_ff_per_um: f64,
) -> Result<Run> {
    let st = column(steiner, "cap_ff", "st_stats.tsv")?;
    let ex = column(extracted, "cap_ff", "ex_stats.tsv")?;
    let clock = column(nets, "clock", "nets.tsv")?;
    let num = |s: &str, what: &str, net: &str| {
        s.parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .with_context(|| format!("{what} of net `{net}` is not a number: `{s}`"))
    };
    let mut out = Vec::new();
    for (net, kind) in &clock {
        if *kind != "0" {
            continue;
        }
        let (Some(s), Some(e)) = (st.get(net), ex.get(net)) else {
            continue;
        };
        out.push((
            num(s, "the Steiner capacitance", net)? / steiner_c_ff_per_um,
            num(e, "the extracted capacitance", net)?,
        ));
    }
    Ok(Run {
        design: design.to_owned(),
        commit: commit.to_owned(),
        nets: out,
    })
}

/// The table over `runs` with the bin edges `edges`.
///
/// # Errors
/// Edges that are not positive and increasing, or a bin with no net (it has no rate).
pub fn fit(
    runs: &[Run],
    edges: &[f64],
    library: &str,
    extraction: &str,
    steiner_c_ff_per_um: f64,
) -> Result<Value> {
    if edges.iter().any(|e| e.is_nan() || *e <= 0.0) || edges.windows(2).any(|w| w[0] >= w[1]) {
        bail!("the edges must be positive and increasing");
    }
    let bins = edges.len() + 1;
    // Per bin and run: nets, length, length squared, capacitance.
    let mut acc = vec![vec![[0.0_f64; 4]; runs.len()]; bins];
    for (r, run) in runs.iter().enumerate() {
        for &(len, c) in &run.nets {
            let b = edges.partition_point(|e| *e <= len);
            let a = &mut acc[b][r];
            a[0] += 1.0;
            a[1] += len;
            a[2] += len * len;
            a[3] += c;
        }
    }
    let mut rows = Vec::new();
    for (b, per_run) in acc.iter().enumerate() {
        let sum = |k: usize| per_run.iter().map(|a| a[k]).sum::<f64>();
        if sum(0) == 0.0 || sum(1) <= 0.0 {
            bail!("bin {b} has no net with a length; widen it or add a run");
        }
        let detail: Vec<Value> = per_run
            .iter()
            .zip(runs)
            .map(|(a, run)| {
                json!({
                    "design": run.design,
                    "commit": run.commit,
                    "nets": a[0],
                    "steiner_um": a[1],
                    "extracted_c_ff": a[3],
                })
            })
            .collect();
        rows.push(json!({
            "lo_um": if b == 0 { 0.0 } else { edges[b - 1] },
            "hi_um": edges.get(b),
            "anchor_um": sum(2) / sum(1),
            "c_ff_per_um": sum(3) / sum(1),
            "nets": sum(0),
            "steiner_um": sum(1),
            "extracted_c_ff": sum(3),
            "runs": detail,
        }));
    }
    Ok(json!({
        "library": library,
        "unit": "fF per um of Steiner length, data nets",
        "extraction": extraction,
        "steiner_c_ff_per_um": steiner_c_ff_per_um,
        "rows": rows,
    }))
}

/// Runs the command.
///
/// # Errors
/// An unreadable table, a bad option, or a bin with no net.
pub fn run(opt: &Options) -> Result<()> {
    let mut runs = Vec::new();
    for spec in &opt.runs {
        let mut p = spec.splitn(3, ':');
        let (Some(design), Some(commit), Some(dir)) = (p.next(), p.next(), p.next()) else {
            bail!("`--run {spec}`: expected DESIGN:COMMIT:FOLDER");
        };
        let read = |name: &str| {
            let path = Path::new(dir).join(name);
            std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))
        };
        runs.push(read_run(
            design,
            commit,
            &read("st_stats.tsv")?,
            &read("ex_stats.tsv")?,
            &read("nets.tsv")?,
            opt.steiner_c_ff_per_um,
        )?);
    }
    let table = fit(
        &runs,
        &opt.edges,
        &opt.library,
        &opt.extraction,
        opt.steiner_c_ff_per_um,
    )?;
    let mut text = serde_json::to_string_pretty(&table)?;
    text.push('\n');
    std::fs::write(&opt.out, text).with_context(|| format!("write {}", opt.out.display()))?;
    for r in table["rows"].as_array().into_iter().flatten() {
        println!(
            "{:>6} to {:<6} nets {:>7}  anchor {:>8.2} um  {:.4} fF/um",
            r["lo_um"],
            r["hi_um"]
                .as_f64()
                .map_or("inf".to_owned(), |v| v.to_string()),
            r["nets"],
            r["anchor_um"].as_f64().unwrap_or(f64::NAN),
            r["c_ff_per_um"].as_f64().unwrap_or(f64::NAN),
        );
    }
    println!("wrote {}", opt.out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const ST: &str = "net\tcap_ff\n\\a\t2.0\nb\t10.0\nc\t4.0\nclk\t5.0\nd\t1.0\n";
    const EX: &str = "net\tcap_ff\na\t1.0\nb\t3.0\nc\t0.7\nclk\t9.0\n";
    const NETS: &str = "net\tclock\ta\t0\nnet\tclock\n";

    fn nets() -> String {
        "net\tclock\na\t0\nb\t0\nc\t0\nclk\t1\nd\t0\n".to_owned()
    }

    #[test]
    fn a_run_has_its_data_nets_with_both_tables_and_the_steiner_length() {
        let _ = NETS;
        let r = read_run("d", "c0", ST, EX, &nets(), 0.5).unwrap();
        // Steiner length is the estimated capacitance over 0.5; `d` has no extraction, `clk` is
        // a clock net.
        assert_eq!(r.nets, [(4.0, 1.0), (20.0, 3.0), (8.0, 0.7)]);
    }

    #[test]
    fn the_rows_pool_the_runs_and_anchor_at_the_length_weighted_mean() {
        let r = read_run("d", "c0", ST, EX, &nets(), 0.5).unwrap();
        let t = fit(&[r], &[10.0], "kit", "x", 0.5).unwrap();
        let rows = t["rows"].as_array().unwrap();
        // Below 10 um: lengths 4 and 8, capacitance 1.7.
        assert_eq!(rows[0]["nets"], 2.0);
        assert!((rows[0]["c_ff_per_um"].as_f64().unwrap() - 1.7 / 12.0).abs() < 1e-12);
        assert!((rows[0]["anchor_um"].as_f64().unwrap() - 80.0 / 12.0).abs() < 1e-12);
        // At or above 10 um: the net of 20 um.
        assert_eq!(rows[1]["c_ff_per_um"], 0.15);
        assert_eq!(rows[1]["runs"][0]["design"], "d");
        assert_eq!(rows[1]["runs"][0]["commit"], "c0");
    }

    #[test]
    fn an_empty_bin_and_bad_edges_are_errors() {
        let r = read_run("d", "c0", ST, EX, &nets(), 0.5).unwrap();
        let e = fit(&[r], &[10.0, 100.0], "kit", "x", 0.5).unwrap_err();
        assert!(e.to_string().contains("bin 2 has no net"), "{e}");
        let e = fit(&[], &[10.0, 5.0], "kit", "x", 0.5).unwrap_err();
        assert!(e.to_string().contains("increasing"), "{e}");
    }

    #[test]
    fn a_missing_column_is_named() {
        let e = read_run("d", "c0", "net\tx\n", EX, &nets(), 0.5).unwrap_err();
        assert!(e.to_string().contains("no column `cap_ff`"), "{e}");
    }
}
