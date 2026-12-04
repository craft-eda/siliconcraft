//! `bench arith --profiles`: the final adder built from an arrival profile
//! (`sc_synth::prefix_profile`, the enumeration of Roy et al. TCAD 2014 with the levels of Held and
//! Spirkl) against the regular forms of the catalogue, in the M1 cell line at the default
//! `timing.gain_target`, no wire, the sky130 kit library with the `dont_use` of
//! `bench/reference/synth.toml`. The time of one level is measured on the kit first: the delay of
//! one serial step of the cover (`sc_synth::adders::serial_step`, the ripple adders of 32 and 16
//! bits) over the two levels of a low operand. Per width (the final adder of the `n` by `n` array,
//! `2 n` bits), per profile (`flat`: equal arrivals; `array`: the output of the counter tree of
//! `sc_synth::tdm` on the array; `acc`: the same with a late addend of two full adder delays;
//! `late_msb`: the top quarter late by four full adder delays) and per fanout bound, the graphs of
//! the profile (`profile_graphs`: the size band within `Delta` of the least size at the least
//! feasible level bound and the next, for the bound and the halves of it, the first of each search
//! by the delay of the model; readers of a cell at most the bound, no wire track), every graph of
//! the catalogue within the same bounds, and the two corners that the bounds leave out (Sklansky,
//! Kogge-Stone). Every adder is checked against the sum (`sc_synth::adders::graph_row`) and
//! covered. The table has the best of the profile graphs alone against the best regular graph
//! within the bounds, as a ratio of delay and of area and as a win, an equal or a loss, and the
//! best of both. It prints the tables and writes `target/bench/arith/profiles.json` (or `--out`).
//! Not part of CI; the unit tests of the library are.

use std::path::Path;

use anyhow::{Result, anyhow};
use sc_synth::adders::graph_row;
use sc_synth::prefix::{AdderArch, PrefixGraph};
use sc_synth::prefix_profile::{
    Bounds, EPSILON, GateDelays, KEEP, LO_STEP, OFFERED, ProfileFault, arrival_levels, candidates,
    delay, leaves, output_levels,
};
use sc_synth::tdm::{CounterModel, TdmFault, plan};
use sc_synth::{CellLine, CutRank, DontUse, Fs, MapOpts, MatchDelay, MatchLib, RegionRun, Relax};
use serde::Serialize;

use crate::arith_bench::{Opts, ps};

/// The fanout bounds of the rows.
const BOUNDS: [usize; 2] = [8, 16];
/// The profiles of the rows.
const PROFILES: [&str; 4] = ["flat", "array", "acc", "late_msb"];

/// One JSON row.
#[derive(Serialize)]
struct Row {
    profile: &'static str,
    width: usize,
    fanout: usize,
    /// `built` (the graph of `choose`), `regular` (a catalogue graph within the bounds) or
    /// `corner` (Sklansky or Kogge-Stone, outside the bounds).
    kind: &'static str,
    form: String,
    delay_ps: f64,
    area_um2: f64,
    cells: usize,
    op_levels: u32,
    readers_max: usize,
    tracks: usize,
    /// The delay of the graph in the model of the builder (the gate delays of the library), ps.
    model_ps: f64,
    /// The level of the latest output at the arrival levels of the case ([`output_levels`]).
    level: u32,
    patterns: u64,
}

/// The arrival of the bits of each column of the final adder of the `n` by `n` array, `2 n`
/// columns, from the counter tree planned with the arrival times of `model`: the two operands.
fn tree_profile(n: usize, model: &CounterModel, late_acc: u64) -> (Vec<u64>, Vec<u64>) {
    let mut cols: Vec<Vec<u64>> = vec![Vec::new(); 2 * n];
    for i in 0..n {
        for j in 0..n {
            cols[i + j].push(0);
        }
    }
    if late_acc > 0 {
        for c in &mut cols {
            c.push(late_acc);
        }
    }
    let p = plan(&cols, model, TdmFault::None);
    let at = |c: usize, k: usize| {
        p.cols
            .get(c)
            .and_then(|s| s.get(k))
            .map_or(0, |&s| p.arrival[s as usize])
    };
    // A column with one signal left has a constant for the other operand: it arrives with the
    // first.
    let a: Vec<u64> = (0..2 * n).map(|c| at(c, 0)).collect();
    let b: Vec<u64> = (0..2 * n)
        .map(|c| {
            if p.cols.get(c).is_some_and(|s| s.len() > 1) {
                at(c, 1)
            } else {
                at(c, 0)
            }
        })
        .collect();
    (a, b)
}

/// The arrival of the two operands of the adder for a profile, in fs.
fn arrivals(profile: &str, width: usize, model: &CounterModel) -> (Vec<u64>, Vec<u64>) {
    let n = width / 2;
    let fa = model.fa[0][0];
    match profile {
        "array" => tree_profile(n, model, 0),
        "acc" => tree_profile(n, model, 2 * fa),
        "late_msb" => {
            let v: Vec<u64> = (0..2 * n)
                .map(|i| if i >= 2 * n - n / 2 { 4 * fa } else { 0 })
                .collect();
            (v.clone(), v)
        }
        _ => (vec![0; 2 * n], vec![0; 2 * n]),
    }
}

/// One graph to measure.
struct Job {
    profile: &'static str,
    width: usize,
    fanout: usize,
    kind: &'static str,
    form: String,
    graph: PrefixGraph,
    a: Vec<u64>,
    b: Vec<u64>,
    model_fs: u64,
    /// The arrival level of each bit.
    lv: Vec<u32>,
}

/// The level bounds above the least feasible one that the profile graphs are built for.
const EXTRA_LEVELS: u32 = 2;

fn jobs(widths: &[usize], model: &CounterModel, gd: &GateDelays, unit: u64) -> Vec<Job> {
    let mut out = Vec::new();
    for &w in widths {
        let w = (w / 2) * 2;
        for profile in PROFILES {
            let (a, b) = arrivals(profile, w, model);
            let arrive: Vec<u64> = a.iter().zip(&b).map(|(x, y)| *x.max(y)).collect();
            let lv = arrival_levels(&arrive, unit);
            for fanout in BOUNDS {
                let bounds = Bounds {
                    delays: gd,
                    fanout,
                    unit,
                    required: None,
                    extra_levels: EXTRA_LEVELS,
                    epsilon: EPSILON,
                    keep: KEEP,
                    offered: OFFERED,
                    fault: ProfileFault::None,
                };
                for c in candidates(&arrive, &bounds) {
                    let (kind, form) = match c.arch {
                        Some(arch) => ("regular", arch.name()),
                        None => ("profile", "enum".to_owned()),
                    };
                    out.push(Job {
                        profile,
                        width: w,
                        fanout,
                        kind,
                        form,
                        graph: c.graph,
                        a: a.clone(),
                        b: b.clone(),
                        model_fs: c.model,
                        lv: lv.clone(),
                    });
                }
                for arch in [AdderArch::Sklansky, AdderArch::KoggeStone] {
                    let g = arch.graph(w);
                    let real = leaves(&arrive, gd);
                    out.push(Job {
                        profile,
                        width: w,
                        fanout,
                        kind: "corner",
                        form: arch.name(),
                        model_fs: delay(&g, &real, gd),
                        graph: g,
                        a: a.clone(),
                        b: b.clone(),
                        lv: lv.clone(),
                    });
                }
            }
        }
    }
    out
}

/// The best (least delay, then area) row of a group of the given kinds.
fn best<'a>(rows: &[&'a Row], kinds: &[&str]) -> Option<&'a Row> {
    rows.iter()
        .copied()
        .filter(|r| kinds.contains(&r.kind))
        .min_by(|x, y| {
            x.delay_ps
                .total_cmp(&y.delay_ps)
                .then(x.area_um2.total_cmp(&y.area_um2))
        })
}

/// Prints the table: per case and bound the profile graph alone against the best regular graph
/// within the bounds, the best of both and the corners outside the bounds.
fn print_table(rows: &[Row]) {
    println!(
        "{:>9} {:>5} {:>3} | {:>14} {:>8} {:>8} {:>3} | {:>9} {:>8} {:>8} {:>3} | {:>7} {:>7} {:>7} | {:>7} | {:>8} {:>8}",
        "profile",
        "width",
        "F",
        "best regular",
        "ps",
        "um2",
        "lv",
        "profile",
        "ps",
        "um2",
        "lv",
        "d/reg",
        "a/reg",
        "result",
        "best/reg",
        "sklansky",
        "kogge"
    );
    let mut keys: Vec<(&str, usize, usize)> = rows
        .iter()
        .map(|r| (r.profile, r.width, r.fanout))
        .collect();
    keys.dedup();
    for (p, w, f) in keys {
        let group: Vec<&Row> = rows
            .iter()
            .filter(|r| r.profile == p && r.width == w && r.fanout == f)
            .collect();
        let Some(r) = best(&group, &["regular"]) else {
            continue;
        };
        let both = best(&group, &["regular", "profile"]).map_or(f64::NAN, |x| x.delay_ps);
        let corner = |name: &str| {
            group
                .iter()
                .find(|x| x.kind == "corner" && x.form == name)
                .map_or(f64::NAN, |x| x.delay_ps)
        };
        let (pd, pa, plv, ratio, area, result) = match best(&group, &["profile"]) {
            Some(g) => {
                let d = g.delay_ps / r.delay_ps;
                let result = if d < 0.9995 {
                    format!("win {:.1}%", 100.0 * (1.0 - d))
                } else if d > 1.0005 {
                    format!("LOSS {:.1}%", 100.0 * (d - 1.0))
                } else {
                    "equal".to_owned()
                };
                (
                    g.delay_ps,
                    g.area_um2,
                    g.level,
                    d,
                    g.area_um2 / r.area_um2,
                    result,
                )
            }
            None => (f64::NAN, f64::NAN, 0, f64::NAN, f64::NAN, "none".to_owned()),
        };
        println!(
            "{:>9} {:>5} {:>3} | {:>14} {:>8.1} {:>8.1} {:>3} | {:>9} {:>8.1} {:>8.1} {:>3} | {:>7.3} {:>7.3} {:>7} | {:>7.3} | {:>8.1} {:>8.1}",
            p,
            w,
            f,
            r.form,
            r.delay_ps,
            r.area_um2,
            r.level,
            "enum",
            pd,
            pa,
            plv,
            ratio,
            area,
            result,
            both / r.delay_ps,
            corner("sklansky"),
            corner("kogge_stone"),
        );
    }
}

/// Prints the gate delays of the model and the time of one level that was measured on the kit.
fn print_model(gd: &GateDelays, step: u64, unit: u64) {
    let f = |v: u64| ps(Fs::try_from(v).unwrap_or(Fs::MAX));
    println!(
        "gate delays of the model (ps): leaf g {} leaf p {} | cell g from hi g {}, hi p {}, lo g {} | prefix p {} | sum {}",
        f(gd.leaf_g),
        f(gd.leaf_p),
        f(gd.g_hi),
        f(gd.g_p),
        f(gd.g_lo),
        f(gd.p),
        f(gd.sum)
    );
    println!(
        "serial step of the cover in the kit: {} ps, one level {} ps",
        f(step),
        f(unit)
    );
}

/// Runs the bench.
///
/// # Errors
/// When the library cannot be built or loaded, an adder is not the sum, or a cover fails.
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
    let pin = |c, p| {
        line.pin_delay(c, p, 0.0)
            .and_then(|x| u64::try_from(x).ok())
    };
    let c_ref = line.c_ref_ff();
    let load = |c, n: usize| {
        u64::try_from(line.fanout_delay(f64::from(u32::try_from(n).unwrap_or(u32::MAX)) * c_ref, c))
            .unwrap_or(0)
    };
    let gd = GateDelays::from_lib(&lib, &pin, &load)
        .ok_or_else(|| anyhow!("the library has no AND and XOR cell"))?;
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
    let step = sc_synth::adders::serial_step((&lib, &mopts, &run))
        .map_err(|d| anyhow!("the serial step of the kit: {}", d.message))?;
    let unit = (step / u64::from(LO_STEP)).max(1);
    print_model(&gd, step, unit);
    let list = jobs(&opts.widths, &model, &gd, unit);
    let results = sc_kernel::run_at(opts.threads, || {
        sc_kernel::try_map(&list, |k, j| {
            let fs = |v: &[u64]| -> Vec<Fs> {
                v.iter()
                    .map(|x| Fs::try_from(*x).unwrap_or(Fs::MAX))
                    .collect()
            };
            Ok(graph_row(
                (&lib, &mopts, &run),
                &j.graph,
                &j.form,
                (&fs(&j.a), &fs(&j.b)),
                k as u64,
            )
            .map_err(|d| format!("{} {}", d.code().as_str(), d.message)))
        })
    })
    .map_err(|d| anyhow!("{}", d.message))?
    .map_err(|d| anyhow!("{}", d.message))?;
    let mut rows: Vec<Row> = Vec::with_capacity(list.len());
    for (j, r) in list.iter().zip(results) {
        let r = r.map_err(|e| anyhow!("{} {} {}: {e}", j.profile, j.width, j.form))?;
        rows.push(Row {
            profile: j.profile,
            width: j.width,
            fanout: j.fanout,
            kind: j.kind,
            form: j.form.clone(),
            delay_ps: ps(r.delay_fs),
            area_um2: r.area_um2,
            cells: r.cells,
            op_levels: r.op_levels,
            readers_max: j.graph.max_readers(),
            tracks: j.graph.tracks(),
            model_ps: ps(Fs::try_from(j.model_fs).unwrap_or(Fs::MAX)),
            level: output_levels(&j.graph, &j.lv)
                .into_iter()
                .max()
                .unwrap_or(0),
            patterns: r.patterns,
        });
    }
    println!(
        "bench arith --profiles: m1 = cell line at gain {gain}, no wire, sky130 hd; the final adder of the n by n array (2n bits); regular = the catalogue graph of least delay within the bounds F (readers of a cell, no wire track); profile = the enumeration graph of least delay within the same bounds (alone); best/reg = the best of both over the regular one; sklansky and kogge are outside the bounds (delays in ps)"
    );
    print_table(&rows);
    let dir = opts
        .out
        .clone()
        .unwrap_or_else(|| root.join("target/bench/arith"));
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("profiles.json");
    std::fs::write(&path, serde_json::to_string_pretty(&rows)?)?;
    println!("wrote {}", path.display());
    Ok(())
}
