//! `bench arith --trees`: the isolated bench of the counter trees. Each tree of
//! `sc_synth::tree_row::TreeKind` (the Dadda tree of the table, the tree of `sc_synth::tdm`
//! planned from the arrival times and the delays of the full and half adder cells of the
//! library, and a Wallace tree with arrival ordering, a row of the bench only) reduces a matrix
//! to two rows alone in a Bit IR module, checked against the integer sum of its terms, covered
//! for delay by the region cover of the mapper with the inputs at their arrival (the M1 cell
//! line at the default `timing.gain_target`, no wire, the sky130 kit library with the `dont_use`
//! of `bench/reference/synth.toml`). Two tables: equal arrivals (the `n` by `n` array at every
//! width) and skewed arrivals (a sum of eight rows with one row late, and the array plus a late
//! addend, late by 1 to 4 times the delay of a full adder from its slowest pin, at 16 and 32
//! bits). It prints them and writes the rows as JSON to `target/bench/arith/trees.json` (or
//! `--out`). Not part of CI; the unit tests are.

use std::path::Path;

use anyhow::{Result, anyhow};
use sc_synth::tdm::CounterModel;
use sc_synth::tree_row::{Case, TreeKind, tree_row};
use sc_synth::{CellLine, CutRank, DontUse, Fs, MapOpts, MatchLib, RegionRun, Relax};
use serde::Serialize;

use crate::arith_bench::{Opts, ps};

/// The widths of the skewed rows.
const SKEW_WIDTHS: [usize; 2] = [16, 32];
/// How many full adder delays the late operand is late by.
const SKEWS: [u64; 4] = [1, 2, 3, 4];

/// One JSON row.
#[derive(Serialize)]
struct Row {
    case: String,
    /// The width of the case.
    width: usize,
    /// The lateness of the late operand in counter delays (0 for equal arrivals).
    late_counters: u64,
    tree: &'static str,
    full_adders: usize,
    half_adders: usize,
    counter_levels: u32,
    aig_levels: u32,
    fanout_max: u32,
    /// The latest output of the tree in the counter delays of the library, in ps.
    model_ps: f64,
    /// The latest output of the delay cover, in ps.
    delay_ps: f64,
    area_um2: f64,
    cells: usize,
    patterns: u64,
    /// The delay and area of this row over the Dadda row of the same case.
    delay_vs_dadda: f64,
    area_vs_dadda: f64,
}

/// The case list: (case, width, late counters).
fn cases(widths: &[usize], step: Fs) -> Vec<(Case, usize, u64)> {
    let mut out: Vec<(Case, usize, u64)> =
        widths.iter().map(|w| (Case::array(*w), *w, 0)).collect();
    for w in SKEW_WIDTHS {
        for k in SKEWS {
            let late = step * i64::try_from(k).unwrap_or(1);
            out.push((Case::rows(8, w, late), w, k));
        }
    }
    for w in SKEW_WIDTHS {
        for k in SKEWS {
            let late = step * i64::try_from(k).unwrap_or(1);
            out.push((Case::product_plus(w, late), w, k));
        }
    }
    out
}

/// Puts the ratios to the Dadda row of each case into the rows.
fn add_ratios(rows: &mut [Row]) {
    let base: Vec<(String, f64, f64)> = rows
        .iter()
        .filter(|r| r.tree == TreeKind::Dadda.name())
        .map(|r| {
            (
                format!("{}/{}", r.case, r.late_counters),
                r.delay_ps,
                r.area_um2,
            )
        })
        .collect();
    for r in rows.iter_mut() {
        let key = format!("{}/{}", r.case, r.late_counters);
        if let Some((_, d, a)) = base.iter().find(|b| b.0 == key) {
            r.delay_vs_dadda = r.delay_ps / d;
            r.area_vs_dadda = r.area_um2 / a;
        }
    }
}

/// Prints one table.
fn print_table(title: &str, rows: &[&Row]) {
    println!("{title}");
    println!(
        "{:>10} {:>5} {:>8} {:>5} {:>5} {:>6} {:>5} {:>9} {:>9} {:>10} {:>6} {:>8} {:>8}",
        "case",
        "late",
        "tree",
        "fa",
        "ha",
        "levels",
        "aig",
        "model_ps",
        "delay_ps",
        "area_um2",
        "cells",
        "d/dadda",
        "a/dadda"
    );
    for r in rows {
        println!(
            "{:>10} {:>5} {:>8} {:>5} {:>5} {:>6} {:>5} {:>9.1} {:>9.1} {:>10.1} {:>6} {:>8.3} {:>8.3}",
            r.case,
            r.late_counters,
            r.tree,
            r.full_adders,
            r.half_adders,
            r.counter_levels,
            r.aig_levels,
            r.model_ps,
            r.delay_ps,
            r.area_um2,
            r.cells,
            r.delay_vs_dadda,
            r.area_vs_dadda,
        );
    }
}

/// Runs the tree bench.
///
/// # Errors
/// When the library cannot be built or loaded, a tree is not the sum, or a cover fails.
pub(crate) fn run(root: &Path, opts: &Opts) -> Result<()> {
    let (libs, dont_use_list) = crate::arith_bench::library(root)?;
    let dont_use = DontUse::new(&dont_use_list)
        .map_err(|d| anyhow!("the dont_use list: {:?}", d.first().map(|x| &x.message)))?;
    let lib = MatchLib::new(&libs, &dont_use)
        .map_err(|d| anyhow!("the usable library: {:?}", d.first().map(|x| &x.message)))?;
    let model = CounterModel::from_lib(&lib)
        .ok_or_else(|| anyhow!("the library has no full adder and half adder cell"))?;
    let gain = sc_timing::TimingKnobs::default().gain_target;
    let line = CellLine::new(&libs, &lib, gain, true);
    let wire = sc_synth::timing::NoWire;
    let run = RegionRun {
        model: &line,
        wire: &wire,
        rank: CutRank::Arrival { area_slot: true },
        relax: Relax::PerOutput,
        groups: true,
    };
    let mopts = MapOpts {
        multi_output: true,
        ..MapOpts::default()
    };
    // One counter delay: the sum of a full adder from its slowest pin.
    let step = Fs::try_from(model.fa[0][0]).unwrap_or(Fs::MAX);
    let list = cases(&opts.widths, step);
    let jobs: Vec<(usize, TreeKind)> = (0..list.len())
        .flat_map(|c| TreeKind::ALL.map(|k| (c, k)))
        .collect();
    let results: Vec<Result<sc_synth::tree_row::TreeRow, String>> =
        sc_kernel::run_at(opts.threads, || {
            sc_kernel::try_map(&jobs, |k, &(c, kind)| {
                Ok(
                    tree_row((&lib, &mopts, &run), &model, kind, &list[c].0, k as u64)
                        .map_err(|d| format!("{} {}", d.code().as_str(), d.message)),
                )
            })
        })
        .map_err(|d| anyhow!("{}", d.message))?
        .map_err(|d| anyhow!("{}", d.message))?;
    let mut rows: Vec<Row> = Vec::with_capacity(jobs.len());
    for (&(c, kind), r) in jobs.iter().zip(results) {
        let r = r.map_err(|e| anyhow!("{}, {}: {e}", list[c].0.name, kind.name()))?;
        rows.push(Row {
            case: r.case,
            width: list[c].1,
            late_counters: list[c].2,
            tree: kind.name(),
            full_adders: r.full,
            half_adders: r.half,
            counter_levels: r.counter_levels,
            aig_levels: r.aig_levels,
            fanout_max: r.fanout_max,
            model_ps: ps(r.model_fs),
            delay_ps: ps(r.delay_fs),
            area_um2: r.area_um2,
            cells: r.cells,
            patterns: r.patterns,
            delay_vs_dadda: 1.0,
            area_vs_dadda: 1.0,
        });
    }
    add_ratios(&mut rows);
    println!(
        "bench arith --trees: m1 = cell line at gain {gain}, no wire, sky130 hd; counter delays from the full adder and half adder cells; one counter delay = {:.1} ps",
        ps(step)
    );
    let equal: Vec<&Row> = rows.iter().filter(|r| r.late_counters == 0).collect();
    print_table("equal arrivals: the n by n array", &equal);
    for (name, prefix) in [
        ("an 8-row sum with one row late", "rows"),
        ("the array plus a late addend", "mac"),
    ] {
        let part: Vec<&Row> = rows
            .iter()
            .filter(|r| r.late_counters > 0 && r.case.starts_with(prefix))
            .collect();
        print_table(&format!("skewed arrivals: {name}"), &part);
    }
    let dir = opts
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/bench/arith"));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("trees.json");
    std::fs::write(&path, serde_json::to_string_pretty(&rows)?)?;
    println!("wrote {}", path.display());
    Ok(())
}
