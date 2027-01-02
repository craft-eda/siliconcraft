//! `cargo xtask wire-fit`: the wire data of a kit for the estimate of placed nets
//! (`crates/sc-timing/data/wire_c_<kit>.json`, read by `sc_timing::wire::c_table` and
//! `sc_timing::wire::detour`), fitted to routed and extracted runs: for signal nets the detour
//! factor by sink count and the table of the capacitance per um by detoured Steiner length, and
//! for the nets of the clock network one capacitance per um of Steiner length.
//!
//! Each run is one tab-separated table of a routed design with a row per net and the columns
//! `net`, `clock` (1 for a net of the clock network), `port` (1 for a net with a port), `sinks`,
//! `steiner_um` (the length of the minimum Steiner tree of the estimate), `routed_um` (the
//! length of the routed wires of the net) and `c_ext` (the extracted capacitance in fF); a
//! column `fallback`, if there is one, is not 0 for a net whose extraction was not usable.
//! Other columns are not read. No net with a port, no net with a fallback and no net without a
//! sink is fitted. The detour factors and the table are fitted to the data nets, the clock row
//! to the clock nets.
//!
//! The detour factor of a sink class is the sum of the routed length over the sum of the
//! Steiner length of its nets, pooled over the runs. The detoured length of a net is its
//! Steiner length times the factor of its class. The nets are then binned by detoured length;
//! per bin the rate is the sum of the extracted capacitance over the sum of the detoured
//! length, and the anchor is the length-weighted mean detoured length. The table is a rate per
//! um of detoured length, so the detour is not counted twice. Every row keeps the numbers of
//! each run it was pooled from, with the design and the commit of the run.
//!
//! The clock row (key `clock`) is the sum of the extracted capacitance of the clock nets over
//! the sum of their Steiner length, pooled over the runs: a rate per um of Steiner length, with
//! the detour in it, because the estimate gives a clock net no detour factor. Runs without a
//! clock net give no clock row. `--clock-only` fits this row alone and keeps the signal data of
//! the file `--out`, so the clock nets can come from other runs than the data nets; the row has
//! its own `extraction` and runs for that reason.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::Args;
use serde_json::{Value, json};

/// The default bin edges of the detoured length in um: the bins of the design page.
const EDGES: [f64; 4] = [10.0, 30.0, 100.0, 300.0];

/// The default lowest sink counts of the sink classes after the first: 1, 2 to 3, 4 to 8, 9 to
/// 16, 17 and more.
const SINK_EDGES: [u32; 4] = [2, 4, 9, 17];

/// The options of the command.
#[derive(Args, Debug)]
pub struct Options {
    /// A routed run, `design:commit:file`, the file its table of nets; give it once per run.
    #[arg(long = "run", required = true, value_name = "DESIGN:COMMIT:FILE")]
    pub runs: Vec<String>,
    /// The kit: a library whose name starts with this text uses the file.
    #[arg(long)]
    pub library: String,
    /// How the nets were routed and extracted, recorded in the file.
    #[arg(long)]
    pub extraction: String,
    /// The bin edges of the detoured length in um, comma separated, increasing.
    #[arg(long, value_delimiter = ',', default_values_t = EDGES)]
    pub edges: Vec<f64>,
    /// The lowest sink count of each sink class after the first, comma separated, increasing,
    /// above 1.
    #[arg(long, value_delimiter = ',', default_values_t = SINK_EDGES)]
    pub sink_edges: Vec<u32>,
    /// Fit the clock row alone and put it into the file `--out`, which keeps its signal data.
    #[arg(long)]
    pub clock_only: bool,
    /// The file to write.
    #[arg(long)]
    pub out: PathBuf,
}

/// The `unit` text of a file.
const UNIT: &str = "detour: routed length over Steiner length by sink count; rows: fF per um of detoured Steiner length; data nets";

/// What a file with a clock row adds to [`UNIT`].
const UNIT_CLOCK: &str = "; clock: fF per um of Steiner length, clock nets";

/// One net of a run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Net {
    /// The number of sinks.
    pub sinks: u32,
    /// The length of the minimum Steiner tree in um.
    pub steiner_um: f64,
    /// The routed length in um.
    pub routed_um: f64,
    /// The extracted capacitance in fF.
    pub c_ext_ff: f64,
}

/// The nets of one run.
#[derive(Debug, PartialEq)]
pub struct Run {
    /// The design.
    pub design: String,
    /// The commit of the flow that made it.
    pub commit: String,
    /// The data nets, in table order.
    pub nets: Vec<Net>,
    /// The nets of the clock network, in table order.
    pub clock: Vec<Net>,
}

/// The nets of a run from the text of its table.
///
/// # Errors
/// A missing column, a line with too few columns or a value that is not a number.
pub fn read_run(design: &str, commit: &str, text: &str) -> Result<Run> {
    let mut lines = text.lines();
    let head: Vec<&str> = lines.next().unwrap_or("").split('\t').collect();
    let find = |name: &str| head.iter().position(|h| *h == name);
    let at = |name: &str| find(name).with_context(|| format!("{design}: no column `{name}`"));
    let (net, clock, port) = (at("net")?, at("clock")?, at("port")?);
    let (sinks, steiner, routed, c_ext) = (
        at("sinks")?,
        at("steiner_um")?,
        at("routed_um")?,
        at("c_ext")?,
    );
    let fallback = find("fallback");
    let mut out = Vec::new();
    let mut clocks = Vec::new();
    for (i, line) in lines.enumerate() {
        let f: Vec<&str> = line.split('\t').collect();
        let get = |col: usize| {
            f.get(col)
                .copied()
                .with_context(|| format!("{design}: line {} has too few columns", i + 2))
        };
        let name = get(net)?;
        let num = |col: usize, what: &str| -> Result<f64> {
            let s = get(col)?;
            s.parse::<f64>()
                .ok()
                .filter(|x| x.is_finite() && *x >= 0.0)
                .with_context(|| {
                    format!("{design}: {what} of net `{name}` is not a number of at least 0: `{s}`")
                })
        };
        let n = get(sinks)?;
        let n: u32 = n.parse().ok().with_context(|| {
            format!("{design}: the sink count of net `{name}` is not a whole number: `{n}`")
        })?;
        let skipped = fallback.map(get).transpose()?.is_some_and(|v| v != "0");
        let of_clock = get(clock)? != "0";
        if get(port)? != "0" || skipped || n == 0 {
            continue;
        }
        let list = if of_clock { &mut clocks } else { &mut out };
        list.push(Net {
            sinks: n,
            steiner_um: num(steiner, "the Steiner length")?,
            routed_um: num(routed, "the routed length")?,
            c_ext_ff: num(c_ext, "the extracted capacitance")?,
        });
    }
    Ok(Run {
        design: design.to_owned(),
        commit: commit.to_owned(),
        nets: out,
        clock: clocks,
    })
}

/// The clock row over the clock nets of `runs`, `None` when they have no length.
#[must_use]
pub fn clock_row(runs: &[Run], extraction: &str) -> Option<Value> {
    // Per run: nets, Steiner length, capacitance.
    let sums: Vec<[f64; 3]> = runs
        .iter()
        .map(|run| {
            run.clock.iter().fold([0.0; 3], |a, n| {
                [a[0] + 1.0, a[1] + n.steiner_um, a[2] + n.c_ext_ff]
            })
        })
        .collect();
    let sum = |k: usize| sums.iter().map(|a| a[k]).sum::<f64>();
    if sum(1) <= 0.0 {
        return None;
    }
    let detail: Vec<Value> = sums
        .iter()
        .zip(runs)
        .map(|(a, run)| {
            json!({
                "design": run.design,
                "commit": run.commit,
                "nets": a[0],
                "steiner_um": a[1],
                "extracted_c_ff": a[2],
            })
        })
        .collect();
    Some(json!({
        "c_ff_per_um": sum(2) / sum(1),
        "nets": sum(0),
        "steiner_um": sum(1),
        "extracted_c_ff": sum(2),
        "extraction": extraction,
        "runs": detail,
    }))
}

/// The kit file `file` with the clock row fitted to `runs`, its signal data as they are.
///
/// # Errors
/// A file of another library than `library`, or runs without a clock net with a length.
pub fn with_clock_row(
    mut file: Value,
    runs: &[Run],
    library: &str,
    extraction: &str,
) -> Result<Value> {
    if file["library"] != library {
        bail!(
            "the file is of the library {}, not `{library}`",
            file["library"]
        );
    }
    let Some(row) = clock_row(runs, extraction) else {
        bail!("the runs have no clock net with a length");
    };
    file["unit"] = format!("{UNIT}{UNIT_CLOCK}").into();
    file["clock"] = row;
    Ok(file)
}

/// The file of a kit over `runs`: the detour factors of the sink classes cut at `sink_edges`,
/// the capacitance table with the bin edges `edges` of the detoured length and, when the runs
/// have clock nets, the clock row.
///
/// # Errors
/// Edges that are not positive and increasing, sink edges that are not above 1 and increasing,
/// or a class or bin with no length (it has no factor or rate).
pub fn fit(
    runs: &[Run],
    edges: &[f64],
    sink_edges: &[u32],
    library: &str,
    extraction: &str,
) -> Result<Value> {
    if edges.iter().any(|e| e.is_nan() || *e <= 0.0) || edges.windows(2).any(|w| w[0] >= w[1]) {
        bail!("the edges must be positive and increasing");
    }
    if sink_edges.first().is_some_and(|e| *e < 2) || sink_edges.windows(2).any(|w| w[0] >= w[1]) {
        bail!("the sink edges must be above 1 and increasing");
    }
    let class = |n: &Net| sink_edges.partition_point(|e| *e <= n.sinks);
    // Per sink class and run: nets, Steiner length, routed length.
    let mut by_sinks = vec![vec![[0.0_f64; 3]; runs.len()]; sink_edges.len() + 1];
    for (r, run) in runs.iter().enumerate() {
        for n in &run.nets {
            let a = &mut by_sinks[class(n)][r];
            a[0] += 1.0;
            a[1] += n.steiner_um;
            a[2] += n.routed_um;
        }
    }
    let mut factors = Vec::new();
    let mut detour = Vec::new();
    for (k, per_run) in by_sinks.iter().enumerate() {
        let sum = |i: usize| per_run.iter().map(|a| a[i]).sum::<f64>();
        let lo = if k == 0 { 1 } else { sink_edges[k - 1] };
        if sum(1) <= 0.0 || sum(2) <= 0.0 {
            bail!("the sink class from {lo} sinks has no net with a length; widen it or add a run");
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
                    "routed_um": a[2],
                })
            })
            .collect();
        factors.push(sum(2) / sum(1));
        detour.push(json!({
            "sinks": lo,
            "to_sinks": sink_edges.get(k).map(|e| e - 1),
            "factor": sum(2) / sum(1),
            "nets": sum(0),
            "steiner_um": sum(1),
            "routed_um": sum(2),
            "runs": detail,
        }));
    }
    // Per length bin and run: nets, detoured length, its square, capacitance.
    let mut acc = vec![vec![[0.0_f64; 4]; runs.len()]; edges.len() + 1];
    for (r, run) in runs.iter().enumerate() {
        for n in &run.nets {
            let len = n.steiner_um * factors[class(n)];
            let a = &mut acc[edges.partition_point(|e| *e <= len)][r];
            a[0] += 1.0;
            a[1] += len;
            a[2] += len * len;
            a[3] += n.c_ext_ff;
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
                    "detoured_um": a[1],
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
            "detoured_um": sum(1),
            "extracted_c_ff": sum(3),
            "runs": detail,
        }));
    }
    let file = json!({
        "library": library,
        "unit": UNIT,
        "extraction": extraction,
        "detour": detour,
        "rows": rows,
    });
    if clock_row(runs, extraction).is_none() {
        return Ok(file);
    }
    with_clock_row(file, runs, library, extraction)
}

/// Runs the command.
///
/// # Errors
/// An unreadable table, a bad option, a class or bin with no net, or `--clock-only` with no
/// readable file or no clock net.
pub fn run(opt: &Options) -> Result<()> {
    let mut runs = Vec::new();
    for spec in &opt.runs {
        let mut p = spec.splitn(3, ':');
        let (Some(design), Some(commit), Some(file)) = (p.next(), p.next(), p.next()) else {
            bail!("`--run {spec}`: expected DESIGN:COMMIT:FILE");
        };
        let text =
            std::fs::read_to_string(Path::new(file)).with_context(|| format!("read {file}"))?;
        runs.push(read_run(design, commit, &text)?);
    }
    let table = if opt.clock_only {
        let text = std::fs::read_to_string(&opt.out)
            .with_context(|| format!("read {}", opt.out.display()))?;
        let file =
            serde_json::from_str(&text).with_context(|| format!("parse {}", opt.out.display()))?;
        with_clock_row(file, &runs, &opt.library, &opt.extraction)?
    } else {
        fit(
            &runs,
            &opt.edges,
            &opt.sink_edges,
            &opt.library,
            &opt.extraction,
        )?
    };
    let mut text = serde_json::to_string_pretty(&table)?;
    text.push('\n');
    std::fs::write(&opt.out, text).with_context(|| format!("write {}", opt.out.display()))?;
    let or_more = |v: &Value| v.as_f64().map_or("more".to_owned(), |v| v.to_string());
    for r in table["detour"].as_array().into_iter().flatten() {
        println!(
            "{:>6} to {:<6} sinks  nets {:>7}  routed over Steiner length {:.4}",
            r["sinks"],
            or_more(&r["to_sinks"]),
            r["nets"],
            r["factor"].as_f64().unwrap_or(f64::NAN),
        );
    }
    for r in table["rows"].as_array().into_iter().flatten() {
        println!(
            "{:>6} to {:<6} um     nets {:>7}  anchor {:>8.2} um  {:.4} fF/um",
            r["lo_um"],
            or_more(&r["hi_um"]),
            r["nets"],
            r["anchor_um"].as_f64().unwrap_or(f64::NAN),
            r["c_ff_per_um"].as_f64().unwrap_or(f64::NAN),
        );
    }
    match table.get("clock") {
        Some(c) => println!(
            "clock nets            nets {:>7}  {:.4} fF/um of Steiner length",
            c["nets"],
            c["c_ff_per_um"].as_f64().unwrap_or(f64::NAN),
        ),
        None => println!("no clock net with a length in the runs: no clock row"),
    }
    println!("wrote {}", opt.out.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Three data nets and a clock net; a port net, a net with a fallback and a net without a
    /// sink are left out.
    const NETS: &str = "net\tclock\tport\tsinks\tsteiner_um\trouted_um\tc_ext\tfallback\tother\n\
        a\t0\t0\t1\t4.0\t3.0\t1.0\t0\tx\n\
        b\t0\t0\t1\t16.0\t15.0\t3.0\t0\tx\n\
        c\t0\t0\t3\t20.0\t24.0\t6.0\t0\tx\n\
        clk\t1\t0\t5\t50.0\t60.0\t9.0\t0\tx\n\
        in\t0\t1\t1\t5.0\t5.0\t1.0\t0\tx\n\
        bad\t0\t0\t2\t7.0\t9.0\t2.0\t1\tx\n\
        open\t0\t0\t0\t0.0\t1.0\t0.1\t0\tx\n";

    fn net(sinks: u32, steiner_um: f64, routed_um: f64, c_ext_ff: f64) -> Net {
        Net {
            sinks,
            steiner_um,
            routed_um,
            c_ext_ff,
        }
    }

    #[test]
    fn a_run_has_its_data_nets_and_its_clock_nets_apart() {
        let r = read_run("d", "c0", NETS).unwrap();
        assert_eq!(
            r.nets,
            [
                net(1, 4.0, 3.0, 1.0),
                net(1, 16.0, 15.0, 3.0),
                net(3, 20.0, 24.0, 6.0)
            ]
        );
        assert_eq!(r.clock, [net(5, 50.0, 60.0, 9.0)]);
        // Without the column `fallback` the net `bad` is a data net.
        let lines: Vec<String> = NETS
            .lines()
            .map(|l| {
                let f: Vec<&str> = l.split('\t').collect();
                format!("{}\t{}", f[..7].join("\t"), f[8])
            })
            .collect();
        let no_fallback = lines.join("\n");
        assert_eq!(read_run("d", "c0", &no_fallback).unwrap().nets.len(), 4);
    }

    #[test]
    fn the_factor_of_a_sink_class_is_routed_over_steiner_length_pooled_over_the_runs() {
        let a = read_run("d", "c0", NETS).unwrap();
        let b = Run {
            design: "e".to_owned(),
            commit: "c1".to_owned(),
            nets: vec![net(1, 20.0, 20.0, 4.0), net(2, 10.0, 12.0, 2.5)],
            clock: Vec::new(),
        };
        let t = fit(&[a, b], &[10.0], &[2], "kit", "x").unwrap();
        let d = t["detour"].as_array().unwrap();
        assert_eq!(d.len(), 2);
        // One sink: Steiner 4 + 16 + 20, routed 3 + 15 + 20.
        assert_eq!(
            (d[0]["sinks"].as_u64(), d[0]["to_sinks"].as_u64()),
            (Some(1), Some(1))
        );
        assert_eq!(d[0]["factor"], 38.0 / 40.0);
        assert_eq!(d[0]["nets"], 3.0);
        assert_eq!(d[0]["runs"][1]["design"], "e");
        assert_eq!(d[0]["runs"][1]["routed_um"], 20.0);
        // Two sinks and more: Steiner 20 + 10, routed 24 + 12.
        assert_eq!(d[1]["sinks"], 2);
        assert!(d[1]["to_sinks"].is_null());
        assert_eq!(d[1]["factor"], 36.0 / 30.0);
        assert_eq!(d[1]["runs"][0]["commit"], "c0");
    }

    #[test]
    fn the_rows_are_rates_per_um_of_detoured_length() {
        let r = read_run("d", "c0", NETS).unwrap();
        let t = fit(&[r], &[10.0], &[2], "kit", "x").unwrap();
        // Factors: one sink 18 / 20 = 0.9, three sinks 24 / 20 = 1.2. Detoured lengths: 3.6,
        // 14.4 and 24.
        let rows = t["rows"].as_array().unwrap();
        assert_eq!(rows[0]["nets"], 1.0);
        assert!((rows[0]["c_ff_per_um"].as_f64().unwrap() - 1.0 / 3.6).abs() < 1e-12);
        assert!((rows[0]["anchor_um"].as_f64().unwrap() - 3.6).abs() < 1e-12);
        assert_eq!(rows[1]["nets"], 2.0);
        assert!((rows[1]["detoured_um"].as_f64().unwrap() - 38.4).abs() < 1e-12);
        assert!((rows[1]["c_ff_per_um"].as_f64().unwrap() - 9.0 / 38.4).abs() < 1e-12);
        let anchor = (14.4 * 14.4 + 24.0 * 24.0) / 38.4;
        assert!((rows[1]["anchor_um"].as_f64().unwrap() - anchor).abs() < 1e-12);
        assert_eq!(rows[1]["runs"][0]["design"], "d");
        assert_eq!(t["library"], "kit");
        // The estimate gives back the extracted sum: rate times detoured length over the bins.
        let total: f64 = rows
            .iter()
            .map(|r| r["c_ff_per_um"].as_f64().unwrap() * r["detoured_um"].as_f64().unwrap())
            .sum();
        assert!((total - 10.0).abs() < 1e-12, "{total}");
    }

    /// The clock row is the extracted capacitance over the Steiner length (not the routed or the
    /// detoured one), pooled over the runs, and leaves the signal data as they are.
    #[test]
    fn the_clock_row_is_the_pooled_rate_per_um_of_steiner_length() {
        let a = read_run("d", "c0", NETS).unwrap();
        let b = Run {
            design: "e".to_owned(),
            commit: "c1".to_owned(),
            nets: Vec::new(),
            clock: vec![net(1, 100.0, 90.0, 30.0), net(2, 50.0, 70.0, 11.0)],
        };
        let t = fit(&[a, b], &[10.0], &[2], "kit", "x").unwrap();
        let c = &t["clock"];
        assert_eq!(c["c_ff_per_um"], 50.0 / 200.0);
        assert_eq!((&c["nets"], &c["steiner_um"]), (&json!(3.0), &json!(200.0)));
        assert_eq!(c["extraction"], "x");
        assert_eq!(c["runs"][0]["commit"], "c0");
        assert_eq!(c["runs"][1]["extracted_c_ff"], 41.0);
        assert!(
            t["unit"]
                .as_str()
                .unwrap()
                .ends_with("Steiner length, clock nets")
        );
        // The same data nets without a clock net: the same signal data and no clock row.
        let only_data = Run {
            clock: Vec::new(),
            ..read_run("d", "c0", NETS).unwrap()
        };
        let bare = fit(&[only_data], &[10.0], &[2], "kit", "x").unwrap();
        assert!(bare.get("clock").is_none() && bare["unit"] == UNIT);
        let full = fit(
            &[read_run("d", "c0", NETS).unwrap()],
            &[10.0],
            &[2],
            "kit",
            "x",
        )
        .unwrap();
        assert_eq!(
            (&bare["rows"], &bare["detour"]),
            (&full["rows"], &full["detour"])
        );
    }

    #[test]
    fn the_clock_row_alone_keeps_the_signal_data_of_the_file() {
        let run = || read_run("d", "c0", NETS).unwrap();
        let old = fit(&[run()], &[10.0], &[2], "kit", "x").unwrap();
        let mut other = run();
        other.clock = vec![net(4, 10.0, 11.0, 3.0)];
        let new = with_clock_row(old.clone(), &[other], "kit", "y").unwrap();
        assert_eq!(new["clock"]["c_ff_per_um"], 0.3);
        assert_eq!(
            (&new["clock"]["extraction"], &new["extraction"]),
            (&json!("y"), &json!("x"))
        );
        for key in ["library", "unit", "detour", "rows"] {
            assert_eq!(new[key], old[key], "{key}");
        }
        let e = with_clock_row(old.clone(), &[run()], "kit2", "y").unwrap_err();
        assert!(
            e.to_string()
                .contains("the file is of the library \"kit\", not `kit2`"),
            "{e}"
        );
        let mut none = run();
        none.clock.clear();
        let e = with_clock_row(old, &[none], "kit", "y").unwrap_err();
        assert!(e.to_string().contains("no clock net with a length"), "{e}");
    }

    #[test]
    fn an_empty_class_or_bin_and_bad_edges_are_errors() {
        let r = || read_run("d", "c0", NETS).unwrap();
        let e = fit(&[r()], &[10.0, 100.0], &[2], "kit", "x").unwrap_err();
        assert!(e.to_string().contains("bin 2 has no net"), "{e}");
        let e = fit(&[r()], &[10.0], &[2, 9], "kit", "x").unwrap_err();
        assert!(
            e.to_string()
                .contains("the sink class from 9 sinks has no net"),
            "{e}"
        );
        let e = fit(&[], &[10.0, 5.0], &[2], "kit", "x").unwrap_err();
        assert!(
            e.to_string()
                .contains("edges must be positive and increasing"),
            "{e}"
        );
        for bad in [vec![1], vec![4, 4]] {
            let e = fit(&[r()], &[10.0], &bad, "kit", "x").unwrap_err();
            assert!(e.to_string().contains("sink edges must be above 1"), "{e}");
        }
    }

    #[test]
    fn a_missing_column_and_a_bad_value_are_named() {
        let e = read_run("d", "c0", "net\tclock\tport\tsinks\tsteiner_um\tc_ext\n").unwrap_err();
        assert!(e.to_string().contains("d: no column `routed_um`"), "{e}");
        let head = "net\tclock\tport\tsinks\tsteiner_um\trouted_um\tc_ext\n";
        let e = read_run("d", "c0", &format!("{head}a\t0\t0\t1\tx\t1\t1\n")).unwrap_err();
        assert!(
            e.to_string()
                .contains("the Steiner length of net `a` is not a number of at least 0: `x`"),
            "{e}"
        );
        let e = read_run("d", "c0", &format!("{head}a\t0\t0\t1.5\t1\t1\t1\n")).unwrap_err();
        assert!(e.to_string().contains("sink count of net `a`"), "{e}");
        let e = read_run("d", "c0", &format!("{head}a\t0\t0\n")).unwrap_err();
        assert!(e.to_string().contains("line 2 has too few columns"), "{e}");
    }
}
